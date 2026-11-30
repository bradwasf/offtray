//! Outgoing mail: MIME construction (round-tripped through the parser),
//! recipient validation, subjects, reply drafts and compose warnings.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod common;

use common::{PNG, find_violations};
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::{IdentityId, Instant};
use offtray_mail::compose::{
    AddressField, AddressIssueCode, AddressWarning, BuildLimits, BuildMimeInput, BuildPurpose,
    ComposeError, ComposeWarning, ComposeWarningInput, ComposeWarningOptions, MessageIdChoice,
    OutgoingAttachment, OutgoingIdentity, RecipientLimits, ReplyAttachmentRef, ReplyIdentity,
    ReplyKind, ReplyOptions, ReplySource, base_subject, build_mime_message, build_reply_draft,
    compose_warnings, forward_subject, parse_address_input, reply_attachment_refs, reply_subject,
    validate_recipients,
};
use offtray_mail::mime::{MimeLimits, ParsedHeaders, parse_message};
use offtray_mail::sanitize::sanitize_compose_html;

fn addr(address: &str, name: Option<&str>) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: address.to_owned(),
    }
}

fn date() -> Instant {
    Instant::parse("2026-01-06T09:00:00Z").unwrap()
}

struct Fixture {
    identity: OutgoingIdentity,
    to: Vec<EmailAddress>,
    cc: Vec<EmailAddress>,
    bcc: Vec<EmailAddress>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            identity: OutgoingIdentity {
                name: Some("Owner Example".to_owned()),
                address: "owner@example.org".to_owned(),
            },
            to: vec![addr("ann@example.com", Some("Ann"))],
            cc: Vec::new(),
            bcc: Vec::new(),
        }
    }

    fn input(&self) -> BuildMimeInput<'_> {
        BuildMimeInput {
            identity: &self.identity,
            to: &self.to,
            cc: &self.cc,
            bcc: &self.bcc,
            subject: "Hello",
            text: Some("Body text"),
            html: None,
            attachments: &[],
            in_reply_to: None,
            references: &[],
            message_id: MessageIdChoice::Explicit("<fixed-1@example.org>".to_owned()),
            date: date(),
            purpose: BuildPurpose::Transmit,
            limits: BuildLimits::default(),
        }
    }
}

