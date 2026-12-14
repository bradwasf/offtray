//! Static checks of the deployment files: the container image (`Dockerfile`,
//! `.dockerignore`), the Compose example (`deploy/container/compose.yaml`),
//! the systemd unit (`deploy/systemd/offtray.service`), the container jobs of
//! the release workflow, and the notarization path of the release workflow
//! and the desktop build script (`apps/desktop/scripts/build.sh`). They keep
//! the secure defaults from silently eroding: a loopback-only port, a
//! read-only root filesystem, dropped capabilities, a non-root user, keys
//! outside the data volume, pinned base images and actions, the sandboxing
//! directives of the unit, no notarization secret on a command line.
//!
//! No YAML library is a dependency of this workspace, so the Compose file is
//! read with the small block-style subset parser below (mappings, sequences,
//! flow sequences of scalars, quoted scalars, comments). The Compose file is
//! written in that subset; anything else fails the test loudly.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/* ------------------------------------------------------------ YAML subset */

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Scalar(String),
    Map(Vec<(String, Node)>),
    Seq(Vec<Node>),
}

impl Node {
    fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn at(&self, path: &[&str]) -> &Node {
        let mut n = self;
        for key in path {
            n = n
                .get(key)
                .unwrap_or_else(|| panic!("compose: missing {}", path.join(".")));
        }
        n
    }

    fn str(&self) -> &str {
        match self {
            Node::Scalar(s) => s,
            other => panic!("expected a scalar, got {other:?}"),
        }
    }

    fn items(&self) -> Vec<&Node> {
        match self {
            Node::Seq(items) => items.iter().collect(),
            other => panic!("expected a sequence, got {other:?}"),
        }
    }

    fn strings(&self) -> Vec<&str> {
        self.items().into_iter().map(Node::str).collect()
    }

    fn keys(&self) -> Vec<&str> {
        match self {
            Node::Map(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
            other => panic!("expected a mapping, got {other:?}"),
        }
    }
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return s[1..s.len() - 1].to_owned();
        }
    }
    s.to_owned()
}

fn scalar_or_flow(v: &str) -> Node {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return Node::Seq(
            inner
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Node::Scalar(unquote(s)))
                .collect(),
        );
    }
    assert!(
        !v.starts_with('{') && !v.starts_with('|') && !v.starts_with('>') && !v.starts_with('&'),
        "compose: unsupported YAML construct {v:?}"
    );
    Node::Scalar(unquote(v))
}

