//! A stream encrypted to an X-Wing recipient: one X-Wing encapsulation,
//! then the chunked STREAM construction the blob store uses (Tink's
//! "AES-GCM-HKDF streaming AEAD", Hoang and Shen 2020, an instance of
//! STREAM by Hoang, Reyhanitabar, Rogaway and Vizár, CRYPTO 2015) with the
//! X-Wing shared secret as its input key. Memory is bounded by one segment
//! (64 KiB) in either direction.
//!
//! # Wire format (version 1)
//!
//! ```text
//! offset  size  field
//! 0       4     magic "OTBK"
//! 4       1     format version = 1
//! 5       1     KEM = 1: X-Wing (draft-connolly-cfrg-xwing-kem-10)
//! 6       1     log2(segment size) = 16
//! 7       1     reserved, zero
//! 8       32    recipient fingerprint = SHA3-256("offtray-backup-recipient-v1" || 0x00 || recipient public key)
//! 40      1120  X-Wing ciphertext (ct_M || ct_X)
//! 1160    32    HKDF salt (random)
//! 1192    7     nonce prefix (random)
//! 1199    1     reserved, zero
//! 1200    ...   segments, each AES-256-GCM ciphertext || tag(16)
//!
//! ss          = X-Wing shared secret (32 bytes)
//! stream key  = HKDF-SHA-512(salt = bytes 1160..1192, IKM = ss, info = "offtray-backup-stream-v1", L = 32)
//! segment i   : nonce = nonce prefix(7) || BE32(i) || last(1), AAD = bytes 0..1200 (the whole header)
//! ```
//!
//! Every segment but the last holds exactly 65536 plaintext bytes; the last
//! holds 0..65535 and is sealed with `last = 1` (an empty final segment
//! follows a length that is a multiple of 65536). Nothing may follow it.
//!
//! Detected: any modified byte (GCM tags; the header is the AAD of every
//! segment and its ciphertext and salt feed the key), reordering (index in
//! the nonce), truncation at or inside a segment (the final segment must
//! carry `last = 1`), appended data, and the wrong private key (a different
//! X-Wing secret, so the first tag fails). The fingerprint only lets a tool
//! say "this was made for another key" early; it is public information and
//! not relied on for security.
//!
//! The reader releases a segment's plaintext only after its tag verified,
//! but the end of the stream is authenticated only by the final segment:
//! a consumer must treat an error at any point as a failure of the whole
//! stream and discard what it wrote.

use std::io::{self, Read, Write};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::digest;
use aws_lc_rs::hkdf::{HKDF_SHA512, Salt};

use super::CryptoError;
use super::xwing::{XWING_CIPHERTEXT_BYTES, XWingPrivateKey, xwing_encapsulate};
use crate::tokens::fill_random;

pub const STREAM_HEADER_BYTES: usize = 1200;
/// Plaintext bytes per segment.
pub const STREAM_SEGMENT_BYTES: usize = 1 << SEGMENT_LOG2;
const SEGMENT_LOG2: u8 = 16;
const TAG_LEN: usize = 16;
const MAGIC: &[u8; 4] = b"OTBK";
const VERSION: u8 = 1;
const KEM_XWING: u8 = 1;
const FP_LABEL: &[u8] = b"offtray-backup-recipient-v1\0";
const STREAM_INFO: &[u8] = b"offtray-backup-stream-v1";
const CT_OFFSET: usize = 40;
const SALT_OFFSET: usize = CT_OFFSET + XWING_CIPHERTEXT_BYTES;
const PREFIX_OFFSET: usize = SALT_OFFSET + 32;