fn raw_text(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

fn headers(raw: &[u8]) -> ParsedHeaders {
    parse_message(raw, &MimeLimits::default()).unwrap().headers
}

/* ------------------------------------------------------------- building */

#[test]
fn round_trips_through_the_parser() {
    let mut f = Fixture::new();
    f.to = vec![
        addr("ann@example.com", Some("Ann Example")),
        addr("bob@example.net", None),
    ];
    f.cc = vec![addr("carol@example.com", Some("Carol"))];
    let references = vec![
        "<root@example.com>".to_owned(),
        "<parent@example.com>".to_owned(),
    ];
    let built = build_mime_message(&BuildMimeInput {
        in_reply_to: Some("<parent@example.com>"),
        references: &references,
        ..f.input()
    })
    .unwrap();
    assert_eq!(built.message_id, "<fixed-1@example.org>");
    let parsed = parse_message(&built.raw, &MimeLimits::default()).unwrap();
    let h = &parsed.headers;
    assert_eq!(h.from, [addr("owner@example.org", Some("Owner Example"))]);
    assert_eq!(
        h.to,
        [
            addr("ann@example.com", Some("Ann Example")),
            addr("bob@example.net", None)
        ]
    );
    assert_eq!(h.cc, [addr("carol@example.com", Some("Carol"))]);
    assert_eq!(h.subject, "Hello");
    assert_eq!(h.message_id.as_deref(), Some("<fixed-1@example.org>"));
    assert_eq!(h.in_reply_to.as_deref(), Some("<parent@example.com>"));
    assert_eq!(h.references, references);
    assert_eq!(h.date, Some(date()));
    assert_eq!(parsed.text.as_deref().map(str::trim), Some("Body text"));
    assert_eq!(built.envelope.from, "owner@example.org");
    assert_eq!(
        built.envelope.to,
        ["ann@example.com", "bob@example.net", "carol@example.com"]
    );
}

#[test]
fn never_writes_a_bcc_header_when_transmitting_but_the_envelope_includes_bcc() {
    let mut f = Fixture::new();
    f.bcc = vec![addr("secret@example.net", Some("Secret"))];
    let built = build_mime_message(&f.input()).unwrap();
    let raw = raw_text(&built.raw);
    assert!(
        !raw.lines()
            .any(|l| l.to_ascii_lowercase().starts_with("bcc:"))
    );
    assert!(!raw.contains("secret@example.net"));
    assert!(built.envelope.to.contains(&"secret@example.net".to_owned()));
    assert!(headers(&built.raw).bcc.is_empty());
}

#[test]
fn keeps_bcc_in_the_archive_copy() {
    let mut f = Fixture::new();
    f.bcc = vec![addr("secret@example.net", None)];
    let built = build_mime_message(&BuildMimeInput {
        purpose: BuildPurpose::Archive,
        ..f.input()
    })
    .unwrap();
    assert_eq!(headers(&built.raw).bcc, [addr("secret@example.net", None)]);
}

#[test]
fn allows_a_draft_without_recipients_but_not_a_transmitted_message() {
    let mut f = Fixture::new();
    f.to.clear();
    assert!(
        build_mime_message(&BuildMimeInput {
            purpose: BuildPurpose::Archive,
            ..f.input()
        })
        .is_ok()
    );
    assert_eq!(
        build_mime_message(&f.input()).unwrap_err(),
        ComposeError::NoRecipients
    );
}

#[test]
fn has_no_client_fingerprint_and_uses_crlf() {
    let f = Fixture::new();
    let raw = raw_text(&build_mime_message(&f.input()).unwrap().raw);
    let lower = raw.to_ascii_lowercase();
    for header in ["x-mailer:", "user-agent:", "x-originating", "x-priority"] {
        assert!(!lower.lines().any(|l| l.starts_with(header)), "{header}");
    }
    assert!(
        !lower.contains("mail-builder")
            && !lower.contains("stalwart")
            && !lower.contains("offtray")
    );
    let bytes = raw.as_bytes();
    assert!(
        bytes
            .iter()
            .enumerate()
            .all(|(i, &b)| b != b'\n' || (i > 0 && bytes[i - 1] == b'\r'))
    );
    let multipart = raw_text(
        &build_mime_message(&BuildMimeInput {
            html: Some("<p>x</p>"),
            ..f.input()
        })
        .unwrap()
        .raw,
    )
    .to_ascii_lowercase();
    assert!(!multipart.contains("offtray") && !multipart.contains("mail-builder"));
}

#[test]
fn is_deterministic_for_an_explicit_message_id_and_date() {
    let f = Fixture::new();
    let attachments = [OutgoingAttachment {
        filename: "a.png",
        mime_type: "image/png",
        content: PNG,
        content_id: None,
        inline: false,
    }];
    let input = BuildMimeInput {
        html: Some("<p>Hi <b>there</b></p>"),
        attachments: &attachments,
        ..f.input()
    };
    assert_eq!(
        build_mime_message(&input).unwrap().raw,
        build_mime_message(&input).unwrap().raw
    );
}

#[test]
fn generates_a_message_id_on_the_identity_domain() {
    let mut f = Fixture::new();
    f.identity = OutgoingIdentity {
        name: None,
        address: "me@bücher.example".to_owned(),
    };
    let built = build_mime_message(&BuildMimeInput {
        message_id: MessageIdChoice::Generate {
            unique: "r4nd0m".to_owned(),
        },
        ..f.input()
    })
    .unwrap();
    assert_eq!(built.message_id, "<r4nd0m@xn--bcher-kva.example>");
}

#[test]
fn builds_multipart_alternative_for_html_and_sanitizes_it() {
    let f = Fixture::new();
    let built = build_mime_message(&BuildMimeInput {
        text: None,
        html: Some(
            r#"<p onclick="x()">Hi <a href="javascript:alert(1)">x</a><img src="https://tracker.test/p.gif"></p><script>alert(1)</script>"#,
        ),
        ..f.input()
    })
    .unwrap();
    assert!(raw_text(&built.raw).contains("multipart/alternative"));
    let parsed = parse_message(&built.raw, &MimeLimits::default()).unwrap();
    let html = parsed.html.as_deref().unwrap();
    assert!(find_violations(html, false).is_empty());
    assert!(!html.contains("<img"));
    assert!(!html.contains("script"));
    assert!(parsed.text.as_deref().unwrap().contains("Hi"));
}

#[test]
fn encodes_unicode_subjects_names_and_filenames_and_round_trips_them() {
    let mut f = Fixture::new();
    f.identity.name = Some("Jürgen Öster".to_owned());
    f.to = vec![addr("ann@example.com", Some("Анна, \"Q\""))];
    let subject = "Grüße — 日本語 😀 ".repeat(4).trim().to_owned();
    let attachments = [
        OutgoingAttachment {
            filename: "Résumé 日本.pdf",
            mime_type: "application/pdf",
            content: b"%PDF-1.4\n",
            content_id: None,
            inline: false,
        },
        OutgoingAttachment {
            filename: "../../evil\u{202e}.png",
            mime_type: "image/png",
            content: PNG,
            content_id: Some("logo@example.org"),
            inline: true,
        },
    ];
    let built = build_mime_message(&BuildMimeInput {
        subject: &subject,
        html: Some(r#"<p><img src="cid:logo@example.org">Logo</p>"#),
        attachments: &attachments,
        ..f.input()
    })
    .unwrap();
    let raw = raw_text(&built.raw);
    let header_block = &raw[..raw.find("\r\n\r\n").unwrap()];
    assert!(
        header_block
            .bytes()
            .all(|b| b == b'\r' || b == b'\n' || b == b'\t' || (0x20..0x7f).contains(&b))
    );
    let parsed = parse_message(&built.raw, &MimeLimits::default()).unwrap();
    assert_eq!(parsed.headers.subject, subject);
    assert_eq!(parsed.headers.from[0].name.as_deref(), Some("Jürgen Öster"));
    assert_eq!(parsed.headers.to[0].name.as_deref(), Some("Анна, \"Q\""));
    let names: Vec<Option<&str>> = parsed
        .attachments
        .iter()
        .map(|a| a.original_filename.as_deref())
        .collect();
    assert!(names.contains(&Some("Résumé 日本.pdf")), "{names:?}");
    assert!(names.contains(&Some("_.._evil.png")), "{names:?}");
    let inline = parsed
        .attachments
        .iter()
        .find(|a| a.content_id.as_deref() == Some("logo@example.org"))
        .unwrap();
    assert_eq!(
        inline.preview,
        offtray_contracts::domain::AttachmentPreview::Image
    );
    assert!(inline.inline);
    assert!(raw.contains("multipart/related"));
    assert!(raw.contains("multipart/mixed"));
}

#[test]
fn rejects_header_injection_in_every_header_bearing_field() {
    let f = Fixture::new();
    let injection = |input: BuildMimeInput<'_>, field: &str| {
        let err = build_mime_message(&input).unwrap_err();
        assert_eq!(err.code(), "header_injection", "{field}");
        assert_eq!(err.field(), Some(field));
    };
    injection(
        BuildMimeInput {
            subject: "Hi\r\nBcc: victim@example.com",
            ..f.input()
        },
        "subject",
    );
    injection(
        BuildMimeInput {
            subject: "Hi\nX: y",
            ..f.input()
        },
        "subject",
    );
    injection(
        BuildMimeInput {
            subject: "Hi\u{0}",
            ..f.input()
        },
        "subject",
    );
    injection(
        BuildMimeInput {
            subject: "Hi\u{1b}[31m",
            ..f.input()
        },
        "subject",
    );
    let to = [addr("ann@example.com\r\nBcc: x@example.com", None)];
    injection(
        BuildMimeInput {
            to: &to,
            ..f.input()
        },
        "to[0]",
    );
    let cc = [addr("c@example.com", Some("Evil\r\nBcc: x@example.com"))];
    injection(
        BuildMimeInput {
            cc: &cc,
            ..f.input()
        },
        "cc[0]",
    );
    let evil = OutgoingIdentity {
        name: Some("Me\nX-Evil: 1".to_owned()),
        address: "owner@example.org".to_owned(),
    };
    injection(
        BuildMimeInput {
            identity: &evil,
            ..f.input()
        },
        "from",
    );
    injection(
        BuildMimeInput {
            in_reply_to: Some("<a@example.com>\r\nX: y"),
            ..f.input()
        },
        "inReplyTo",
    );
    let refs = [
        "<a@example.com>".to_owned(),
        "<b@example.com>\nX: y".to_owned(),
    ];
    injection(
        BuildMimeInput {
            references: &refs,
            ..f.input()
        },
        "references[1]",
    );
    injection(
        BuildMimeInput {
            message_id: MessageIdChoice::Explicit("<a@example.com>\r\n".to_owned()),
            ..f.input()
        },
        "messageId",
    );
    // A tab is allowed in a subject.
    assert!(
        build_mime_message(&BuildMimeInput {
            subject: "a\tb",
            ..f.input()
        })
        .is_ok()
    );
}

#[test]
fn rejects_invalid_addresses_ids_and_too_many_recipients() {
    let f = Fixture::new();
    let not_an_address = [addr("not-an-address", None)];
    assert_eq!(
        build_mime_message(&BuildMimeInput {
            to: &not_an_address,
            ..f.input()
        })
        .unwrap_err(),
        ComposeError::InvalidAddress {
            field: "to[0]".to_owned()
        }
    );
    for bad in [
        "a@localhost",
        "\"quoted\"@example.com",
        "a@[127.0.0.1]",
        "a@-x.example",
        "a..b@example.com",
    ] {
        let to = [addr(bad, None)];
        assert_eq!(
            build_mime_message(&BuildMimeInput {
                to: &to,
                ..f.input()
            })
            .unwrap_err()
            .code(),
            "invalid_address",
            "{bad}"
        );
    }
    let nope = OutgoingIdentity {
        name: None,
        address: "nope".to_owned(),
    };
    assert_eq!(
        build_mime_message(&BuildMimeInput {
            identity: &nope,
            ..f.input()
        })
        .unwrap_err(),
        ComposeError::InvalidIdentity
    );
    assert_eq!(
        build_mime_message(&BuildMimeInput {
            message_id: MessageIdChoice::Explicit("garbage".to_owned()),
            ..f.input()
        })
        .unwrap_err()
        .code(),
        "invalid_message_id"
    );
    let many: Vec<EmailAddress> = (0..301)
        .map(|i| addr(&format!("u{i}@example.com"), None))
        .collect();
    assert_eq!(
        build_mime_message(&BuildMimeInput {
            to: &many,
            ..f.input()
        })
        .unwrap_err(),
        ComposeError::TooManyRecipients
    );
    assert_eq!(
        build_mime_message(&BuildMimeInput {
            limits: BuildLimits {
                max_message_bytes: 200,
                ..BuildLimits::default()
            },
            ..f.input()
        })
        .unwrap_err()
        .code(),
        "too_large"
    );
    let bad_cid = [OutgoingAttachment {
        filename: "x.png",
        mime_type: "image/png",
        content: PNG,
        content_id: Some("a b"),
        inline: true,
    }];
    assert_eq!(
        build_mime_message(&BuildMimeInput {
            attachments: &bad_cid,
            ..f.input()
        })
        .unwrap_err()
        .code(),
        "invalid_attachment"
    );
}

/* ------------------------------------------------------------ addresses */

#[test]
fn de_duplicates_recipients_across_fields_with_to_winning() {
    let r = validate_recipients(
        &[
            addr("Ann@Example.com", Some("Ann")),
            addr("ann@example.com", None),
        ],
        &[addr("ANN@example.com", None), addr("bob@example.com", None)],
        &[
            addr("bob@example.com", None),
            addr("carol@example.com", None),
        ],
        RecipientLimits::default(),
    );
    assert!(r.ok);
    let list = |l: &[EmailAddress]| l.iter().map(|a| a.address.clone()).collect::<Vec<_>>();
    assert_eq!(list(&r.to), ["Ann@Example.com"]);
    assert_eq!(list(&r.cc), ["bob@example.com"]);
    assert_eq!(list(&r.bcc), ["carol@example.com"]);
}

#[test]
fn flags_display_names_that_contain_a_different_address() {
    let r = validate_recipients(
        &[addr("attacker@example.net", Some("ceo@example.com"))],
        &[],
        &[],
        RecipientLimits::default(),
    );
    assert!(r.ok);
    assert_eq!(
        r.warnings,
        [AddressWarning {
            field: AddressField::To,
            index: 0
        }]
    );
    let same = validate_recipients(
        &[addr("ceo@example.com", Some("CEO (ceo@example.com)"))],
        &[],
        &[],
        RecipientLimits::default(),
    );
    assert!(same.warnings.is_empty());
}

#[test]
fn reports_non_ascii_local_parts_and_control_characters() {
    let r = validate_recipients(
        &[
            addr("jürgen@example.com", None),
            addr("a\u{7}b@example.com", None),
            addr("ok@bücher.example", None),
        ],
        &[],
        &[],
        RecipientLimits::default(),
    );
    let codes: Vec<AddressIssueCode> = r.issues.iter().map(|i| i.code).collect();
    assert_eq!(
        codes,
        [
            AddressIssueCode::NonAsciiLocalPart,
            AddressIssueCode::InvalidAddress
        ]
    );
    assert_eq!(
        r.to.iter().map(|a| a.address.as_str()).collect::<Vec<_>>(),
        ["ok@bücher.example"]
    );
    assert!(!r.ok);
}

#[test]
fn parses_free_form_address_input() {
    assert_eq!(
        parse_address_input(
            r#"Ann <ann@example.com>, bob@example.org; "Team" <team@example.net>, broken@"#
        ),
        (
            vec![
                addr("ann@example.com", Some("Ann")),
                addr("bob@example.org", None),
                addr("team@example.net", Some("Team")),
            ],
            1
        )
    );
    assert_eq!(
        parse_address_input("a@example.com\r\nBcc: b@example.com"),
        (Vec::new(), 1)
    );
    assert_eq!(parse_address_input(""), (Vec::new(), 0));
}

/* ------------------------------------------------------------- subjects */

#[test]
fn reply_and_forward_subjects_do_not_stack() {
    let cases = [
        ("Hello", "Re: Hello", "Fwd: Hello"),
        ("Re: Hello", "Re: Hello", "Fwd: Re: Hello"),
        ("RE: re: Re:Hello", "Re: Hello", "Fwd: RE: re: Re:Hello"),
        ("Re[2]: Hello", "Re: Hello", "Fwd: Re[2]: Hello"),
        ("AW: Hallo", "Re: Hallo", "Fwd: AW: Hallo"),
        ("SV: Hej", "Re: Hej", "Fwd: SV: Hej"),
        ("Antw: Hoi", "Re: Hoi", "Fwd: Antw: Hoi"),
        ("回复：你好", "Re: 你好", "Fwd: 回复：你好"),
        ("Fwd: Hello", "Re: Fwd: Hello", "Fwd: Hello"),
        ("FW: WG: Hello", "Re: FW: WG: Hello", "Fwd: Hello"),
        ("", "Re:", "Fwd:"),
        ("Return policy", "Re: Return policy", "Fwd: Return policy"),
    ];
    for (subject, reply, forward) in cases {
        assert_eq!(reply_subject(subject), reply, "{subject}");
        assert_eq!(forward_subject(subject), forward, "{subject}");
    }
    assert_eq!(base_subject("Re: Fwd: AW: Topic"), "Topic");
}

/* --------------------------------------------------------- reply drafts */

fn identities() -> Vec<ReplyIdentity> {
    vec![
        ReplyIdentity {
            id: IdentityId::new("id-main").unwrap(),
            address: "owner@example.org".to_owned(),
            name: Some("Owner".to_owned()),
            is_default: true,
        },
        ReplyIdentity {
            id: IdentityId::new("id-alias").unwrap(),
            address: "alias@example.org".to_owned(),
            name: Some("Owner Alias".to_owned()),
            is_default: false,
        },
    ]
}

fn source_headers() -> ParsedHeaders {
    ParsedHeaders {
        from: vec![addr("ann@example.com", Some("Ann"))],
        to: vec![
            addr("owner@example.org", Some("Owner")),
            addr("bob@example.com", Some("Bob")),
        ],
        cc: vec![
            addr("carol@example.com", Some("Carol")),
            addr("alias@example.org", None),
        ],
        subject: "Plans".to_owned(),
        message_id: Some("<m3@example.com>".to_owned()),
        references: vec!["<m1@example.com>".to_owned(), "<m2@example.com>".to_owned()],
        date: Some(date()),
        ..ParsedHeaders::default()
    }
}

fn attachments() -> Vec<ReplyAttachmentRef> {
    vec![
        ReplyAttachmentRef {
            part_ref: "p0".to_owned(),
            inline: true,
        },
        ReplyAttachmentRef {
            part_ref: "p1".to_owned(),
            inline: false,
        },
    ]
}

fn draft(headers: &ParsedHeaders, kind: ReplyKind) -> offtray_mail::compose::ReplyDraft {
    let attachments = attachments();
    build_reply_draft(
        &ReplySource {
            headers,
            text: Some("Original text"),
            html: Some(r#"<p>Original <img src="https://tracker.test/x.png"></p>"#),
            attachments: &attachments,
        },
        kind,
        &identities(),
        &ReplyOptions::default(),
    )
}

fn addresses(list: &[EmailAddress]) -> Vec<&str> {
    list.iter().map(|a| a.address.as_str()).collect()
}

#[test]
fn reply_goes_to_the_sender_only_with_threading_headers() {
    let d = draft(&source_headers(), ReplyKind::Reply);
    assert_eq!(addresses(&d.to), ["ann@example.com"]);
    assert!(d.cc.is_empty());
    assert_eq!(d.subject, "Re: Plans");
    assert_eq!(d.in_reply_to.as_deref(), Some("<m3@example.com>"));
    assert_eq!(
        d.references,
        ["<m1@example.com>", "<m2@example.com>", "<m3@example.com>"]
    );
}

#[test]
fn reply_honours_reply_to() {
    let mut h = source_headers();
    h.reply_to = vec![addr("list@example.net", Some("List"))];
    assert_eq!(
        addresses(&draft(&h, ReplyKind::Reply).to),
        ["list@example.net"]
    );
}

#[test]
fn reply_all_includes_everyone_except_the_owner_de_duplicated() {
    let mut h = source_headers();
    h.cc = vec![
        addr("carol@example.com", None),
        addr("ALIAS@example.org", None),
        addr("bob@example.com", None),
        addr("ann@example.com", None),
    ];
    let d = draft(&h, ReplyKind::ReplyAll);
    assert_eq!(addresses(&d.to), ["ann@example.com", "bob@example.com"]);
    assert_eq!(addresses(&d.cc), ["carol@example.com"]);
}

#[test]
fn reply_all_with_reply_to_keeps_the_other_recipients() {
    let mut h = source_headers();
    h.reply_to = vec![addr("list@example.net", None)];
    let d = draft(&h, ReplyKind::ReplyAll);
    assert_eq!(addresses(&d.to), ["list@example.net", "bob@example.com"]);
    assert_eq!(addresses(&d.cc), ["carol@example.com"]);
}

#[test]
fn replying_to_own_sent_mail_goes_to_its_recipients() {
    let mut h = source_headers();
    h.from = vec![addr("owner@example.org", None)];
    h.to = vec![addr("dave@example.com", None)];
    h.cc = vec![addr("erin@example.com", None)];
    assert_eq!(
        addresses(&draft(&h, ReplyKind::Reply).to),
        ["dave@example.com"]
    );
    let all = draft(&h, ReplyKind::ReplyAll);
    assert_eq!(addresses(&all.to), ["dave@example.com"]);
    assert_eq!(addresses(&all.cc), ["erin@example.com"]);
}

#[test]
fn a_note_to_self_replies_to_self() {
    let mut h = source_headers();
    h.from = vec![addr("owner@example.org", None)];
    h.to = vec![addr("owner@example.org", None)];
    h.cc.clear();
    assert_eq!(
        addresses(&draft(&h, ReplyKind::ReplyAll).to),
        ["owner@example.org"]
    );
    assert_eq!(
        addresses(&draft(&h, ReplyKind::Reply).to),
        ["owner@example.org"]
    );
}

#[test]
fn chooses_the_identity_the_message_was_delivered_to() {
    let mut h = source_headers();
    h.delivered_to = vec!["alias@example.org".to_owned()];
    assert_eq!(
        draft(&h, ReplyKind::Reply).identity_id.unwrap().as_str(),
        "id-alias"
    );
    let mut h = source_headers();
    h.to = vec![addr("Alias@Example.org", None)];
    h.cc.clear();
    assert_eq!(
        draft(&h, ReplyKind::Reply).identity_id.unwrap().as_str(),
        "id-alias"
    );
    let mut h = source_headers();
    h.to = vec![addr("x@example.com", None)];
    h.cc.clear();
    assert_eq!(
        draft(&h, ReplyKind::Reply).identity_id.unwrap().as_str(),
        "id-main"
    );
    let attachments = attachments();
    let none = build_reply_draft(
        &ReplySource {
            headers: &source_headers(),
            text: None,
            html: None,
            attachments: &attachments,
        },
        ReplyKind::Reply,
        &[],
        &ReplyOptions::default(),
    );
    assert_eq!(none.identity_id, None);
}

#[test]
fn forward_has_no_recipients_no_thread_headers_and_carries_attachments() {
    let d = draft(&source_headers(), ReplyKind::Forward);
    assert!(d.to.is_empty() && d.cc.is_empty() && d.bcc.is_empty());
    assert_eq!(d.subject, "Fwd: Plans");
    assert_eq!(d.in_reply_to, None);
    assert!(d.references.is_empty());
    assert_eq!(d.forward_attachments, ["p1"]);
    assert!(
        d.quoted
            .text
            .contains("---------- Forwarded message ---------")
    );
}

#[test]
fn quotes_safely_without_images_or_remote_references() {
    let attachments = attachments();
    let d = build_reply_draft(
        &ReplySource {
            headers: &source_headers(),
            text: Some("Original text"),
            html: Some(r#"<p>Original <img src="https://tracker.test/x.png"></p>"#),
            attachments: &attachments,
        },
        ReplyKind::Reply,
        &identities(),
        &ReplyOptions {
            timezone: "America/New_York".to_owned(),
            ..ReplyOptions::default()
        },
    );
    assert!(!d.quoted.html.contains("tracker"));
    assert!(!d.quoted.html.contains("<img"));
    assert!(find_violations(&d.quoted.html, false).is_empty());
    assert_eq!(sanitize_compose_html(&d.quoted.html), d.quoted.html);
    assert!(d.quoted.text.contains("> Original text"));
    assert!(
        d.quoted
            .text
            .contains("On Jan 6, 2026, 4:00 AM, Ann <ann@example.com> wrote:")
    );
}

#[test]
fn works_without_a_message_id() {
    let mut h = source_headers();
    h.message_id = None;
    let d = draft(&h, ReplyKind::Reply);
    assert_eq!(d.in_reply_to, None);
    assert_eq!(d.references, ["<m1@example.com>", "<m2@example.com>"]);
}

#[test]
fn replies_to_a_parsed_message_directly() {
    let mut f = Fixture::new();
    f.to = vec![addr("owner@example.org", None)];
    f.identity = OutgoingIdentity {
        name: Some("Ann".to_owned()),
        address: "ann@example.com".to_owned(),
    };
    let built = build_mime_message(&f.input()).unwrap();
    let parsed = parse_message(&built.raw, &MimeLimits::default()).unwrap();
    let refs = reply_attachment_refs(&parsed);
    let d = build_reply_draft(
        &ReplySource::from_parsed(&parsed, &refs),
        ReplyKind::Reply,
        &identities(),
        &ReplyOptions::default(),
    );
    assert_eq!(addresses(&d.to), ["ann@example.com"]);
    assert_eq!(d.in_reply_to.as_deref(), Some("<fixed-1@example.org>"));
    assert_eq!(d.identity_id.unwrap().as_str(), "id-main");
}

/* ------------------------------------------------------------- warnings */

fn warn(
    subject: &str,
    text: Option<&str>,
    html: Option<&str>,
    sizes: &[u64],
    recipients: usize,
) -> Vec<ComposeWarning> {
    compose_warnings(
        &ComposeWarningInput {
            subject,
            text,
            html,
            attachment_sizes: sizes,
            recipient_count: recipients,
        },
        ComposeWarningOptions::default(),
    )
}

#[test]
fn warns_about_a_mentioned_but_missing_attachment_ignoring_quotes() {
    assert_eq!(
        warn(
            "Report",
            Some("Please find the report attached."),
            None,
            &[],
            1
        ),
        [ComposeWarning::MissingAttachment]
    );
    assert_eq!(
        warn("Bericht", Some("Anbei der Bericht."), None, &[], 1),
        [ComposeWarning::MissingAttachment]
    );
    assert!(
        warn(
            "Re: x",
            Some("Thanks!\n\nOn Mon, Ann wrote:\n> see attached"),
            None,
            &[],
            1
        )
        .is_empty()
    );
    assert!(warn("x", Some("attached"), None, &[10], 1).is_empty());
    assert_eq!(
        warn(
            "x",
            None,
            Some("<p>I have attached it</p><blockquote>old</blockquote>"),
            &[],
            1
        ),
        [ComposeWarning::MissingAttachment]
    );
}

#[test]
fn warns_about_blank_subject_many_recipients_and_oversize() {
    assert_eq!(
        warn("  ", Some("hi"), None, &[30 * 1024 * 1024], 40),
        [
            ComposeWarning::BlankSubject,
            ComposeWarning::ManyRecipients,
            ComposeWarning::Oversize
        ]
    );
}
