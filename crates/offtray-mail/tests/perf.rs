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

/* ------------------------------------------------ single-construct amplifiers */

fn repeat_with(n: usize, f: impl Fn(usize) -> String) -> String {
    (0..n).fold(String::new(), |mut s, i| {
        s.push_str(&f(i));
        s
    })
}

fn attributes(n: usize) -> String {
    repeat_with(n, |i| format!("a{i:x} "))
}

/// Inputs of 2-5 MB (one of 16 MB) built around one expensive construct each,
/// including the security review's attribute flood (finding F-04).
#[allow(clippy::too_many_lines)]
fn amplifiers() -> Vec<(&'static str, String)> {
    vec![
        (
            "400,000 attributes on one tag (F-04)",
            format!("<p {}>x</p>", attributes(400_000)),
        ),
        (
            "400,000 attributes on an end tag",
            format!("<p>x</p {}>", attributes(400_000)),
        ),
        (
            "400,000 attributes, unterminated tag",
            format!("<p {}", attributes(400_000)),
        ),
        (
            "300,000 attributes with quoted '>'",
            format!("<p {}>x", repeat_with(300_000, |i| format!("a{i:x}='>' "))),
        ),
        (
            "400,000 attributes hidden in <style>",
            format!("<style><p {}></style>x", attributes(400_000)),
        ),
        (
            "256 attributes on each of 4,000 tags",
            repeat_with(4_000, |_| format!("<p {}>x</p>", attributes(256))),
        ),
        (
            "400,000 duplicate attributes",
            format!("<p {}>x</p>", "a ".repeat(400_000)),
        ),
        (
            "one 4 MB attribute value",
            format!("<p title=\"{}\">x</p>", "a".repeat(4_000_000)),
        ),
        (
            "one 3 MB attribute name",
            format!("<p {}=1>x</p>", "a".repeat(3_000_000)),
        ),
        (
            "300,000 declarations in one style",
            format!("<p style=\"{}\">x</p>", "color:red;".repeat(300_000)),
        ),
        (
            "500,000 entities in one attribute",
            format!("<p title=\"{}\">x</p>", "&amp;".repeat(500_000)),
        ),
        (
            "3.7 MB srcset",
            format!(
                "<img src=x srcset=\"{}\">",
                "https://e.test/a.png 1x, ".repeat(150_000)
            ),
        ),
        (
            "3 MB class",
            format!("<p class=\"{}\">x</p>", "c ".repeat(1_500_000)),
        ),
        (
            "adoption agency <b>x<p>y</b>",
            "<b>x<p>y</b>z</p>".repeat(200_000),
        ),
        (
            "nested <a><b><a>",
            "<a href=\"https://e.test/\"><b><a>".repeat(150_000),
        ),
        (
            "400,000 unclosed <a>",
            "<a href=\"https://e.test/\">x".repeat(150_000),
        ),
        ("800,000 unclosed <b>", "<b>x".repeat(800_000)),
        (
            "400,000 unclosed <table> (foster parenting)",
            "<table>x".repeat(400_000),
        ),
        (
            "150,000 distinct <b> reconstructed",
            repeat_with(150_000, |i| format!("<p><b class=c{i}>x</p>")),
        ),
        (
            "120 formatting elements reconstructed 450,000 times",
            format!(
                "<p>{}</p>{}",
                repeat_with(120, |i| format!("<b class=c{i}>")),
                "<p>x</p>".repeat(450_000)
            ),
        ),
        (
            "700,000 table cells",
            format!("<table><tr>{}", "<td>x".repeat(700_000)),
        ),
        (
            "3,000 <body> tags with 250 attributes",
            repeat_with(3_000, |i| {
                format!("<body {}>", repeat_with(250, |j| format!("a{i}x{j} ")))
            }),
        ),
        (
            "formatting elements with 250 varying attributes (16 MB)",
            repeat_with(10_000, |i| {
                format!("<b {} z{i}>x", repeat_with(250, |j| format!("a{j}=1 ")))
            }),
        ),
        (
            "formatting-element churn",
            "<b><i><u><s><font><big><small><tt><em><strong><nobr><code>".repeat(60_000),
        ),
    ]
}