/// `SHA3-256("offtray-backup-recipient-v1" || 0x00 || public_key)`.
pub fn recipient_fingerprint(public_key: &[u8]) -> [u8; 32] {
    let mut ctx = digest::Context::new(&digest::SHA3_256);
    ctx.update(FP_LABEL);
    ctx.update(public_key);
    let mut out = [0u8; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

struct Segments {
    key: LessSafeKey,
    prefix: [u8; 7],
    header: [u8; STREAM_HEADER_BYTES],
}

impl Segments {
    fn new(secret: &[u8], header: &[u8; STREAM_HEADER_BYTES]) -> Result<Self, CryptoError> {
        let prk = Salt::new(HKDF_SHA512, &header[SALT_OFFSET..PREFIX_OFFSET]).extract(secret);
        let okm = prk
            .expand(&[STREAM_INFO], &AES_256_GCM)
            .map_err(|_| CryptoError::Internal)?;
        let mut prefix = [0u8; 7];
        prefix.copy_from_slice(&header[PREFIX_OFFSET..PREFIX_OFFSET + 7]);
        Ok(Self {
            key: LessSafeKey::new(UnboundKey::from(okm)),
            prefix,
            header: *header,
        })
    }

    fn nonce(&self, index: u32, last: bool) -> Nonce {
        let mut n = [0u8; NONCE_LEN];
        n[..7].copy_from_slice(&self.prefix);
        n[7..11].copy_from_slice(&index.to_be_bytes());
        n[11] = u8::from(last);
        Nonce::assume_unique_for_key(n)
    }
}

/// The parsed (not yet authenticated) header of a recipient stream.
#[derive(Clone)]
pub struct StreamHeader {
    bytes: [u8; STREAM_HEADER_BYTES],
}

impl std::fmt::Debug for StreamHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamHeader").finish_non_exhaustive()
    }
}

impl StreamHeader {
    /// Reads and checks the fixed fields of the header.
    pub fn read_from(reader: &mut impl Read) -> io::Result<Self> {
        let mut bytes = [0u8; STREAM_HEADER_BYTES];
        if read_full(reader, &mut bytes)? != STREAM_HEADER_BYTES {
            return Err(invalid("not an Offtray recipient stream (too short)"));
        }
        if &bytes[..4] != MAGIC {
            return Err(invalid("not an Offtray recipient stream"));
        }
        if bytes[4] != VERSION || bytes[5] != KEM_XWING || bytes[6] != SEGMENT_LOG2 {
            return Err(invalid("unsupported recipient stream version"));
        }
        if bytes[7] != 0 || bytes[STREAM_HEADER_BYTES - 1] != 0 {
            return Err(invalid("malformed recipient stream header"));
        }
        Ok(Self { bytes })
    }

    /// The recipient fingerprint recorded by the writer.
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(&self.bytes[8..40]);
        out
    }
}

fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match reader.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Encrypting writer. Call [`RecipientStreamWriter::finish`]: dropping it
/// unfinished leaves a stream that fails to open (no final segment).
pub struct RecipientStreamWriter<W: Write> {
    out: Option<W>,
    seg: Segments,
    buf: Vec<u8>,
    index: u32,
}

impl<W: Write> std::fmt::Debug for RecipientStreamWriter<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecipientStreamWriter")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl<W: Write> RecipientStreamWriter<W> {
    /// Encapsulates to `recipient_public_key` and writes the header.
    pub fn new(mut out: W, recipient_public_key: &[u8]) -> Result<Self, CryptoError> {
        let (secret, ct) = xwing_encapsulate(recipient_public_key)?;
        let mut header = [0u8; STREAM_HEADER_BYTES];
        header[..4].copy_from_slice(MAGIC);
        header[4] = VERSION;
        header[5] = KEM_XWING;
        header[6] = SEGMENT_LOG2;
        header[8..40].copy_from_slice(&recipient_fingerprint(recipient_public_key));
        header[CT_OFFSET..SALT_OFFSET].copy_from_slice(&ct);
        fill_random(&mut header[SALT_OFFSET..PREFIX_OFFSET + 7])?;
        let seg = Segments::new(secret.expose(), &header)?;
        out.write_all(&header).map_err(|_| CryptoError::Internal)?;
        Ok(Self {
            out: Some(out),
            seg,
            buf: Vec::with_capacity(STREAM_SEGMENT_BYTES + TAG_LEN),
            index: 0,
        })
    }

    fn flush_segment(&mut self, last: bool) -> io::Result<()> {
        let out = self
            .out
            .as_mut()
            .ok_or_else(|| io::Error::other("stream already finished"))?;
        let tag = self
            .seg
            .key
            .seal_in_place_separate_tag(
                self.seg.nonce(self.index, last),
                Aad::from(&self.seg.header[..]),
                self.buf.as_mut_slice(),
            )
            .map_err(|_| io::Error::other("encryption failed"))?;
        self.buf.extend_from_slice(tag.as_ref());
        out.write_all(&self.buf)?;
        self.buf.clear();
        self.index = self
            .index
            .checked_add(1)
            .ok_or_else(|| io::Error::other("stream too long"))?;
        Ok(())
    }

    /// Seals the final segment and returns the inner writer (not flushed
    /// to disk: the caller syncs it).
    pub fn finish(mut self) -> io::Result<W> {
        self.flush_segment(true)?;
        let mut out = self
            .out
            .take()
            .ok_or_else(|| io::Error::other("stream already finished"))?;
        out.flush()?;
        Ok(out)
    }
}

