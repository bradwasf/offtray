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

/// Where a one-time code went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeDelivery {
    /// Printed to the terminal.
    Printed,
    /// Written to this file (0600); only its location was printed.
    File(std::path::PathBuf),
}

/// Hands a one-time code (`label`, e.g. "Owner setup code") to the operator
/// (security review F-07). On a terminal it is printed with `explanation`.
/// Otherwise stderr may be a service log that other accounts can read, so
/// the code goes to `<data_dir>/setup-code.txt` (0600, replaced each time)
/// and only that location is printed. The server deletes the file once the
/// code was used.
pub fn deliver_code(
    label: &str,
    code: &str,
    explanation: &str,
    data_dir: &std::path::Path,
    terminal: bool,
) -> std::io::Result<CodeDelivery> {
    if terminal {
        say(&format!("\n  {label}: {code}\n\n  {explanation}\n"));
        return Ok(CodeDelivery::Printed);
    }
    let path = data_dir.join(crate::state::SETUP_CODE_FILE);
    write_private(&path, &format!("{label}: {code}\n\n{explanation}\n"))?;
    say(&format!(
        "\n  {label} created. It is not printed here because this console is not a terminal\n  (service logs may be readable by other accounts). It is in\n    {}\n  (readable only by this user) and the file is deleted once the code was used.\n  `{} setup-code` run in a terminal prints a new one.\n",
        path.display(),
        crate::meta::BINARY
    ));
    Ok(CodeDelivery::File(path))
}

/// Whether stderr is an interactive terminal.
pub fn stderr_is_terminal() -> bool {
    use std::io::IsTerminal as _;
    std::io::stderr().is_terminal()
}

fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_terminal_gets_the_code_printed_and_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let d = deliver_code("Owner setup code", "AAAA-BBBB", "Use it.", dir.path(), true).unwrap();
        assert_eq!(d, CodeDelivery::Printed);
        assert!(!dir.path().join(crate::state::SETUP_CODE_FILE).exists());
    }

    #[test]
    fn without_a_terminal_the_code_goes_to_a_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::state::SETUP_CODE_FILE);
        std::fs::write(&path, "old").unwrap();
        let d = deliver_code(
            "Owner setup code",
            "AAAA-BBBB",
            "Use it.",
            dir.path(),
            false,
        )
        .unwrap();
        assert_eq!(d, CodeDelivery::File(path.clone()));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("Owner setup code: AAAA-BBBB\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
