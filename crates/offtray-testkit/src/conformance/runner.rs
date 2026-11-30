//! A small libtest-compatible runner for `harness = false` test targets, so
//! every case is reported individually and inapplicable cases show up as
//! `ignored, <reason>` instead of passing silently.
//!
//! Understands the usual `cargo test` arguments: name filters, `--exact`,
//! `--skip`, `--list`, `--ignored`, `--include-ignored`, `-q`/`--quiet`;
//! others (`--nocapture`, `--test-threads`, `--color`, ...) are accepted and
//! ignored. Cases run one after another on a multi-threaded Tokio runtime,
//! each with a timeout; a panic or timeout fails only that case.

use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use super::cases::{CaseOutcome, cases, run_case};
use super::harness::ConformanceHarness;

/// Wall-clock limit of one case.
pub const CASE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // one per command-line flag
struct Args {
    filters: Vec<String>,
    skip: Vec<String>,
    exact: bool,
    list: bool,
    ignored_only: bool,
    include_ignored: bool,
    quiet: bool,
}

fn parse_args(raw: impl Iterator<Item = String>) -> Args {
    let mut args = Args::default();
    let mut it = raw.skip(1).peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--exact" => args.exact = true,
            "--list" => args.list = true,
            "--ignored" => args.ignored_only = true,
            "--include-ignored" => args.include_ignored = true,
            "-q" | "--quiet" => args.quiet = true,
            "--skip" => args.skip.extend(it.next()),
            "--test-threads" | "--color" | "--format" | "-Z" | "--logfile" | "--report-time"
            | "--shuffle-seed" => {
                if it.peek().is_some_and(|n| !n.starts_with('-')) {
                    it.next();
                }
            }
            s if s.starts_with('-') => {}
            s => args.filters.push(s.to_owned()),
        }
    }
    args
}

impl Args {
    fn selected(&self, name: &str) -> bool {
        let matches = |f: &String| {
            if self.exact {
                name == f
            } else {
                name.contains(f.as_str())
            }
        };
        (self.filters.is_empty() || self.filters.iter().any(matches))
            && !self.skip.iter().any(|s| name.contains(s.as_str()))
    }
}

/// Runs every case against every harness; the `main` of a conformance test
/// target. Prefer the [`conformance_main!`](crate::conformance_main) macro.
pub fn run_main(harnesses: &[Arc<dyn ConformanceHarness>]) -> ExitCode {
    let args = parse_args(std::env::args());
    let mut out = std::io::stdout().lock();
    let all = cases();
    let mut plan = Vec::new();
    for h in harnesses {
        for case in &all {
            let name = format!("{}::{}", h.name(), case.id);
            if args.selected(&name) {
                plan.push((Arc::clone(h), *case, name));
            }
        }
    }
    let filtered_out = harnesses.len() * all.len() - plan.len();
    if args.list {
        for (_, _, name) in &plan {
            let _ = writeln!(out, "{name}: test");
        }
        return ExitCode::SUCCESS;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(out, "cannot start a Tokio runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let _ = writeln!(out, "\nrunning {} tests", plan.len());
    let started = std::time::Instant::now();
    let (mut passed, mut ignored) = (0usize, 0usize);
    let mut failures: Vec<(String, String)> = Vec::new();
    for (harness, case, name) in plan {
        let caps = harness.capabilities();
        let features = harness.features();
        let skip = case.requirement.skip_reason(&caps, &features);
        let run_it = match (&skip, args.ignored_only, args.include_ignored) {
            (Some(_), false, false) => false,
            (None, true, _) => {
                continue;
            }
            _ => true,
        };
        if !run_it {
            ignored += 1;
            let reason = skip.unwrap_or_default();
            let _ = writeln!(out, "test {name} ... ignored, {reason}");
            continue;
        }
        let _ = write!(out, "test {name} ... ");
        let _ = out.flush();
        let task = runtime.spawn(async move { run_case(harness.as_ref(), &case).await });
        let outcome = runtime.block_on(async {
            match tokio::time::timeout(CASE_TIMEOUT, task).await {
                Err(_) => CaseOutcome::Failed(format!("timed out after {CASE_TIMEOUT:?}")),
                Ok(Err(e)) => CaseOutcome::Failed(format!("panicked: {e}")),
                Ok(Ok(o)) => o,
            }
        });
        match outcome {
            CaseOutcome::Passed => {
                passed += 1;
                let _ = writeln!(out, "ok");
            }
            CaseOutcome::Skipped(reason) => {
                ignored += 1;
                let _ = writeln!(out, "ignored, {reason}");
            }
            CaseOutcome::Failed(msg) => {
                let _ = writeln!(out, "FAILED");
                failures.push((name, msg));
            }
        }
    }
    runtime.shutdown_timeout(Duration::from_secs(1));
    if !failures.is_empty() {
        let _ = writeln!(out, "\nfailures:\n");
        for (name, msg) in &failures {
            let _ = writeln!(out, "---- {name} ----\n{msg}\n");
        }
        let _ = writeln!(out, "failures:");
        for (name, _) in &failures {
            let _ = writeln!(out, "    {name}");
        }
    }
    let status = if failures.is_empty() { "ok" } else { "FAILED" };
    let _ = writeln!(
        out,
        "\ntest result: {status}. {passed} passed; {} failed; {ignored} ignored; 0 measured; {filtered_out} filtered out; finished in {:.2}s\n",
        failures.len(),
        started.elapsed().as_secs_f64()
    );
    if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
