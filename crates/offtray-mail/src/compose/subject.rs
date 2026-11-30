//! Reply/forward subject prefixes, tolerant of localized variants and
//! counters (`RE[2]:`, `AW:`, `SV:`, `Antw:`, `回复：` ...), without stacking.

use std::sync::LazyLock;

use regex::Regex;

const REPLY_WORDS: &[&str] = &[
    "re", "aw", "antw", "antwort", "sv", "vs", "r", "rif", "res", "odp", "ynt", "atb", "vá", "ref",
    "回复", "回覆", "答复", "返信",
];
const FORWARD_WORDS: &[&str] = &[
    "fwd", "fw", "wg", "tr", "rv", "enc", "vb", "doorst", "pd", "trs", "fs", "i", "转发", "轉寄",
    "転送",
];

fn prefix_pattern(words: &[&str]) -> Option<Regex> {
    let mut sorted: Vec<&str> = words.to_vec();
    sorted.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    let alternatives = sorted
        .iter()
        .map(|w| regex::escape(w))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!(
        r"(?i)^\s*(?:{alternatives})\s*(?:\[\d{{1,4}}\]|\(\d{{1,4}}\))?\s*[:：]\s*"
    ))
    .ok()
}

static REPLY_PREFIX: LazyLock<Option<Regex>> = LazyLock::new(|| prefix_pattern(REPLY_WORDS));
static FORWARD_PREFIX: LazyLock<Option<Regex>> = LazyLock::new(|| prefix_pattern(FORWARD_WORDS));

fn strip_one(value: &str, pattern: &LazyLock<Option<Regex>>) -> Option<usize> {
    pattern
        .as_ref()?
        .find(value)
        .map(|m| m.end())
        .filter(|&end| end > 0)
}

fn strip_prefixes<'s>(subject: &'s str, pattern: &LazyLock<Option<Regex>>) -> &'s str {
    let mut current = subject.trim();
    for _ in 0..50 {
        match strip_one(current, pattern) {
            Some(end) => current = &current[end..],
            None => break,
        }
    }
    current
}

fn single_line(subject: &str) -> String {
    subject.replace(['\r', '\n'], " ")
}

/// `Re: <subject>` without stacking reply prefixes (localized ones included).
pub fn reply_subject(subject: &str) -> String {
    let line = single_line(subject);
    format!("Re: {}", strip_prefixes(&line, &REPLY_PREFIX))
        .trim_end()
        .to_owned()
}

/// `Fwd: <subject>` without stacking forward prefixes (localized ones included).
pub fn forward_subject(subject: &str) -> String {
    let line = single_line(subject);
    format!("Fwd: {}", strip_prefixes(&line, &FORWARD_PREFIX))
        .trim_end()
        .to_owned()
}

/// The subject with every leading reply and forward prefix removed.
pub fn base_subject(subject: &str) -> String {
    let mut current = subject;
    for _ in 0..50 {
        let next = match strip_one(current, &REPLY_PREFIX)
            .or_else(|| strip_one(current, &FORWARD_PREFIX))
        {
            Some(end) => &current[end..],
            None => break,
        };
        current = next;
    }
    current.trim().to_owned()
}