fn html_message(html: &str) -> Vec<u8> {
    format!(
        "From: a@example.com\r\nMessage-ID: <x@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n"
    )
    .into_bytes()
}

/// Release builds must finish each input (parse with text derivation +
/// snippet + reader sanitizer + compose sanitizer, each timed) within 2 s.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-only timing: cargo test --release -p offtray-mail --test perf -- --nocapture"
)]
fn single_construct_amplifiers_finish_in_bounded_time() {
    let bound = Duration::from_secs(2);
    let limits = MimeLimits::default();
    let mut worst = Duration::ZERO;
    for (name, html) in amplifiers() {
        let raw = html_message(&html);
        let started = Instant::now();
        let parsed = parse_message(&raw, &limits);
        let parse = started.elapsed();
        let started = Instant::now();
        if let Ok(p) = &parsed {
            let _ = offtray_mail::mime::make_snippet(p.text.as_deref(), p.html.as_deref(), 200);
        }
        let snippet = started.elapsed();
        let started = Instant::now();
        let safe = sanitize_email_html(&html, &SanitizeEmailOptions::default());
        let sanitize = started.elapsed();
        let started = Instant::now();
        let _ = offtray_mail::sanitize::sanitize_compose_html(&html);
        let compose = started.elapsed();
        eprintln!(
            "{name}: {} bytes; parse {parse:?}, snippet {snippet:?}, sanitize {sanitize:?}, compose {compose:?}",
            html.len()
        );
        assert!(parsed.is_ok(), "{name}");
        assert!(find_violations(&safe.html, false).is_empty(), "{name}");
        for (step, took) in [
            ("parse", parse),
            ("snippet", snippet),
            ("sanitize", sanitize),
            ("compose", compose),
        ] {
            assert!(took < bound, "{name}: {step} took {took:?}");
            worst = worst.max(took);
        }
    }
    eprintln!("amplifiers worst case: {worst:?}");
}

/// The review's reproduction at all three sizes, in every build (debug
/// bound 20 s, release 2 s; before the fix the 400,000 case took 26 s in
/// release).
#[test]
fn the_attribute_flood_of_finding_f04_is_bounded() {
    let bound = if cfg!(debug_assertions) {
        Duration::from_secs(20)
    } else {
        Duration::from_secs(2)
    };
    for n in [100_000, 200_000, 400_000] {
        let html = format!("<p {}>x</p>", attributes(n));
        let raw = html_message(&html);
        let started = Instant::now();
        let parsed = parse_message(&raw, &MimeLimits::default()).unwrap();
        let _ =
            offtray_mail::mime::make_snippet(parsed.text.as_deref(), parsed.html.as_deref(), 200);
        let parse = started.elapsed();
        let started = Instant::now();
        let safe = sanitize_email_html(&html, &SanitizeEmailOptions::default());
        let sanitize = started.elapsed();
        eprintln!("F-04 {n} attributes: parse+snippet {parse:?}, sanitize {sanitize:?}");
        assert!(
            parse < bound && sanitize < bound,
            "{n}: {parse:?} / {sanitize:?}"
        );
        assert_eq!(safe.html, "<p>x</p>");
        assert!(safe.truncated);
        assert_eq!(parsed.text.as_deref(), Some("x"));
    }
}

#[test]
fn the_sanitizer_time_budget_stops_work() {
    let options = SanitizeEmailOptions {
        limits: offtray_mail::sanitize::SanitizeLimits {
            time_budget: Duration::ZERO,
            ..offtray_mail::sanitize::SanitizeLimits::default()
        },
        ..SanitizeEmailOptions::default()
    };
    let html = "<p>x</p>".repeat(100_000);
    let started = Instant::now();
    let out = sanitize_email_html(&html, &options);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(out.html, "");
    assert!(out.truncated && out.degraded_to_text);
}

/* ---------------------------------------------- text-heavy serialization */

