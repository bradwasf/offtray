//! Command-line parsing (`lexopt`) and the help text. Secrets are never
//! taken from arguments or the environment.

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;

use lexopt::prelude::*;

use crate::meta;

/// Options shared by the commands that use an existing installation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locate {
    pub config: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitArgs {
    pub data_dir: Option<PathBuf>,
    pub key_files: bool,
    pub key_dir: Option<PathBuf>,
    pub keychain_service: Option<String>,
    pub listen: Option<SocketAddr>,
    pub allow_non_loopback: bool,
    pub demo: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunArgs {
    pub locate: Locate,
    pub listen: Option<SocketAddr>,
    pub allow_non_loopback: bool,
    pub demo: bool,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub web_root: Option<PathBuf>,
    pub origins: Vec<String>,
    pub relying_party_id: Option<String>,
    pub log: Option<String>,
    /// Test data only: extra synthetic mail for the personal demo account.
    pub demo_fixture: Option<PathBuf>,
}

/// Arguments of `healthcheck`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealthcheckArgs {
    pub locate: Locate,
    /// Probe this port instead of the configured one. Without `--config` or
    /// `--data-dir` the configuration is not read at all (plain HTTP).
    pub port: Option<u16>,
    pub timeout: Option<std::time::Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help(Option<&'static str>),
    Version,
    Init(InitArgs),
    Run(Box<RunArgs>),
    DesktopHost,
    SetupCode(Locate),
    Doctor {
        locate: Locate,
        /// Also check a backup directory written by `backup`.
        backup: Option<PathBuf>,
    },
    Backup {
        locate: Locate,
        out: PathBuf,
        /// Encrypt to this backup recipient public key file.
        recipient: Option<PathBuf>,
    },
    Healthcheck(HealthcheckArgs),
    BackupKey(crate::commands::backup_key::BackupKeyArgs),
    Restore(Box<crate::commands::restore::RestoreArgs>),
}

pub const HELP: &str = "\
offtray-server: your private email server.

Offtray syncs your mail accounts into an encrypted store on this machine and
serves its web interface to your own devices. Nothing goes to a vendor.

Usage: offtray-server <COMMAND> [OPTIONS]

Commands:
  init         Create a data directory, keys and a configuration file
  run          Run the server (loopback only by default)
  setup-code   Print a new one-time code to sign in (setup or pairing)
  doctor       Check permissions, keys, the database and the configuration
  backup       Write a consistent, encrypted snapshot of the data
  healthcheck  Check that the server on this machine answers (exit 0 or 1)
  restore      Check a backup and restore it (also onto a new machine)
  backup-key   Create a key pair for backups encrypted to an offline key
  version      Print the version
  desktop-host Used by the Offtray desktop app; not for direct use
  help         Show this help, or help for a command: help <COMMAND>

First steps:
  offtray-server init
  offtray-server run
  Then open http://127.0.0.1:8484 and enter the setup code (printed on a
  terminal; as a service it is in setup-code.txt in the data directory).

Every command accepts --help.";

pub const HELP_INIT: &str = "\
offtray-server init: create a new installation.

Creates the data directory (mode 0700), three independent 256-bit keys (the
database key, the blob key and the server secret) and a commented
configuration file. Never overwrites anything that exists.

Usage: offtray-server init [OPTIONS]

Options:
  --data-dir DIR            Data directory [default: per-user application data]
  --key-files               Keep the keys in protected files instead of the
                            macOS Keychain (always the case on other systems)
  --key-dir DIR             Directory for the key files [default: <data-dir>.keys]
                            Must be outside the data directory.
  --keychain-service NAME   Keychain service for the keys (macOS)
  --listen ADDR:PORT        Address to listen on [default: 127.0.0.1:8484]
  --allow-non-loopback      Required with a --listen address other than loopback
  --demo                    Start with two synthetic demo accounts
  -h, --help                Show this help";

pub const HELP_RUN: &str = "\
offtray-server run: run the server.

