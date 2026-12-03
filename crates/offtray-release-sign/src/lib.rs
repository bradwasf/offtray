//! Signed release manifests for Offtray.
//!
//! A release manifest lists every artifact of a release with its size and
//! SHA-512. It is signed with the project's hybrid key: Ed25519 (RFC 8032)
//! **and** ML-DSA-65 (FIPS 204), and it verifies only if **both** signatures
//! do (`offtray_security::crypto::hybrid_sig`). A download is genuine when
//! the manifest verifies under the published public key and the file's size
//! and SHA-512 match its line.
//!
//! # Manifest (version 1)
//!
//! UTF-8 text, `\n` line endings, no blank lines, ending with `\n`:
//!
//! ```text
//! offtray-release-manifest v1
//! release <tag>
//! artifact <size> <sha512> <name>
//! artifact <size> <sha512> <name>
//! ```
//!
//! - `<tag>`: 1-64 characters of `A-Z a-z 0-9 . _ + -`;
//! - `<size>`: decimal bytes, no leading zeros (except `0`);
//! - `<sha512>`: 128 lowercase hex digits;
//! - `<name>`: 1-200 characters of `A-Z a-z 0-9 . _ + -`, not starting
//!   with `.`; names are unique and lines are sorted by name (bytewise);
//! - at least one artifact.
//!
//! # Signature
//!
//! `hybrid_sign(private key, manifest bytes, context =
//! "offtray-release-manifest-v1")`: both algorithms sign
//! `"offtray-hybrid-sig-v1/Ed25519+ML-DSA-65" || 0x00 || 27 || context ||
//! manifest bytes`. The 3374-byte signature is stored armoured
//! (`OFFTRAY RELEASE MANIFEST SIGNATURE`); the 1985-byte public key too
//! (`OFFTRAY RELEASE SIGNING PUBLIC KEY`); the private key sealed with a
//! passphrase (`OFFTRAY RELEASE SIGNING PRIVATE KEY`, Argon2id +
//! AES-256-GCM). Encodings: `offtray-security`'s README.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use aws_lc_rs::digest::{self, SHA512};
use offtray_security::crypto::armor::{self, labels};
use offtray_security::crypto::hybrid_sig::{
    HYBRID_SIG_PUBLIC_KEY_BYTES, HYBRID_SIGNATURE_BYTES, hybrid_sign, hybrid_verify,
};

/// The signature context of release manifests.
pub const CONTEXT: &[u8] = b"offtray-release-manifest-v1";
const HEADER: &str = "offtray-release-manifest v1";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("the manifest is malformed: {0}")]
    Manifest(&'static str),
    #[error("not a valid {0}")]
    Encoding(&'static str),
    #[error(
        "the signature does NOT verify (both Ed25519 and ML-DSA-65 must verify under this public key)"
    )]
    BadSignature,
    #[error("{name}: {problem}")]
    Artifact { name: String, problem: &'static str },
    /// A validly signed manifest of another release (a downgrade or a
    /// swapped download).
    #[error(
        "the signed manifest is for release {signed}, not {expected}: these are not the files you meant to download"
    )]
    WrongRelease { signed: String, expected: String },
    #[error("signing failed")]
    Sign,
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}

/// One `artifact` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha512: String,
}

/// A parsed manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub release: String,
    pub artifacts: Vec<Artifact>,
}