fn text_message(content_type: &str, body: &str) -> Vec<u8> {
    format!(
        "From: a@example.com\r\nMessage-ID: <x@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: {content_type}\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

/// Text that html5ever's serializer escapes with a rescan per character
/// (`&`, U+0080-U+00BF) and other escaping-heavy inputs (review F-10).
#[allow(clippy::too_many_lines)]
fn text_amplifiers() -> Vec<(&'static str, &'static str, String)> {
    let html = "text/html; charset=utf-8";
    let plain = "text/plain; charset=utf-8";
    let latin: String = (0x80u32..=0xbf).filter_map(char::from_u32).collect();
    vec![
        ("3.9 million `&` (F-10)", html, "&".repeat(3_900_000)),
        ("1.5 million U+00A0 (F-10)", html, "\u{a0}".repeat(1_500_000)),
        ("800,000 `&nbsp;`", html, "&nbsp;".repeat(800_000)),
        ("1.5 million `< `", html, "< ".repeat(1_500_000)),
        ("3 million `>`", html, ">".repeat(3_000_000)),
        ("3 million `\"`", html, "\"".repeat(3_000_000)),
        ("mixed entities", html, "&amp;&lt;&gt;&quot;&#169;&nbsp;&copy;x".repeat(100_000)),
        ("1.5 million U+0080-U+00BF", html, latin.repeat(25_000)),
        ("one 4 MB text node, `a&` alternating", html, "a&".repeat(2_000_000)),
        ("800,000 tiny text nodes", html, "&<br>".repeat(800_000)),
        ("4,000 `alt` of 1,024 `&`", html, format!("<img alt=\"{}\">", "&".repeat(1_024)).repeat(4_000)),
        ("3,000 `title` of 1,024 U+00A0", html, format!("<p title=\"{}\">x</p>", "\u{a0}".repeat(1_024)).repeat(3_000)),
        ("1,000 links with 2,000 `&` in the query", html, format!("<a href=\"https://e.test/?{}\">x</a>", "a&".repeat(2_000)).repeat(1_000)),
        ("20,000 styles with `&` in font names", html, "<p style=\"font-family:'a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a&a'\">x</p>".repeat(20_000)),
        ("plain text: 3.9 million `&`", plain, "&".repeat(3_900_000)),
        ("plain text: 1.5 million U+00A0", plain, "\u{a0}".repeat(1_500_000)),
        ("plain text: 1.5 million U+0080-U+00BF", plain, latin.repeat(25_000)),
        ("plain text: 2 million `<>` lines", plain, "<>\n".repeat(1_000_000)),
    ]
}

fn quote_source<'a>(
    parsed: &'a offtray_mail::mime::ParsedMessage<'_>,
) -> offtray_mail::sanitize::QuoteSource<'a> {
    offtray_mail::sanitize::QuoteSource {
        from: parsed.headers.from.first(),
        date: None,
        subject: &parsed.headers.subject,
        to: &parsed.headers.to,
        cc: &parsed.headers.cc,
        text: parsed.text.as_deref(),
        html: parsed.html.as_deref(),
    }
}

