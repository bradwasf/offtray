//! The sanitizer's internal stand-in code points (U+100026 and
//! U+100080-U+1000BF, used around the ammonia stage) cannot be driven by a
//! sender, whatever way they reach the parsed tree: literal characters,
//! decimal or hex character references in text and attribute values, or
//! MIME transfer and header decoding (review note I-11). Each one must end
//! up exactly as a literal U+FFFD would, never as `&`, U+00A0 or another
//! U+0080-U+00BF character.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use offtray_mail::mime::{MimeLimits, parse_message};
use offtray_mail::sanitize::{
    QuoteKind, QuoteSource, SanitizeEmailOptions, quote_for_reply, sanitize_compose_html,
    sanitize_email_html,
};
use proptest::prelude::*;

/// The 65 reserved code points.
fn reserved() -> Vec<char> {
    std::iter::once(0x10_0026)
        .chain(0x10_0080..=0x10_00bf)
        .filter_map(char::from_u32)
        .collect()
}

fn is_reserved(c: char) -> bool {
    matches!(u32::from(c), 0x10_0026 | 0x10_0080..=0x10_00bf)
}

/// Every way of writing `c` that the HTML parser decodes to it.
fn spellings(c: char) -> Vec<String> {
    let code = u32::from(c);
    vec![
        c.to_string(),
        format!("&#{code};"),
        format!("&#x{code:x};"),
        format!("&#X{code:X};"),
        format!("&#x000{code:x};"),
        format!("&#0{code};"),
    ]
}

