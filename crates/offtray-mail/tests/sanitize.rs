//! Sanitizer behaviour: links, images, CSS, quoted history, limits, the
//! compose profile, quoting, and attack vectors beyond the fixture corpus.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod common;

use std::time::{Duration, Instant};

use common::{
    GIF, PNG, attr, b64, count_elements, elements_with_attribute, find_violations, is_idempotent,
    is_parse_stable, text_of,
};
use offtray_contracts::domain::EmailAddress;
use offtray_mail::mime::{HtmlToTextOptions, html_to_text};
use offtray_mail::sanitize::{
    InlineImage, InlineImages, QuoteKind, QuoteSource, SanitizeEmailOptions, SanitizeLimits,
    StyleProfile, filter_style, quote_for_reply, sanitize_compose_html, sanitize_email_html,
    sanitize_link_href,
};

const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>"#;

fn sanitize(html: &str) -> offtray_mail::sanitize::SanitizedHtml {
    sanitize_email_html(html, &SanitizeEmailOptions::default())
}

fn with_images<'a>(entries: &[(&str, &'a str, &'a [u8])]) -> InlineImages<'a> {
    let mut images = InlineImages::new();
    for (cid, mime_type, content) in entries {
        images.insert(cid, InlineImage { mime_type, content });
    }
    images
}

#[test]
fn the_oracle_itself_detects_violations() {
    for bad in [
        "<script>alert(1)</script>",
        "<a href=\"javascript:alert(1)\">x</a>",
        "<img src=\"https://tracker.test/x.png\">",
        "<p onclick=\"x()\">x</p>",
        "<p style=\"position:fixed\">x</p>",
        "<svg><a xlink:href=\"x\"></a></svg>",
        "<!-- c -->",
        "<a href=\"/relative\">x</a>",
        "<div class=\"x\" data-evil=\"1\">x</div>",
    ] {
        assert!(!find_violations(bad, false).is_empty(), "{bad}");
    }
    assert!(find_violations("<p>ok</p>", false).is_empty());
    assert!(!is_parse_stable("<p>a"));
    assert!(is_parse_stable("<p>a</p>"));
}

/* ------------------------------------------------------------------ links */

#[test]
fn keeps_http_https_and_mailto_links_normalized_with_rel_and_without_target() {
    let r = sanitize(
        r#"<a href=" HTTPS://Example.COM/a b?q=1#f " target="_blank">a</a><a href="mailto:ann@example.com?subject=Hi">m</a><a href="http://example.org">h</a>"#,
    );
    let anchors = elements_with_attribute(&r.html, "href");
    let mut hrefs: Vec<&str> = anchors
        .iter()
        .map(|(_, a)| attr(a, "href").unwrap())
        .collect();
    hrefs.sort_unstable();
    assert_eq!(
        hrefs,
        [
            "http://example.org/",
            "https://example.com/a%20b?q=1#f",
            "mailto:ann@example.com?subject=Hi"
        ]
    );
    for (_, attrs) in &anchors {
        assert_eq!(attr(attrs, "rel"), Some("noopener noreferrer nofollow"));
        assert_eq!(attr(attrs, "target"), None);
    }
}

#[test]
fn keeps_embedded_credentials_visible() {
    assert_eq!(
        sanitize_link_href("https://user:pass@example.com/").as_deref(),
        Some("https://user:pass@example.com/")
    );
}

#[test]
fn rejects_controls_relative_urls_and_other_schemes() {
    let long = format!("https://example.com/{}", "a".repeat(5000));
    for bad in [
        "java\nscript:alert(1)",
        "https://exa\tmple.com/",
        "/relative",
        "//example.com/x",
        "ftp://example.com/",
        "data:text/html,x",
        "mailto:",
        "https://",
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "vbscript:msgbox(1)",
        "file:///etc/passwd",
        "blob:https://example.com/x",
        "ｊａｖａｓｃｒｉｐｔ:alert(1)",
        "https://example.com/\u{2028}",
        long.as_str(),
    ] {
        assert_eq!(sanitize_link_href(bad), None, "{bad:?}");
    }
}

#[test]
fn keeps_the_link_text_when_dropping_a_dangerous_href() {
    let r = sanitize(r#"<a href="javascript:alert(1)">Click me</a>"#);
    assert_eq!(text_of(&r.html), "Click me");
    assert!(elements_with_attribute(&r.html, "href").is_empty());
}

/* ----------------------------------------------------------------- images */

#[test]
fn replaces_cid_sources_with_data_uris_from_validated_inline_rasters() {
    let options = SanitizeEmailOptions {
        inline_images: with_images(&[("<logo@example.com>", "image/png", PNG)]),
        ..SanitizeEmailOptions::default()
    };
    let r = sanitize_email_html(
        r#"<img src="cid:logo@example.com" alt="Logo" width="120" height="40">"#,
        &options,
    );
    let imgs = elements_with_attribute(&r.html, "src");
    let src = attr(&imgs[0].1, "src").unwrap();
    assert_eq!(src, format!("data:image/png;base64,{}", b64(PNG)));
    let mut names: Vec<&str> = imgs[0].1.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["alt", "height", "src", "width"]);
    assert!(find_violations(&r.html, false).is_empty());
    assert_eq!(sanitize_email_html(&r.html, &options).html, r.html);
}

