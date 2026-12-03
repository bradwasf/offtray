//! Release manifests end to end: the library functions and the
//! `offtray-release-sign` binary. Keys are generated fresh; nothing here is
//! a real signing key.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use offtray_release_sign::{
    CONTEXT, Manifest, ReleaseError, build_manifest, check_artifact, check_release, fingerprint,
    parse_public_key, public_key_text, sign_manifest, verify_manifest,
};
use offtray_security::crypto::armor::{self, labels};
use offtray_security::crypto::hybrid_sig::{HybridSigningKeyPair, hybrid_sign};

const PASS: &str = "correct horse battery staple (synthetic)";

fn artifacts(dir: &Path) -> Vec<PathBuf> {
    let a = dir.join("offtray-server-0.1.0-aarch64-apple-darwin.tar.gz");
    let b = dir.join("Offtray_0.1.0_aarch64.dmg");
    std::fs::write(&a, b"synthetic server archive").unwrap();
    std::fs::write(&b, vec![7u8; 300_000]).unwrap();
    vec![a, b]
}

fn signed(dir: &Path) -> (HybridSigningKeyPair, Vec<u8>, String, Vec<PathBuf>) {
    let kp = HybridSigningKeyPair::generate().unwrap();
    let files = artifacts(dir);
    let refs: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    let manifest = build_manifest("v0.1.0", &refs)
        .unwrap()
        .to_text()
        .into_bytes();
    let sig = sign_manifest(kp.private_key.expose(), &manifest).unwrap();
    (kp, manifest, sig, files)
}

/// Flips one byte of the decoded signature at `offset`.
fn flip(sig_text: &str, offset: usize) -> String {
    let mut raw = armor::dearmor(labels::RELEASE_SIGNATURE, sig_text).unwrap();
    raw[offset] ^= 0x01;
    armor::armor(labels::RELEASE_SIGNATURE, &raw)
}

#[test]
fn a_signed_manifest_verifies_and_matches_the_artifacts() {
    let dir = tempfile::tempdir().unwrap();
    let (kp, manifest, sig, files) = signed(dir.path());
    let m = verify_manifest(&kp.public_key, &manifest, &sig).unwrap();
    assert_eq!(m.release, "v0.1.0");
    assert_eq!(m.artifacts.len(), 2);
    // Sorted by name, bytewise.
    assert_eq!(m.artifacts[0].name, "Offtray_0.1.0_aarch64.dmg");
    assert_eq!(m.artifacts[1].size, 24);
    for f in &files {
        check_artifact(&m, f).unwrap();
    }
    // The armoured public key round-trips, and the fingerprint is stable.
    let pk = parse_public_key(&public_key_text(&kp.public_key)).unwrap();
    assert_eq!(pk, kp.public_key);
    assert_eq!(fingerprint(&pk), fingerprint(&kp.public_key));
    assert_eq!(fingerprint(&pk).len(), 4 * 8 + 3);
}

#[test]
fn only_the_expected_release_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let (kp, manifest, sig, _) = signed(dir.path());
    let m = verify_manifest(&kp.public_key, &manifest, &sig).unwrap();
    check_release(&m, "v0.1.0").unwrap();
    // Exact match only: another release, another spelling, a prefix.
    for other in ["v0.2.0", "0.1.0", "v0.1.0-rc1", "V0.1.0", "v0.1"] {
        assert!(
            matches!(
                check_release(&m, other),
                Err(ReleaseError::WrongRelease { ref signed, ref expected })
                    if signed == "v0.1.0" && expected == other
            ),
            "{other}"
        );
    }
}

#[test]
fn a_tampered_artifact_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (kp, manifest, sig, files) = signed(dir.path());
    let m = verify_manifest(&kp.public_key, &manifest, &sig).unwrap();
    // Same size, one byte changed.
    let mut bytes = std::fs::read(&files[1]).unwrap();
    bytes[1000] ^= 0x80;
    std::fs::write(&files[1], &bytes).unwrap();
    assert!(matches!(
        check_artifact(&m, &files[1]),
        Err(ReleaseError::Artifact { .. })
    ));
    // Truncated.
    std::fs::write(&files[0], b"synthetic server").unwrap();
    assert!(check_artifact(&m, &files[0]).is_err());
    // Renamed to something unlisted.
    let other = dir.path().join("offtray-server-0.1.1.tar.gz");
    std::fs::write(&other, b"synthetic server archive").unwrap();
    assert!(check_artifact(&m, &other).is_err());
}