fn allowed(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// True for an acceptable artifact name.
pub fn valid_name(name: &str) -> bool {
    allowed(name, 200) && !name.starts_with('.')
}

/// True for an acceptable release tag.
pub fn valid_release(tag: &str) -> bool {
    allowed(tag, 64)
}

/// Checks that a verified manifest is for exactly the release `expected`
/// (byte-for-byte; `v0.1.0` and `0.1.0` differ).
pub fn check_release(manifest: &Manifest, expected: &str) -> Result<(), ReleaseError> {
    if manifest.release == expected {
        Ok(())
    } else {
        Err(ReleaseError::WrongRelease {
            signed: manifest.release.clone(),
            expected: expected.to_owned(),
        })
    }
}

impl Manifest {
    /// The canonical text (what is signed).
    pub fn to_text(&self) -> String {
        let mut s = format!("{HEADER}\nrelease {}\n", self.release);
        for a in &self.artifacts {
            let _ = writeln!(s, "artifact {} {} {}", a.size, a.sha512, a.name);
        }
        s
    }

    /// Strict parse of the canonical text.
    pub fn parse(text: &[u8]) -> Result<Self, ReleaseError> {
        use ReleaseError::Manifest as M;
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(M("too large"));
        }
        let text = std::str::from_utf8(text).map_err(|_| M("not UTF-8"))?;
        let body = text
            .strip_suffix('\n')
            .ok_or(M("must end with a newline"))?;
        let mut lines = body.split('\n');
        if lines.next() != Some(HEADER) {
            return Err(M("unknown header or version"));
        }
        let release = lines
            .next()
            .and_then(|l| l.strip_prefix("release "))
            .filter(|t| allowed(t, 64))
            .ok_or(M("bad release line"))?
            .to_owned();
        let mut artifacts: Vec<Artifact> = Vec::new();
        for line in lines {
            let rest = line.strip_prefix("artifact ").ok_or(M("unexpected line"))?;
            let mut parts = rest.split(' ');
            let (Some(size), Some(sha), Some(name), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(M("bad artifact line"));
            };
            if size.is_empty()
                || !size.bytes().all(|b| b.is_ascii_digit())
                || (size.len() > 1 && size.starts_with('0'))
            {
                return Err(M("bad size"));
            }
            let size: u64 = size.parse().map_err(|_| M("bad size"))?;
            if sha.len() != 128 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err(M("bad digest"));
            }
            if !valid_name(name) {
                return Err(M("bad artifact name"));
            }
            if artifacts
                .last()
                .is_some_and(|prev| prev.name.as_str() >= name)
            {
                return Err(M("artifacts must be unique and sorted by name"));
            }
            artifacts.push(Artifact {
                name: name.to_owned(),
                size,
                sha512: sha.to_owned(),
            });
        }
        if artifacts.is_empty() {
            return Err(M("no artifacts"));
        }
        Ok(Self { release, artifacts })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Size and SHA-512 (hex) of a file, streamed.
pub fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let mut f = File::open(path)?;
    let mut ctx = digest::Context::new(&SHA512);
    let mut buf = vec![0u8; 256 * 1024];
    let mut n = 0u64;
    loop {
        let k = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        ctx.update(&buf[..k]);
        n += k as u64;
    }
    Ok((n, hex(ctx.finish().as_ref())))
}

/// The manifest of `files` (named by their file names) for `release`.
pub fn build_manifest(release: &str, files: &[&Path]) -> Result<Manifest, ReleaseError> {
    use ReleaseError::Manifest as M;
    if !valid_release(release) {
        return Err(M("bad release tag"));
    }
    let mut artifacts = Vec::with_capacity(files.len());
    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| valid_name(n))
            .ok_or(M(
                "an artifact file name has characters outside A-Z a-z 0-9 . _ + -",
            ))?;
        let (size, sha512) = hash_file(path)?;
        artifacts.push(Artifact {
            name: name.to_owned(),
            size,
            sha512,
        });
    }
    artifacts.sort_by(|a, b| a.name.cmp(&b.name));
    if artifacts.windows(2).any(|w| w[0].name == w[1].name) {
        return Err(M("two artifacts have the same name"));
    }
    if artifacts.is_empty() {
        return Err(M("no artifacts"));
    }
    Ok(Manifest {
        release: release.to_owned(),
        artifacts,
    })
}

