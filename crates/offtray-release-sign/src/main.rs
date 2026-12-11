//! `offtray-release-sign`: create, sign and verify release manifests.
//! See the crate README and `lib.rs` for the formats.
//!
//! Secrets never come from argv or the environment: the sealed private key
//! is read from a file or an inherited descriptor (`--key-fd`), its
//! passphrase from the terminal or a descriptor (`--passphrase-fd`).

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use offtray_release_sign::{
    Manifest, ReleaseError, build_manifest, check_artifact, check_release, fingerprint,
    parse_public_key, public_key_text, sign_manifest, valid_release, verify_manifest,
};
use offtray_security::SecretString;
use offtray_security::crypto::armor::MAX_ARMORED_BYTES;
use offtray_security::crypto::hybrid_sig::HybridSigningKeyPair;
use offtray_security::crypto::kdf::Argon2idParams;
use offtray_security::crypto::key_file::{
    SealedKeyKind, dearmor_private_key, open_private_key, seal_private_key_armored,
    sealed_public_key,
};
use offtray_security::passphrase;

const MIN_PASSPHRASE_CHARS: usize = 12;

const HELP: &str = "\
offtray-release-sign: signed release manifests (Ed25519 AND ML-DSA-65)

Usage:
  offtray-release-sign keygen --private-out FILE --public-out FILE [--passphrase-fd N]
  offtray-release-sign manifest --release TAG --out FILE ARTIFACT...
  offtray-release-sign sign --manifest FILE (--key-file FILE | --key-fd N)
                            [--passphrase-fd N] --out FILE
  offtray-release-sign verify --manifest FILE --signature FILE --public-key FILE
                              [--expect-release TAG] [--artifacts DIR] [ARTIFACT...]
  offtray-release-sign fingerprint --public-key FILE

The private key is sealed with a passphrase (Argon2id + AES-256-GCM). The
passphrase is read from the terminal, or from descriptor N with
--passphrase-fd; never from arguments or the environment.

verify succeeds only if BOTH signatures verify under the public key, the
manifest is for exactly the release given with --expect-release (always pass
the tag you meant to download: an old release is validly signed too; without
it, verify warns and checks no release), and
every named artifact (or every listed one, with --artifacts) matches its
size and SHA-512. Exit status: 0 verified/done, 1 failed, 2 usage error.
";

#[derive(Debug)]
enum Fail {
    Usage(String),
    Run(String),
}

impl From<ReleaseError> for Fail {
    fn from(e: ReleaseError) -> Self {
        Self::Run(e.to_string())
    }
}

impl From<lexopt::Error> for Fail {
    fn from(e: lexopt::Error) -> Self {
        Self::Usage(e.to_string())
    }
}

fn say(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.write_all(b"\n");
}

fn out(text: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(text.as_bytes());
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

fn show(p: &Path) -> String {
    p.display().to_string()
}

fn run_err(what: &str, path: &Path, e: &std::io::Error) -> Fail {
    Fail::Run(format!("{what} {}: {e}", show(path)))
}

fn read_bounded(mut r: impl std::io::Read, what: &str) -> Result<String, Fail> {
    let mut buf = Vec::new();
    r.by_ref()
        .take(MAX_ARMORED_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| Fail::Run(format!("cannot read the {what}: {e}")))?;
    if buf.len() > MAX_ARMORED_BYTES {
        return Err(Fail::Run(format!("the {what} is too large")));
    }
    String::from_utf8(buf).map_err(|_| Fail::Run(format!("the {what} is not text")))
}

fn read_text(path: &Path, what: &str) -> Result<String, Fail> {
    let f = std::fs::File::open(path).map_err(|e| run_err("cannot open", path, &e))?;
    read_bounded(f, what)
}

fn read_manifest_bytes(path: &Path) -> Result<Vec<u8>, Fail> {
    let f = std::fs::File::open(path).map_err(|e| run_err("cannot open", path, &e))?;
    let mut buf = Vec::new();
    f.take(1024 * 1024 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| run_err("cannot read", path, &e))?;
    Ok(buf)
}

fn new_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), Fail> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(|e| run_err("cannot create", path, &e))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| run_err("cannot write", path, &e))
}