#[test]
fn a_tampered_manifest_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (kp, manifest, sig, _) = signed(dir.path());
    let text = String::from_utf8(manifest).unwrap();
    let digest_start = text.find("artifact ").unwrap() + "artifact 300000 ".len();
    let mut changed = text.clone().into_bytes();
    changed[digest_start] = if changed[digest_start] == b'0' {
        b'1'
    } else {
        b'0'
    };
    for bad in [
        changed,
        text.replace("v0.1.0", "v0.1.1").into_bytes(),
        text.replace("300000", "300001").into_bytes(),
        format!("{text}artifact 1 {} zz-extra.bin\n", "0".repeat(128)).into_bytes(),
        text.split_inclusive('\n')
            .take(3)
            .collect::<String>()
            .into_bytes(),
    ] {
        assert!(matches!(
            verify_manifest(&kp.public_key, &bad, &sig),
            Err(ReleaseError::BadSignature)
        ));
    }
}

#[test]
fn either_signature_half_alone_is_not_enough() {
    let dir = tempfile::tempdir().unwrap();
    let (kp, manifest, sig, _) = signed(dir.path());
    // Version byte, inside Ed25519 (bytes 1..65), inside ML-DSA-65 (65..).
    for offset in [0, 1, 40, 64, 65, 1000, 3373] {
        assert!(
            verify_manifest(&kp.public_key, &manifest, &flip(&sig, offset)).is_err(),
            "offset {offset}"
        );
    }
    // Ed25519 half from one key, ML-DSA-65 half from another: refused under
    // either public key.
    let other = HybridSigningKeyPair::generate().unwrap();
    let a = armor::dearmor(labels::RELEASE_SIGNATURE, &sig).unwrap();
    let b = hybrid_sign(other.private_key.expose(), &manifest, CONTEXT).unwrap();
    let mut mixed = a[..65].to_vec();
    mixed.extend_from_slice(&b[65..]);
    let mixed = armor::armor(labels::RELEASE_SIGNATURE, &mixed);
    assert!(verify_manifest(&kp.public_key, &manifest, &mixed).is_err());
    assert!(verify_manifest(&other.public_key, &manifest, &mixed).is_err());
    // A signature under another context (another use of the same key).
    let wrong_ctx = hybrid_sign(kp.private_key.expose(), &manifest, b"something-else").unwrap();
    let wrong_ctx = armor::armor(labels::RELEASE_SIGNATURE, &wrong_ctx);
    assert!(verify_manifest(&kp.public_key, &manifest, &wrong_ctx).is_err());
    // The wrong public key.
    assert!(verify_manifest(&other.public_key, &manifest, &sig).is_err());
    // Malformed armour, truncated signature.
    assert!(verify_manifest(&kp.public_key, &manifest, "nonsense").is_err());
    let short = armor::dearmor(labels::RELEASE_SIGNATURE, &sig).unwrap();
    let short = armor::armor(labels::RELEASE_SIGNATURE, &short[..3000]);
    assert!(verify_manifest(&kp.public_key, &manifest, &short).is_err());
}

#[test]
fn only_well_formed_manifests_are_signed() {
    let kp = HybridSigningKeyPair::generate().unwrap();
    assert!(sign_manifest(kp.private_key.expose(), b"anything\n").is_err());
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("has space.zip");
    std::fs::write(&bad, b"x").unwrap();
    assert!(build_manifest("v0.1.0", &[bad.as_path()]).is_err());
    assert!(build_manifest("v 0.1", &[]).is_err());
    assert!(Manifest::parse(b"").is_err());
}

// ---- The binary ----

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_offtray-release-sign"))
}