/// Signs manifest bytes; returns the armoured signature.
pub fn sign_manifest(private_key: &[u8], manifest: &[u8]) -> Result<String, ReleaseError> {
    Manifest::parse(manifest)?;
    let sig = hybrid_sign(private_key, manifest, CONTEXT).map_err(|_| ReleaseError::Sign)?;
    Ok(armor::armor(labels::RELEASE_SIGNATURE, &sig))
}

/// Decodes an armoured public key.
pub fn parse_public_key(text: &str) -> Result<Vec<u8>, ReleaseError> {
    armor::dearmor(labels::RELEASE_SIGNING_PUBLIC_KEY, text)
        .ok()
        .filter(|k| k.len() == HYBRID_SIG_PUBLIC_KEY_BYTES)
        .ok_or(ReleaseError::Encoding("release signing public key"))
}

/// The armoured public key.
pub fn public_key_text(public_key: &[u8]) -> String {
    armor::armor(labels::RELEASE_SIGNING_PUBLIC_KEY, public_key)
}

/// `SHA-512(public key)`, first 16 bytes as four groups of hex: what the
/// project publishes next to the key so users can compare it.
pub fn fingerprint(public_key: &[u8]) -> String {
    let d = digest::digest(&SHA512, public_key);
    d.as_ref()[..16]
        .chunks(4)
        .map(hex)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Verifies BOTH signatures over the manifest bytes, then parses them.
pub fn verify_manifest(
    public_key: &[u8],
    manifest: &[u8],
    signature_text: &str,
) -> Result<Manifest, ReleaseError> {
    let sig = armor::dearmor(labels::RELEASE_SIGNATURE, signature_text)
        .ok()
        .filter(|s| s.len() == HYBRID_SIGNATURE_BYTES)
        .ok_or(ReleaseError::Encoding("release manifest signature"))?;
    if !hybrid_verify(public_key, manifest, &sig, CONTEXT) {
        return Err(ReleaseError::BadSignature);
    }
    Manifest::parse(manifest)
}

/// Checks one file against its manifest line (by file name).
pub fn check_artifact(manifest: &Manifest, path: &Path) -> Result<(), ReleaseError> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    let entry = manifest
        .artifacts
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| ReleaseError::Artifact {
            name: name.clone(),
            problem: "is not listed in the signed manifest",
        })?;
    let (size, sha) = hash_file(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            ReleaseError::Artifact {
                name: name.clone(),
                problem: "is missing",
            }
        } else {
            ReleaseError::Io(e)
        }
    })?;
    if size != entry.size || sha != entry.sha512 {
        return Err(ReleaseError::Artifact {
            name,
            problem: "does NOT match the signed manifest (size or SHA-512 differs)",
        });
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest {
            release: "v0.1.0".into(),
            artifacts: vec![
                Artifact {
                    name: "a.tar.gz".into(),
                    size: 10,
                    sha512: "ab".repeat(64),
                },
                Artifact {
                    name: "b.dmg".into(),
                    size: 0,
                    sha512: "0".repeat(128),
                },
            ],
        }
    }

    #[test]
    fn canonical_text_round_trips() {
        let m = sample();
        let text = m.to_text();
        assert_eq!(Manifest::parse(text.as_bytes()).unwrap(), m);
    }

    #[test]
    fn strict_parse_refuses_variants() {
        let good = sample().to_text();
        for bad in [
            good.trim_end().to_owned(),
            good.replace("v1\n", "v2\n"),
            good.replace("artifact 10 ", "artifact 010 "),
            good.replace("artifact 10 ", "artifact  10 "),
            good.replace("b.dmg", "a.tar.gz"),
            good.replace("b.dmg", "0first"),
            good.replace("b.dmg", ".hidden"),
            good.replace("b.dmg", "x/y"),
            good.replace(&"ab".repeat(64), &"AB".repeat(64)),
            good.replace('\n', "\r\n"),
            format!("{good}\n"),
            format!("{HEADER}\nrelease v1\n"),
        ] {
            assert!(Manifest::parse(bad.as_bytes()).is_err(), "{bad:?}");
        }
    }
}