/// `key: value` (or `key:`), outside quotes.
fn split_entry(text: &str) -> Option<(String, &str)> {
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, ':') if text[i + 1..].is_empty() || text[i + 1..].starts_with(' ') => {
                return Some((unquote(&text[..i]), text[i + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

struct Lines(Vec<(usize, String)>);

impl Lines {
    fn new(text: &str) -> Self {
        let lines = text
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.is_empty() && !t.starts_with('#')
            })
            .map(|l| {
                assert!(!l.contains('\t'), "compose: tabs are not YAML indentation");
                let indent = l.len() - l.trim_start().len();
                (indent, l.trim().to_owned())
            })
            .collect();
        Self(lines)
    }

    fn block(&mut self, i: &mut usize, indent: usize) -> Node {
        let first = &self.0[*i].1;
        if first == "-" || first.starts_with("- ") {
            let mut items = Vec::new();
            while *i < self.0.len() && self.0[*i].0 == indent && self.0[*i].1.starts_with('-') {
                let content = self.0[*i].1[1..].trim().to_owned();
                if split_entry(&content).is_some() {
                    // `- key: value` starts a mapping two columns in.
                    self.0[*i] = (indent + 2, content);
                    items.push(self.block(i, indent + 2));
                } else {
                    items.push(scalar_or_flow(&content));
                    *i += 1;
                }
            }
            return Node::Seq(items);
        }
        let mut entries = Vec::new();
        while *i < self.0.len() && self.0[*i].0 == indent {
            let line = self.0[*i].1.clone();
            let (key, value) = split_entry(&line)
                .unwrap_or_else(|| panic!("compose: expected `key: value`, got {line:?}"));
            *i += 1;
            let node = if value.is_empty() {
                match self.0.get(*i) {
                    Some((child, _)) if *child > indent => {
                        let child = *child;
                        self.block(i, child)
                    }
                    // A sequence may sit at the parent's indentation.
                    Some((child, text)) if *child == indent && text.starts_with('-') => {
                        self.block(i, indent)
                    }
                    _ => Node::Scalar(String::new()),
                }
            } else {
                scalar_or_flow(value)
            };
            assert!(
                entries.iter().all(|(k, _)| k != &key),
                "compose: duplicate key {key}"
            );
            entries.push((key, node));
        }
        Node::Map(entries)
    }
}

fn parse_yaml(text: &str) -> Node {
    let mut lines = Lines::new(text);
    let mut i = 0;
    let root = lines.block(&mut i, 0);
    assert_eq!(i, lines.0.len(), "compose: unparsed input at line {i}");
    root
}

#[test]
fn the_subset_parser_reads_what_it_claims() {
    let doc = parse_yaml(
        "a:\n  b: \"x: y\" \n  c: [\"1\", 2]\n  d:\n    - one\n    - k: v\n      l: w\n  e:\n  - z\n",
    );
    assert_eq!(doc.at(&["a", "b"]).str(), "x: y");
    assert_eq!(doc.at(&["a", "c"]).strings(), vec!["1", "2"]);
    let d = doc.at(&["a", "d"]).items();
    assert_eq!(d[0].str(), "one");
    assert_eq!(d[1].at(&["l"]).str(), "w");
    assert_eq!(doc.at(&["a", "e"]).strings(), vec!["z"]);
}

/* ---------------------------------------------------------------- compose */

const KEY_FILES: [&str; 4] = [
    "database.key",
    "blob.key",
    "server-secret.key",
    "secret-store.key",
];
const KEY_DIR: &str = "/run/offtray-keys";

fn assert_locked_down(name: &str, svc: &Node) {
    assert_eq!(svc.at(&["user"]).str(), "65532:65532", "{name}: user");
    assert_eq!(svc.at(&["read_only"]).str(), "true", "{name}: read_only");
    assert_eq!(
        svc.at(&["cap_drop"]).strings(),
        vec!["ALL"],
        "{name}: cap_drop"
    );
    assert!(svc.get("cap_add").is_none(), "{name}: cap_add");
    assert!(
        svc.at(&["security_opt"])
            .strings()
            .contains(&"no-new-privileges:true"),
        "{name}: no-new-privileges"
    );
    if let Some(p) = svc.get("privileged") {
        assert_eq!(p.str(), "false", "{name}: privileged");
    }
    for forbidden in [
        "pid",
        "ipc",
        "devices",
        "environment",
        "env_file",
        "userns_mode",
    ] {
        assert!(svc.get(forbidden).is_none(), "{name}: {forbidden}");
    }
    if let Some(n) = svc.get("network_mode") {
        assert_ne!(n.str(), "host", "{name}: host network");
    }
    if let Some(volumes) = svc.get("volumes") {
        for v in volumes.strings() {
            assert!(!v.contains("docker.sock"), "{name}: Docker socket");
            let source = v.split(':').next().unwrap_or_default();
            assert!(
                source != "/" && !source.starts_with("/etc") && !source.starts_with("/var/run"),
                "{name}: host system path {v}"
            );
        }
    }
}

#[test]
fn compose_example_is_secure_by_default() {
    let doc = parse_yaml(&read("deploy/container/compose.yaml"));
    let services = doc.at(&["services"]);
    assert_eq!(services.keys(), vec!["offtray", "offtray-init"]);

    let svc = services.at(&["offtray"]);
    assert_locked_down("offtray", svc);
    assert_eq!(
        svc.at(&["command"]).strings(),
        vec!["run", "--data-dir", "/data"]
    );
    // Published on the host's loopback only, same port inside and out.
    let ports = svc.at(&["ports"]).strings();
    assert_eq!(ports, vec!["127.0.0.1:8484:8484"]);
    // The data lives in a named volume; the keys are not in it.
    let volumes = svc.at(&["volumes"]).strings();
    assert!(volumes.contains(&"offtray-data:/data"), "{volumes:?}");
    assert!(
        doc.at(&["volumes"]).keys().contains(&"offtray-data"),
        "named data volume"
    );
    let tmpfs = svc.at(&["tmpfs"]).strings();
    assert!(
        tmpfs
            .iter()
            .any(|t| t.starts_with("/tmp:") && t.contains("noexec")),
        "{tmpfs:?}"
    );
    // Resource limits, graceful stop, restart policy, health.
    for key in ["mem_limit", "cpus", "pids_limit"] {
        assert!(!svc.at(&[key]).str().is_empty(), "{key}");
    }
    assert_eq!(svc.at(&["stop_signal"]).str(), "SIGTERM");
    assert_eq!(svc.at(&["stop_grace_period"]).str(), "30s");
    assert_eq!(svc.at(&["restart"]).str(), "unless-stopped");
    assert!(
        svc.at(&["healthcheck", "test"])
            .strings()
            .contains(&"healthcheck")
    );
    // The four keys as read-only Compose secrets into the key directory,
    // each from a file in ./keys.
    let mut targets = BTreeMap::new();
    for s in svc.at(&["secrets"]).items() {
        let source = s.at(&["source"]).str();
        let target = s.at(&["target"]).str();
        assert!(!target.starts_with("/data"), "a key inside the data volume");
        let file = doc.at(&["secrets", source, "file"]).str();
        assert!(file.starts_with("./keys/"), "{file}");
        assert_eq!(
            Path::new(file).file_name(),
            Path::new(target).file_name(),
            "{source}"
        );
        targets.insert(target.to_owned(), source.to_owned());
    }
    for f in KEY_FILES {
        assert!(targets.contains_key(&format!("{KEY_DIR}/{f}")), "{f}");
    }

    let init = services.at(&["offtray-init"]);
    assert_locked_down("offtray-init", init);
    assert_eq!(init.at(&["profiles"]).strings(), vec!["init"]);
    assert_eq!(init.at(&["network_mode"]).str(), "none");
    assert!(init.get("ports").is_none());
    let cmd = init.at(&["command"]).strings();
    assert_eq!(
        cmd,
        vec![
            "init",
            "--data-dir",
            "/data",
            "--key-dir",
            KEY_DIR,
            "--listen",
            "0.0.0.0:8484",
            "--allow-non-loopback"
        ]
    );
    assert!(
        init.at(&["volumes"])
            .strings()
            .contains(&format!("./keys:{KEY_DIR}").as_str())
    );
}

/* -------------------------------------------------------------- Dockerfile */

fn toolchain_channel() -> String {
    let text = read("rust-toolchain.toml");
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("channel"))
        .unwrap();
    unquote(line.split('=').nth(1).unwrap())
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[test]
fn dockerfile_is_pinned_minimal_and_non_root() {
    let text = read("Dockerfile");
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .collect();

    // Base images: digests, versions in step with the repository.
    let image_args: BTreeMap<&str, &str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("ARG "))
        .filter_map(|a| a.split_once('='))
        .filter(|(k, _)| k.ends_with("_IMAGE"))
        .collect();
    assert_eq!(
        image_args.keys().copied().collect::<Vec<_>>(),
        vec!["NODE_IMAGE", "RUNTIME_IMAGE", "RUST_IMAGE"]
    );
    for (name, image) in &image_args {
        let Some((_, digest)) = image.split_once("@sha256:") else {
            panic!("{name} is not pinned by digest");
        };
        assert!(is_hex(digest, 64), "{name}");
    }
    let channel = toolchain_channel();
    assert!(
        image_args["RUST_IMAGE"].contains(&format!("/rust:{channel}-")),
        "the Rust image must match rust-toolchain.toml ({channel})"
    );
    assert!(
        lines.contains(&format!("ENV RUSTUP_TOOLCHAIN={channel} \\").as_str()),
        "RUSTUP_TOOLCHAIN must match rust-toolchain.toml ({channel})"
    );
    let node_major = read(".node-version").trim().to_owned();
    assert!(
        image_args["NODE_IMAGE"].contains(&format!("/node:{node_major}.")),
        "the Node image must match .node-version ({node_major})"
    );
    assert!(image_args["RUNTIME_IMAGE"].starts_with("gcr.io/distroless/cc-"));
    for from in lines.iter().filter(|l| l.starts_with("FROM ")) {
        assert!(
            from.contains("${NODE_IMAGE}")
                || from.contains("${RUST_IMAGE}")
                || from.contains("${RUNTIME_IMAGE}"),
            "unpinned base image: {from}"
        );
    }

    // The final stage: non-root, health check through the binary, no shell
    // form, labels from project.config.json.
    let runtime_start = lines.iter().rposition(|l| l.starts_with("FROM ")).unwrap();
    let runtime = &lines[runtime_start..];
    assert!(runtime[0].ends_with("AS runtime"));
    assert_eq!(
        runtime
            .iter()
            .filter(|l| l.starts_with("USER "))
            .collect::<Vec<_>>(),
        vec![&"USER 65532:65532"]
    );
    assert!(
        !runtime.iter().any(|l| l.starts_with("RUN ")),
        "no shell at runtime"
    );
    assert!(
        runtime
            .iter()
            .any(|l| l.starts_with("CMD [\"/usr/local/bin/offtray-server\", \"healthcheck\""))
    );
    assert!(runtime.contains(&"ENTRYPOINT [\"/usr/local/bin/offtray-server\"]"));
    assert!(runtime.contains(&"STOPSIGNAL SIGTERM"));
    let config = read("project.config.json");
    let repo_url = config
        .lines()
        .find(|l| l.contains("\"repositoryUrl\""))
        .and_then(|l| l.split('"').nth(3))
        .unwrap();
    assert!(text.contains(&format!("org.opencontainers.image.source=\"{repo_url}\"")));
    assert!(text.contains("org.opencontainers.image.licenses=\"Apache-2.0\""));
    let version = config
        .lines()
        .find(|l| l.contains("\"version\""))
        .and_then(|l| l.split('"').nth(3))
        .unwrap();
    assert!(
        lines.contains(&format!("ARG VERSION={version}").as_str()),
        "the image version must match project.config.json ({version})"
    );
    assert!(read("Cargo.toml").contains("license = \"Apache-2.0\""));

    // Nothing secret-shaped is a build argument or environment variable.
    for l in &lines {
        for prefix in ["ARG ", "ENV "] {
            if let Some(rest) = l.strip_prefix(prefix) {
                let name = rest.split(['=', ' ']).next().unwrap().to_ascii_uppercase();
                for word in ["KEY", "SECRET", "TOKEN", "PASSWORD", "CREDENTIAL"] {
                    assert!(!name.contains(word), "{l}");
                }
            }
        }
    }

    // The build context never carries keys, certificates or local data.
    let ignore = read(".dockerignore");
    for pattern in [
        ".git",
        ".private/",
        "**/*.key",
        "**/*.keys/",
        "**/*.pem",
        "**/*.db",
        "deploy/container/keys",
        "**/node_modules",
        "**/target",
    ] {
        assert!(
            ignore.lines().any(|l| l.trim() == pattern),
            ".dockerignore lacks {pattern}"
        );
    }
}

/* ------------------------------------------------------------ systemd unit */

fn parse_unit(text: &str) -> BTreeMap<(String, String), Vec<String>> {
    let mut out: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            s.clone_into(&mut section);
            continue;
        }
        assert!(!line.ends_with('\\'), "unit: keep directives on one line");
        let (k, v) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("unit: {line}"));
        out.entry((section.clone(), k.trim().to_owned()))
            .or_default()
            .push(v.trim().to_owned());
    }
    out
}

