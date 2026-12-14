//! Static checks of the deployment files: the container image (`Dockerfile`,
//! `.dockerignore`), the Compose example (`deploy/container/compose.yaml`),
//! the systemd unit (`deploy/systemd/offtray.service`), the container jobs of
//! the release workflow, and the notarization path of the release workflow
//! and the desktop build script (`apps/desktop/scripts/build.sh`), and the
//! split of the release build from Developer ID signing. They keep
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

/// The jobs of a workflow by name: two-space keys under `jobs:`.
fn workflow_jobs(text: &str) -> BTreeMap<String, String> {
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
    jobs
}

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
    let jobs_at = text.find("\njobs:\n").unwrap();
    let jobs = workflow_jobs(&text);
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
    let publish = &jobs["container-publish"];
    assert!(publish.contains("    needs: container\n    if: inputs.kind == 'release'\n"));
    // A development run builds and smoke-tests the image but pushes nothing:
    // every step that logs in to, pushes to or hands digests for the
    // registry is release-only.
    let mut gated = 0;
    for step in job_steps(container) {
        let publishes = step.contains("docker/login-action@")
            || step.contains("push=true")
            || step.contains("push: true")
            || step.contains("DIGEST")
            || step.contains("container-digest-");
        if publishes {
            assert!(
                step.contains("        if: inputs.kind == 'release'\n"),
                "{step}"
            );
            gated += 1;
        } else {
            assert!(
                !step.contains("push") || step.contains("push: false"),
                "{step}"
            );
        }
    }
    assert_eq!(gated, 4);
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
    let jobs = workflow_jobs(&workflow);
    let sign = &jobs["sign"];
    let steps = job_steps(sign);
    let named = |name: &str| step_index(&steps, name);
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
                named("Require every signing and notarization secret"),
                named("Sign, notarize and staple the app and the DMG")
            ],
            "{secret}"
        );
        // The check step only learns whether it is set.
        let check = &steps[named("Require every signing and notarization secret")];
        assert_eq!(
            check.matches(&reference).count(),
            check.matches(&format!("{reference} != ''")).count()
        );
        // No other job sees it.
        for (job, body) in &jobs {
            if job != "sign" {
                assert!(!body.contains(&reference), "{job}: {secret}");
            }
        }
    }
    let build_step_at = named("Sign, notarize and staple the app and the DMG");
    let build_step = &steps[build_step_at];
    assert!(build_step.contains("APPLE_API_KEY_P8_BASE64: ${{ secrets.APPLE_API_KEY_P8_BASE64 }}"));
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
    // Written in one place, deleted in the other; nothing else touches it.
    assert_eq!(workflow.matches("notary-key").count(), 2);
}

/// Index of the step called `name`.
fn step_index(steps: &[String], name: &str) -> usize {
    steps
        .iter()
        .position(|s| s.starts_with(&format!("      - name: {name}\n")))
        .unwrap_or_else(|| panic!("step {name}"))
}

/// The lines of a job that are not comments.
fn code_lines(job: &str) -> Vec<&str> {
    job.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect()
}

