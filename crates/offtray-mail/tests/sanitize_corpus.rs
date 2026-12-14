//! The 167-sample sanitizer corpus and the 18 hostile messages of
//! `fixtures/hostile-html.json`, checked against the `sanitizerInvariants`
//! checklist with an independent re-parse of the output.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

mod common;

use std::time::{Duration, Instant};

use common::{
    decode_raw, find_violations, is_idempotent, is_parse_stable, load_fixture, loadable_urls,
    strings, text_of,
};
use offtray_contracts::domain::AttachmentPreview;
use offtray_mail::mime::{MimeLimits, parse_message};
use offtray_mail::sanitize::{
    InlineImages, SanitizeEmailOptions, sanitize_compose_html, sanitize_email_html,
};
use serde_json::Value;

/// Generous: debug builds of html5ever are slow. Release timings are
/// measured by `perf.rs`.
const PER_SAMPLE_BUDGET: Duration = Duration::from_secs(10);

fn corpus() -> Vec<Value> {
    load_fixture("hostile-html.json")["sanitizerCorpus"]["samples"]
        .as_array()
        .unwrap()
        .clone()
}

fn blocked() -> SanitizeEmailOptions<'static> {
    SanitizeEmailOptions::default()
}

fn remote() -> SanitizeEmailOptions<'static> {
    SanitizeEmailOptions {
        allow_remote_images: true,
        ..SanitizeEmailOptions::default()
    }
}

/// Checks one sample; returns the problems found.
fn check_sample(sample: &Value) -> Vec<String> {
    let id = sample["id"].as_str().unwrap();
    let html = sample["html"].as_str().unwrap();
    let mut problems = Vec::new();

    let started = Instant::now();
    let result = sanitize_email_html(html, &blocked());
    if started.elapsed() > PER_SAMPLE_BUDGET {
        problems.push(format!("{id}: took {:?}", started.elapsed()));
    }
    for v in find_violations(&result.html, false) {
        problems.push(format!("{id}: {v}"));
    }
    if result.degraded_to_text {
        problems.push(format!("{id}: degraded to text"));
    }
    if !is_parse_stable(&result.html) {
        problems.push(format!("{id}: not parse-stable"));
    }
    if !is_idempotent(&result.html, |h| sanitize_email_html(h, &blocked()).html) {
        problems.push(format!("{id}: not idempotent"));
    }
    let text = text_of(&result.html);
    for keep in strings(&sample["keepsText"]) {
        if !text.contains(&keep) {
            problems.push(format!("{id}: lost text {keep:?}"));
        }
    }
    for drop in strings(&sample["dropsText"]) {
        if text.contains(&drop) {
            problems.push(format!("{id}: kept text {drop:?}"));
        }
    }
    if let Some(expected) = sample["blockedRemote"].as_u64()
        && result.blocked_remote_images != expected
    {
        problems.push(format!(
            "{id}: blocked {} remote images, expected {expected}",
            result.blocked_remote_images
        ));
    }
    for url in loadable_urls(&result.html, &strings(&sample["urls"])) {
        problems.push(format!("{id}: loadable URL {url}"));
    }

    // Remote images allowed: only https may survive, still idempotent.
    let allowed = sanitize_email_html(html, &remote());
    for v in find_violations(&allowed.html, true) {
        problems.push(format!("{id} (remote allowed): {v}"));
    }
    if !is_idempotent(&allowed.html, |h| sanitize_email_html(h, &remote()).html) {
        problems.push(format!("{id} (remote allowed): not idempotent"));
    }

    // The compose profile neutralizes the same input and keeps no image.
    let compose = sanitize_compose_html(html);
    for v in find_violations(&compose, false) {
        problems.push(format!("{id} (compose): {v}"));
    }
    if compose.contains("<img") {
        problems.push(format!("{id} (compose): image kept"));
    }
    if sanitize_compose_html(&compose) != compose {
        problems.push(format!("{id} (compose): not idempotent"));
    }
    problems
}

#[test]
fn every_corpus_sample_satisfies_the_invariants() {
    let samples = corpus();
    assert_eq!(samples.len(), 167);
    let mut failures = Vec::new();
    let mut passed = 0usize;
    for sample in &samples {
        let problems = check_sample(sample);
        if problems.is_empty() {
            passed += 1;
        }
        failures.extend(problems);
    }
    eprintln!(
        "sanitizer corpus: {passed}/{} samples passed",
        samples.len()
    );
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_whole_corpus_at_once_leaves_no_url_bearing_construct() {
    let all: String = corpus()
        .iter()
        .map(|s| s["html"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let result = sanitize_email_html(&all, &blocked());
    assert_eq!(find_violations(&result.html, false), Vec::<String>::new());
    let lower = result.html.to_lowercase();
    for bad in [
        "javascript:",
        "vbscript:",
        "url(",
        "@import",
        "srcset",
        "background=",
    ] {
        assert!(!lower.contains(bad), "{bad}");
    }
}

fn hostile_messages() -> Vec<Value> {
    load_fixture("hostile-html.json")["messages"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn every_hostile_message_html_satisfies_the_invariants() {
    let messages = hostile_messages();
    assert_eq!(messages.len(), 18);
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for message in &messages {
        let id = message["id"].as_str().unwrap();
        let Some(html) = message["html"].as_str() else {
            continue;
        };
        checked += 1;
        let sentinels = strings(&message["sentinels"]);
        for (mode, options) in [("blocked", blocked()), ("remote", remote())] {
            let result = sanitize_email_html(html, &options);
            let remote_allowed = options.allow_remote_images;
            for v in find_violations(&result.html, remote_allowed) {
                failures.push(format!("{id} ({mode}): {v}"));
            }
            if !is_parse_stable(&result.html) {
                failures.push(format!("{id} ({mode}): not parse-stable"));
            }
            if !is_idempotent(&result.html, |h| sanitize_email_html(h, &options).html) {
                failures.push(format!("{id} ({mode}): not idempotent"));
            }
            if result.degraded_to_text {
                failures.push(format!("{id} ({mode}): degraded to text"));
            }
            if !remote_allowed {
                for url in loadable_urls(&result.html, &sentinels) {
                    failures.push(format!("{id}: sentinel left loadable: {url}"));
                }
            }
        }
    }
    eprintln!("hostile messages: {checked} HTML bodies checked");
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn hostile_messages_parse_and_their_bodies_sanitize_safely() {
    for message in hostile_messages() {
        let id = message["id"].as_str().unwrap();
        let raw = decode_raw(&message);
        let parsed =
            parse_message(&raw, &MimeLimits::default()).unwrap_or_else(|e| panic!("{id}: {e}"));
        if let Some(html) = &parsed.html {
            let options = SanitizeEmailOptions {
                inline_images: InlineImages::from_attachments(&parsed.attachments),
                ..SanitizeEmailOptions::default()
            };
            let result = sanitize_email_html(html, &options);
            assert_eq!(
                find_violations(&result.html, false),
                Vec::<String>::new(),
                "{id}"
            );
            let left = loadable_urls(&result.html, &strings(&message["sentinels"]));
            assert!(left.is_empty(), "{id}: sentinels left loadable: {left:?}");
        }
        // SVG and HTML attachments are never previewable.
        for attachment in &parsed.attachments {
            if attachment.mime_type.contains("svg") || attachment.mime_type.contains("html") {
                assert_eq!(attachment.preview, AttachmentPreview::None, "{id}");
            }
        }
    }
}