/// The contexts a sender controls: text, `alt`, `title`, `href`, plus a
/// few more validated attributes and an unquoted value.
fn contexts(value: &str) -> Vec<String> {
    vec![
        format!("<p>a{value}b</p>"),
        format!("<pre>{value}{value}</pre>"),
        format!(r#"<img alt="a{value}b" src="https://example.com/i.png" width="10">"#),
        format!(r#"<p title="a{value}b">t</p>"#),
        format!("<span title=a{value}b>t</span>"),
        format!(r#"<a href="https://example.com/?q=a{value}b&amp;r=1">l</a>"#),
        format!(r#"<a href="https://example.com/{value}">l</a>"#),
        format!(r#"<font face="a{value}b">f</font>"#),
        format!(r#"<p style="font-family:'a{value}b'">s</p>"#),
        format!("<table><tr><td>{value}lt;img{value}gt;</td></tr></table>"),
    ]
}

/// Reader (remote images blocked and allowed), compose and quote outputs.
fn outputs(html: &str) -> Vec<String> {
    let allow = SanitizeEmailOptions {
        allow_remote_images: true,
        ..SanitizeEmailOptions::default()
    };
    let source = QuoteSource {
        from: None,
        date: None,
        subject: "s",
        to: &[],
        cc: &[],
        text: None,
        html: Some(html),
    };
    vec![
        sanitize_email_html(html, &SanitizeEmailOptions::default()).html,
        sanitize_email_html(html, &allow).html,
        sanitize_compose_html(html),
        quote_for_reply(&source, QuoteKind::Reply, "UTC", 10_000).html,
        quote_for_reply(&source, QuoteKind::Forward, "UTC", 10_000).html,
    ]
}

fn assert_no_stand_in_effect(output: &str, context: &str) {
    assert!(!output.contains(is_reserved), "{context}: {output}");
    assert!(!output.contains("&nbsp;"), "{context}: {output}");
    assert!(
        !output.contains(|c| ('\u{80}'..='\u{bf}').contains(&c)),
        "{context}: {output}"
    );
    assert!(!output.contains("%C2%"), "{context}: {output}");
    // The only `&amp;` the contexts contain literally is the one in the
    // query string.
    let amps = output.matches("&amp;").count();
    let allowed = output.matches("&amp;r=1").count();
    assert_eq!(amps, allowed, "{context}: {output}");
}

#[test]
fn references_to_every_reserved_code_point_act_as_u_fffd() {
    let expected: Vec<Vec<String>> = contexts("\u{fffd}").iter().map(|h| outputs(h)).collect();
    for c in reserved() {
        for spelling in spellings(c) {
            for (index, html) in contexts(&spelling).iter().enumerate() {
                let got = outputs(html);
                for output in &got {
                    assert_no_stand_in_effect(output, html);
                }
                assert_eq!(got, expected[index], "{html}");
            }
        }
    }
}

#[test]
fn the_text_and_title_contexts_show_u_fffd() {
    let out = sanitize_email_html(
        r#"<p title="&#x100026;">&#1048614;lt;b&#x1000a0;</p>"#,
        &SanitizeEmailOptions::default(),
    )
    .html;
    assert_eq!(
        out, "<p title=\"\u{fffd}\">\u{fffd}lt;b\u{fffd}</p>",
        "{out}"
    );
    let compose = sanitize_compose_html(r#"<a href="https://example.com/?q=&#x1000a9;">x</a>"#);
    assert!(compose.contains("q=%EF%BF%BD"), "{compose}");
}

/// Stand-ins that arrive through MIME decoding (quoted-printable and base64
/// UTF-8 bodies, an RFC 2047 subject quoted into a forward).
#[test]
fn stand_ins_from_mime_decoding_act_as_u_fffd() {
    // U+100026 is F4 80 80 A6 in UTF-8, U+1000A0 is F4 80 82 A0.
    let qp = "From: a@example.com\r\nSubject: =?UTF-8?B?ePSAgKZ5?=\r\nMIME-Version: 1.0\r\n\
              Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
              <p title=3D\"=F4=80=80=A6\">=F4=80=80=A6lt;i=F4=80=82=A0</p>\r\n";
    let b64 = "From: a@example.com\r\nMIME-Version: 1.0\r\n\
               Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n\
               PHA+9ICApmx0O2n0gIKgPC9wPg==\r\n";
    for raw in [qp, b64] {
        let parsed = parse_message(raw.as_bytes(), &MimeLimits::default()).unwrap();
        let html = parsed.html.as_deref().unwrap();
        assert!(html.contains('\u{100026}'), "decoded body: {html:?}");
        for output in outputs(html) {
            assert_no_stand_in_effect(&output, html);
            assert!(output.contains("\u{fffd}lt;i\u{fffd}"), "{output}");
        }
        let source = QuoteSource {
            from: parsed.headers.from.first(),
            date: None,
            subject: &parsed.headers.subject,
            to: &parsed.headers.to,
            cc: &parsed.headers.cc,
            text: parsed.text.as_deref(),
            html: parsed.html.as_deref(),
        };
        let forward = quote_for_reply(&source, QuoteKind::Forward, "UTC", 10_000).html;
        assert_no_stand_in_effect(&forward, raw);
    }
    let parsed = parse_message(qp.as_bytes(), &MimeLimits::default()).unwrap();
    assert!(parsed.headers.subject.contains('\u{100026}'));
}

const FILLER: &[&str] = &[
    "<p>",
    "</p>",
    "<b>",
    "</b>",
    "<br>",
    "<pre>",
    "<table><td>",
    "<blockquote>",
    "<a href=\"https://example.com/?q=",
    "<a href=",
    "\">",
    "</a>",
    "<img alt=\"",
    "<img src=\"https://example.com/i.png\" alt=",
    "<p title=\"",
    "<span title=",
    "<font face=\"",
    "<p lang=\"",
    "<p style=\"font-family:'",
    "<style>",
    "</style>",
    "<textarea>",
    "<svg><title>",
    "<!--",
    "-->",
    "<",
    ">",
    "\"",
    "'",
    "=",
    "/",
    " ",
    "\n",
    "x",
    "lt;",
    "&amp;",
    "&nbsp;",
    "&copy;",
    "\u{a0}",
    "\u{a9}",
    "&lt;",
];

/// One token: filler, or a reserved code point in one of its spellings.
#[derive(Debug, Clone)]
enum Token {
    Filler(usize),
    Reserved { index: usize, spelling: usize },
}

fn token() -> impl Strategy<Value = Token> {
    prop_oneof![
        (0..FILLER.len()).prop_map(Token::Filler),
        (0..65usize, 0..6usize).prop_map(|(index, spelling)| Token::Reserved { index, spelling }),
    ]
}

/// The input, and the same input with every reserved code point written as
/// a literal U+FFFD.
fn render(tokens: &[Token]) -> (String, String) {
    let reserved = reserved();
    let mut input = String::new();
    let mut baseline = String::new();
    for token in tokens {
        match token {
            Token::Filler(i) => {
                input.push_str(FILLER[*i]);
                baseline.push_str(FILLER[*i]);
            }
            Token::Reserved { index, spelling } => {
                input.push_str(&spellings(reserved[*index])[*spelling]);
                baseline.push('\u{fffd}');
            }
        }
    }
    (input, baseline)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// For arbitrary markup, a reserved code point in the decoded input
    /// changes the output exactly as U+FFFD does: it never becomes `&`,
    /// U+00A0 or another U+0080-U+00BF character the input did not contain
    /// literally, and never survives itself.
    #[test]
    fn reserved_code_points_never_drive_the_stand_ins(
        tokens in prop::collection::vec(token(), 0..40)
    ) {
        let (input, baseline) = render(&tokens);
        let got = outputs(&input);
        for output in &got {
            prop_assert!(!output.contains(is_reserved), "{input:?} -> {output:?}");
        }
        prop_assert_eq!(got, outputs(&baseline), "{:?}", input);
    }
}