/// Security review N-2: the Developer ID must never share a machine with the
/// build. Job `build` (no environment, no secrets) runs every third-party
/// build step; job `sign` holds the Apple secrets and runs no package
/// manager or compiler, and gets the build as one archive whose hash comes
/// from `build`'s outputs. Security review M-2: `sign` executes nothing from
/// the build, not even the signed app (the runner process keeps the job's
/// secrets in memory, readable with the runners' passwordless sudo); job
/// `smoke-signed`, without environment or secrets, smoke-tests it and alone
/// labels the build `release`.
#[test]
fn release_signing_runs_in_a_job_without_build_tools() {
    let workflow = read(".github/workflows/release.yml");
    assert!(workflow.contains("\non:\n  workflow_dispatch:\n    inputs:\n      kind:\n"));
    assert!(
        workflow.contains(
            "          - development\n          - release\n        default: development\n"
        )
    );
    assert!(!workflow.contains("\n  push:") && !workflow.contains("\n  pull_request:"));
    let jobs = workflow_jobs(&workflow);

    // build: no environment, no secret at all.
    let build = &jobs["build"];
    for line in code_lines(build) {
        assert!(!line.contains("secrets."), "build: {line}");
        assert!(
            !line.trim_start().starts_with("environment:"),
            "build: {line}"
        );
    }
    assert!(build.contains("scripts/build-release.sh"));
    assert!(build.contains("pnpm install --frozen-lockfile"));
    assert!(build.contains("apps/desktop/scripts/build.sh --unsigned-release "));
    assert!(build.contains("      unsigned_sha256: ${{ steps.unsigned.outputs.sha256 }}\n"));
    let build_steps = job_steps(build);
    let package = &build_steps[step_index(&build_steps, "Package the unsigned release build")];
    assert!(package.contains("        id: unsigned\n"));
    assert!(
        package.contains(
            "sum=\"$(shasum -a 256 \"$handoff/unsigned-release.zip\" | cut -d ' ' -f 1)\""
        )
    );
    assert!(package.contains("echo \"sha256=$sum\" >> \"$GITHUB_OUTPUT\""));
    // The hand-off artifact is not a release artifact.
    assert!(build.contains("          name: unsigned-release-build\n"));
    assert!(!"unsigned-release-build".starts_with("offtray-macos-arm64-"));

    // sign: the release environment, after build, release runs only.
    let sign = &jobs["sign"];
    assert!(sign.contains("    needs: build\n"));
    assert!(sign.contains("    if: inputs.kind == 'release'\n"));
    assert!(sign.contains("    environment: release\n"));
    let preamble = &sign[..sign.find("\n    steps:\n").unwrap()];
    assert!(
        !code_lines(preamble).iter().any(|l| l.contains("secrets.")),
        "no secret at job level"
    );
    // No package manager, compiler, build script or toolchain action.
    for line in code_lines(sign) {
        let words: Vec<&str> = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
            .collect();
        for tool in [
            "pnpm", "npm", "npx", "cargo", "rustc", "rustup", "tauri", "corepack", "yarn",
        ] {
            assert!(!words.contains(&tool), "sign runs {tool}: {line}");
        }
        for banned in [
            "build-release.sh",
            "prepare-sidecar.sh",
            "setup-node",
            "rust-cache",
        ] {
            assert!(!line.contains(banned), "sign: {line}");
        }
        if let Some(action) = line.trim_start().strip_prefix("- uses: ") {
            let action = action.split('@').next().unwrap();
            assert!(
                [
                    "actions/checkout",
                    "actions/download-artifact",
                    "actions/upload-artifact"
                ]
                .contains(&action),
                "sign uses {action}"
            );
        }
        if line.contains("apps/desktop/scripts/build.sh") {
            assert!(
                line.contains("build.sh --sign-only "),
                "sign builds: {line}"
            );
        }
        // Nothing from the build is executed: no smoke test, no binary of
        // the bundle started, nothing opened.
        for banned in ["--smoke-only", "--smoke-test", "Contents/MacOS", "open "] {
            assert!(!line.contains(banned), "sign executes the build: {line}");
        }
    }
    let steps = job_steps(sign);
    let at = |name: &str| step_index(&steps, name);

    // Every secret is required: a release is signed AND notarized or fails.
    let require = &steps[at("Require every signing and notarization secret")];
    for secret in [
        "APPLE_SIGNING_IDENTITY",
        "APPLE_CERTIFICATE",
        "APPLE_CERTIFICATE_PASSWORD",
        "APPLE_API_KEY_ID",
        "APPLE_API_ISSUER_ID",
        "APPLE_API_KEY_P8_BASE64",
    ] {
        assert!(
            require.contains(&format!("HAVE_{secret}: ${{{{ secrets.{secret} != '' }}}}")),
            "{secret}"
        );
    }
    assert!(require.contains("exit 1"));
    // Secrets only in the steps that need them.
    for (secret, users) in [
        ("APPLE_CERTIFICATE ", vec!["Import the signing certificate"]),
        (
            "APPLE_CERTIFICATE_PASSWORD ",
            vec!["Import the signing certificate"],
        ),
        (
            "APPLE_SIGNING_IDENTITY ",
            vec![
                "Sign the server binary",
                "Sign, notarize and staple the app and the DMG",
            ],
        ),
    ] {
        let reference = format!("${{{{ secrets.{secret}}}}}");
        let found: Vec<usize> = (0..steps.len())
            .filter(|&i| steps[i].contains(&reference))
            .collect();
        let want: Vec<usize> = users.iter().map(|n| at(n)).collect();
        assert_eq!(found, want, "{secret}");
    }

    // The archive is checked against build's hash before it is unpacked.
    let download = steps
        .iter()
        .position(|s| {
            s.contains("actions/download-artifact@") && s.contains("name: unsigned-release-build\n")
        })
        .expect("download of the unsigned build");
    let verify_at = at("Verify the checksum and unpack the unsigned build");
    assert_eq!(download + 1, verify_at);
    let verify = &steps[verify_at];
    assert!(verify.contains("UNSIGNED_SHA256: ${{ needs.build.outputs.unsigned_sha256 }}\n"));
    assert!(verify.contains("[ -n \"$UNSIGNED_SHA256\" ]"));
    let check = verify
        .find("echo \"$UNSIGNED_SHA256  unsigned-release.zip\" | shasum -a 256 --check")
        .unwrap();
    let unpack = verify.find("ditto -x -k unsigned-release.zip").unwrap();
    assert!(check < unpack);
    assert!(verify_at < at("Import the signing certificate"));

    // The certificate: temporary keychain, private key non-extractable, the
    // .p12 password on a descriptor only, never on a command line.
    let import = &steps[at("Import the signing certificate")];
    assert!(import.contains("unset APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD\n"));
    assert!(import.contains("umask 077") && import.contains("mkdir -m 0700 \"$work\""));
    let imports: Vec<&str> = import
        .lines()
        .filter(|l| l.contains("security import"))
        .collect();
    assert_eq!(imports.len(), 2, "{imports:?}");
    for l in &imports {
        assert!(l.contains("security import /dev/stdin "), "{l}");
        assert!(!l.contains(" -P"), "a passphrase on the command line: {l}");
        assert!(!l.contains(" -A"), "any application may use the key: {l}");
    }
    assert!(
        imports
            .iter()
            .any(|l| l.contains("-t priv -f openssl -x -T /usr/bin/codesign")),
        "the private key is imported non-extractable"
    );
    assert_eq!(import.matches("-passin fd:3").count(), 2);
    assert_eq!(
        import
            .matches("3< <(printf '%s' \"$certificate_password\")")
            .count(),
        2
    );
    // The password appears only in the assignment, the descriptors and the
    // unset; never as an argument of a command.
    for line in import.lines() {
        if line.contains("certificate_password") || line.contains("CERTIFICATE_PASSWORD") {
            let t = line.trim();
            assert!(
                t == "APPLE_CERTIFICATE_PASSWORD: ${{ secrets.APPLE_CERTIFICATE_PASSWORD }}"
                    || t == "certificate_password=\"$APPLE_CERTIFICATE_PASSWORD\""
                    || t == "3< <(printf '%s' \"$certificate_password\") |"
                    || t == "unset APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD"
                    || t == "unset certificate_password",
                "the certificate password in `{t}`"
            );
        }
    }
    for banned in ["pass:", "-passin env", "-passin stdin", "-passin file"] {
        assert!(!import.contains(banned), "{banned}");
    }
    assert!(import.contains("rm -rf \"$work\""));

    // Cleanup right after the signing step, always; the signed artifacts
    // then leave under a hand-off name, their hash as a job output.
    let sign_step = at("Sign, notarize and staple the app and the DMG");
    assert!(steps[sign_step].contains("apps/desktop/scripts/build.sh --sign-only \"${apps[0]}\""));
    let cleanup = &steps[sign_step + 1];
    assert!(cleanup.contains("if: always()\n"));
    assert!(cleanup.contains("rm -rf \"$RUNNER_TEMP/notary-key\" \"$RUNNER_TEMP/certificate\""));
    assert!(cleanup.contains("security delete-keychain \"$RUNNER_TEMP/release.keychain-db\""));
    let collect = &steps[at("Collect, name and checksum the artifacts")];
    assert!(collect.contains("        id: collect\n"));
    assert!(collect.contains(
        "echo \"sha256sums_sha256=$(shasum -a 256 \"$dist/SHA256SUMS\" | cut -d ' ' -f 1)\" >> \"$GITHUB_OUTPUT\""
    ));
    assert!(
        sign.contains("      sha256sums_sha256: ${{ steps.collect.outputs.sha256sums_sha256 }}\n")
    );
    let upload = steps.last().unwrap();
    assert!(upload.contains("actions/upload-artifact@"));
    assert!(upload.contains("          name: signed-release-build\n"));
    assert!(!"signed-release-build".starts_with("offtray-macos-arm64-"));
    // No label and no release-named artifact from sign.
    for line in code_lines(sign) {
        assert!(
            !line.contains("label=") && !line.contains("label:"),
            "sign: {line}"
        );
        assert!(!line.contains("offtray-macos-arm64-"), "sign: {line}");
    }
    assert!(!workflow.contains("needs.sign.outputs.label"));

    // smoke-signed: no environment, no secret, after sign, release only.
    let smoke = &jobs["smoke-signed"];
    assert!(smoke.contains("    needs: sign\n"));
    assert!(smoke.contains("    if: inputs.kind == 'release'\n"));
    assert!(smoke.contains("    permissions:\n      contents: read\n    outputs:\n"));
    for line in code_lines(smoke) {
        assert!(!line.contains("secrets."), "smoke-signed: {line}");
        assert!(
            !line.trim_start().starts_with("environment:"),
            "smoke-signed: {line}"
        );
        assert!(!line.contains("write"), "smoke-signed: {line}");
        if let Some(action) = line.trim_start().strip_prefix("- uses: ") {
            let action = action.split('@').next().unwrap();
            assert!(
                ["actions/checkout", "actions/download-artifact"].contains(&action),
                "smoke-signed uses {action}"
            );
        }
    }
    let smoke_steps = job_steps(smoke);
    let sat = |name: &str| step_index(&smoke_steps, name);
    // Checked against sign's hash before anything else touches it.
    let download = smoke_steps
        .iter()
        .position(|s| {
            s.contains("actions/download-artifact@") && s.contains("name: signed-release-build\n")
        })
        .expect("download of the signed build");
    let verify_at = sat("Verify the checksums of the signed build");
    assert_eq!(download + 1, verify_at);
    let verify = &smoke_steps[verify_at];
    assert!(verify.contains("SIGNED_SHA256SUMS: ${{ needs.sign.outputs.sha256sums_sha256 }}\n"));
    assert!(verify.contains("[ -n \"$SIGNED_SHA256SUMS\" ]"));
    let pinned = verify
        .find("echo \"$SIGNED_SHA256SUMS  SHA256SUMS\" | shasum -a 256 --check")
        .unwrap();
    let files = verify.find("shasum -a 256 --check SHA256SUMS").unwrap();
    assert!(pinned < files);
    // The app tested is the one in the DMG, signature and ticket checked.
    let dmg_at = sat("Take the app out of the DMG and check its signature");
    assert_eq!(dmg_at, verify_at + 1);
    let dmg = &smoke_steps[dmg_at];
    assert!(dmg.contains("hdiutil attach -nobrowse -readonly -noautoopen "));
    assert!(dmg.contains("codesign --verify --deep --strict "));
    assert!(dmg.contains("xcrun stapler validate \"$app\""));
    assert!(dmg.contains("spctl --assess --type execute "));
    let run_at = sat("Smoke test of the signed app");
    assert_eq!(run_at, dmg_at + 1);
    assert!(
        smoke_steps[run_at].contains("apps/desktop/scripts/build.sh --smoke-only \"${apps[0]}\"")
    );
    // The label comes last, and only from here.
    let label_at = sat("Label the build");
    assert_eq!(label_at, smoke_steps.len() - 1, "the label is set last");
    assert!(smoke_steps[label_at].contains("echo \"label=release\" >> \"$GITHUB_OUTPUT\""));
    assert!(smoke.contains("      label: ${{ steps.label.outputs.label }}\n"));
    assert_eq!(workflow.matches("label=release").count(), 1);
    // smoke-signed uploads nothing: what ran the app hands nothing on.
    assert!(!smoke.contains("upload-artifact"));

    // Whatever runs the app runs without environment and secrets.
    for (job, body) in &jobs {
        let runs_app = code_lines(body)
            .iter()
            .any(|l| l.contains("--smoke-only") || l.contains("--smoke-test"));
        if runs_app {
            assert!(
                code_lines(body)
                    .iter()
                    .all(|l| !l.contains("secrets.") && !l.trim_start().starts_with("environment:")),
                "{job} runs the app beside secrets"
            );
        }
    }

    // Downstream: attestation and manifest signing take sign's artifacts,
    // check them against sign's hash, and run only on smoke-signed's label.
    let attest = &jobs["attest"];
    assert!(attest.contains("    needs: [build, sign, smoke-signed]\n"));
    assert!(attest.contains(
        "(inputs.kind == 'release' && needs.sign.result == 'success' && needs.smoke-signed.result == 'success' && needs.smoke-signed.outputs.label == 'release')"
    ));
    assert!(attest.contains(
        "(inputs.kind == 'development' && needs.sign.result == 'skipped' && needs.smoke-signed.result == 'skipped')"
    ));
    assert!(!attest.contains("pattern:"));
    let attest_steps = job_steps(attest);
    let aat = |name: &str| step_index(&attest_steps, name);
    let pin = &attest_steps[aat("Check the signed build against job sign's checksum")];
    assert!(pin.contains("        if: inputs.kind == 'release'\n"));
    assert!(pin.contains("SIGNED_SHA256SUMS: ${{ needs.sign.outputs.sha256sums_sha256 }}\n"));
    assert!(pin.contains("echo \"$SIGNED_SHA256SUMS  dist/SHA256SUMS\" | sha256sum --check"));
    let files_at = aat("Verify the checksums before attesting");
    assert!(attest_steps[files_at].contains("sha256sum --check SHA256SUMS"));
    let attest_at = attest_steps
        .iter()
        .position(|s| s.contains("actions/attest-build-provenance@"))
        .unwrap();
    let publish_at = attest_steps
        .iter()
        .position(|s| s.contains("name: offtray-macos-arm64-release\n"))
        .expect("attest publishes the release artifact");
    assert!(aat("Check the signed build against job sign's checksum") < files_at);
    assert!(files_at < attest_at && attest_at < publish_at);
    assert!(attest_steps[publish_at].contains("        if: inputs.kind == 'release'\n"));
    // Only build (development) and attest (release) name artifacts
    // offtray-macos-arm64-*.
    for (job, body) in &jobs {
        if body.contains("name: offtray-macos-arm64-") {
            assert!(job == "build" || job == "attest", "{job}");
        }
    }
    assert!(
        build.contains(
            "name: offtray-macos-arm64-UNSIGNED-LOCAL-DEVELOPMENT-NOT-FOR-DISTRIBUTION\n"
        )
    );
    assert!(!build.contains("name: offtray-macos-arm64-release"));

    let manifest = &jobs["sign-manifest"];
    assert!(manifest.contains("    needs: [sign, smoke-signed, release-sign-tool]\n"));
    assert!(manifest.contains(
        "    if: github.ref_type == 'tag' && needs.smoke-signed.outputs.label == 'release'\n"
    ));
    assert!(manifest.contains("      LABEL: ${{ needs.smoke-signed.outputs.label }}\n"));
    assert!(!manifest.contains("pattern:"));
    assert!(manifest.contains("          name: signed-release-build\n"));
    let manifest_steps = job_steps(manifest);
    let mverify =
        &manifest_steps[step_index(&manifest_steps, "Verify the checksums before signing")];
    let pinned = mverify
        .find("echo \"$SIGNED_SHA256SUMS  dist/SHA256SUMS\" | sha256sum --check")
        .unwrap();
    let files = mverify.find("sha256sum --check SHA256SUMS").unwrap();
    assert!(pinned < files);
    assert!(mverify.contains("SIGNED_SHA256SUMS: ${{ needs.sign.outputs.sha256sums_sha256 }}\n"));
    assert!(!workflow.contains("needs.build.outputs.label"));
}

