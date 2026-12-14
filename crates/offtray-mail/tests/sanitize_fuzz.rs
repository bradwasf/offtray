//! Seeded property testing of the sanitizer: a mutator recombines the
//! fixture corpus, the hostile messages and attack tokens; every output must
//! satisfy the oracle, be parse-stable and idempotent, and be produced within
//! a time bound.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

mod common;

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use common::{Rng, find_violations, is_idempotent, is_parse_stable, load_fixture};
use offtray_mail::sanitize::{SanitizeEmailOptions, sanitize_compose_html, sanitize_email_html};

const TOKENS: &[&str] = &[
    "\u{a0}",
    "\u{a9}",
    "&nbsp;",
    "&copy;&amp;&#xa0;",
    "\u{100026}",
    "\u{1000a0}\u{1000a9}",
    "<",
    ">",
    "\"",
    "'",
    "`",
    "=",
    "/",
    "</",
    "/>",
    "<!--",
    "-->",
    "--!>",
    "<![CDATA[",
    "]]>",
    "<?",
    "?>",
    "javascript:",
    "JaVaScRiPt:",
    "java\tscript:",
    "&#x6A;",
    "&#106",
    "&colon;",
    "&lt;",
    "&gt;",
    "&amp;",
    "&quot;",
    "\u{0}",
    "\n",
    "\r",
    "\t",
    "\u{2028}",
    "\u{202e}",
    "\u{feff}",
    " ",
    "url(",
    "u\\72l(",
    "URL(",
    "expression(",
    "@import ",
    "position:fixed;",
    "z-index:9;",
    "style=",
    " onerror=alert(1) ",
    " onload=",
    " href=",
    " src=",
    " srcset=",
    " background=",
    " xlink:href=",
    " formaction=",
    "<svg>",
    "</svg>",
    "<math>",
    "</math>",
    "<mtext>",
    "<mglyph>",
    "<mi>",
    "<annotation-xml encoding=\"text/html\">",
    "<foreignObject>",
    "<style>",
    "</style>",
    "<script>",
    "</script>",
    "<noscript>",
    "</noscript>",
    "<template>",
    "<table>",
    "<tr>",
    "<td>",
    "</table>",
    "<a href=\"https://example.com/\">",
    "</a>",
    "<img src=x>",
    "<p>",
    "</p>",
    "<div>",
    "</div>",
    "<select>",
    "<textarea>",
    "<iframe>",
    "<object>",
    "<form>",
    "<base href=//evil.test>",
    "cid:",
    "data:image/png;base64,iVBORw0KGgo=",
    "https://tracker.test/p.gif",
    "//tracker.test/",
    "<blockquote>",
    "</blockquote>",
    "class=\"gmail_quote\"",
    "<xmp>",
    "<plaintext>",
    "<listing>",
    "data-offtray-quote=1",
    "data-offtray-blocked=remote",
    "<selectedcontent>",
    "<option>",
];