#[test]
fn matches_content_ids_case_insensitively_and_percent_decoded() {
    let options = SanitizeEmailOptions {
        inline_images: with_images(&[("part1@example.com", "image/gif", GIF)]),
        ..SanitizeEmailOptions::default()
    };
    let r = sanitize_email_html(r#"<img src="cid:Part1%40Example.com">"#, &options);
    assert!(r.html.contains("data:image/gif;base64,"));
}

#[test]
fn drops_inline_parts_that_are_not_matching_inert_rasters() {
    let options = SanitizeEmailOptions {
        inline_images: with_images(&[
            ("a@x.test", "image/svg+xml", SVG),
            ("b@x.test", "image/png", GIF),
            ("c@x.test", "image/png", SVG),
        ]),
        ..SanitizeEmailOptions::default()
    };
    let r = sanitize_email_html(
        r#"<img src="cid:a@x.test"><img src="cid:b@x.test"><img src="cid:c@x.test">"#,
        &options,
    );
    assert!(!r.html.contains("src="));
    assert_eq!(count_elements(&r.html, "img"), 3);
}

#[test]
fn drops_inline_images_above_the_size_cap_and_caps_the_total() {
    let mut big = vec![0u8; 4096];
    big[..PNG.len()].copy_from_slice(PNG);
    let options = SanitizeEmailOptions {
        inline_images: with_images(&[("big@x.test", "image/png", &big)]),
        limits: SanitizeLimits {
            max_inline_image_bytes: 1024,
            ..SanitizeLimits::default()
        },
        ..SanitizeEmailOptions::default()
    };
    assert!(
        !sanitize_email_html(r#"<img src="cid:big@x.test">"#, &options)
            .html
            .contains("src=")
    );

    let mut img = vec![0u8; 600];
    img[..PNG.len()].copy_from_slice(PNG);
    let options = SanitizeEmailOptions {
        inline_images: with_images(&[("a@x.test", "image/png", &img)]),
        limits: SanitizeLimits {
            max_inline_images_total_bytes: 1300,
            ..SanitizeLimits::default()
        },
        ..SanitizeEmailOptions::default()
    };
    let r = sanitize_email_html(
        r#"<img src="cid:a@x.test"><img src="cid:a@x.test"><img src="cid:a@x.test">"#,
        &options,
    );
    assert_eq!(r.html.matches("data:image/png").count(), 2);
}

#[test]
fn never_resolves_unknown_cids_and_blocks_remote_sources() {
    let r = sanitize(
        r#"<img src="cid:unknown@x.test"><img src="https://img.example.com/a.png"><img src="http://img.example.com/b.png"><img src="//img.example.com/c.png"><img src="HTTPS://IMG.EXAMPLE.COM/D.PNG">"#,
    );
    assert!(!r.html.contains("src="));
    assert_eq!(r.blocked_remote_images, 4);
    assert_eq!(
        elements_with_attribute(&r.html, "data-offtray-blocked").len(),
        4
    );
}

#[test]
fn keeps_only_credential_free_https_sources_when_remote_images_are_allowed() {
    let options = SanitizeEmailOptions {
        allow_remote_images: true,
        ..SanitizeEmailOptions::default()
    };
    let r = sanitize_email_html(
        r#"<img src="https://img.example.com/a.png"><img src="http://img.example.com/b.png"><img src="https://u:p@img.example.com/c.png"><img src="//img.example.com/d.png">"#,
        &options,
    );
    let srcs: Vec<String> = elements_with_attribute(&r.html, "src")
        .iter()
        .map(|(_, a)| attr(a, "src").unwrap().to_owned())
        .collect();
    assert_eq!(srcs, ["https://img.example.com/a.png"]);
    assert_eq!(r.blocked_remote_images, 3);
    assert!(find_violations(&r.html, true).is_empty());
}

#[test]
fn accepts_a_validated_raster_data_uri_and_rejects_others() {
    let png = b64(PNG);
    let r = sanitize(&format!(r#"<img src="data:image/png;base64,{png}">"#));
    assert!(r.html.contains(&format!("data:image/png;base64,{png}")));
    // Declared PNG, actually GIF; SVG; HTML; not base64.
    for bad in [
        format!("data:image/png;base64,{}", b64(GIF)),
        format!("data:image/svg+xml;base64,{}", b64(SVG)),
        "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==".to_owned(),
        "data:image/png,rawbytes".to_owned(),
    ] {
        let r = sanitize(&format!(r#"<img src="{bad}">"#));
        assert!(!r.html.contains("src="), "{bad}");
    }
}

/* -------------------------------------------------------------------- CSS */

#[test]
fn keeps_allowlisted_layout_and_text_properties() {
    assert_eq!(
        filter_style(
            "color: #333; font-size: 14px; padding: 0 8px; text-align: center; border: 1px solid rgb(200, 200, 200)",
            StyleProfile::Email
        ),
        "color:#333;font-size:14px;padding:0 8px;text-align:center;border:1px solid rgb(200,200,200)"
    );
    assert_eq!(
        filter_style(
            "font-family: 'Helvetica Neue', Arial, sans-serif",
            StyleProfile::Email
        ),
        r#"font-family:"Helvetica Neue",Arial,sans-serif"#
    );
    assert_eq!(
        filter_style("font:12px/1.5 Arial,sans-serif", StyleProfile::Email),
        "font:12px/1.5 Arial,sans-serif"
    );
}

#[test]
fn drops_positioning_overlay_stacking_and_opacity() {
    let e = StyleProfile::Email;
    assert_eq!(
        filter_style("position:fixed;top:0;left:0;z-index:9999;color:red", e),
        "color:red"
    );
    assert_eq!(filter_style("position:absolute;color:red", e), "color:red");
    assert_eq!(
        filter_style("transform:scale(9);opacity:0;color:red", e),
        "color:red"
    );
    assert_eq!(
        filter_style(
            "inset:0;visibility:hidden;clip-path:circle(0);filter:blur(9px);color:red",
            e
        ),
        "color:red"
    );
    assert_eq!(
        filter_style("--x:1;color:red;cursor:pointer;pointer-events:none", e),
        "color:red"
    );
}

#[test]
fn drops_negative_values_everywhere() {
    let e = StyleProfile::Email;
    assert_eq!(
        filter_style(
            "margin:-20px 0;margin-top:-9999px;text-indent:-9999px;color:red",
            e
        ),
        "color:red"
    );
    assert_eq!(
        filter_style("margin:0 -10px;padding:-1px;color:rgb(-1,0,0)", e),
        ""
    );
    assert_eq!(
        filter_style("letter-spacing:-.5em;color:red", e),
        "color:red"
    );
}

#[test]
fn rejects_the_whole_attribute_for_url_escapes_expression_and_at_rules() {
    for bad in [
        "color:red;background:url(https://tracker.test/x)",
        "color:red;background:URL('https://tracker.test/x')",
        "color:red;background:url ( https://tracker.test/x )",
        "color:red;background:u\\72l(x)",
        "color:red;width:expression(alert(1))",
        "color:red;@import \"x\"",
        "color:red;-moz-binding:url(x)",
        "color:red;background-image:image-set(\"x.png\" 1x)",
        "color: red /* comment */",
        "color:red;}body{color:blue",
        "color:</style><script>",
    ] {
        assert_eq!(filter_style(bad, StyleProfile::Email), "", "{bad}");
    }
}

#[test]
fn restricts_keyword_properties_and_functions() {
    let e = StyleProfile::Email;
    assert_eq!(
        filter_style("display:block;float:left;overflow:hidden", e),
        "display:block;float:left;overflow:hidden"
    );
    assert_eq!(
        filter_style("display:-webkit-box;float:inherit-evil", e),
        ""
    );
    assert_eq!(filter_style("width:calc(100% - 2px);color:attr(x)", e), "");
    assert_eq!(
        filter_style("color:rgb(1 2 3 / 50%)", e),
        "color:rgb(1 2 3/50%)"
    );
}

#[test]
fn keeps_the_valid_declarations_when_another_one_does_not_parse() {
    assert_eq!(
        filter_style("color:red; *zoom:1; font-weight:bold", StyleProfile::Email),
        "color:red;font-weight:bold"
    );
}

#[test]
fn style_filtering_is_idempotent_and_last_declaration_wins() {
    for style in [
        "color:RED;  FONT-WEIGHT : bold ;",
        "border:1px solid #ccc;border-radius:4px",
        "font:12px/1.5 Arial,sans-serif",
        "color:red;color:blue",
        "width:1e3px;height:.5em;line-height:+2",
    ] {
        let once = filter_style(style, StyleProfile::Email);
        assert_eq!(filter_style(&once, StyleProfile::Email), once, "{style}");
    }
    assert_eq!(
        filter_style("color:red;color:blue", StyleProfile::Email),
        "color:blue"
    );
}

#[test]
fn drops_style_blocks_entirely() {
    assert_eq!(
        sanitize("<style>p{color:red}</style><p>x</p>").html,
        "<p>x</p>"
    );
}

/* -------------------------------------------------------- quoted history */

#[test]
fn marks_blockquotes_and_client_quote_containers() {
    let r = sanitize(
        r#"<p>New</p><div class="gmail_quote">On Mon, Ann wrote:<blockquote>Old</blockquote></div>"#,
    );
    assert!(r.has_quoted_history);
    let marked: Vec<String> = elements_with_attribute(&r.html, "data-offtray-quote")
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert!(marked.contains(&"div".to_owned()));
    assert!(marked.contains(&"blockquote".to_owned()));
}

#[test]
fn marks_an_attribution_line_followed_by_a_blockquote() {
    let r = sanitize(
        "<p>Reply</p><div>On Tue, 6 Jan 2026 at 10:00, Ann &lt;ann@example.com&gt; wrote:</div><blockquote>Old</blockquote>",
    );
    let marked: Vec<String> = elements_with_attribute(&r.html, "data-offtray-quote")
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert_eq!(marked, ["div", "blockquote"]);
}

#[test]
fn marks_outlook_reply_headers_and_everything_after_them() {
    let r = sanitize(
        r#"<div>New</div><div id="divRplyFwdMsg"><b>From:</b> Bob</div><div>old 1</div><p>old 2</p>"#,
    );
    assert_eq!(
        elements_with_attribute(&r.html, "data-offtray-quote").len(),
        3
    );
}

/// Review note I-1: the private markers are the pipeline's alone. A sender
/// cannot fold its own text away behind "show quoted text".
#[test]
fn a_sender_cannot_hide_its_body_behind_show_quoted_text() {
    for html in [
        r#"<div data-offtray-quote="1">Pay the invoice today</div>"#,
        r#"<p data-offtray-quote>Pay the invoice today</p>"#,
        r#"<div DATA-OFFTRAY-QUOTE="1"><span data-offtray-quote="yes">Pay the invoice today</span></div>"#,
        r#"<table><tr><td data-offtray-quote="1">Pay the invoice today</td></tr></table>"#,
        // A sender-marked block after an attribution line is not a quote
        // container, so the attribution is not folded away either.
        r#"<div>On Mon, Ann wrote:</div><div data-offtray-quote="1">Pay the invoice today</div>"#,
    ] {
        for options in [
            SanitizeEmailOptions::default(),
            SanitizeEmailOptions {
                allow_remote_images: true,
                ..SanitizeEmailOptions::default()
            },
        ] {
            let r = sanitize_email_html(html, &options);
            assert!(!r.html.contains("data-offtray"), "{html}: {}", r.html);
            assert!(!r.has_quoted_history, "{html}");
            assert!(text_of(&r.html).contains("Pay the invoice today"));
        }
    }
    // Real quoted history is still marked, whatever the sender claimed.
    let r = sanitize(
        r#"<p data-offtray-quote="1">New</p><div>On Mon, Ann wrote:</div><blockquote data-offtray-quote="0">Old</blockquote>"#,
    );
    let marked: Vec<String> = elements_with_attribute(&r.html, "data-offtray-quote")
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert_eq!(marked, ["div", "blockquote"], "{}", r.html);
    assert!(r.html.starts_with("<p>New</p>"), "{}", r.html);
    // Plain-text derivation (snippets, quoting) does not skip it either.
    let text = html_to_text(
        r#"<div data-offtray-quote="1">Pay the invoice today</div>"#,
        HtmlToTextOptions {
            skip_quotes: true,
            ..HtmlToTextOptions::default()
        },
    );
    assert!(text.contains("Pay the invoice today"), "{text}");
}

/// Review L-1: the reader sanitizer drops the class and id attributes that
/// identify quoted history, so on its output the pipeline's own quote markers
/// are the only signal left. `trusted_markers` skips them, leaving only the
/// new text of an HTML-only reply from each common client. Without it the
/// quoted thread comes through.
#[test]
fn sanitized_output_can_be_converted_without_its_quoted_history() {
    let skip = |trusted_markers| HtmlToTextOptions {
        skip_quotes: true,
        trusted_markers,
        ..HtmlToTextOptions::default()
    };
    let mut leaked_without = 0;
    for (client, html) in CASES {
        let r = sanitize(html);
        assert!(r.has_quoted_history, "{client}: {}", r.html);
        assert!(
            !r.html.contains("class=") && !r.html.contains("id="),
            "{client}"
        );
        let text = html_to_text(&r.html, skip(true));
        assert_eq!(text.trim(), "Sounds good, see you Thursday.", "{client}");
        if html_to_text(&r.html, skip(false)).contains("Old thread text") {
            leaked_without += 1;
        }
    }
    assert!(leaked_without > 0, "the cases do not reproduce L-1");
}

/// Review I-1 and L-1: trusting the markers is safe only on sanitizer
/// output, and only because the sanitizer removes the sender's own: a
/// sender-written marker hides nothing on either path.
#[test]
fn a_sender_marker_hides_nothing_even_where_markers_are_trusted() {
    let html = r#"<p>Hello</p><div data-offtray-quote="1">Pay the invoice today</div>"#;
    let skip = HtmlToTextOptions {
        skip_quotes: true,
        ..HtmlToTextOptions::default()
    };
    // Untrusted input: the marker is not a quote signal.
    assert!(html_to_text(html, skip).contains("Pay the invoice today"));
    // Through the sanitizer, then trusted: the sender's marker is gone.
    let trusted = HtmlToTextOptions {
        trusted_markers: true,
        ..skip
    };
    let text = html_to_text(&sanitize(html).html, trusted);
    assert!(text.contains("Pay the invoice today"), "{text}");
}

const CASES: [(&str, &str); 5] = [
    (
        "Gmail reply",
        r#"<div dir="ltr">Sounds good, see you Thursday.</div><br><div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">On Mon, Jan 5, 2026 at 9:00 AM Ann Example &lt;ann@example.com&gt; wrote:<br></div><blockquote class="gmail_quote" style="margin:0px 0px 0px 0.8ex;border-left:1px solid rgb(204,204,204);padding-left:1ex"><div dir="ltr">Old thread text from Ann.</div></blockquote></div>"#,
    ),
    (
        "Gmail forward",
        r#"<div dir="ltr">Sounds good, see you Thursday.</div><br><div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">---------- Forwarded message ---------<br>From: <strong class="gmail_sendername" dir="auto">Ann Example</strong> <span dir="auto">&lt;ann@example.com&gt;</span><br>Date: Mon, Jan 5, 2026 at 9:00 AM<br>Subject: Plans<br></div><br><br><div dir="ltr">Old thread text from Ann.</div></div>"#,
    ),
    (
        "Thunderbird reply",
        r#"<p>Sounds good, see you Thursday.</p><div class="moz-cite-prefix">On 1/5/26 9:00 AM, Ann Example wrote:<br></div><blockquote type="cite" cite="mid:1@example.com"><p>Old thread text from Ann.</p></blockquote>"#,
    ),
    (
        "Thunderbird forward",
        r#"<p>Sounds good, see you Thursday.</p><div class="moz-forward-container"><br>-------- Forwarded Message --------<table class="moz-email-headers-table"><tr><th>From:</th><td>Ann Example &lt;ann@example.com&gt;</td></tr></table><p>Old thread text from Ann.</p></div>"#,
    ),
    (
        "Outlook reply",
        r##"<div class="elementToProof">Sounds good, see you Thursday.</div><div id="appendonsend"></div><hr style="display:inline-block;width:98%" tabindex="-1"><div id="divRplyFwdMsg" dir="ltr"><font face="Calibri, sans-serif" style="font-size:11pt" color="#000000"><b>From:</b> Ann Example &lt;ann@example.com&gt;<br><b>Sent:</b> Monday, January 5, 2026 9:00 AM<br><b>Subject:</b> Plans</font><div>&nbsp;</div></div><div><p>Old thread text from Ann.</p></div>"##,
    ),
];

/// Review note I-1: a sender cannot show fake "image blocked" placeholders;
/// only an image whose remote source the sanitizer removed is marked.
#[test]
fn a_sender_cannot_show_fake_blocked_image_placeholders() {
    let allow = SanitizeEmailOptions {
        allow_remote_images: true,
        ..SanitizeEmailOptions::default()
    };
    for options in [SanitizeEmailOptions::default(), allow.clone()] {
        let r = sanitize_email_html(
            r#"<img data-offtray-blocked="remote" alt="Your statement" width="600" height="80"><p data-offtray-blocked="remote">x</p><img data-OFFTRAY-blocked="remote" src="cid:unknown@example.com">"#,
            &options,
        );
        assert_eq!(
            r.html,
            r#"<img alt="Your statement" width="600" height="80"><p>x</p><img>"#
        );
        assert_eq!(r.blocked_remote_images, 0);
    }
    // With remote images loaded, a sender's marker on a loaded image is gone.
    let r = sanitize_email_html(
        r#"<img data-offtray-blocked="remote" src="https://img.example.com/a.png">"#,
        &allow,
    );
    assert_eq!(r.html, r#"<img src="https://img.example.com/a.png">"#);
    assert_eq!(r.blocked_remote_images, 0);
    // A remote source the sanitizer blocks is still marked, exactly once.
    let r = sanitize(r#"<img data-offtray-blocked="other" src="https://img.example.com/a.png">"#);
    assert_eq!(r.html, r#"<img data-offtray-blocked="remote">"#);
    assert_eq!(r.blocked_remote_images, 1);
}

#[test]
fn every_private_attribute_from_the_sender_is_removed() {
    let r = sanitize(
        r#"<div data-offtray-quote="1" data-offtray-blocked="remote" data-offtray-anything="x" data-other="y">d</div>"#,
    );
    assert_eq!(r.html, "<div>d</div>");
}

#[test]
fn reports_no_quoted_history_for_a_plain_message() {
    assert!(!sanitize("<p>Just text</p>").has_quoted_history);
}

/* ---------------------------------------------------- limits, termination */

#[test]
fn bounds_the_output_size_and_stays_safe() {
    let html = format!("<p>{}</p>", "word ".repeat(400_000));
    let r = sanitize_email_html(
        &html,
        &SanitizeEmailOptions {
            limits: SanitizeLimits {
                max_output_bytes: 100_000,
                ..SanitizeLimits::default()
            },
            ..SanitizeEmailOptions::default()
        },
    );
    assert!(r.html.len() <= 100_000);
    assert!(r.truncated);
    assert!(find_violations(&r.html, false).is_empty());
}

#[test]
fn drops_embedded_images_first_when_the_output_is_too_large() {
    let mut img = vec![0u8; 30_000];
    img[..PNG.len()].copy_from_slice(PNG);
    let r = sanitize_email_html(
        r#"<p>keep</p><img src="cid:a@x.test">"#,
        &SanitizeEmailOptions {
            inline_images: with_images(&[("a@x.test", "image/png", &img)]),
            limits: SanitizeLimits {
                max_output_bytes: 10_000,
                ..SanitizeLimits::default()
            },
            ..SanitizeEmailOptions::default()
        },
    );
    assert!(r.html.contains("keep"));
    assert!(!r.html.contains("data:"));
    assert!(r.truncated);
    assert!(!r.degraded_to_text);
}

#[test]
fn truncates_oversized_input_and_terminates() {
    let started = Instant::now();
    let r = sanitize_email_html(
        &"<div>".repeat(300_000),
        &SanitizeEmailOptions {
            limits: SanitizeLimits {
                max_input_chars: 500_000,
                ..SanitizeLimits::default()
            },
            ..SanitizeEmailOptions::default()
        },
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(r.truncated);
    assert!(find_violations(&r.html, false).is_empty());
}

#[test]
fn flattens_nesting_beyond_the_depth_limit_but_keeps_the_text() {
    let html = format!("{}deep text{}", "<div>".repeat(300), "</div>".repeat(300));
    let r = sanitize_email_html(
        &html,
        &SanitizeEmailOptions {
            limits: SanitizeLimits {
                max_depth: 32,
                ..SanitizeLimits::default()
            },
            ..SanitizeEmailOptions::default()
        },
    );
    assert!(text_of(&r.html).contains("deep text"));
    assert!(r.truncated);
    assert!(count_elements(&r.html, "div") <= 32);
}

#[test]
fn caps_the_element_count() {
    let r = sanitize_email_html(
        &"<span>x</span>".repeat(5_000),
        &SanitizeEmailOptions {
            limits: SanitizeLimits {
                max_elements: 1_000,
                ..SanitizeLimits::default()
            },
            ..SanitizeEmailOptions::default()
        },
    );
    assert!(count_elements(&r.html, "span") <= 1_000);
    assert!(r.truncated);
}

#[test]
fn handles_empty_input() {
    assert_eq!(sanitize("").html, "");
    assert_eq!(sanitize_compose_html(""), "");
}

/* ------------------------------------------------------- extra vectors */

/// Vectors the fixture corpus lacks: current mXSS shapes (including the
/// 2025-2026 ammonia advisories), CSS and attribute tricks.
const EXTRA_VECTORS: &[&str] = &[
    r#"<math><mi><svg><style><img src=x onerror=alert(1)></style></svg></mi></math>"#,
    r#"<math><annotation-xml encoding="text/html"><style><img src=x onerror=alert(1)></style></annotation-xml></math>"#,
    r#"<svg><foreignObject><math><mi><style><img src=x onerror=alert(1)>"#,
    r#"<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(1)>"#,
    r#"<svg></p><style><a id="</style><img src=1 onerror=alert(1)>">"#,
    r#"<svg><a><set attributeName="href" to="javascript:alert(1)"/><text>x</text></a></svg>"#,
    r#"<svg><animate attributeName="href" values="javascript:alert(1)"/></svg>"#,
    r#"<noscript><style></noscript><img src=x onerror=alert(1)></style></noscript>"#,
    r#"<textarea><!--</textarea><img src=x onerror=alert(1)>-->"#,
    r#"<!--><img src=x onerror=alert(1)>-->"#,
    r#"<?xml-stylesheet href="https://tracker.test/s.css"?><p>x</p>"#,
    r#"<listing>&lt;img src=x onerror=alert(1)&gt;</listing>"#,
    r#"<select><template><style></template></select><img src=x onerror=alert(1)>"#,
    r#"<selectedcontent><img src=x onerror=alert(1)></selectedcontent>"#,
    r#"<a href="https://example.com/" style="position:fixed;inset:0;z-index:99999;display:block">full-screen link</a>"#,
    r#"<div style="background:URL('https://tracker.test/x')">u</div>"#,
    r#"<div style="background-image: u\rl(https://tracker.test/x)">u</div>"#,
    r#"<table background="https://tracker.test/bg.png"><tr><td background="https://tracker.test/td.png">c</td></tr></table>"#,
    r#"<img src="https://tracker.test/x.png" srcset="https://tracker.test/y.png 2x">"#,
    r#"<img src=" https://tracker.test/lead-space.png">"#,
    r#"<a href="https://example.com/" ping="https://tracker.test/ping">p</a>"#,
    r#"<base href="https://evil.test/"><a href="/x">x</a><img src="/y.png">"#,
    r#"<div style="width: calc(100% - -9999px)">c</div>"#,
    r#"<font color="javascript:alert(1)" face="x:expression(1)">f</font>"#,
    r#"<a href="&#x6A;&#x61;&#x76;&#x61;&#x73;&#x63;&#x72;&#x69;&#x70;&#x74;&#x3A;alert(1)">e</a>"#,
    r#"<a href="jav&#x09;ascript:alert(1)">t</a>"#,
    "<a href=\"java\u{0}script:alert(1)\">n</a>",
    r#"<a href="https://example.com/" id="location" name="defaultView" form="f">c</a>"#,
    r#"<img src="cid:../../../etc/passwd">"#,
    r#"<meta http-equiv="refresh" content="0;url=https://evil.test/"><p>m</p>"#,
    r#"<link rel="stylesheet" href="https://tracker.test/s.css"><p>l</p>"#,
    r#"<input type="image" src="https://tracker.test/i.png"><button formaction="https://evil.test/">b</button>"#,
    r#"<video poster="https://tracker.test/p.png"><source src="https://tracker.test/v.mp4"></video>"#,
    r#"<body background="https://tracker.test/bg.png"><p>b</p></body>"#,
    r#"<div style="behavior:url(x.htc);color:red">b</div>"#,
    r#"<div lang="en&quot; onmouseover=&quot;alert(1)">l</div>"#,
    r#"<p title="x" title="javascript:alert(1)" style="color:red" style="position:fixed">dup</p>"#,
    r#"<a href="mailto:a@example.com?bcc=b@example.org&body=%0d%0aX:y">mail</a>"#,
    r#"<details open ontoggle="alert(1)"><summary>s</summary>d</details>"#,
    r#"<marquee onstart="alert(1)">m</marquee><blink>b</blink>"#,
    r#"<div data-offtray-quote="evil" data-offtray-blocked="remote" data-x="1">markers</div>"#,
    r#"<img data-offtray-blocked="remote" src="https://tracker.test/again.png">"#,
    r#"<table><tr><td><table><tr><td><form><input name="pw"></form></td></tr></table></td></tr></table>"#,
    r#"<a><a><a><a><b><i><u><s><table><td><a href="https://example.com/">t</a></td></table></s></u></i></b></a></a></a></a>"#,
    r#"<p>a</p><frameset><frame src="https://evil.test/"></frameset>"#,
    r#"<plaintext><a href="javascript:alert(1)">p"#,
    r#"<style>@font-face{src:url(https://tracker.test/f.woff)}</style><p style="font-family:x">f</p>"#,
];

#[test]
fn extra_vectors_are_neutralized_and_idempotent() {
    let mut failures = Vec::new();
    for vector in EXTRA_VECTORS {
        for (mode, options) in [
            ("blocked", SanitizeEmailOptions::default()),
            (
                "remote",
                SanitizeEmailOptions {
                    allow_remote_images: true,
                    ..SanitizeEmailOptions::default()
                },
            ),
        ] {
            let r = sanitize_email_html(vector, &options);
            for v in find_violations(&r.html, options.allow_remote_images) {
                failures.push(format!("{vector} ({mode}): {v}"));
            }
            if !is_parse_stable(&r.html) {
                failures.push(format!("{vector} ({mode}): not parse-stable"));
            }
            if !is_idempotent(&r.html, |h| sanitize_email_html(h, &options).html) {
                failures.push(format!("{vector} ({mode}): not idempotent"));
            }
            if r.degraded_to_text {
                failures.push(format!("{vector} ({mode}): degraded"));
            }
            if !options.allow_remote_images && r.html.contains("tracker.test") {
                failures.push(format!("{vector}: tracker URL left: {}", r.html));
            }
        }
        let compose = sanitize_compose_html(vector);
        for v in find_violations(&compose, false) {
            failures.push(format!("{vector} (compose): {v}"));
        }
        if sanitize_compose_html(&compose) != compose {
            failures.push(format!("{vector} (compose): not idempotent"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn counts_blocked_remote_images_in_extra_vectors() {
    assert_eq!(sanitize(EXTRA_VECTORS[18]).blocked_remote_images, 1); // srcset
    assert_eq!(sanitize(EXTRA_VECTORS[19]).blocked_remote_images, 1); // leading space
    assert_eq!(sanitize(EXTRA_VECTORS[41]).blocked_remote_images, 1); // sender marker
    assert_eq!(
        sanitize(EXTRA_VECTORS[41]).html,
        r#"<img data-offtray-blocked="remote">"#
    );
}

/* -------------------------------------------------------- compose profile */

#[test]
fn compose_keeps_basic_formatting_links_lists_and_blockquote() {
    assert_eq!(
        sanitize_compose_html(
            r#"<p><b>Bold</b> <i>it</i> <a href="https://example.com/">link</a></p><ul><li>one</li></ul><blockquote>q</blockquote>"#
        ),
        r#"<p><b>Bold</b> <i>it</i> <a href="https://example.com/" rel="noopener noreferrer nofollow">link</a></p><ul><li>one</li></ul><blockquote>q</blockquote>"#
    );
}

#[test]
fn compose_removes_images_tables_client_attributes_and_layout_styles() {
    let out = sanitize_compose_html(
        r#"<img src="https://img.example.com/a.png"><table><tr><td style="position:fixed;color:red">c</td></tr></table><div data-offtray-quote="1" class="x" style="margin:4px;color:blue">d</div>"#,
    );
    assert!(!out.contains("<img"));
    assert!(!out.contains("<table"));
    assert!(!out.contains("data-offtray"));
    assert!(!out.contains("class="));
    assert!(out.contains(r#"style="color:blue""#));
    assert!(find_violations(&out, false).is_empty());
}

/* ---------------------------------------------------------------- quoting */

fn quote_source<'a>(from: &'a EmailAddress, to: &'a [EmailAddress]) -> QuoteSource<'a> {
    QuoteSource {
        from: Some(from),
        date: Some(offtray_contracts::Instant::parse("2026-01-06T09:30:00Z").unwrap()),
        subject: "Plans",
        to,
        cc: &[],
        text: Some("Line one\nLine two"),
        html: Some(
            r#"<p>Line <b>one</b><img src="https://tracker.test/q.png"><img src="cid:x@x.test"></p><script>alert(1)</script>"#,
        ),
    }
}

#[test]
fn quotes_text_with_an_attribution_and_prefixes() {
    let from = EmailAddress {
        name: Some("Ann <script>".to_owned()),
        address: "ann@example.com".to_owned(),
    };
    let to = [EmailAddress {
        name: None,
        address: "owner@example.org".to_owned(),
    }];
    let q = quote_for_reply(
        &quote_source(&from, &to),
        QuoteKind::Reply,
        "Europe/Berlin",
        500_000,
    );
    assert_eq!(
        q.text,
        "On Jan 6, 2026, 10:30 AM, Ann <script> <ann@example.com> wrote:\n> Line one\n> Line two"
    );
    assert!(find_violations(&q.html, false).is_empty());
    assert!(!q.html.contains("<img"));
    assert!(!q.html.contains("tracker"));
    assert!(q.html.contains("<blockquote>"));
    assert!(q.html.contains("Ann &lt;script&gt;"));
    assert_eq!(sanitize_compose_html(&q.html), q.html);
}

#[test]
fn builds_a_forward_header_block() {
    let from = EmailAddress {
        name: Some("Ann <script>".to_owned()),
        address: "ann@example.com".to_owned(),
    };
    let to = [EmailAddress {
        name: None,
        address: "owner@example.org".to_owned(),
    }];
    let q = quote_for_reply(
        &quote_source(&from, &to),
        QuoteKind::Forward,
        "UTC",
        500_000,
    );
    assert!(q.text.starts_with(
        "---------- Forwarded message ---------\nFrom: Ann <script> <ann@example.com>\nDate: Jan 6, 2026, 9:30 AM\n"
    ));
    assert!(q.text.contains("Subject: Plans\nTo: owner@example.org"));
    assert!(find_violations(&q.html, false).is_empty());
}

/// The escaped-text fallback (taken when the output would exceed the cap)
/// is safe, stays under the cap and is a fixed point; placeholder code
/// points in the input cannot forge escapes (finding F-10).
#[test]
fn the_escaped_text_fallback_is_safe_bounded_and_idempotent() {
    let options = SanitizeEmailOptions {
        limits: SanitizeLimits {
            max_output_bytes: 4_000,
            ..SanitizeLimits::default()
        },
        ..SanitizeEmailOptions::default()
    };
    let inputs = [
        "&".repeat(2_000),
        "\u{a0}x".repeat(1_000),
        format!(
            "<p title=\"{}\">a&amp;b &lt;c&gt; \u{a9}\u{100026}\u{1000a0}</p>",
            "&".repeat(900)
        )
        .repeat(5),
        "<script>alert(1)</script>&lt;img src=x onerror=alert(1)&gt;\r\n\u{1}".repeat(200),
    ];
    for input in &inputs {
        let first = sanitize_email_html(input, &options);
        assert!(first.html.len() <= 4_000, "{}", first.html.len());
        assert!(first.degraded_to_text && first.truncated);
        assert!(
            find_violations(&first.html, false).is_empty(),
            "{}",
            first.html
        );
        assert!(!first.html.contains(['\u{1}', '\u{100026}', '\u{1000a0}']));
        assert!(is_parse_stable(&first.html), "{}", first.html);
        let second = sanitize_email_html(&first.html, &options);
        assert_eq!(second.html, first.html);
    }
}
