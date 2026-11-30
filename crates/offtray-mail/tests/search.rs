//! Search query parsing.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod common;

use common::Rng;
use offtray_contracts::Instant;
use offtray_contracts::search::{SearchFilter, SearchPlacement};
use offtray_mail::search::{
    InterpretedFilter, SearchLimits, parse_search_query, parse_search_query_with,
};
use proptest::prelude::*;

#[allow(clippy::unnecessary_wraps)]
fn at(iso: &str) -> Option<Instant> {
    Some(Instant::parse(iso).unwrap())
}

fn filter(key: &str, value: &str) -> InterpretedFilter {
    InterpretedFilter {
        key: key.to_owned(),
        value: value.to_owned(),
    }
}

#[test]
fn parses_free_text_phrases_and_every_supported_filter() {
    let r = parse_search_query(
        r#"budget "quarterly report" from:ann@example.com to:"Team Lead" subject:Plans has:attachment is:unread is:starred in:done after:2026-01-01 before:2026-02-01"#,
        "Europe/Berlin",
    );
    assert_eq!(
        r.filter,
        SearchFilter {
            text: vec!["budget".to_owned(), "quarterly report".to_owned()],
            from: vec!["ann@example.com".to_owned()],
            to: vec!["Team Lead".to_owned()],
            subject: vec!["Plans".to_owned()],
            has_attachment: Some(true),
            unread: Some(true),
            starred: Some(true),
            placement: Some(SearchPlacement::Archive),
            after: at("2025-12-31T23:00:00Z"),
            before: at("2026-01-31T23:00:00Z"),
        }
    );
    assert_eq!(r.interpreted.text, r#"budget "quarterly report""#);
    assert_eq!(
        r.interpreted.filters,
        [
            filter("from", "ann@example.com"),
            filter("to", "Team Lead"),
            filter("subject", "Plans"),
            filter("has", "attachment"),
            filter("is", "unread"),
            filter("is", "starred"),
            filter("in", "archive"),
            filter("after", "2026-01-01"),
            filter("before", "2026-02-01"),
        ]
    );
    assert!(r.warnings.is_empty());
}

#[test]
fn maps_spam_to_junk_and_accepts_case_insensitive_keys() {
    let r = parse_search_query("IN:Spam IS:READ", "UTC");
    assert_eq!(r.filter.placement, Some(SearchPlacement::Junk));
    assert_eq!(r.filter.unread, Some(false));
    for (name, placement) in [
        ("inbox", SearchPlacement::Inbox),
        ("archive", SearchPlacement::Archive),
        ("sent", SearchPlacement::Sent),
        ("drafts", SearchPlacement::Drafts),
        ("trash", SearchPlacement::Trash),
        ("junk", SearchPlacement::Junk),
    ] {
        assert_eq!(
            parse_search_query(&format!("in:{name}"), "UTC")
                .filter
                .placement,
            Some(placement)
        );
    }
}

#[test]
fn interprets_dates_in_the_owners_timezone_across_dst() {
    let ny = "America/New_York";
    assert_eq!(
        parse_search_query("after:2026-03-08", ny).filter.after,
        at("2026-03-08T05:00:00Z")
    );
    assert_eq!(
        parse_search_query("after:2026-03-09", ny).filter.after,
        at("2026-03-09T04:00:00Z")
    );
    assert_eq!(
        parse_search_query("before:2026-01-01", "UTC").filter.before,
        at("2026-01-01T00:00:00Z")
    );
    // Lord Howe at +11:00 in January; Kolkata +05:30 all year.
    assert_eq!(
        parse_search_query("after:2026-01-15", "Australia/Lord_Howe")
            .filter
            .after,
        at("2026-01-14T13:00:00Z")
    );
    assert_eq!(
        parse_search_query("after:2026-07-01", "Asia/Kolkata")
            .filter
            .after,
        at("2026-06-30T18:30:00Z")
    );
}

#[test]
fn turns_unknown_filters_into_text_with_a_warning() {
    let r = parse_search_query("label:work https://example.com/x", "UTC");
    assert_eq!(r.filter.text, ["label:work", "https://example.com/x"]);
    assert_eq!(
        r.warnings,
        [r#"Unknown filter "label:" was searched as text"#]
    );
}

#[test]
fn ignores_malformed_values_of_known_filters_with_warnings() {
    let r = parse_search_query(
        "is:banana in:nowhere has:pdf after:2026-02-30 before:yesterday from: x",
        "UTC",
    );
    assert_eq!(r.filter.unread, None);
    assert_eq!(r.filter.starred, None);
    assert_eq!(r.filter.placement, None);
    assert_eq!(r.filter.has_attachment, None);
    assert_eq!(r.filter.after, None);
    assert_eq!(r.filter.before, None);
    assert!(r.filter.from.is_empty());
    assert_eq!(r.filter.text, ["x"]);
    assert_eq!(r.warnings.len(), 6);
}

#[test]
fn ignores_negated_terms_instead_of_searching_the_opposite() {
    let r = parse_search_query("report -draft", "UTC");
    assert_eq!(r.filter.text, ["report"]);
    assert!(r.warnings[0].contains("not supported"));
}

#[test]
fn warns_about_conflicts_and_impossible_ranges() {
    let r = parse_search_query(
        "is:read is:unread in:inbox in:trash after:2026-05-01 before:2026-04-01",
        "UTC",
    );
    assert_eq!(r.filter.unread, Some(true));
    assert_eq!(r.filter.placement, Some(SearchPlacement::Trash));
    assert_eq!(r.warnings.len(), 3);
}

#[test]
fn handles_unclosed_quotes() {
    let r = parse_search_query(r#"hello "unfinished phrase"#, "UTC");
    assert_eq!(r.filter.text, ["hello", "unfinished phrase"]);
    assert_eq!(r.warnings.len(), 1);
    assert_eq!(
        parse_search_query(r#"from:"Ann"#, "UTC").filter.from,
        ["Ann"]
    );
}

#[test]
fn bounds_query_length_term_count_and_term_length() {
    let long = parse_search_query(&"a".repeat(5_000), "UTC");
    assert_eq!(long.filter.text[0].chars().count(), 128);
    assert!(long.warnings[0].contains("512"));
    let many: Vec<String> = (0..100).map(|i| format!("t{i}")).collect();
    assert_eq!(
        parse_search_query(&many.join(" "), "UTC").filter.text.len(),
        32
    );
    let tight = parse_search_query_with(
        "abcdef ghijkl",
        "UTC",
        SearchLimits {
            max_length: 100,
            max_terms: 1,
            max_term_length: 3,
        },
    );
    assert_eq!(tight.filter.text, ["abc"]);
}

#[test]
fn falls_back_to_utc_for_an_unknown_timezone() {
    let r = parse_search_query("after:2026-01-01", "Mars/Olympus");
    assert_eq!(r.filter.after, at("2026-01-01T00:00:00Z"));
    assert_eq!(r.warnings.len(), 1);
}

#[test]
fn builds_no_query_syntax_and_removes_controls() {
    let r = parse_search_query("x' OR 1=1 -- \"a\u{0}b\" \u{202e}", "UTC");
    // `--` reads as a negated term and is ignored with a warning.
    assert_eq!(r.filter.text, ["x'", "OR", "1=1", "a b", "\u{202e}"]);
    assert_eq!(r.warnings.len(), 1);
}

#[test]
fn never_panics_on_arbitrary_input_seeded() {
    let alphabet = [
        "a",
        " ",
        "\"",
        ":",
        "from",
        "in",
        "is",
        "after",
        "-",
        "\u{0}",
        "\n",
        "\u{202e}",
        "😀",
        "2026-01-01",
        "has",
        "\\",
        "'",
        "(",
        ")",
        "OR",
        "before:",
        "é",
    ];
    let mut rng = Rng::new(99);
    for _ in 0..5_000 {
        let mut q = String::new();
        for _ in 0..rng.below(60) {
            q.push_str(rng.pick(&alphabet));
        }
        let r = parse_search_query(&q, "Australia/Lord_Howe");
        for t in &r.filter.text {
            assert!(!t.chars().any(char::is_control), "{q:?}");
            assert!(t.chars().count() <= 128);
        }
        assert!(r.filter.text.len() <= 32);
    }
}

proptest! {
    #[test]
    fn never_panics_and_stays_bounded(q in ".{0,700}", tz in "[A-Za-z/_]{0,20}") {
        let r = parse_search_query(&q, &tz);
        prop_assert!(r.filter.text.len() + r.filter.from.len() + r.filter.to.len() + r.filter.subject.len() <= 32);
        for t in r.filter.text.iter().chain(&r.filter.from).chain(&r.filter.to).chain(&r.filter.subject) {
            prop_assert!(!t.is_empty() && t.chars().count() <= 128);
            prop_assert!(!t.chars().any(char::is_control));
        }
    }
}