#[test]
fn systemd_unit_is_hardened() {
    let unit = parse_unit(&read("deploy/systemd/offtray.service"));
    let one = |key: &str| -> &str {
        let v = unit
            .get(&("Service".to_owned(), key.to_owned()))
            .unwrap_or_else(|| panic!("[Service] {key} missing"));
        assert_eq!(v.len(), 1, "{key} set more than once");
        &v[0]
    };
    let all = |key: &str| -> Vec<String> {
        unit.get(&("Service".to_owned(), key.to_owned()))
            .cloned()
            .unwrap_or_default()
    };

    // A dedicated, unprivileged user.
    let user = one("User");
    assert!(!user.is_empty() && user != "root" && user != "0");
    assert!(all("DynamicUser").is_empty() || all("DynamicUser") == vec!["no"]);
    assert_eq!(one("UMask"), "0077");

    for (key, want) in [
        ("NoNewPrivileges", "yes"),
        ("ProtectSystem", "strict"),
        ("ProtectHome", "yes"),
        ("PrivateTmp", "yes"),
        ("PrivateDevices", "yes"),
        ("ProtectKernelTunables", "yes"),
        ("ProtectKernelModules", "yes"),
        ("ProtectControlGroups", "yes"),
        ("RestrictSUIDSGID", "yes"),
        ("RestrictNamespaces", "yes"),
        ("LockPersonality", "yes"),
        ("MemoryDenyWriteExecute", "yes"),
        ("SystemCallArchitectures", "native"),
        ("CapabilityBoundingSet", ""),
        ("AmbientCapabilities", ""),
        ("StateDirectory", "offtray"),
        ("StateDirectoryMode", "0700"),
        ("RuntimeDirectory", "offtray"),
        ("RuntimeDirectoryMode", "0700"),
        ("ReadWritePaths", "/var/lib/offtray"),
        ("KillSignal", "SIGTERM"),
        ("Restart", "on-failure"),
        ("IOSchedulingClass", "best-effort"),
    ] {
        assert_eq!(one(key), want, "[Service] {key}");
    }
    assert!(all("SystemCallFilter").contains(&"@system-service".to_owned()));
    let nice: i32 = one("Nice").parse().unwrap();
    assert!(nice > 0, "background priority");
    assert!(one("IOSchedulingPriority").parse::<u8>().unwrap() >= 4);
    for key in ["RestartSec", "TimeoutStopSec", "MemoryMax", "TasksMax"] {
        assert!(!one(key).is_empty(), "{key}");
    }

    // Keys: LoadCredential from a root-only directory, copied into the
    // private runtime directory; never in the environment or the arguments.
    let creds = all("LoadCredential");
    for f in KEY_FILES {
        assert!(
            creds.contains(&format!("{f}:/etc/offtray/keys/{f}")),
            "LoadCredential for {f}"
        );
    }
    let pre = one("ExecStartPre");
    assert!(pre.starts_with("/usr/bin/install -m 0600 "), "{pre}");
    assert!(pre.ends_with(" %t/offtray/"), "{pre}");
    for f in KEY_FILES {
        assert!(pre.contains(&format!("%d/{f}")), "{f} copied");
    }
    assert_eq!(
        one("ExecStart"),
        "/usr/local/bin/offtray-server run --data-dir /var/lib/offtray"
    );
    assert!(all("Environment").is_empty() && all("EnvironmentFile").is_empty());
    assert!(
        unit.contains_key(&("Install".to_owned(), "WantedBy".to_owned())),
        "[Install] WantedBy"
    );
}