fn sources() -> Vec<String> {
    let pack = load_fixture("hostile-html.json");
    let mut out: Vec<String> = pack["sanitizerCorpus"]["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["html"].as_str().unwrap().to_owned())
        .collect();
    out.extend(
        pack["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["html"].as_str().map(str::to_owned)),
    );
    out
}

/// Byte offset of the `n`-th character boundary (clamped).
fn at_char(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(i, _)| i)
}

fn mutate(rng: &mut Rng, input: &str, others: &[String]) -> String {
    let mut s = input.to_owned();
    let steps = 1 + rng.below(6);
    for _ in 0..steps {
        let chars = s.chars().count();
        let at = at_char(&s, rng.below(chars + 1));
        match rng.below(10) {
            0 => s.insert_str(at, rng.pick(TOKENS)),
            1 => {
                let end = at_char(&s[at..], rng.below(12)) + at;
                s.replace_range(at..end, "");
            }
            2 => {
                let end = at_char(&s[at..], rng.below(40)) + at;
                let piece = s[at..end].repeat(1 + rng.below(4));
                s.insert_str(at, &piece);
            }
            3 => {
                let other = rng.pick(others);
                let from = at_char(other, rng.below(other.chars().count()));
                let to = at_char(&other[from..], rng.below(120)) + from;
                s.insert_str(at, &other[from..to]);
            }
            4 => {
                let end = at_char(&s[at..], rng.below(20)) + at;
                let flipped: String = s[at..end]
                    .chars()
                    .map(|c| {
                        if rng.below(2) == 0 {
                            c.to_ascii_uppercase()
                        } else {
                            c.to_ascii_lowercase()
                        }
                    })
                    .collect();
                s.replace_range(at..end, &flipped);
            }
            5 => {
                let c = char::from_u32(u32::try_from(rng.below(0x80)).unwrap()).unwrap();
                s.insert(at, c);
            }
            7 => {
                // Attribute inflation: a tag (or a stray run inside whatever
                // context `at` is in) with up to 1,500 attributes.
                let count = 200 + rng.below(1_300);
                let style = rng.below(4);
                let mut run = if rng.below(2) == 0 {
                    "<p".to_owned()
                } else {
                    String::new()
                };
                for i in 0..count {
                    let _ = match style {
                        0 => write!(run, " a{i}"),
                        1 => write!(run, " a{i}='>'"),
                        2 => write!(run, " a{i}=\"<x y z>\""),
                        _ => write!(run, "/a{i}"),
                    };
                }
                if rng.below(3) > 0 {
                    run.push('>');
                }
                s.insert_str(at, &run);
            }
            8 => {
                // Duplicate an attribute-looking piece hundreds of times.
                let end = at_char(&s[at..], 1 + rng.below(12)) + at;
                let piece = format!(" {}", &s[at..end]);
                let repeated = piece.repeat(256 + rng.below(800));
                s.insert_str(at, &repeated);
            }
            _ => {
                let pair = format!("{}{}", rng.pick(TOKENS), rng.pick(TOKENS));
                s.insert_str(at, &pair);
            }
        }
    }
    if s.len() > 40_000 {
        s.truncate(at_char(&s, 40_000).min(s.len()));
        while !s.is_char_boundary(s.len()) {
            s.pop();
        }
    }
    s
}

#[test]
fn mutated_inputs_keep_every_invariant() {
    const SEED: u32 = 0x5eed_2026;
    const ITERATIONS: usize = 3_000;
    let others = sources();
    let mut rng = Rng::new(SEED);
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut degraded = 0usize;
    let mut truncated = 0usize;
    for i in 0..ITERATIONS {
        let base = rng.pick(&others).clone();
        let base: String = base.chars().take(5_000).collect();
        let input = mutate(&mut rng, &base, &others);
        let allow_remote = rng.below(10) < 3;
        let options = SanitizeEmailOptions {
            allow_remote_images: allow_remote,
            ..SanitizeEmailOptions::default()
        };
        let context = format!("iteration {i} (seed {SEED:#x}): {input:?}");
        let t0 = Instant::now();
        let out = sanitize_email_html(&input, &options);
        let elapsed = t0.elapsed();
        slowest = slowest.max(elapsed);
        assert!(elapsed < Duration::from_secs(5), "{context}: {elapsed:?}");
        assert_eq!(
            find_violations(&out.html, allow_remote),
            Vec::<String>::new(),
            "{context}"
        );
        assert!(is_parse_stable(&out.html), "{context}");
        assert!(
            is_idempotent(&out.html, |h| sanitize_email_html(h, &options).html),
            "{context}"
        );
        degraded += usize::from(out.degraded_to_text);
        truncated += usize::from(out.truncated);
        if i % 4 == 0 {
            let compose = sanitize_compose_html(&input);
            assert_eq!(
                find_violations(&compose, false),
                Vec::<String>::new(),
                "{context}"
            );
            assert_eq!(sanitize_compose_html(&compose), compose, "{context}");
        }
    }
    eprintln!(
        "sanitizer fuzz: {ITERATIONS} mutated inputs passed in {:?} (slowest {slowest:?}, {degraded} degraded to text, {truncated} cut by a limit)",
        started.elapsed()
    );
}

#[test]
fn pathological_generated_markup_terminates_quickly() {
    let mut rng = Rng::new(0x5eed_2027);
    let tags = [
        "div",
        "b",
        "i",
        "a",
        "table",
        "td",
        "p",
        "font",
        "span",
        "blockquote",
        "svg",
        "math",
    ];
    for _ in 0..4 {
        let mut html = String::new();
        while html.len() < 400_000 {
            let tag = rng.pick(&tags);
            if rng.below(10) < 8 {
                let _ = write!(html, "<{tag} style=\"color:red\">");
            } else {
                let _ = write!(html, "</{}>", rng.pick(&tags));
            }
        }
        let started = Instant::now();
        let out = sanitize_email_html(&html, &SanitizeEmailOptions::default());
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(find_violations(&out.html, false), Vec::<String>::new());
    }
}