/// Release builds must finish each step within 2 s: parse (text derived from
/// HTML), snippet, reader sanitizer, compose sanitizer and reply quoting.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-only timing: cargo test --release -p offtray-mail --test perf -- --nocapture"
)]
fn text_heavy_amplifiers_finish_in_bounded_time() {
    let bound = Duration::from_secs(2);
    let limits = MimeLimits::default();
    let mut worst = Duration::ZERO;
    for (name, content_type, body) in text_amplifiers() {
        let raw = text_message(content_type, &body);
        let started = Instant::now();
        let parsed = parse_message(&raw, &limits).unwrap();
        let parse = started.elapsed();
        let started = Instant::now();
        let _ =
            offtray_mail::mime::make_snippet(parsed.text.as_deref(), parsed.html.as_deref(), 200);
        let snippet = started.elapsed();
        let started = Instant::now();
        let safe = sanitize_email_html(
            parsed.html.as_deref().unwrap_or(&body),
            &SanitizeEmailOptions::default(),
        );
        let sanitize = started.elapsed();
        let started = Instant::now();
        let _ = offtray_mail::sanitize::sanitize_compose_html(&body);
        let compose = started.elapsed();
        let started = Instant::now();
        let quoted = offtray_mail::sanitize::quote_for_reply(
            &quote_source(&parsed),
            offtray_mail::sanitize::QuoteKind::Reply,
            "UTC",
            500_000,
        );
        let quote = started.elapsed();
        eprintln!(
            "{name}: {} bytes; parse {parse:?}, snippet {snippet:?}, sanitize {sanitize:?}, compose {compose:?}, quote {quote:?} (out {} bytes, truncated {}, degraded {})",
            body.len(),
            safe.html.len(),
            safe.truncated,
            safe.degraded_to_text
        );
        assert!(
            !safe.html.is_empty() || body.trim().is_empty(),
            "{name}: out of time"
        );
        assert!(find_violations(&quoted.html, false).is_empty(), "{name}");
        for (step, took) in [
            ("parse", parse),
            ("snippet", snippet),
            ("sanitize", sanitize),
            ("compose", compose),
            ("quote", quote),
        ] {
            assert!(took < bound, "{name}: {step} took {took:?}");
            worst = worst.max(took);
        }
    }
    eprintln!("text amplifiers worst case: {worst:?}");
}

/// The review's two F-10 cases in every build (debug bound 30 s, release
/// 2 s; before the fix: 212 s and 63 s).
#[test]
fn the_serializer_cases_of_finding_f10_are_bounded() {
    let bound = if cfg!(debug_assertions) {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(2)
    };
    // The sanitizer's own time budget (5 s by default) is a different
    // safeguard with its own test; a slow debug build on a shared runner can
    // spend more than that here. Give the budget the same bound as the test,
    // so this test measures the serializer and not the machine.
    let options = SanitizeEmailOptions {
        limits: offtray_mail::sanitize::SanitizeLimits {
            time_budget: bound,
            ..offtray_mail::sanitize::SanitizeLimits::default()
        },
        ..SanitizeEmailOptions::default()
    };
    let amps = "&".repeat(3_900_000);
    let started = Instant::now();
    let safe = sanitize_email_html(&amps, &options);
    let elapsed = started.elapsed();
    eprintln!("F-10 3.9 million `&`: sanitize {elapsed:?}");
    assert!(elapsed < bound, "{elapsed:?}");
    // 19.5 MB escaped is over the 8 MiB output cap: bounded escaped text.
    assert!(!safe.html.is_empty() && safe.html.len() <= 8 * 1024 * 1024);
    assert!(safe.html.starts_with("&amp;&amp;"));
    let raw = text_message("text/html; charset=utf-8", &"\u{a0}".repeat(1_500_000));
    let started = Instant::now();
    let parsed = parse_message(&raw, &MimeLimits::default()).unwrap();
    let safe = sanitize_email_html(parsed.html.as_deref().unwrap(), &options);
    let elapsed = started.elapsed();
    eprintln!("F-10 1.5 million U+00A0 message: parse + sanitize {elapsed:?}");
    assert!(elapsed < bound, "{elapsed:?}");
    // 9 MB as `&nbsp;` is over the 8 MiB output cap: the fallback keeps
    // the text, which is only white space here.
    assert!(safe.html.len() <= 8 * 1024 * 1024);
    // Under the cap the same text survives the full pipeline unchanged.
    let nbsp = format!("x{}x", "\u{a0}".repeat(1_000_000));
    let started = Instant::now();
    let safe = sanitize_email_html(&nbsp, &options);
    let elapsed = started.elapsed();
    eprintln!("F-10 1 million U+00A0 under the cap: sanitize {elapsed:?}");
    assert!(elapsed < bound, "{elapsed:?}");
    assert!(!safe.degraded_to_text && !safe.truncated);
    assert_eq!(safe.html.len(), 2 + 1_000_000 * 6);
}
