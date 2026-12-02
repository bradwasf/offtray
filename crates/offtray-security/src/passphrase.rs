//! Reading a passphrase without putting it in argv or the environment:
//! from the controlling terminal with echo off, or from a file descriptor
//! the owner opened for the process (`--passphrase-fd N`, e.g. a pipe from
//! a password manager).
//!
//! The descriptor is opened as `/dev/fd/N` (macOS and Linux), so no
//! `unsafe` is needed to adopt it. At most [`MAX_PASSPHRASE_BYTES`] are
//! read; the passphrase ends at the first newline (a trailing `\r` is
//! dropped) or at end of input.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};

use zeroize::Zeroizing;

use crate::secret::SecretString;

/// Longest passphrase accepted (bytes).
pub const MAX_PASSPHRASE_BYTES: usize = 1024;

fn take_line(raw: &[u8]) -> io::Result<SecretString> {
    let line = raw.split(|b| *b == b'\n').next().unwrap_or_default();
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the passphrase is empty",
        ));
    }
    let text = std::str::from_utf8(line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the passphrase is not UTF-8"))?;
    Ok(SecretString::new(text.to_owned()))
}

fn read_bounded(mut input: impl Read, stop_at_newline: bool) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::with_capacity(128));
    let mut byte = [0u8; 1];
    loop {
        match input.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if stop_at_newline && byte[0] == b'\n' {
                    break;
                }
                if out.len() >= MAX_PASSPHRASE_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "the passphrase is too long",
                    ));
                }
                out.push(byte[0]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Opens an inherited file descriptor by number (`/dev/fd/N`). Refuses 0..2
/// only when `allow_stdio` is false.
pub fn open_fd(fd: u32, allow_stdio: bool) -> io::Result<File> {
    if !allow_stdio && fd <= 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "use a descriptor other than 0, 1 or 2",
        ));
    }
    File::open(format!("/dev/fd/{fd}"))
}

/// Reads a passphrase from file descriptor `fd` (its first line).
pub fn read_passphrase_from_fd(fd: u32) -> io::Result<SecretString> {
    let f = open_fd(fd, true)?;
    let raw = read_bounded(f, true)?;
    take_line(&raw)
}

/// Reads a passphrase from a reader (tests and tools that already hold
/// the descriptor).
pub fn read_passphrase_from(input: impl Read) -> io::Result<SecretString> {
    let raw = read_bounded(input, true)?;
    take_line(&raw)
}

/// Prompts on the controlling terminal (`/dev/tty`) with echo turned off
/// and restored afterwards. Fails when there is no terminal.
#[cfg(unix)]
pub fn prompt_passphrase(prompt: &str) -> io::Result<SecretString> {
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};

    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no terminal to ask for the passphrase (use --passphrase-fd)",
            )
        })?;
    let saved = tcgetattr(&tty).map_err(io::Error::from)?;
    let mut quiet = saved.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    quiet.local_modes.insert(LocalModes::ICANON);
    tcsetattr(&tty, OptionalActions::Flush, &quiet).map_err(io::Error::from)?;
    let result = (|| {
        tty.write_all(prompt.as_bytes())?;
        tty.flush()?;
        let raw = read_bounded(&mut tty, true)?;
        take_line(&raw)
    })();
    let restored = tcsetattr(&tty, OptionalActions::Now, &saved);
    let _ = tty.write_all(b"\n");
    restored.map_err(io::Error::from)?;
    result
}

#[cfg(not(unix))]
pub fn prompt_passphrase(_prompt: &str) -> io::Result<SecretString> {
    let _ = OpenOptions::new();
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "terminal prompts need a Unix platform",
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_first_line() {
        assert_eq!(
            read_passphrase_from(&b"secret words\nignored"[..])
                .unwrap()
                .expose(),
            "secret words"
        );
        assert_eq!(
            read_passphrase_from(&b"crlf ok\r\n"[..]).unwrap().expose(),
            "crlf ok"
        );
        assert_eq!(
            read_passphrase_from(&b"no newline"[..]).unwrap().expose(),
            "no newline"
        );
        assert!(read_passphrase_from(&b"\n"[..]).is_err());
        assert!(read_passphrase_from(&b""[..]).is_err());
        assert!(read_passphrase_from(&[0xff, 0xfe][..]).is_err());
        let long = vec![b'a'; MAX_PASSPHRASE_BYTES + 1];
        assert!(read_passphrase_from(&long[..]).is_err());
    }

    #[test]
    fn stdio_descriptors_can_be_refused() {
        assert!(open_fd(1, false).is_err());
    }
}