/// build.sh --sign-only and --smoke-only run no build tool, and --sign-only
/// never signs a release without notarizing it.
#[test]
fn build_script_sign_only_mode_builds_nothing() {
    let script = read("apps/desktop/scripts/build.sh");
    assert!(script.contains(
        "    [ -n \"$identity\" ] || { echo \"build: --sign-only needs APPLE_SIGNING_IDENTITY\" >&2; exit 64; }\n    [ -n \"$notary_method\" ] ||\n      notary_fail \"--sign-only needs a notarization method: a release build is never signed without being notarized.\"\n"
    ));
    assert!(
        script.contains("--unsigned-release takes no signing identity and no notarization method")
    );
    // The branch that builds is the `else` of the sign-only check; the
    // smoke-only mode has exited before either.
    let branch = script
        .find("\nif [ \"$mode\" = sign-only ]; then\n")
        .unwrap();
    let else_at = branch + script[branch..].find("\nelse\n").unwrap();
    let fi_at = else_at + script[else_at..].find("\nfi\n").unwrap();
    let smoke_exit = script
        .find("if [ \"$mode\" = smoke-only ]; then\n  smoke_test \"$(cd \"$input_app\" && pwd -P)\"\n  exit 0\nfi\n")
        .unwrap();
    assert!(smoke_exit < branch);
    let mut offset = 0;
    for line in script.lines() {
        let start = offset;
        offset += line.len() + 1;
        if line.trim_start().starts_with('#') {
            continue;
        }
        for tool in [
            "rustc ",
            "cargo ",
            "pnpm ",
            "tauri build",
            "prepare-sidecar.sh",
            "build-release.sh",
        ] {
            if line.contains(tool) {
                assert!(
                    start > else_at && start < fi_at,
                    "build.sh runs {tool} outside the build branch: {line}"
                );
            }
        }
    }
    // The input of --sign-only is this project's release-stamped app.
    let sign_only = &script[branch..else_at];
    assert!(sign_only.contains("[ \"$(plist \"$built\" OfftrayBuildKind)\" = release ]"));
    assert!(sign_only.contains("CFBundleIdentifier"));
    // --sign-only leaves the smoke test to --smoke-only.
    assert!(script.contains("if [ \"$smoke\" = 1 ] && [ \"$mode\" != sign-only ]; then"));
}
