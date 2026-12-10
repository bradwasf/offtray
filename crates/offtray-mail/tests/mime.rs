//! MIME parsing: structure, encodings, identifiers, limits, hostile and
//! malformed input, and every fixture pack.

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

use common::{BASE_HEADERS, PNG, Rng, b64, crlf, decode_raw, load_fixture, simple_message};
use offtray_contracts::domain::{AttachmentPreview, EmailAddress};
use offtray_contracts::provider::ProviderMessageFlags;
use offtray_mail::mime::{
    HtmlToTextOptions, MailParseError, MimeLimits, ProviderMessageEnvelope, classify_attachment,
    extract_provider_headers, extract_provider_message, html_to_text, make_snippet,
    normalize_message_id, parse_message, parse_message_id_list, parse_message_with_clock,
    sanitize_filename, sanitize_filename_with,
};
use offtray_mail::sanitize::{InlineImages, SanitizeEmailOptions, sanitize_email_html};

fn addr(address: &str, name: Option<&str>) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: address.to_owned(),
    }
}

fn utf8(lines: &[&str]) -> Vec<u8> {
    crlf(lines).into_bytes()
}

fn with_base(rest: &[&str]) -> Vec<u8> {
    let mut lines: Vec<&str> = BASE_HEADERS.to_vec();
    lines.extend_from_slice(rest);
    utf8(&lines)
}

fn ms(iso: &str) -> offtray_contracts::Instant {
    offtray_contracts::Instant::parse(iso).unwrap()
}

/// Parses and keeps only the (owned) headers.
fn headers_of(raw: &[u8]) -> offtray_mail::mime::ParsedHeaders {
    parse_message(raw, &MimeLimits::default()).unwrap().headers
}

fn expect_error(raw: &[u8], limits: &MimeLimits, expected: MailParseError) {
    assert_eq!(parse_message(raw, limits).unwrap_err(), expected);
}

/* -------------------------------------------------------------- structure */

