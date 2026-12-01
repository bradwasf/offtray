//! Writing to the operator's console (stderr) and, for `--help` and
//! `version`, stdout. In `desktop-host` mode stdout carries only protocol
//! lines, so nothing here writes to stdout there.

use std::io::Write as _;

/// One message to the console (stderr), followed by a newline.
pub fn say(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.write_all(b"\n");
    let _ = err.flush();
}

/// Output a command was asked for (help, version) on stdout.
pub fn out(text: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(text.as_bytes());
    if !text.ends_with('\n') {
        let _ = o.write_all(b"\n");
    }
    let _ = o.flush();
}
