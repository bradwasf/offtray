//! Worst-case timings of the sanitizer and the MIME parser on multi-megabyte
//! pathological input. The bounds are loose enough for debug builds; run
//! `cargo test --release -p offtray-mail --test perf -- --nocapture` for the
//! numbers recorded in the README.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

mod common;

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use common::{BASE_HEADERS, b64, find_violations, load_fixture};
use offtray_mail::mime::{MimeLimits, parse_message};
use offtray_mail::sanitize::{SanitizeEmailOptions, sanitize_email_html};

const BUDGET: Duration = Duration::from_secs(30);

fn pathological_html() -> Vec<(&'static str, String)> {
    let distinct: String = (0..200_000).fold(String::new(), |mut s, i| {
        let _ = write!(s, "<b class=c{i}>x");
        s
    });
    vec![
        ("800k nested <div>", "<div>".repeat(800_000)),
        (
            "misnested formatting",
            "<b><i><u><s>x</b></i></u></s>".repeat(140_000),
        ),
        ("200k formatting elements, distinct attributes", distinct),
        (
            "90k styled siblings",
            "<span style=\"color:red;font-size:12px;margin:0 auto\">x</span>".repeat(90_000),
        ),
        ("200k nested tables", "<table><tr><td>".repeat(200_000)),
        ("entity flood", "&amp;&lt;&#x41;&nbsp;".repeat(250_000)),
        ("800k unclosed <p>", "<p>a".repeat(800_000)),
        (
            "unclosed li/td soup",
            "<ul><li>a<li>b<table><tr><td>c<td>d".repeat(80_000),
        ),
        (
            "400k nested anchors",
            "<a href=\"https://example.com/\">".repeat(400_000),
        ),
        (
            "4 MB attribute",
            format!("<p title=\"{}\">x</p>", "a".repeat(3_900_000)),
        ),
        (
            "svg/math namespace churn",
            "<svg><math><mi><svg><foreignObject><p>".repeat(100_000),
        ),
        (
            "comment and CDATA flood",
            "<!-- x --><![CDATA[y]]><?z?>".repeat(150_000),
        ),
    ]
}

#[test]
fn pathological_html_is_sanitized_quickly() {
    let options = SanitizeEmailOptions::default();
    let mut worst = Duration::ZERO;
    for (name, html) in pathological_html() {
        let started = Instant::now();
        let out = sanitize_email_html(&html, &options);
        let elapsed = started.elapsed();
        worst = worst.max(elapsed);
        eprintln!(
            "sanitize {name}: {} bytes in {elapsed:?} (out {} bytes, truncated {}, degraded {})",
            html.len(),
            out.html.len(),
            out.truncated,
            out.degraded_to_text
        );
        assert!(elapsed < BUDGET, "{name}: {elapsed:?}");
        assert!(find_violations(&out.html, false).is_empty(), "{name}");
    }
    eprintln!("sanitize worst case: {worst:?}");
}

#[test]
fn every_corpus_sample_is_sanitized_quickly() {
    let pack = load_fixture("hostile-html.json");
    let options = SanitizeEmailOptions::default();
    let mut worst = (Duration::ZERO, String::new());
    for sample in pack["sanitizerCorpus"]["samples"].as_array().unwrap() {
        let html = sample["html"].as_str().unwrap();
        let started = Instant::now();
        let _ = sanitize_email_html(html, &options);
        let elapsed = started.elapsed();
        if elapsed > worst.0 {
            worst = (elapsed, sample["id"].as_str().unwrap().to_owned());
        }
    }
    eprintln!("corpus worst case: {:?} ({})", worst.0, worst.1);
    assert!(worst.0 < BUDGET);
}

fn message(content_type: &str, body: &str) -> Vec<u8> {
    let mut lines: Vec<String> = BASE_HEADERS.iter().map(|s| (*s).to_owned()).collect();
    lines.push(format!("Content-Type: {content_type}"));
    lines.push(String::new());
    lines.push(body.to_owned());
    lines.join("\r\n").into_bytes()
}

fn wrap76(data: &str) -> String {
    data.as_bytes()
        .chunks(76)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n")
}

#[test]
fn large_and_pathological_messages_parse_quickly() {
    let limits = MimeLimits::default();
    let attachment = wrap76(&b64(&vec![0x5a; 24 * 1024 * 1024]));
    let big_attachment = message(
        "multipart/mixed; boundary=\"b\"",
        &format!(
            "--b\r\nContent-Type: text/plain\r\n\r\nsee attached\r\n--b\r\nContent-Type: application/zip\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"scans.zip\"\r\n\r\n{attachment}\r\n--b--\r\n"
        ),
    );
    let mut parts = String::new();
    for i in 0..990 {
        let _ = write!(
            parts,
            "--p\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"f{i}.bin\"\r\n\r\ndata\r\n"
        );
    }
    parts.push_str("--p--\r\n");
    let many_parts = message("multipart/mixed; boundary=\"p\"", &parts);
    let html_body = message(
        "text/html; charset=utf-8",
        &"<div><p>Hello <b>world</b></p></div>".repeat(100_000),
    );
    let deep_html = message("text/html; charset=utf-8", &"<div>".repeat(800_000));
    let qp_flood = message(
        "text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable",
        &"=C3=A9=\r\n".repeat(400_000),
    );
    let headers_flood = {
        let mut raw: Vec<u8> = (0..20_000)
            .flat_map(|i| format!("X-Header-{i}: value {i}\r\n").into_bytes())
            .collect();
        raw.extend_from_slice(b"\r\nbody");
        raw
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("24 MiB base64 attachment", big_attachment),
        ("990 parts", many_parts),
        ("3.6 MB HTML body", html_body),
        ("4 MB deeply nested HTML body", deep_html),
        ("quoted-printable flood", qp_flood),
        ("20k header fields", headers_flood),
    ];
    let mut worst = Duration::ZERO;
    for (name, raw) in cases {
        let started = Instant::now();
        let result = parse_message(&raw, &limits);
        let elapsed = started.elapsed();
        worst = worst.max(elapsed);
        eprintln!(
            "parse {name}: {} bytes in {elapsed:?} ({})",
            raw.len(),
            match &result {
                Ok(m) => format!("{} attachments", m.attachments.len()),
                Err(e) => format!("error {e}"),
            }
        );
        assert!(elapsed < BUDGET, "{name}: {elapsed:?}");
    }
    for pack in [
        "edge.json",
        "demo-work.json",
        "demo-personal.json",
        "hostile-html.json",
    ] {
        let fixture = load_fixture(pack);
        for m in fixture["messages"].as_array().unwrap() {
            let raw = common::decode_raw(m);
            let started = Instant::now();
            let _ = parse_message(&raw, &limits);
            worst = worst.max(started.elapsed());
        }
    }
    eprintln!("parse worst case: {worst:?}");
}