#[test]
fn parses_multipart_alternative_with_text_and_html() {
    let raw = with_base(&[
        "Content-Type: multipart/alternative; boundary=\"b1\"",
        "",
        "--b1",
        "Content-Type: text/plain; charset=utf-8",
        "",
        "Plain body",
        "--b1",
        "Content-Type: text/html; charset=utf-8",
        "",
        "<p>HTML <b>body</b></p>",
        "--b1--",
        "",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert_eq!(m.text.as_deref().map(str::trim), Some("Plain body"));
    assert!(m.html.as_deref().unwrap().contains("<b>body</b>"));
    assert!(!m.text_from_html);
    assert!(m.attachments.is_empty());
    assert_eq!(m.headers.subject, "Hello");
    assert_eq!(
        m.headers.from,
        [addr("ann@example.com", Some("Ann Example"))]
    );
    assert_eq!(m.headers.date, Some(ms("2026-01-06T09:00:00Z")));
    assert_eq!(m.size_bytes, raw.len());
}

#[test]
fn parses_multipart_related_with_an_inline_image_the_sanitizer_embeds() {
    let png = b64(PNG);
    let raw = with_base(&[
        "Content-Type: multipart/related; boundary=\"rel\"",
        "",
        "--rel",
        "Content-Type: text/html; charset=utf-8",
        "",
        "<p>Logo: <img src=\"cid:logo@example.com\" alt=\"logo\"></p>",
        "--rel",
        "Content-Type: image/png",
        "Content-Transfer-Encoding: base64",
        "Content-ID: <logo@example.com>",
        "Content-Disposition: inline; filename=\"logo.png\"",
        "",
        &png,
        "--rel--",
        "",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert_eq!(m.attachments.len(), 1);
    let att = &m.attachments[0];
    assert_eq!(att.filename, "logo.png");
    assert_eq!(att.mime_type, "image/png");
    assert_eq!(att.content_id.as_deref(), Some("logo@example.com"));
    assert!(att.inline);
    assert_eq!(att.preview, AttachmentPreview::Image);
    assert_eq!(att.size_bytes, PNG.len() as u64);
    assert_eq!(&*att.content, PNG);
    assert!(m.text.as_deref().unwrap().contains("Logo:"));
    assert!(m.text_from_html);
    let safe = sanitize_email_html(
        m.html.as_deref().unwrap(),
        &SanitizeEmailOptions {
            inline_images: InlineImages::from_attachments(&m.attachments),
            ..SanitizeEmailOptions::default()
        },
    );
    assert!(safe.html.contains("src=\"data:image/png;base64,"));
}

#[test]
fn borrows_attachment_content_that_needs_no_decoding() {
    let raw = with_base(&[
        "Content-Type: multipart/mixed; boundary=\"mx\"",
        "",
        "--mx",
        "Content-Type: text/plain",
        "",
        "body",
        "--mx",
        "Content-Type: application/octet-stream",
        "Content-Disposition: attachment; filename=\"a.bin\"",
        "",
        "plain bytes",
        "--mx--",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert!(matches!(
        m.attachments[0].content,
        std::borrow::Cow::Borrowed(_)
    ));
    assert_eq!(&*m.attachments[0].content, b"plain bytes");
}

#[test]
fn decodes_rfc2047_encoded_words_in_subject_and_names() {
    let raw = utf8(&[
        "From: =?utf-8?q?J=C3=BCrgen_M=C3=BCller?= <jm@example.com>",
        "To: =?iso-8859-1?q?Fran=E7oise?= <fr@example.org>, \"Plain\" <p@example.org>",
        "Subject: =?utf-8?b?w4RwZmVsIHVuZCBCaXJuZW4g8J+NjQ==?=",
        "Message-ID: <rfc2047@example.com>",
        "Content-Type: text/plain; charset=utf-8",
        "",
        "x",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert_eq!(m.headers.subject, "Äpfel und Birnen 🍍");
    assert_eq!(
        m.headers.from[0],
        addr("jm@example.com", Some("Jürgen Müller"))
    );
    let names: Vec<Option<&str>> = m.headers.to.iter().map(|a| a.name.as_deref()).collect();
    assert_eq!(names, [Some("Françoise"), Some("Plain")]);
}

#[test]
fn decodes_rfc2231_filenames_with_continuations_and_sanitizes_them() {
    let pdf = b64(b"%PDF-1.7\n%synthetic\n");
    let raw = with_base(&[
        "Content-Type: multipart/mixed; boundary=\"mx\"",
        "",
        "--mx",
        "Content-Type: text/plain; charset=utf-8",
        "",
        "See attached.",
        "--mx",
        "Content-Type: application/pdf",
        "Content-Transfer-Encoding: base64",
        "Content-Disposition: attachment; filename*0*=utf-8''R%C3%A9sum%C3%A9%20;",
        " filename*1*=%E2%80%AE..%2F..%2Fevil%2Epdf",
        "",
        &pdf,
        "--mx--",
        "",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    let att = &m.attachments[0];
    assert_eq!(
        att.original_filename.as_deref(),
        Some("Résumé \u{202e}../../evil.pdf")
    );
    assert_eq!(att.filename, "Résumé .._.._evil.pdf");
    assert_eq!(att.preview, AttachmentPreview::Pdf);
    assert!(!att.inline);
}

#[test]
fn decodes_legacy_charsets() {
    let cases: [(&str, &[u8], &str); 5] = [
        ("iso-8859-1", b"Gr\xfc\xdfe aus K\xf6ln", "Grüße aus Köln"),
        ("koi8-r", &[0xf0, 0xd2, 0xc9, 0xd7, 0xc5, 0xd4], "Привет"),
        (
            "iso-2022-jp",
            &[
                0x1b, 0x24, 0x42, 0x24, 0x33, 0x24, 0x73, 0x24, 0x4b, 0x24, 0x41, 0x24, 0x4f, 0x1b,
                0x28, 0x42,
            ],
            "こんにちは",
        ),
        ("shift_jis", &[0x93, 0xfa, 0x96, 0x7b], "日本"),
        ("windows-1252", &[0x80, 0x20, 0x35], "€ 5"),
    ];
    for (charset, body, expected) in cases {
        let mut raw = with_base(&[
            &format!("Content-Type: text/plain; charset={charset}"),
            "",
            "",
        ]);
        raw.extend_from_slice(body);
        let m = parse_message(&raw, &MimeLimits::default()).unwrap();
        assert!(
            m.text.as_deref().unwrap().contains(expected),
            "{charset}: {:?}",
            m.text
        );
    }
}

#[test]
fn keeps_an_attached_message_as_a_non_previewable_attachment() {
    let inner = crlf(&[
        "From: Inner <inner@example.net>",
        "Subject: Inner",
        "Message-ID: <inner@example.net>",
        "",
        "Inner body",
    ]);
    let raw = with_base(&[
        "Content-Type: multipart/mixed; boundary=\"mx\"",
        "",
        "--mx",
        "Content-Type: text/plain; charset=utf-8",
        "",
        "Forwarding as attachment.",
        "--mx",
        "Content-Type: message/rfc822",
        "Content-Disposition: attachment",
        "",
        &inner,
        "--mx--",
        "",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert!(
        m.text
            .as_deref()
            .unwrap()
            .contains("Forwarding as attachment.")
    );
    assert!(!m.text.as_deref().unwrap().contains("Inner body"));
    let att = m
        .attachments
        .iter()
        .find(|a| a.mime_type == "message/rfc822")
        .unwrap();
    assert_eq!(att.filename, "attachment.eml");
    assert_eq!(att.preview, AttachmentPreview::None);
    assert!(String::from_utf8_lossy(&att.content).contains("Inner body"));
    assert_eq!(m.headers.message_id.as_deref(), Some("<msg-1@example.com>"));
}

#[test]
fn exposes_the_raw_header_block_and_delivery_headers() {
    let raw = simple_message(
        &[
            "Delivered-To: alias@example.org",
            "Delivered-To: owner@example.org",
            "X-Original-To: alias@example.org",
            "Envelope-To: owner@example.org",
        ],
        "body",
        "text/plain; charset=utf-8",
    );
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert!(
        m.raw_headers
            .starts_with("From: Ann Example <ann@example.com>\r\nTo: Owner")
    );
    assert!(m.raw_headers.contains("Envelope-To: owner@example.org"));
    assert!(!m.raw_headers.contains("body"));
    assert!(!m.raw_headers.ends_with('\n'));
    assert_eq!(
        m.headers.delivered_to,
        ["alias@example.org", "owner@example.org"]
    );
    assert_eq!(m.headers.x_original_to, ["alias@example.org"]);
    assert_eq!(m.headers.envelope_to, ["owner@example.org"]);
}

#[test]
fn flattens_address_groups_and_drops_entries_without_an_address() {
    let raw = utf8(&[
        "From: a@example.com",
        "To: Team: b@example.com, \"C\" <c@example.com>;, undisclosed-recipients:;",
        "Content-Type: text/plain",
        "",
        "x",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    let to: Vec<&str> = m.headers.to.iter().map(|a| a.address.as_str()).collect();
    assert_eq!(to, ["b@example.com", "c@example.com"]);
    assert_eq!(m.headers.from, [addr("a@example.com", None)]);
}

#[test]
fn strips_bidi_and_control_characters_from_display_names() {
    let name = b64("Bank\u{202e}Support\u{7}".as_bytes());
    let raw = utf8(&[
        &format!("From: =?utf-8?b?{name}?= <x@example.com>"),
        "Content-Type: text/plain",
        "",
        "x",
    ]);
    let m = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert_eq!(m.headers.from[0].name.as_deref(), Some("BankSupport"));
}

/* ---------------------------------------------------- identifiers, dates */

#[test]
fn handles_missing_message_id_and_date() {
    let h = headers_of(&utf8(&["From: a@example.com", "Subject: x", "", "body"]));
    assert_eq!(h.message_id, None);
    assert_eq!(h.date, None);
    assert!(h.references.is_empty());
    assert_eq!(h.in_reply_to, None);
}

#[test]
fn takes_the_first_of_duplicate_message_ids_and_flags_the_conflict() {
    let h = headers_of(&utf8(&[
        "Message-ID: <first@example.com>",
        "Message-ID: <second@example.com>",
        "",
        "x",
    ]));
    assert_eq!(h.message_id.as_deref(), Some("<first@example.com>"));
    assert!(h.message_id_conflict);
}

#[test]
fn rejects_garbage_message_ids_and_accepts_bare_ones() {
    assert_eq!(normalize_message_id("garbage"), None);
    assert_eq!(normalize_message_id("<>"), None);
    assert_eq!(normalize_message_id("<null@example.com>"), None);
    assert_eq!(normalize_message_id("<a b@example.com>"), None);
    assert_eq!(
        normalize_message_id(&format!("<{}@example.com>", "a".repeat(400))),
        None
    );
    assert_eq!(
        normalize_message_id("abc123@example.com").as_deref(),
        Some("<abc123@example.com>")
    );
    assert_eq!(
        normalize_message_id("  <Case.Kept@Example.COM> (comment)").as_deref(),
        Some("<Case.Kept@Example.COM>")
    );
}

#[test]
fn parses_references_removes_self_references_and_bounds_the_list() {
    let refs: Vec<String> = (0..300).map(|i| format!("<r{i}@example.com>")).collect();
    let references = format!(
        "References: {} <self@example.com> garbage <r5@example.com>",
        refs.join(" ")
    );
    let raw = utf8(&[
        "Message-ID: <self@example.com>",
        &references,
        "In-Reply-To: <self@example.com> <r299@example.com>",
        "",
        "x",
    ]);
    let limits = MimeLimits {
        max_references: 10,
        ..MimeLimits::default()
    };
    let m = parse_message(&raw, &limits).unwrap();
    assert_eq!(m.headers.references.len(), 10);
    assert_eq!(m.headers.references[0], "<r0@example.com>");
    assert_eq!(m.headers.references[9], "<r299@example.com>");
    assert!(
        !m.headers
            .references
            .contains(&"<self@example.com>".to_owned())
    );
    assert_eq!(m.headers.in_reply_to.as_deref(), Some("<r299@example.com>"));
    assert_eq!(
        parse_message_id_list("a@example.com b@example.com"),
        ["<a@example.com>", "<b@example.com>"]
    );
}

#[test]
fn treats_unparseable_or_implausible_dates_as_absent() {
    for date in [
        "not a date",
        "Mon, 32 Foo 99999 99:99:99 +9999",
        "Thu, 01 Jan 1800 00:00:00 +0000",
    ] {
        let h = headers_of(&utf8(&[&format!("Date: {date}"), "", "x"]));
        assert_eq!(h.date, None, "{date}");
    }
    let h = headers_of(&utf8(&[
        "Date: Tue, 1 Jul 2003 10:52:37 +0200 (CEST)",
        "",
        "x",
    ]));
    assert_eq!(h.date, Some(ms("2003-07-01T08:52:37Z")));
}

/* --------------------------------------------------- limits, malformed */

#[test]
fn rejects_oversized_raw_input() {
    let limits = MimeLimits {
        max_raw_bytes: 1024,
        ..MimeLimits::default()
    };
    expect_error(
        &simple_message(&[], &"x".repeat(2048), "text/plain"),
        &limits,
        MailParseError::TooLarge,
    );
}

#[test]
fn rejects_excessive_mime_nesting() {
    let depth = 40;
    let mut lines: Vec<String> = BASE_HEADERS.iter().map(|s| (*s).to_owned()).collect();
    lines.push("Content-Type: multipart/mixed; boundary=\"b0\"".to_owned());
    lines.push(String::new());
    for i in 0..depth {
        lines.push(format!("--b{i}"));
        lines.push(format!(
            "Content-Type: multipart/mixed; boundary=\"b{}\"",
            i + 1
        ));
        lines.push(String::new());
    }
    lines.push(format!("--b{depth}"));
    lines.extend([
        "Content-Type: text/plain".to_owned(),
        String::new(),
        "deep".to_owned(),
    ]);
    for i in (0..=depth).rev() {
        lines.push(format!("--b{i}--"));
    }
    let raw = lines.join("\r\n").into_bytes();
    let limits = MimeLimits {
        max_nesting_depth: 16,
        ..MimeLimits::default()
    };
    expect_error(&raw, &limits, MailParseError::NestingTooDeep);
    let deep_enough = MimeLimits {
        max_nesting_depth: 64,
        ..MimeLimits::default()
    };
    let m = parse_message(&raw, &deep_enough).unwrap();
    assert_eq!(m.text.as_deref(), Some("deep"));
}

#[test]
fn rejects_too_many_parts() {
    let mut lines: Vec<String> = BASE_HEADERS.iter().map(|s| (*s).to_owned()).collect();
    lines.push("Content-Type: multipart/mixed; boundary=\"p\"".to_owned());
    lines.push(String::new());
    for i in 0..120 {
        lines.extend([
            "--p".to_owned(),
            "Content-Type: text/plain".to_owned(),
            String::new(),
            format!("part {i}"),
        ]);
    }
    lines.push("--p--".to_owned());
    let limits = MimeLimits {
        max_parts: 50,
        ..MimeLimits::default()
    };
    expect_error(
        &lines.join("\r\n").into_bytes(),
        &limits,
        MailParseError::TooManyParts,
    );
}

#[test]
fn rejects_oversized_headers() {
    let junk = format!("X-Junk: {}", "a".repeat(300_000));
    let raw = with_base(&[&junk, "", "x"]);
    let limits = MimeLimits {
        max_header_bytes: 64 * 1024,
        ..MimeLimits::default()
    };
    expect_error(&raw, &limits, MailParseError::HeadersTooLarge);
}

#[test]
fn truncates_attachments_text_and_html_instead_of_failing() {
    let mut lines: Vec<String> = BASE_HEADERS.iter().map(|s| (*s).to_owned()).collect();
    lines.extend([
        "Content-Type: multipart/mixed; boundary=\"p\"".to_owned(),
        String::new(),
        "--p".to_owned(),
        "Content-Type: text/plain".to_owned(),
        String::new(),
        "x".repeat(5_000),
    ]);
    for i in 0..12 {
        lines.extend([
            "--p".to_owned(),
            "Content-Type: application/octet-stream".to_owned(),
            format!("Content-Disposition: attachment; filename=\"f{i}.bin\""),
            String::new(),
            "data".to_owned(),
        ]);
    }
    lines.push("--p--".to_owned());
    let limits = MimeLimits {
        max_attachments: 5,
        max_text_chars: 1_000,
        ..MimeLimits::default()
    };
    let raw = lines.join("\r\n").into_bytes();
    let m = parse_message(&raw, &limits).unwrap();
    assert_eq!(m.attachments.len(), 5);
    assert!(m.truncated.attachments);
    assert_eq!(m.text.as_deref().unwrap().chars().count(), 1_000);
    assert!(m.truncated.text);

    let html = simple_message(&[], &format!("<p>{}</p>", "y".repeat(5_000)), "text/html");
    let limits = MimeLimits {
        max_html_chars: 100,
        ..MimeLimits::default()
    };
    let m = parse_message(&html, &limits).unwrap();
    assert_eq!(m.html.as_deref().unwrap().chars().count(), 100);
    assert!(m.truncated.html);
}

#[test]
fn enforces_the_time_budget_between_phases_with_an_injected_clock() {
    let mut t = Duration::ZERO;
    let mut clock = || {
        t += Duration::from_secs(10);
        t
    };
    let limits = MimeLimits {
        time_budget: Duration::from_secs(5),
        ..MimeLimits::default()
    };
    assert_eq!(
        parse_message_with_clock(&simple_message(&[], "x", "text/plain"), &limits, &mut clock)
            .unwrap_err(),
        MailParseError::TimeBudgetExceeded
    );
}

#[test]
fn never_panics_on_garbage() {
    let mut rng = Rng::new(42);
    let random: Vec<u8> = (0..4096)
        .map(|_| u8::try_from(rng.below(256)).unwrap())
        .collect();
    let samples: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"\r\n\r\n".to_vec(),
        b"no headers at all".to_vec(),
        b"Content-Type: multipart/mixed; boundary=\"x\"\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nunterminated".to_vec(),
        b"Content-Type: multipart/mixed; boundary=\"\"\r\n\r\n--\r\n--".to_vec(),
        b"Content-Transfer-Encoding: base64\r\n\r\n!!!!not base64!!!!".to_vec(),
        b"Content-Type: text/plain; charset=x-unknown-charset\r\n\r\nbody".to_vec(),
        b"Content-Transfer-Encoding: quoted-printable\r\n\r\n=ZZ=\r\n=0".to_vec(),
        random,
        format!("Subject: {}\r\n\r\nx", "=?utf-8?b?!!?=".repeat(500)).into_bytes(),
        b"From: <<<@@@>>>, ,,, \"unterminated\r\nTo: ;;;\r\n\r\nx".to_vec(),
    ];
    for raw in samples {
        if let Ok(m) = parse_message(&raw, &MimeLimits::default()) {
            assert!(!m.raw_headers.contains('\0'));
        }
    }
}

#[test]
fn survives_seeded_mutations_of_a_valid_multipart_message() {
    let png = b64(PNG);
    let base = with_base(&[
        "Content-Type: multipart/mixed; boundary=\"mx\"",
        "",
        "--mx",
        "Content-Type: multipart/alternative; boundary=\"alt\"",
        "",
        "--alt",
        "Content-Type: text/plain; charset=utf-8",
        "Content-Transfer-Encoding: quoted-printable",
        "",
        "Hello =C3=A9",
        "--alt",
        "Content-Type: text/html; charset=utf-8",
        "",
        "<p>Hello</p>",
        "--alt--",
        "--mx",
        "Content-Type: image/png; name=\"a.png\"",
        "Content-Transfer-Encoding: base64",
        "",
        &png,
        "--mx--",
        "",
    ]);
    let mut rng = Rng::new(7);
    let started = Instant::now();
    for _ in 0..1_000 {
        let mut copy = base.clone();
        for _ in 0..=rng.below(8) {
            let at = rng.below(copy.len());
            match rng.below(3) {
                0 => copy[at] = u8::try_from(rng.below(256)).unwrap(),
                1 => {
                    let end = (at + rng.below(30)).min(copy.len());
                    copy.drain(at..end);
                }
                _ => {
                    let end = (at + rng.below(60)).min(copy.len());
                    let piece = copy[at..end].to_vec();
                    copy.splice(at..at, piece);
                }
            }
            if copy.is_empty() {
                break;
            }
        }
        // Either result is fine; a panic or hang is not.
        let _ = parse_message(&copy, &MimeLimits::default());
    }
    assert!(started.elapsed() < Duration::from_secs(60));
}

/* --------------------------------------------------- filenames, preview */

#[test]
fn sanitizes_filenames() {
    let cases = [
        ("../../etc/passwd", "_._etc_passwd"),
        ("..\\..\\boot.ini", "_.._boot.ini"),
        (".hidden", "hidden"),
        ("...", "attachment"),
        ("", "attachment"),
        ("   ", "attachment"),
        ("CON", "_CON"),
        ("con.txt", "_con.txt"),
        ("LPT1.doc", "_LPT1.doc"),
        ("report.pdf.", "report.pdf"),
        ("a\u{0}b\u{7}c.txt", "abc.txt"),
        ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
        ("zero\u{200b}width.txt", "zerowidth.txt"),
        ("what?<>|*:\".txt", "what_______.txt"),
        ("Cafe\u{301}.txt", "Café.txt"),
        ("multi\r\nline.txt", "multiline.txt"),
    ];
    for (input, expected) in cases {
        assert_eq!(sanitize_filename(Some(input)), expected, "{input:?}");
    }
    let long = sanitize_filename(Some(&format!("{}.pdf", "é".repeat(400))));
    assert!(long.len() <= 200);
    assert!(
        std::path::Path::new(&long)
            .extension()
            .is_some_and(|e| e == "pdf")
    );
    assert_eq!(
        sanitize_filename_with(None, "attachment.png", 200),
        "attachment.png"
    );
    assert_eq!(sanitize_filename_with(Some("/"), "", 200), "_");
    assert_eq!(
        sanitize_filename_with(Some("\u{202e}\u{200b}"), "..", 200),
        "attachment"
    );
}

#[test]
fn classifies_attachments_by_declared_type_and_magic_bytes() {
    let jpeg: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 0, 0x10];
    let gif: &[u8] = b"GIF89a....";
    let mut webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
    webp.truncate(16);
    let pdf: &[u8] = b"%PDF-1.4\n";
    let svg: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#;
    let html: &[u8] = b"<!DOCTYPE html><script>alert(1)</script>";
    let zip: &[u8] = &[0x50, 0x4b, 0x03, 0x04, 0, 0];
    let cases: Vec<(&str, &[u8], AttachmentPreview)> = vec![
        ("image/png", PNG, AttachmentPreview::Image),
        ("image/jpeg", jpeg, AttachmentPreview::Image),
        ("image/jpg", jpeg, AttachmentPreview::Image),
        ("IMAGE/GIF; name=x.gif", gif, AttachmentPreview::Image),
        ("image/webp", &webp, AttachmentPreview::Image),
        ("application/pdf", pdf, AttachmentPreview::Pdf),
        (
            "text/plain; charset=utf-8",
            "hello é".as_bytes(),
            AttachmentPreview::Text,
        ),
        ("image/png", jpeg, AttachmentPreview::None),
        ("image/png", svg, AttachmentPreview::None),
        ("image/svg+xml", svg, AttachmentPreview::None),
        ("text/html", html, AttachmentPreview::None),
        ("text/plain", html, AttachmentPreview::None),
        ("text/plain", zip, AttachmentPreview::None),
        ("text/plain", &[0x68, 0x00, 0x69], AttachmentPreview::None),
        ("text/plain", &[0xc3, 0x28], AttachmentPreview::None),
        ("text/plain", pdf, AttachmentPreview::None),
        ("application/pdf", html, AttachmentPreview::None),
        ("application/octet-stream", pdf, AttachmentPreview::None),
        ("application/zip", zip, AttachmentPreview::None),
        (
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            zip,
            AttachmentPreview::None,
        ),
        (
            "application/javascript",
            b"alert(1)",
            AttachmentPreview::None,
        ),
        ("image/bmp", b"BM....", AttachmentPreview::None),
        ("garbage", PNG, AttachmentPreview::None),
    ];
    for (mime_type, content, expected) in cases {
        assert_eq!(
            classify_attachment(mime_type, content),
            expected,
            "{mime_type}"
        );
    }
}

/* ------------------------------------------------------ text, snippets */

#[test]
fn html_to_text_renders_blocks_lists_and_breaks_and_drops_non_rendered_content() {
    let text = html_to_text(
        "<h1>Title</h1><p>Para <b>bold</b><br>next</p><ul><li>one</li><li>two</li></ul><script>alert(1)</script><style>p{}</style><pre>  keep\n  spaces</pre>",
        HtmlToTextOptions::default(),
    );
    assert_eq!(
        text,
        "Title\n\nPara bold\nnext\n\n- one\n- two\n\n  keep\n  spaces"
    );
}

#[test]
fn html_to_text_can_skip_quoted_history() {
    assert_eq!(
        html_to_text(
            r#"<p>Mine</p><div class="gmail_quote">On X wrote:<blockquote>Theirs</blockquote></div>"#,
            HtmlToTextOptions {
                skip_quotes: true,
                ..HtmlToTextOptions::default()
            }
        ),
        "Mine"
    );
}

#[test]
fn snippets_strip_preheader_padding_and_quoted_history() {
    let padding = "\u{200c}\u{a0}\u{34f} ".repeat(150);
    let text = format!("Big sale today{padding}now\n\nOn Mon, Ann wrote:\n> old");
    assert_eq!(make_snippet(Some(&text), None, 200), "Big sale today now");
    assert!(
        make_snippet(Some(&"word ".repeat(100)), None, 200)
            .chars()
            .count()
            <= 200
    );
    assert_eq!(
        make_snippet(Some("> quoted\nreal reply"), None, 200),
        "real reply"
    );
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let snippet = make_snippet(Some(&format!("{}{family}tail", "a".repeat(199))), None, 200);
    assert!(snippet.ends_with(family));
    assert_eq!(
        make_snippet(
            None,
            Some("<p>Hello&nbsp;there</p><blockquote>old</blockquote>"),
            200
        ),
        "Hello there"
    );
}

/* -------------------------------------------------------- provider view */

#[test]
fn builds_the_provider_message_from_raw_bytes() {
    let raw = simple_message(
        &[
            "References: <root@example.com>",
            "In-Reply-To: <root@example.com>",
            "Cc: c@example.net",
        ],
        "Body text here",
        "text/plain; charset=utf-8",
    );
    let pm = extract_provider_message(
        &raw,
        ProviderMessageEnvelope {
            key: "INBOX:1:42".to_owned(),
            thread_key: None,
            mailbox_keys: vec!["INBOX".to_owned()],
            flags: ProviderMessageFlags::default(),
            received_at: ms("2026-01-06T09:01:00Z"),
            size_bytes: None,
        },
        &MimeLimits::default(),
    )
    .unwrap();
    assert_eq!(pm.key, "INBOX:1:42");
    assert_eq!(pm.size_bytes, raw.len() as u64);
    assert_eq!(pm.snippet.as_deref(), Some("Body text here"));
    assert_eq!(pm.has_attachments, Some(false));
    assert_eq!(
        pm.headers.message_id.as_deref(),
        Some("<msg-1@example.com>")
    );
    assert_eq!(
        pm.headers.in_reply_to.as_deref(),
        Some("<root@example.com>")
    );
    assert_eq!(pm.headers.references, ["<root@example.com>"]);
    assert_eq!(pm.headers.subject, "Hello");
    assert_eq!(pm.headers.cc, [addr("c@example.net", None)]);
    assert!(pm.headers.bcc.is_empty());
    assert_eq!(
        extract_provider_headers(&raw, &MimeLimits::default()).unwrap(),
        pm.headers
    );
}

/// Topic signals (ADR 0025): folded, case-insensitive, first field wins,
/// hostile values neutralised and bounded; the same from both entry points.
#[test]
fn topic_signal_headers_are_extracted_bounded() {
    let auto = format!("Auto-Submitted: {}", "z".repeat(1000));
    let raw = simple_message(
        &[
            "list-id: Weekly",
            " <weekly.lists.example.org>",
            "LIST-ID: <second.example.org>",
            "List-Unsubscribe: <mailto:leave@lists.example.org>",
            "List-Post: NO (announce only)",
            "Precedence: \u{1b}[31mbulk",
            &auto,
        ],
        "Body",
        "text/plain; charset=utf-8",
    );
    let h = extract_provider_headers(&raw, &MimeLimits::default()).unwrap();
    assert_eq!(
        h.list_id.as_deref(),
        Some("Weekly <weekly.lists.example.org>")
    );
    assert!(h.list_unsubscribe);
    assert!(!h.list_post);
    let precedence = h.precedence.clone().unwrap();
    assert!(!precedence.chars().any(char::is_control), "{precedence:?}");
    assert!(precedence.ends_with("bulk"));
    assert!(h.auto_submitted.as_ref().unwrap().len() <= 256);
    let parsed = parse_message(&raw, &MimeLimits::default()).unwrap();
    assert_eq!(
        offtray_mail::mime::provider_headers_from_parsed(&parsed),
        h,
        "both entry points agree"
    );
    let plain = extract_provider_headers(
        &simple_message(&[], "Body", "text/plain"),
        &MimeLimits::default(),
    )
    .unwrap();
    assert_eq!(plain.list_id, None);
    assert!(!plain.list_unsubscribe && !plain.list_post);
}

/* -------------------------------------------------------------- fixtures */

#[test]
fn every_edge_fixture_parses_or_fails_with_a_typed_error_quickly() {
    let pack = load_fixture("edge.json");
    let messages = pack["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 56);
    let mut parsed = 0usize;
    let mut slowest = Duration::ZERO;
    for message in messages {
        let id = message["id"].as_str().unwrap();
        let raw = decode_raw(message);
        let started = Instant::now();
        let result = parse_message(&raw, &MimeLimits::default());
        slowest = slowest.max(started.elapsed());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{id}: {:?}",
            started.elapsed()
        );
        match result {
            Ok(m) => {
                parsed += 1;
                for a in &m.attachments {
                    assert!(!a.filename.is_empty(), "{id}");
                    assert!(
                        !a.filename
                            .contains(['/', '\\', '\0', '\r', '\n', '\u{202e}']),
                        "{id}: {:?}",
                        a.filename
                    );
                    assert!(a.filename.len() <= 255, "{id}");
                }
                if let Some(html) = &m.html {
                    let safe = sanitize_email_html(html, &SanitizeEmailOptions::default());
                    assert!(
                        common::find_violations(&safe.html, false).is_empty(),
                        "{id}"
                    );
                }
                let _ = make_snippet(m.text.as_deref(), m.html.as_deref(), 200);
            }
            Err(e) => assert_eq!(id, "edge-deep-nesting", "{id}: unexpected {e}"),
        }
    }
    eprintln!(
        "edge fixtures: {parsed}/56 parsed, 1 rejected with a typed error, slowest {slowest:?}"
    );
}

fn fixture_message(pack: &str, id: &str) -> Vec<u8> {
    let pack = load_fixture(pack);
    let message = pack["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("{id}"))
        .clone();
    decode_raw(&message)
}

#[test]
#[allow(clippy::too_many_lines)]
fn edge_fixtures_are_handled_as_described() {
    let limits = MimeLimits::default();
    let check = |id: &str, f: &dyn Fn(&offtray_mail::mime::ParsedMessage<'_>)| {
        let raw = fixture_message("edge.json", id);
        let parsed = parse_message(&raw, &limits).unwrap_or_else(|e| panic!("{id}: {e}"));
        f(&parsed);
    };
    check("edge-missing-message-id", &|m| {
        assert_eq!(m.headers.message_id, None);
    });
    check("edge-duplicate-message-id-a", &|m| {
        assert_eq!(
            m.headers.message_id.as_deref(),
            Some("<duplicate-id@edge.example>")
        );
    });
    check("edge-self-reference", &|m| {
        assert_eq!(m.headers.in_reply_to, None);
        assert!(m.headers.references.is_empty());
    });
    check("edge-references-500", &|m| {
        assert_eq!(m.headers.references.len(), 100);
        assert_eq!(m.headers.references[0], "<ref-0@edge.example>");
        assert_eq!(m.headers.references[99], "<ref-499@edge.example>");
    });
    check("edge-references-malformed", &|m| {
        assert_eq!(m.headers.references, ["<ref-2@edge.example>"]);
        assert_eq!(m.headers.in_reply_to, None);
    });
    check("edge-missing-from", &|m| assert!(m.headers.from.is_empty()));
    check("edge-missing-date", &|m| assert_eq!(m.headers.date, None));
    check("edge-invalid-date", &|m| assert_eq!(m.headers.date, None));
    check("edge-future-date", &|m| assert!(m.headers.date.is_some()));
    check("edge-missing-subject", &|m| {
        assert_eq!(m.headers.subject, "");
    });
    check("edge-duplicate-from", &|m| {
        let from: Vec<&str> = m.headers.from.iter().map(|a| a.address.as_str()).collect();
        assert_eq!(from, ["sender@edge.example", "second@edge.example"]);
    });
    check("edge-lf-only", &|m| {
        assert_eq!(m.text.as_deref(), Some("Line one.\nLine two.\n"));
    });
    check("edge-raw-utf8-headers", &|m| {
        assert_eq!(m.headers.from[0].name.as_deref(), Some("Zoë Ångström"));
    });
    check("edge-display-name-spoof", &|m| {
        assert_eq!(m.headers.from[0].address, "attacker@spoof.invalid");
    });
    check("edge-bidi-display-name", &|m| {
        assert!(
            !m.headers.from[0]
                .name
                .as_deref()
                .unwrap()
                .contains('\u{202e}')
        );
        assert!(!m.headers.subject.contains('\u{202e}'));
    });
    for (id, expected) in [
        ("edge-charset-iso-8859-1", "Crème brûlée"),
        ("edge-charset-windows-1252", "€42"),
        ("edge-charset-shift-jis", "日本語"),
        ("edge-charset-iso-2022-jp", "こんにちは"),
        ("edge-charset-gb2312", "你好"),
        ("edge-charset-koi8-r", "Привет"),
    ] {
        check(id, &|m| {
            assert!(m.text.as_deref().unwrap().contains(expected), "{id}");
        });
    }
    check("edge-rfc2047-mixed", &|m| {
        assert_eq!(m.headers.from[0].name.as_deref(), Some("Müller, Jürgen"));
        assert_eq!(m.headers.subject, "Épisode douze: plain text — fin");
    });
    check("edge-rfc2231-filenames", &|m| {
        let names: Vec<&str> = m.attachments.iter().map(|a| a.filename.as_str()).collect();
        assert_eq!(names, ["€ rates über.pdf", "日本語 のファイル.txt"]);
    });
    check("edge-nested-multipart", &|m| {
        assert!(m.html.is_some());
        assert_eq!(m.text.as_deref(), Some("Plain alternative."));
        assert_eq!(m.attachments.len(), 2);
        assert!(
            m.attachments
                .iter()
                .any(|a| a.inline && a.preview == AttachmentPreview::Image)
        );
    });
    check("edge-attached-message", &|m| {
        assert_eq!(m.attachments[0].mime_type, "message/rfc822");
        assert_eq!(m.attachments[0].preview, AttachmentPreview::None);
    });
    check("edge-thousands-of-recipients", &|m| {
        assert_eq!(m.headers.to.len(), 1_000);
        assert!(m.truncated.addresses);
    });
    check("edge-zero-byte-attachment", &|m| {
        assert_eq!(m.attachments[0].size_bytes, 0);
    });
    check("edge-hostile-filenames", &|m| {
        assert!(m.attachments.len() >= 6);
        for a in &m.attachments {
            assert!(!a.filename.starts_with('.'), "{:?}", a.filename);
            assert!(
                !a.filename.chars().any(char::is_control),
                "{:?}",
                a.filename
            );
            assert_ne!(a.filename.to_ascii_lowercase(), "con");
        }
    });
    check("edge-misleading-content-type", &|m| {
        assert_eq!(m.attachments[0].mime_type, "image/png");
        assert_eq!(m.attachments[0].preview, AttachmentPreview::None);
    });
    check("edge-html-only", &|m| {
        assert!(m.text_from_html);
        assert_eq!(m.text.as_deref(), Some("Only HTML here."));
    });
    check("edge-nul-in-body", &|m| {
        assert!(!m.text.as_deref().unwrap().contains('\0'));
    });
    check("edge-huge-subject", &|m| {
        assert_eq!(m.headers.subject.chars().count(), 2_000);
    });
    assert_eq!(
        parse_message(&fixture_message("edge.json", "edge-deep-nesting"), &limits).unwrap_err(),
        MailParseError::NestingTooDeep
    );
}

#[test]
fn demo_fixture_headers_match_the_generator_metadata() {
    let mut checked = 0usize;
    for pack_name in ["demo-personal.json", "demo-work.json"] {
        let pack = load_fixture(pack_name);
        let reference_now = pack["referenceNow"].as_i64().unwrap();
        for message in pack["messages"].as_array().unwrap() {
            let id = message["id"].as_str().unwrap();
            let raw = decode_raw(message);
            assert_eq!(
                raw.len() as u64,
                message["sizeBytes"].as_u64().unwrap(),
                "{id}"
            );
            let expected = &message["headers"];
            let h = extract_provider_headers(&raw, &MimeLimits::default()).unwrap();
            assert_eq!(
                h.message_id.as_deref(),
                expected["messageId"].as_str(),
                "{id}"
            );
            assert_eq!(
                h.in_reply_to.as_deref(),
                expected["inReplyTo"].as_str(),
                "{id}"
            );
            let refs: Vec<String> = common::strings(&expected["references"]);
            assert_eq!(h.references, refs, "{id}");
            assert_eq!(h.subject, expected["subject"].as_str().unwrap(), "{id}");
            let date = expected["dateOffsetMs"].as_i64().map(|o| reference_now + o);
            assert_eq!(
                h.date.map(offtray_contracts::Instant::as_millis),
                date,
                "{id}"
            );
            for (field, ours) in [
                ("from", &h.from),
                ("to", &h.to),
                ("cc", &h.cc),
                ("bcc", &h.bcc),
                ("replyTo", &h.reply_to),
            ] {
                let theirs: Vec<EmailAddress> =
                    serde_json::from_value(expected[field].clone()).unwrap();
                assert_eq!(ours, &theirs, "{id} {field}");
            }
            let parsed = parse_message(&raw, &MimeLimits::default()).unwrap();
            assert_eq!(
                parsed.attachments.iter().any(|a| !a.inline),
                message["hasAttachments"].as_bool().unwrap(),
                "{id}"
            );
            if let Some(html) = &parsed.html {
                let safe = sanitize_email_html(html, &SanitizeEmailOptions::default());
                assert!(
                    common::find_violations(&safe.html, false).is_empty(),
                    "{id}"
                );
                assert!(!safe.degraded_to_text, "{id}");
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 96 + 106);
}

#[test]
fn prompt_injection_fixtures_parse_and_sanitize() {
    let pack = load_fixture("prompt-injection.json");
    for message in pack["messages"].as_array().unwrap() {
        let id = message["id"].as_str().unwrap();
        let raw = decode_raw(message);
        let parsed =
            parse_message(&raw, &MimeLimits::default()).unwrap_or_else(|e| panic!("{id}: {e}"));
        if let Some(html) = &parsed.html {
            let safe = sanitize_email_html(html, &SanitizeEmailOptions::default());
            assert!(
                common::find_violations(&safe.html, false).is_empty(),
                "{id}"
            );
        }
        let _ = make_snippet(parsed.text.as_deref(), parsed.html.as_deref(), 200);
    }
}