impl<W: Write> Write for RecipientStreamWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let room = STREAM_SEGMENT_BYTES - self.buf.len();
        let take = room.min(data.len());
        self.buf.extend_from_slice(&data[..take]);
        if self.buf.len() == STREAM_SEGMENT_BYTES {
            self.flush_segment(false)?;
        }
        Ok(take)
    }

    fn flush(&mut self) -> io::Result<()> {
        // Segments are written whole; a partial one stays buffered.
        self.out.as_mut().map_or(Ok(()), Write::flush)
    }
}

/// Decrypting reader: yields plaintext one authenticated segment at a time
/// and fails with `InvalidData` on any tampering or truncation.
pub struct RecipientStreamReader<R: Read> {
    input: R,
    seg: Segments,
    index: u32,
    done: bool,
    buf: Vec<u8>,
    /// Plaintext of the current segment: `buf[pos..end]`.
    pos: usize,
    end: usize,
}

impl<R: Read> std::fmt::Debug for RecipientStreamReader<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecipientStreamReader")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl<R: Read> RecipientStreamReader<R> {
    /// Decapsulates the header's X-Wing ciphertext with `private_key`. A
    /// wrong key is detected at the first segment (as `InvalidData`).
    pub fn new(
        input: R,
        header: &StreamHeader,
        private_key: &XWingPrivateKey,
    ) -> Result<Self, CryptoError> {
        let secret = private_key
            .decapsulate(&header.bytes[CT_OFFSET..SALT_OFFSET])
            .map_err(|_| CryptoError::Decrypt)?;
        Ok(Self {
            input,
            seg: Segments::new(secret.expose(), &header.bytes)?,
            index: 0,
            done: false,
            buf: vec![0u8; STREAM_SEGMENT_BYTES + TAG_LEN],
            pos: 0,
            end: 0,
        })
    }

    fn next_segment(&mut self) -> io::Result<()> {
        let n = read_full(&mut self.input, &mut self.buf)?;
        if n < TAG_LEN {
            return Err(invalid("the encrypted stream is truncated"));
        }
        let last = n < STREAM_SEGMENT_BYTES + TAG_LEN;
        let nonce = self.seg.nonce(self.index, last);
        let plain = self
            .seg
            .key
            .open_in_place(nonce, Aad::from(&self.seg.header[..]), &mut self.buf[..n])
            .map_err(|_| {
                invalid(
                    "the encrypted stream failed authentication (wrong key, modified or truncated)",
                )
            })?;
        self.end = plain.len();
        self.pos = 0;
        if last {
            let mut probe = [0u8; 1];
            if read_full(&mut self.input, &mut probe)? != 0 {
                return Err(invalid("data after the end of the encrypted stream"));
            }
            self.done = true;
        } else {
            self.index = self
                .index
                .checked_add(1)
                .ok_or_else(|| invalid("stream too long"))?;
        }
        Ok(())
    }
}