/* -------------------------------------------------------- release workflow */

#[test]
fn release_workflow_container_jobs_are_minimal_and_pinned() {
    let text = read(".github/workflows/release.yml");
    // Every action is pinned by a full commit SHA with its version beside it.
    for line in text
        .lines()
        .filter(|l| l.trim_start().starts_with("- uses:") || l.trim_start().starts_with("uses:"))
    {
        let spec = line.split("uses:").nth(1).unwrap().trim();
        let (action, rest) = spec.split_once('@').unwrap_or_else(|| panic!("{line}"));
        let (sha, comment) = rest.split_once(" # v").unwrap_or_else(|| panic!("{line}"));
        assert!(is_hex(sha, 40), "{action} not pinned by SHA");
        assert_ne!(comment, "");
    }
    // Split into jobs: two-space keys under `jobs:`.
    let jobs_at = text.find("\njobs:\n").unwrap();
    let mut jobs: BTreeMap<String, String> = BTreeMap::new();
    let mut current = None;
    for line in text[jobs_at + 7..].lines() {
        if line.starts_with("  ") && !line.starts_with("   ") && line.trim_end().ends_with(':') {
            current = Some(line.trim().trim_end_matches(':').to_owned());
        }
        if let Some(job) = &current {
            let body = jobs.entry(job.clone()).or_default();
            body.push_str(line);
            body.push('\n');
        }
    }
    for (job, body) in &jobs {
        let writes_packages = body.contains("packages: write");
        let is_container = job.starts_with("container");
        assert_eq!(writes_packages, is_container, "{job}: packages: write");
    }
    let container = &jobs["container"];
    assert!(container.contains("if: github.ref_type == 'tag' && startsWith(github.ref_name, 'v')"));
    assert!(container.contains("linux/amd64") && container.contains("linux/arm64"));
    let smoke = container.find("deploy/container/smoke-test.sh").unwrap();
    let push = container.find("push-by-digest=true").unwrap();
    assert!(smoke < push, "the smoke test runs before the push");
    assert!(container.contains("sbom: true") && container.contains("provenance: mode=max"));
    assert!(jobs["container-publish"].contains("needs: container"));
    // The top level stays read-only.
    let top = &text[..jobs_at];
    assert!(top.contains("permissions:\n  contents: read\n"));
    assert!(!top.contains("write"));
}