Listens on 127.0.0.1 by default. While nobody owns the server yet, it shows a
one-time setup code: printed here when this console is a terminal; when it
runs as a service (no terminal), written to setup-code.txt in the data
directory (readable only by the server's user) and only that path is printed.
`offtray-server setup-code` run in a terminal prints a fresh one. Open the
web interface and enter the code.

Usage: offtray-server run [OPTIONS]

Options:
  --config FILE             Configuration file [default: <data-dir>/offtray.toml]
  --data-dir DIR            Data directory (finds <DIR>/offtray.toml)
  --listen ADDR:PORT        Override the listen address
  --allow-non-loopback      Allow a listen address other than loopback. Other
                            devices still need an origin you registered.
  --tls-cert FILE           Serve HTTPS with this PEM certificate chain
  --tls-key FILE            ... and this PEM private key (TLS 1.3, hybrid
                            post-quantum key exchange preferred)
  --origin URL              Register an HTTPS origin at first start (repeatable),
                            e.g. https://mail.example.ts.net
  --relying-party-id NAME   WebAuthn relying-party ID for those origins
  --demo                    Create two synthetic demo accounts if there are none
  --web-root DIR            Serve the web UI from DIR (development)
  --log LEVEL               quiet, normal or debug [default: normal]
  --demo-fixture FILE       Testing only: with --demo, deliver the synthetic messages
                            of a fixture pack (fixtures/*.json format, e.g. the
                            hostile-HTML pack) into the personal demo account
  -h, --help                Show this help

Stop with Ctrl-C or SIGTERM; the server finishes open requests and closes the
database cleanly.";

pub const HELP_SETUP_CODE: &str = "\
offtray-server setup-code: print a new one-time sign-in code.

Before anyone owns the server this is a new owner setup code (valid 24 hours;
any older setup code stops working). Afterwards it is a pairing code (valid
10 minutes) that signs in one more device: use it if you are locked out and
have access to this machine's console. On a terminal the code is printed;
otherwise it is written to setup-code.txt in the data directory (readable
only by the server's user) and only that path is printed.

Usage: offtray-server setup-code [--config FILE] [--data-dir DIR]";

pub const HELP_DOCTOR: &str = "\
offtray-server doctor: check an installation.

Checks file permissions, that the keys are available, that the database opens
and is encrypted, the listen address and the configuration. With --backup DIR
it also checks a backup written by `backup`: permissions, encryption, that it
opens with this installation's keys and passes an integrity check, and that
its attachment files are all there (the backup itself is not modified). Prints
a report without any secret.

Usage: offtray-server doctor [--config FILE] [--data-dir DIR] [--backup DIR]";

pub const HELP_VERSION: &str = "\
offtray-server version: print the version.

Prints the server version, the API version it speaks and whether the web
interface is built in.

Usage: offtray-server version";

pub const HELP_BACKUP: &str = "\
offtray-server backup: write a consistent, encrypted snapshot.

Writes the database (an online snapshot, encrypted with the same key), the
encrypted attachment files it references and a manifest that authenticates
every file into a new or empty directory. It opens only with the same keys:
keep a copy of the keys somewhere else. Provider credentials are never
included.

With --recipient, writes one file instead: the same backup encrypted again
to a backup recipient public key (X-Wing, hybrid ML-KEM-768 + X25519; see
`backup-key`). Restoring it needs the matching private key, its passphrase
and the installation keys.

Usage: offtray-server backup --out PATH [--recipient PUBLIC_KEY_FILE]
                             [--config FILE] [--data-dir DIR]

Options:
  --out PATH                A new or empty directory; with --recipient a new file
                            (for example offtray-backup.otbk)
  --recipient FILE          Encrypt to this public key (from `backup-key`)

Scheduled backups with retention: see [backup] in offtray.toml.";

pub const HELP_RESTORE: &str = "\
offtray-server restore: check a backup and restore it.

Verifies the backup first (every file against its authenticated manifest),
shows what it holds and whether this build can open it, opens a staged copy
with this build (running the migrations) and only then puts it in place.
Nothing is deleted: with --replace the current data directory is renamed
aside. The server must be stopped. Provider credentials are never in a
backup: re-authorise the accounts afterwards.

Usage: offtray-server restore --from PATH [OPTIONS]

Options:
  --from PATH               A backup directory, or an encrypted backup file
  --config FILE             Restore into this installation
  --data-dir DIR            ... or the installation in DIR (on a new machine: the
                            new data directory)
  --key-dir DIR             New machine: the directory with the key files the
                            backup was made with (database.key, blob.key,
                            server-secret.key)
  --keychain-service NAME   New machine (macOS): the Keychain service holding them
  --private-key FILE        Encrypted backups: the recipient private key
  --passphrase-fd N         Read its passphrase from file descriptor N instead of
                            the terminal (never from arguments or the environment)
  --dry-run                 Verify and preview only; change nothing
  --replace                 Restore over a data directory that holds data
                            (it is moved aside, not deleted)
  -h, --help                Show this help";

pub const HELP_BACKUP_KEY: &str = "\
offtray-server backup-key: create a backup recipient key pair.

Generates an X-Wing key pair (hybrid post-quantum: ML-KEM-768 + X25519,
draft-connolly-cfrg-xwing-kem). The public key file goes to `backup
--recipient` (or [backup] recipient in offtray.toml); the private key file
is sealed with a passphrase (Argon2id + AES-256-GCM) and belongs on an
offline medium, not on the server. The passphrase is asked twice on the
terminal, or read from --passphrase-fd; it is never an argument.

Usage: offtray-server backup-key --private-out FILE --public-out FILE
                                 [--passphrase-fd N]";

pub const HELP_HEALTHCHECK: &str = "\
offtray-server healthcheck: check that the server on this machine answers.

Sends one GET /healthz to the configured listener over loopback (an address
like 0.0.0.0 is checked on 127.0.0.1) and exits 0 when it answers ok, 1
otherwise. Made for container and service health checks: it needs no other
tools, reads neither the keys nor the database, and prints no secret. With
the built-in HTTPS listener it checks the TCP connection only.

Usage: offtray-server healthcheck [--config FILE] [--data-dir DIR] [--port PORT] [--timeout SECONDS]

Options:
  --config FILE      Configuration file [default: <data-dir>/offtray.toml]
  --data-dir DIR     Data directory (finds <DIR>/offtray.toml)
  --port PORT        Check this port; alone, without reading any configuration
  --timeout SECONDS  Give up after this long (1 to 60) [default: 3]
  -h, --help         Show this help";

pub const HELP_DESKTOP_HOST: &str = "\
offtray-server desktop-host: run as the Offtray desktop app's background server.

Speaks a line-based protocol on stdin/stdout with the app; not meant to be
started by hand.";

/// Help text for a command name.
pub fn help_for(command: Option<&str>) -> &'static str {
    match command {
        Some("init") => HELP_INIT,
        Some("run") => HELP_RUN,
        Some("setup-code") => HELP_SETUP_CODE,
        Some("doctor") => HELP_DOCTOR,
        Some("backup") => HELP_BACKUP,
        Some("restore") => HELP_RESTORE,
        Some("backup-key") => HELP_BACKUP_KEY,
        Some("version") => HELP_VERSION,
        Some("desktop-host") => HELP_DESKTOP_HOST,
        Some("healthcheck") => HELP_HEALTHCHECK,
        _ => HELP,
    }
}

fn path(v: OsString) -> PathBuf {
    PathBuf::from(v)
}

fn text(v: OsString, what: &str) -> Result<String, lexopt::Error> {
    v.into_string()
        .map_err(|_| lexopt::Error::from(format!("{what} must be valid UTF-8")))
}

fn fd(v: OsString) -> Result<u32, lexopt::Error> {
    text(v, "--passphrase-fd")?
        .parse::<u32>()
        .map_err(|_| lexopt::Error::from("--passphrase-fd must be a descriptor number"))
}

fn addr(v: OsString) -> Result<SocketAddr, lexopt::Error> {
    let s = text(v, "--listen")?;
    s.parse::<SocketAddr>()
        .map_err(|_| lexopt::Error::from("--listen must be ADDRESS:PORT, e.g. 127.0.0.1:8484"))
}

/// Parses the arguments after the program name.
#[allow(clippy::too_many_lines)] // one flat table of commands and flags
pub fn parse_from(args: Vec<OsString>) -> Result<Command, lexopt::Error> {
    let mut parser = lexopt::Parser::from_args(args);
    let sub = match parser.next()? {
        None | Some(Short('h') | Long("help")) => return Ok(Command::Help(None)),
        Some(Short('V') | Long("version")) => return Ok(Command::Version),
        Some(Value(v)) => text(v, "the command")?,
        Some(other) => return Err(other.unexpected()),
    };
    match sub.as_str() {
        "help" => {
            let topic = parser.next()?.and_then(|a| match a {
                Value(v) => v.into_string().ok(),
                _ => None,
            });
            Ok(Command::Help(Some(help_for(topic.as_deref()))))
        }
        "version" => no_more(parser, Command::Version, "version"),
        "desktop-host" => no_more(parser, Command::DesktopHost, "desktop-host"),
        "init" => {
            let mut a = InitArgs::default();
            while let Some(arg) = parser.next()? {
                match arg {
                    Short('h') | Long("help") => return Ok(Command::Help(Some(HELP_INIT))),
                    Long("data-dir") => a.data_dir = Some(path(parser.value()?)),
                    Long("key-files") => a.key_files = true,
                    Long("key-dir") => a.key_dir = Some(path(parser.value()?)),
                    Long("keychain-service") => {
                        a.keychain_service = Some(text(parser.value()?, "--keychain-service")?);
                    }
                    Long("listen") => a.listen = Some(addr(parser.value()?)?),
                    Long("allow-non-loopback") => a.allow_non_loopback = true,
                    Long("demo") => a.demo = true,
                    other => return Err(other.unexpected()),
                }
            }
            Ok(Command::Init(a))
        }
        "run" => {
            let mut a = RunArgs::default();
            while let Some(arg) = parser.next()? {
                match arg {
                    Short('h') | Long("help") => return Ok(Command::Help(Some(HELP_RUN))),
                    Long("config") => a.locate.config = Some(path(parser.value()?)),
                    Long("data-dir") => a.locate.data_dir = Some(path(parser.value()?)),
                    Long("listen") => a.listen = Some(addr(parser.value()?)?),
                    Long("allow-non-loopback") => a.allow_non_loopback = true,
                    Long("demo") => a.demo = true,
                    Long("tls-cert") => a.tls_cert = Some(path(parser.value()?)),
                    Long("tls-key") => a.tls_key = Some(path(parser.value()?)),
                    Long("web-root") => a.web_root = Some(path(parser.value()?)),
                    Long("origin") => a.origins.push(text(parser.value()?, "--origin")?),
                    Long("relying-party-id") => {
                        a.relying_party_id = Some(text(parser.value()?, "--relying-party-id")?);
                    }
                    Long("log") => a.log = Some(text(parser.value()?, "--log")?),
                    Long("demo-fixture") => a.demo_fixture = Some(path(parser.value()?)),
                    other => return Err(other.unexpected()),
                }
            }
            if a.tls_cert.is_some() != a.tls_key.is_some() {
                return Err("--tls-cert and --tls-key go together".into());
            }
            Ok(Command::Run(Box::new(a)))
        }
        "setup-code" | "doctor" => {
            let help = if sub == "doctor" {
                HELP_DOCTOR
            } else {
                HELP_SETUP_CODE
            };
            let mut l = Locate::default();
            let mut backup = None;
            while let Some(arg) = parser.next()? {
                match arg {
                    Short('h') | Long("help") => return Ok(Command::Help(Some(help))),
                    Long("config") => l.config = Some(path(parser.value()?)),
                    Long("data-dir") => l.data_dir = Some(path(parser.value()?)),
                    Long("backup") if sub == "doctor" => backup = Some(path(parser.value()?)),
                    other => return Err(other.unexpected()),
                }
            }
            Ok(if sub == "doctor" {
                Command::Doctor { locate: l, backup }
            } else {
                Command::SetupCode(l)
            })
        }
        "backup" => {
            let mut l = Locate::default();
            let mut out = None;
            let mut recipient = None;
            while let Some(arg) = parser.next()? {
                match arg {
                    Short('h') | Long("help") => return Ok(Command::Help(Some(HELP_BACKUP))),
                    Long("config") => l.config = Some(path(parser.value()?)),
                    Long("data-dir") => l.data_dir = Some(path(parser.value()?)),
                    Long("out") => out = Some(path(parser.value()?)),
                    Long("recipient") => recipient = Some(path(parser.value()?)),
                    other => return Err(other.unexpected()),
                }
            }
            let out = out.ok_or_else(|| lexopt::Error::from("backup needs --out PATH"))?;
            Ok(Command::Backup {
                locate: l,
                out,
                recipient,
            })
        }
        "restore" => {
            let mut a = crate::commands::restore::RestoreArgs::default();
            let mut from = None;
            while let Some(arg) = parser.next()? {
                match arg {
                    Short('h') | Long("help") => return Ok(Command::Help(Some(HELP_RESTORE))),
                    Long("config") => a.locate.config = Some(path(parser.value()?)),
                    Long("data-dir") => a.locate.data_dir = Some(path(parser.value()?)),
                    Long("from") => from = Some(path(parser.value()?)),
                    Long("key-dir") => a.key_dir = Some(path(parser.value()?)),
                    Long("keychain-service") => {
                        a.keychain_service = Some(text(parser.value()?, "--keychain-service")?);
                    }
                    Long("private-key") => a.private_key = Some(path(parser.value()?)),
                    Long("passphrase-fd") => a.passphrase_fd = Some(fd(parser.value()?)?),
                    Long("dry-run") => a.dry_run = true,
                    Long("replace") => a.replace = true,
                    other => return Err(other.unexpected()),
                }
            }
            a.from = from.ok_or_else(|| lexopt::Error::from("restore needs --from PATH"))?;
            Ok(Command::Restore(Box::new(a)))
        }
        "backup-key" => {
            let (mut private_out, mut public_out, mut passphrase_fd) = (None, None, None);
            while let Some(arg) = parser.next()? {
                match arg {
                    Short('h') | Long("help") => return Ok(Command::Help(Some(HELP_BACKUP_KEY))),
                    Long("private-out") => private_out = Some(path(parser.value()?)),
                    Long("public-out") => public_out = Some(path(parser.value()?)),
                    Long("passphrase-fd") => passphrase_fd = Some(fd(parser.value()?)?),
                    other => return Err(other.unexpected()),
                }
            }
            Ok(Command::BackupKey(
                crate::commands::backup_key::BackupKeyArgs {
                    private_out: private_out.ok_or_else(|| {
                        lexopt::Error::from("backup-key needs --private-out FILE")
                    })?,
                    public_out: public_out
                        .ok_or_else(|| lexopt::Error::from("backup-key needs --public-out FILE"))?,
                    passphrase_fd,
                },
            ))
        }
        "healthcheck" => parse_healthcheck(parser),
        other => Err(format!(
            "unknown command `{other}`; run `{} --help` for the list",
            meta::BINARY
        )
        .into()),
    }
}

fn parse_healthcheck(mut parser: lexopt::Parser) -> Result<Command, lexopt::Error> {
    let mut a = HealthcheckArgs::default();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('h') | Long("help") => return Ok(Command::Help(Some(HELP_HEALTHCHECK))),
            Long("config") => a.locate.config = Some(path(parser.value()?)),
            Long("data-dir") => a.locate.data_dir = Some(path(parser.value()?)),
            Long("port") => {
                let port = text(parser.value()?, "--port")?
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or_else(|| lexopt::Error::from("--port must be a port from 1 to 65535"))?;
                a.port = Some(port);
            }
            Long("timeout") => {
                let secs = text(parser.value()?, "--timeout")?
                    .parse::<u64>()
                    .ok()
                    .filter(|s| (1..=crate::commands::healthcheck::MAX_TIMEOUT_SECS).contains(s))
                    .ok_or_else(|| lexopt::Error::from("--timeout must be 1 to 60 seconds"))?;
                a.timeout = Some(std::time::Duration::from_secs(secs));
            }
            other => return Err(other.unexpected()),
        }
    }
    Ok(Command::Healthcheck(a))
}

fn no_more(
    mut parser: lexopt::Parser,
    command: Command,
    name: &'static str,
) -> Result<Command, lexopt::Error> {
    match parser.next()? {
        None => Ok(command),
        Some(Short('h') | Long("help")) => Ok(Command::Help(Some(help_for(Some(name))))),
        Some(other) => Err(other.unexpected()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Command, lexopt::Error> {
        parse_from(args.iter().map(OsString::from).collect())
    }

    #[test]
    fn parses_commands() {
        assert!(matches!(p(&[]), Ok(Command::Help(None))));
        assert!(matches!(p(&["version"]), Ok(Command::Version)));
        assert!(matches!(p(&["desktop-host"]), Ok(Command::DesktopHost)));
        assert!(matches!(
            p(&["run", "--help"]),
            Ok(Command::Help(Some(HELP_RUN)))
        ));
        let Ok(Command::Run(r)) = p(&[
            "run",
            "--data-dir",
            "/d",
            "--listen",
            "0.0.0.0:9000",
            "--allow-non-loopback",
            "--origin",
            "https://a.example.test",
        ]) else {
            unreachable!("run parses");
        };
        assert_eq!(r.locate.data_dir, Some(PathBuf::from("/d")));
        assert!(r.allow_non_loopback);
        assert_eq!(r.origins, vec!["https://a.example.test".to_owned()]);
        assert!(p(&["run", "--tls-cert", "/c"]).is_err());
        assert!(p(&["backup"]).is_err());
        assert!(matches!(
            p(&["backup", "--out", "/b", "--recipient", "/r.pub"]),
            Ok(Command::Backup {
                recipient: Some(_),
                ..
            })
        ));
        assert!(p(&["restore"]).is_err());
        let Ok(Command::Restore(r)) = p(&[
            "restore",
            "--from",
            "/b.otbk",
            "--data-dir",
            "/d",
            "--private-key",
            "/k",
            "--passphrase-fd",
            "3",
            "--dry-run",
        ]) else {
            unreachable!("restore parses");
        };
        assert_eq!(r.passphrase_fd, Some(3));
        assert!(r.dry_run && !r.replace);
        assert!(p(&["restore", "--from", "/b", "--passphrase-fd", "x"]).is_err());
        assert!(p(&["backup-key", "--private-out", "/k"]).is_err());
        assert!(matches!(
            p(&["backup-key", "--private-out", "/k", "--public-out", "/p"]),
            Ok(Command::BackupKey(_))
        ));
        assert!(p(&["desktop-host", "--extra"]).is_err());
        assert!(p(&["nope"]).is_err());
    }

    #[test]
    fn parses_healthcheck() {
        assert_eq!(
            p(&["healthcheck"]).ok(),
            Some(Command::Healthcheck(HealthcheckArgs::default()))
        );
        let Ok(Command::Healthcheck(h)) = p(&[
            "healthcheck",
            "--data-dir",
            "/data",
            "--port",
            "8484",
            "--timeout",
            "5",
        ]) else {
            unreachable!("healthcheck parses");
        };
        assert_eq!(h.locate.data_dir, Some(PathBuf::from("/data")));
        assert_eq!(h.port, Some(8484));
        assert_eq!(h.timeout, Some(std::time::Duration::from_secs(5)));
        assert!(matches!(
            p(&["healthcheck", "--help"]),
            Ok(Command::Help(Some(HELP_HEALTHCHECK)))
        ));
        for bad in [
            &["healthcheck", "--port", "0"][..],
            &["healthcheck", "--port", "70000"],
            &["healthcheck", "--timeout", "0"],
            &["healthcheck", "--timeout", "61"],
            &["healthcheck", "--listen", "127.0.0.1:1"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }
}