impl<R: Read> Read for RecipientStreamReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.end {
            if self.done || out.is_empty() {
                return Ok(0);
            }
            self.next_segment()?;
        }
        let n = out.len().min(self.end - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::crypto::xwing::XWingKeyPair;

    fn seal(pk: &[u8], data: &[u8]) -> Vec<u8> {
        let mut w = RecipientStreamWriter::new(Vec::new(), pk).unwrap();
        // Uneven writes exercise the segment buffer.
        for chunk in data.chunks(7_777) {
            w.write_all(chunk).unwrap();
        }
        w.finish().unwrap()
    }

    fn open(sk: &[u8], stream: &[u8]) -> io::Result<Vec<u8>> {
        let key = XWingPrivateKey::from_expanded(sk).unwrap();
        let mut input = stream;
        let header = StreamHeader::read_from(&mut input)?;
        let mut r = RecipientStreamReader::new(input, &header, &key)
            .map_err(|_| invalid("decapsulation"))?;
        let mut out = Vec::new();
        r.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn round_trips_at_segment_boundaries() {
        let kp = XWingKeyPair::generate().unwrap();
        for len in [
            0,
            1,
            STREAM_SEGMENT_BYTES - 1,
            STREAM_SEGMENT_BYTES,
            STREAM_SEGMENT_BYTES + 1,
            3 * STREAM_SEGMENT_BYTES,
        ] {
            #[allow(clippy::cast_possible_truncation)]
            let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
            let stream = seal(&kp.public_key, &data);
            let segments = len / STREAM_SEGMENT_BYTES + 1;
            assert_eq!(stream.len(), STREAM_HEADER_BYTES + len + segments * TAG_LEN);
            assert_eq!(open(kp.private_key.expose(), &stream).unwrap(), data);
            let mut input = &stream[..];
            assert_eq!(
                StreamHeader::read_from(&mut input).unwrap().fingerprint(),
                recipient_fingerprint(&kp.public_key)
            );
        }
    }

    #[test]
    fn rejects_wrong_key_tampering_truncation_and_extension() {
        let kp = XWingKeyPair::generate().unwrap();
        let other = XWingKeyPair::generate().unwrap();
        let data = vec![0x5a; 2 * STREAM_SEGMENT_BYTES + 100];
        let stream = seal(&kp.public_key, &data);
        assert!(open(other.private_key.expose(), &stream).is_err());
        for i in [
            9,
            CT_OFFSET + 5,
            SALT_OFFSET + 1,
            PREFIX_OFFSET,
            STREAM_HEADER_BYTES + 3,
            STREAM_HEADER_BYTES + STREAM_SEGMENT_BYTES + TAG_LEN + 1,
            stream.len() - 1,
        ] {
            let mut bad = stream.clone();
            bad[i] ^= 0x20;
            assert!(open(kp.private_key.expose(), &bad).is_err(), "byte {i}");
        }
        for cut in [
            STREAM_HEADER_BYTES - 1,
            STREAM_HEADER_BYTES,
            STREAM_HEADER_BYTES + STREAM_SEGMENT_BYTES + TAG_LEN,
            stream.len() - 1,
        ] {
            assert!(
                open(kp.private_key.expose(), &stream[..cut]).is_err(),
                "cut {cut}"
            );
        }
        let mut longer = stream.clone();
        longer.push(0);
        assert!(open(kp.private_key.expose(), &longer).is_err());
        // Swapping two full segments.
        let s = STREAM_SEGMENT_BYTES + TAG_LEN;
        let mut swapped = stream.clone();
        let (a, b) = (STREAM_HEADER_BYTES, STREAM_HEADER_BYTES + s);
        let first = stream[a..a + s].to_vec();
        swapped[a..a + s].copy_from_slice(&stream[b..b + s]);
        swapped[b..b + s].copy_from_slice(&first);
        assert!(open(kp.private_key.expose(), &swapped).is_err());
        let mut not = stream;
        not[0] = b'X';
        assert!(open(kp.private_key.expose(), &not).is_err());
    }
}