/* ------------------------------------------------------------ notarization */

/// The steps of one job of a workflow, split at `      - ` (six spaces).
fn job_steps(job: &str) -> Vec<String> {
    let steps_at = job.find("\n    steps:\n").expect("the job has steps");
    let mut steps: Vec<String> = Vec::new();
    for line in job[steps_at..].lines().skip(2) {
        if line.starts_with("      - ") {
            steps.push(String::new());
        }
        if let Some(step) = steps.last_mut() {
            step.push_str(line);
            step.push('\n');
        }
    }
    steps
}

/// Security review 2026-12, "Still open": notarytool must never receive a
/// secret on its command line (other processes can read argv), so the Apple
/// ID + app-specific password method is gone, from the desktop build script
/// and from the release workflow, and the App Store Connect API key file the
/// workflow writes is owner-only and always deleted.
#[test]
fn notarization_never_puts_a_secret_on_a_command_line() {
    let script = read("apps/desktop/scripts/build.sh");
    for banned in ["--password", "--apple-id", "--team-id"] {
        assert!(!script.contains(banned), "build.sh must not pass {banned}");
    }
    // The two supported methods.
    assert!(script.contains(
        "xcrun notarytool submit \"$target\" --key \"$notary_api_key_path\" --key-id \"$notary_api_key\""
    ));
    assert!(
        script
            .contains("xcrun notarytool submit \"$target\" --keychain-profile \"$notary_profile\"")
    );
    assert_eq!(script.matches("xcrun notarytool submit").count(), 2);
    // Setting APPLE_ID or APPLE_PASSWORD fails the build instead of being
    // skipped, and only whether they are set is kept.
    assert!(script.contains("refused_apple_id=\"${APPLE_ID:+set}${APPLE_PASSWORD:+set}\""));
    assert!(!script.contains("${APPLE_ID:-}") && !script.contains("${APPLE_PASSWORD:-}"));
    assert!(
        script.contains("notary_fail \"APPLE_ID / APPLE_PASSWORD notarization is not supported")
    );
    // A world- or group-readable key file is refused.
    assert!(script.contains("stat -f '%Lp' \"$notary_api_key_path\""));
    // Every notarization variable leaves the environment before anything is
    // started (security review N-2).
    let unset_at = script.find("\nunset APPLE_API_KEY ").expect("unset line");
    let unset = &script[unset_at..unset_at + script[unset_at..].find("\n\n").unwrap()];
    for var in [
        "APPLE_API_KEY ",
        "APPLE_API_ISSUER ",
        "APPLE_API_KEY_PATH ",
        "APPLE_NOTARY_PROFILE ",
        "APPLE_ID ",
        "APPLE_PASSWORD ",
        "APPLE_TEAM_ID ",
        "APPLE_CERTIFICATE ",
    ] {
        assert!(unset.contains(var), "build.sh unsets {var}");
    }
    // Nothing runs before that line: only comments, `set` and plain
    // assignments of the shell copies.
    for line in script[..unset_at].lines() {
        let line = line.trim();
        let assignment = line
            .split_once("=\"${")
            .is_some_and(|(name, _)| name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        assert!(
            line.is_empty() || line.starts_with('#') || line.starts_with("set ") || assignment,
            "build.sh runs `{line}` before removing the notarization variables"
        );
    }
    // notarize is never an `if` condition: a configured notarization that
    // fails stops the build.
    assert!(!script.contains("if notarize") && !script.contains("&& notarize"));

    let workflow = read(".github/workflows/release.yml");
    for banned in [
        "APPLE_ID",
        "APPLE_PASSWORD",
        "APPLE_TEAM_ID",
        "--password",
        "--apple-id",
    ] {
        assert!(
            !workflow.contains(banned),
            "release.yml must not mention {banned}"
        );
    }
    assert!(workflow.contains("\non:\n  workflow_dispatch:\n\npermissions:"));
    let build_at = workflow.find("\n  build:\n").unwrap();
    let build_end = workflow[build_at + 1..].find("\n  attest:\n").unwrap() + build_at + 1;
    let build = &workflow[build_at..build_end];
    let preamble = &build[..build.find("\n    steps:\n").unwrap()];
    assert!(
        !preamble
            .lines()
            .any(|l| !l.trim_start().starts_with('#') && l.contains("secrets.")),
        "no secret at job level"
    );
    let steps = job_steps(build);
    let named = |name: &str| {
        steps
            .iter()
            .position(|s| s.starts_with(&format!("      - name: {name}\n")))
            .unwrap_or_else(|| panic!("step {name}"))
    };
    for secret in [
        "APPLE_API_KEY_ID",
        "APPLE_API_ISSUER_ID",
        "APPLE_API_KEY_P8_BASE64",
    ] {
        let reference = format!("secrets.{secret}");
        let users: Vec<usize> = (0..steps.len())
            .filter(|&i| steps[i].contains(&reference))
            .collect();
        assert_eq!(
            users,
            vec![
                named("Decide signing mode"),
                named("Build the desktop app and DMG")
            ],
            "{secret}"
        );
        // The mode step only learns whether it is set.
        let mode = &steps[named("Decide signing mode")];
        assert_eq!(
            mode.matches(&reference).count(),
            mode.matches(&format!("{reference} != ''")).count()
        );
    }
    let build_step_at = named("Build the desktop app and DMG");
    let build_step = &steps[build_step_at];
    assert!(build_step.contains(
        "APPLE_API_KEY_P8_BASE64: ${{ steps.mode.outputs.notarize == 'true' && secrets.APPLE_API_KEY_P8_BASE64 || '' }}"
    ));
    let key_dir = "\"$RUNNER_TEMP/notary-key\"";
    assert!(build_step.contains(&format!("key_dir={key_dir}")));
    assert!(build_step.contains("umask 077"));
    assert!(build_step.contains("mkdir -m 0700 \"$key_dir\""));
    assert!(
        build_step
            .contains("printf '%s' \"$key_p8_base64\" | base64 --decode > \"$key_dir/AuthKey.p8\"")
    );
    // The encoded key leaves the environment before build.sh starts.
    let unset_b64 = build_step.find("unset APPLE_API_KEY_P8_BASE64").unwrap();
    let run_build = build_step.find("apps/desktop/scripts/build.sh").unwrap();
    assert!(unset_b64 < run_build);
    // The key file is deleted by an always() step right after the build.
    let cleanup = &steps[build_step_at + 1];
    assert!(cleanup.contains("if: always()\n"), "{cleanup}");
    assert!(cleanup.contains(&format!("rm -rf {key_dir}")), "{cleanup}");
    assert_eq!(workflow.matches("notary-key").count(), 2);
}