fn passphrase(fd: Option<u32>, prompt: &str, confirm: bool) -> Result<SecretString, Fail> {
    if let Some(fd) = fd {
        return passphrase::read_passphrase_from_fd(fd).map_err(|e| {
            Fail::Run(format!(
                "cannot read the passphrase from descriptor {fd}: {e}"
            ))
        });
    }
    let first = passphrase::prompt_passphrase(prompt)
        .map_err(|e| Fail::Run(format!("cannot read the passphrase: {e}")))?;
    if confirm {
        let again = passphrase::prompt_passphrase("Repeat the passphrase: ")
            .map_err(|e| Fail::Run(format!("cannot read the passphrase: {e}")))?;
        if again.expose() != first.expose() {
            return Err(Fail::Run("the passphrases do not match".into()));
        }
    }
    Ok(first)
}

fn path(v: OsString) -> PathBuf {
    PathBuf::from(v)
}

fn fd(v: &OsString) -> Result<u32, Fail> {
    v.to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Fail::Usage("a descriptor is a number".into()))
}

fn need<T>(v: Option<T>, flag: &str) -> Result<T, Fail> {
    v.ok_or_else(|| Fail::Usage(format!("{flag} is required")))
}

fn keygen(mut p: lexopt::Parser) -> Result<(), Fail> {
    use lexopt::prelude::*;
    let (mut private_out, mut public_out, mut pass_fd) = (None, None, None);
    while let Some(arg) = p.next()? {
        match arg {
            Long("private-out") => private_out = Some(path(p.value()?)),
            Long("public-out") => public_out = Some(path(p.value()?)),
            Long("passphrase-fd") => pass_fd = Some(fd(&p.value()?)?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let private_out = need(private_out, "--private-out")?;
    let public_out = need(public_out, "--public-out")?;
    if private_out == public_out {
        return Err(Fail::Usage("use two different files".into()));
    }
    for f in [&private_out, &public_out] {
        if f.exists() {
            return Err(Fail::Run(format!("{} already exists", show(f))));
        }
    }
    let pass = passphrase(
        pass_fd,
        "Passphrase for the new release signing key: ",
        true,
    )?;
    if pass.expose().chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(Fail::Run(format!(
            "use a passphrase of at least {MIN_PASSPHRASE_CHARS} characters"
        )));
    }
    let kp = HybridSigningKeyPair::generate()
        .map_err(|_| Fail::Run("the key could not be generated".into()))?;
    let sealed = seal_private_key_armored(
        SealedKeyKind::ReleaseSigning,
        &kp.public_key,
        kp.private_key.expose(),
        pass.expose(),
        &Argon2idParams::DEFAULT,
    )
    .map_err(|e| Fail::Run(format!("the key could not be sealed: {e}")))?;
    new_file(&private_out, sealed.as_bytes(), 0o600)?;
    if let Err(e) = new_file(
        &public_out,
        public_key_text(&kp.public_key).as_bytes(),
        0o644,
    ) {
        let _ = std::fs::remove_file(&private_out);
        return Err(e);
    }
    say(&format!(
        "Release signing key created (Ed25519 + ML-DSA-65).\n  public key:  {}\n  \
         private key: {} (0600, sealed with the passphrase)\n  fingerprint: {}\n\
         Keep the private key and its passphrase offline and apart; publish the public key\n\
         and its fingerprint.",
        show(&public_out),
        show(&private_out),
        fingerprint(&kp.public_key)
    ));
    Ok(())
}

fn manifest(mut p: lexopt::Parser) -> Result<(), Fail> {
    use lexopt::prelude::*;
    let (mut release, mut out_path, mut files) = (None, None, Vec::new());
    while let Some(arg) = p.next()? {
        match arg {
            Long("release") => {
                release = Some(
                    p.value()?
                        .into_string()
                        .map_err(|_| Fail::Usage("the release tag is not text".into()))?,
                );
            }
            Long("out") => out_path = Some(path(p.value()?)),
            Value(v) => files.push(path(v)),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let release = need(release, "--release")?;
    let out_path = need(out_path, "--out")?;
    if files.is_empty() {
        return Err(Fail::Usage("name at least one artifact".into()));
    }
    let refs: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    let m = build_manifest(&release, &refs)?;
    new_file(&out_path, m.to_text().as_bytes(), 0o644)?;
    say(&format!(
        "Manifest for {} written to {}: {} artifacts.",
        m.release,
        show(&out_path),
        m.artifacts.len()
    ));
    Ok(())
}

fn sign(mut p: lexopt::Parser) -> Result<(), Fail> {
    use lexopt::prelude::*;
    let (mut manifest_path, mut key_file, mut key_fd, mut pass_fd, mut out_path) =
        (None, None, None, None, None);
    while let Some(arg) = p.next()? {
        match arg {
            Long("manifest") => manifest_path = Some(path(p.value()?)),
            Long("key-file") => key_file = Some(path(p.value()?)),
            Long("key-fd") => key_fd = Some(fd(&p.value()?)?),
            Long("passphrase-fd") => pass_fd = Some(fd(&p.value()?)?),
            Long("out") => out_path = Some(path(p.value()?)),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let manifest_path = need(manifest_path, "--manifest")?;
    let out_path = need(out_path, "--out")?;
    if key_fd.is_some() && key_fd == pass_fd {
        return Err(Fail::Usage(
            "the key and the passphrase need different descriptors".into(),
        ));
    }
    let key_text = match (key_file, key_fd) {
        (Some(f), None) => read_text(&f, "private key")?,
        (None, Some(n)) => read_bounded(
            passphrase::open_fd(n, true)
                .map_err(|e| Fail::Run(format!("cannot open descriptor {n}: {e}")))?,
            "private key",
        )?,
        _ => {
            return Err(Fail::Usage(
                "give exactly one of --key-file and --key-fd".into(),
            ));
        }
    };
    let sealed = dearmor_private_key(SealedKeyKind::ReleaseSigning, &key_text)
        .map_err(|_| Fail::Run("that is not a sealed release signing key".into()))?;
    let manifest = read_manifest_bytes(&manifest_path)?;
    Manifest::parse(&manifest)?;
    let pass = passphrase(pass_fd, "Passphrase of the release signing key: ", false)?;
    let private = open_private_key(SealedKeyKind::ReleaseSigning, &sealed, pass.expose())
        .map_err(|_| Fail::Run("wrong passphrase, or the key file is damaged".into()))?;
    let public = sealed_public_key(SealedKeyKind::ReleaseSigning, &sealed)
        .map_err(|_| Fail::Run("the key file is damaged".into()))?;
    let signature = sign_manifest(private.expose(), &manifest)?;
    // Check the signature before publishing it.
    verify_manifest(&public, &manifest, &signature)?;
    new_file(&out_path, signature.as_bytes(), 0o644)?;
    say(&format!(
        "Signed {} with key {} (Ed25519 and ML-DSA-65); signature in {}.",
        show(&manifest_path),
        fingerprint(&public),
        show(&out_path)
    ));
    Ok(())
}

fn verify(mut p: lexopt::Parser) -> Result<(), Fail> {
    use lexopt::prelude::*;
    let (mut manifest_path, mut sig_path, mut key_path, mut dir, mut files) =
        (None, None, None, None, Vec::new());
    let mut expect = None;
    while let Some(arg) = p.next()? {
        match arg {
            Long("manifest") => manifest_path = Some(path(p.value()?)),
            Long("signature") => sig_path = Some(path(p.value()?)),
            Long("expect-release") => {
                let tag = p
                    .value()?
                    .into_string()
                    .ok()
                    .filter(|t| valid_release(t))
                    .ok_or_else(|| {
                        Fail::Usage(
                            "--expect-release takes a release tag (1-64 of A-Z a-z 0-9 . _ + -)"
                                .into(),
                        )
                    })?;
                expect = Some(tag);
            }
            Long("public-key") => key_path = Some(path(p.value()?)),
            Long("artifacts") => dir = Some(path(p.value()?)),
            Value(v) => files.push(path(v)),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let manifest_path = need(manifest_path, "--manifest")?;
    let sig_path = need(sig_path, "--signature")?;
    let key_path = need(key_path, "--public-key")?;
    let public = parse_public_key(&read_text(&key_path, "public key")?)?;
    let signature = read_text(&sig_path, "signature")?;
    let bytes = read_manifest_bytes(&manifest_path)?;
    let m = verify_manifest(&public, &bytes, &signature)?;
    // A validly signed manifest of another release (an older one, say) is
    // refused before anything is reported as OK.
    if let Some(tag) = &expect {
        check_release(&m, tag)?;
    }
    out(&format!(
        "Signature OK: release {} manifest{}, key {} (Ed25519 and ML-DSA-65 both verify).",
        m.release,
        if expect.is_some() {
            " (as expected)"
        } else {
            ""
        },
        fingerprint(&public)
    ));
    if expect.is_none() {
        say(&format!(
            "warning: no --expect-release given. This is a validly signed manifest of release {},\n\
             which may not be the release you meant to download. Pass --expect-release TAG.",
            m.release
        ));
    }
    if let Some(dir) = &dir {
        files.extend(m.artifacts.iter().map(|a| dir.join(&a.name)));
    }
    if files.is_empty() {
        for a in &m.artifacts {
            out(&format!("  listed  {}  {} bytes", a.name, a.size));
        }
        out("No artifact was checked: name the downloaded files, or use --artifacts DIR.");
        return Ok(());
    }
    let mut failed = 0usize;
    for f in &files {
        match check_artifact(&m, f) {
            Ok(()) => out(&format!("  OK      {}", show(f))),
            Err(e) => {
                failed += 1;
                out(&format!("  FAILED  {e}"));
            }
        }
    }
    if failed > 0 {
        return Err(Fail::Run(format!(
            "{failed} artifact(s) do NOT match the signed manifest; do not use them"
        )));
    }
    out(&format!("All {} artifact(s) match.", files.len()));
    Ok(())
}

fn show_fingerprint(mut p: lexopt::Parser) -> Result<(), Fail> {
    use lexopt::prelude::*;
    let mut key_path = None;
    while let Some(arg) = p.next()? {
        match arg {
            Long("public-key") => key_path = Some(path(p.value()?)),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let key_path = need(key_path, "--public-key")?;
    let public = parse_public_key(&read_text(&key_path, "public key")?)?;
    out(&fingerprint(&public));
    Ok(())
}

fn run() -> Result<(), Fail> {
    let mut p = lexopt::Parser::from_env();
    let Some(cmd) = p.next()? else {
        return Err(Fail::Usage("name a command".into()));
    };
    match cmd {
        lexopt::Arg::Value(v) => match v.to_str() {
            Some("keygen") => keygen(p),
            Some("manifest") => manifest(p),
            Some("sign") => sign(p),
            Some("verify") => verify(p),
            Some("fingerprint") => show_fingerprint(p),
            Some("help") => {
                out(HELP);
                Ok(())
            }
            _ => Err(Fail::Usage("unknown command".into())),
        },
        lexopt::Arg::Long("help") | lexopt::Arg::Short('h') => {
            out(HELP);
            Ok(())
        }
        other => Err(other.unexpected().into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail::Usage(m)) => {
            say(&format!("offtray-release-sign: {m}\n\n{HELP}"));
            ExitCode::from(2)
        }
        Err(Fail::Run(m)) => {
            say(&format!("offtray-release-sign: {m}"));
            ExitCode::from(1)
        }
    }
}
