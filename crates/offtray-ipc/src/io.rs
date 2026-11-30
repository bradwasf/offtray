//! Async NDJSON reader and writer over Tokio streams (feature `tokio`).

use std::collections::VecDeque;

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::codec::{
    DecodeError, Decoded, EncodeError, Frame, LineFramer, ProtocolMessage, decode_line, encode_line,
};

const READ_CHUNK: usize = 16 * 1024;

/// Reads frames or decoded messages from an [`AsyncRead`] with the line cap
/// enforced while reading (memory use is bounded by the cap, never by the
/// peer).
#[derive(Debug)]
pub struct NdjsonReader<R> {
    inner: R,
    framer: LineFramer,
    pending: VecDeque<Frame>,
    chunk: Vec<u8>,
    eof: bool,
}

impl<R: AsyncRead + Unpin> NdjsonReader<R> {
    pub fn new(inner: R) -> Self {
        Self::with_framer(inner, LineFramer::default())
    }

    pub fn with_framer(inner: R, framer: LineFramer) -> Self {
        Self {
            inner,
            framer,
            pending: VecDeque::new(),
            chunk: vec![0; READ_CHUNK],
            eof: false,
        }
    }

    /// The next frame, or `None` at end of stream. Cancel-safe: dropping the
    /// future loses no frame that was already split off.
    pub async fn next_frame(&mut self) -> std::io::Result<Option<Frame>> {
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return Ok(Some(frame));
            }
            if self.eof {
                return Ok(None);
            }
            let n = self.inner.read(&mut self.chunk).await?;
            let mut out = Vec::new();
            if n == 0 {
                self.eof = true;
                self.framer.finish(&mut out);
            } else {
                self.framer.push(&self.chunk[..n], &mut out);
            }
            self.pending.extend(out);
        }
    }

    /// The next message, or `None` at end of stream. Framing problems and
    /// invalid lines are returned as `Err` so the caller can count them and
    /// keep reading.
    pub async fn next_message<T: ProtocolMessage>(
        &mut self,
    ) -> std::io::Result<Option<Result<Decoded<T>, DecodeError>>> {
        Ok(self.next_frame().await?.map(|frame| match frame {
            Frame::Line(line) => {
                let decoded = decode_line::<T>(&line);
                let mut line = line;
                zeroize::Zeroize::zeroize(&mut line);
                decoded
            }
            Frame::Oversized => Err(DecodeError::Oversized),
            Frame::TruncatedAtEof => Err(DecodeError::Truncated),
        }))
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Error from [`NdjsonWriter::send`].
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error(transparent)]
    Encode(#[from] EncodeError),
    #[error("write failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Writes one message per line and flushes after each.
#[derive(Debug)]
pub struct NdjsonWriter<W> {
    inner: W,
}

impl<W: AsyncWrite + Unpin> NdjsonWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner }
    }

    pub async fn send<T: Serialize>(&mut self, message: &T) -> Result<(), WriteError> {
        let mut line = encode_line(message)?;
        let result = async {
            self.inner.write_all(&line).await?;
            self.inner.flush().await
        }
        .await;
        zeroize::Zeroize::zeroize(&mut line);
        result.map_err(WriteError::Io)
    }

    /// Flushes and shuts down the write half (the peer sees EOF).
    pub async fn close(&mut self) -> std::io::Result<()> {
        self.inner.shutdown().await
    }

    pub fn into_inner(self) -> W {
        self.inner
    }
}