fn with_stdin(mut cmd: Command, input: &str) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
#[allow(clippy::too_many_lines)] // one end-to-end sequence
fn the_command_line_signs_and_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let dist = d.join("dist");
    std::fs::create_dir(&dist).unwrap();
    let files = artifacts(&dist);
    let (private, public) = (d.join("release.key"), d.join("release.pub"));

    // keygen: passphrase from descriptor 0 (a pipe), never argv.
    let mut cmd = bin();
    cmd.args(["keygen", "--passphrase-fd", "0", "--private-out"])
        .arg(&private)
        .arg("--public-out")
        .arg(&public);
    let o = with_stdin(cmd, &format!("{PASS}\n"));
    assert!(o.status.success(), "{}", text(&o));
    assert!(!text(&o).contains(PASS));
    let key_text = std::fs::read_to_string(&private).unwrap();
    assert!(key_text.starts_with("-----BEGIN OFFTRAY RELEASE SIGNING PRIVATE KEY-----"));
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&private).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // manifest
    let manifest = d.join("SHA512SUMS.offtray");
    let o = bin()
        .args(["manifest", "--release", "v0.1.0", "--out"])
        .arg(&manifest)
        .args(&files)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));

    // sign: a wrong passphrase writes nothing.
    let sig = d.join("SHA512SUMS.offtray.sig");
    let mut cmd = bin();
    cmd.args(["sign", "--passphrase-fd", "0", "--manifest"])
        .arg(&manifest)
        .arg("--key-file")
        .arg(&private)
        .arg("--out")
        .arg(&sig);
    let o = with_stdin(cmd, "not the passphrase\n");
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(!sig.exists());
    // The right passphrase signs.
    let mut cmd = bin();
    cmd.args(["sign", "--passphrase-fd", "0", "--manifest"])
        .arg(&manifest)
        .arg("--key-file")
        .arg(&private)
        .arg("--out")
        .arg(&sig);
    let o = with_stdin(cmd, &format!("{PASS}\n"));
    assert!(o.status.success(), "{}", text(&o));

    // verify all listed artifacts in a directory.
    let verify = |extra: &[&std::ffi::OsStr]| {
        bin()
            .arg("verify")
            .arg("--manifest")
            .arg(&manifest)
            .arg("--signature")
            .arg(&sig)
            .arg("--public-key")
            .arg(&public)
            .args(extra)
            .output()
            .unwrap()
    };
    let expect =
        |tag: &str| -> Vec<std::ffi::OsString> { vec!["--expect-release".into(), tag.into()] };
    let mut args = expect("v0.1.0");
    args.extend(["--artifacts".into(), dist.clone().into_os_string()]);
    let refs: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
    let o = verify(&refs);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("Ed25519 and ML-DSA-65 both verify"));
    assert!(text(&o).contains("release v0.1.0 manifest (as expected)"));
    assert!(!text(&o).contains("warning"), "{}", text(&o));
    // Without --expect-release: verified, with a warning to pass it.
    let o = verify(&[files[0].as_os_str()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("no --expect-release"), "{}", text(&o));
    // Another release than expected: refused (exit 1) before anything is OK.
    let mut args = expect("v0.2.0");
    args.push(files[0].clone().into_os_string());
    let refs: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
    let o = verify(&refs);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(
        text(&o).contains("is for release v0.1.0, not v0.2.0"),
        "{}",
        text(&o)
    );
    assert!(!text(&o).contains("Signature OK"), "{}", text(&o));
    assert!(!text(&o).contains("  OK "), "{}", text(&o));
    // A tag that is not a tag is a usage error.
    let o = verify(&["--expect-release".as_ref(), "v0.1.0 ; x".as_ref()]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));

    // A changed artifact fails verification (exit 1).
    std::fs::write(&files[0], b"synthetic server archivE").unwrap();
    let o = verify(&["--artifacts".as_ref(), dist.as_os_str()]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("do NOT match"));

    // A changed manifest fails verification.
    let original = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, original.replace("300000", "300001")).unwrap();
    let o = verify(&[]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("does NOT verify"));

    // The key ID is printed and stable.
    let o = bin()
        .args(["fingerprint", "--public-key"])
        .arg(&public)
        .output()
        .unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim().len(), 35);

    // Usage errors exit 2; the key is never accepted on argv.
    let o = bin().args(["sign", "--key", "x"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}
