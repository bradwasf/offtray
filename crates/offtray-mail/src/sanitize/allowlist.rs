//! Stage 2b: the `ammonia` allowlist, an independently maintained second
//! allowlist over the output of this crate's own allowlist walk (stage 2a).
//!
//! `ammonia` is configured exactly as tightly as [`Policy`]: the same tags
//! (everything else is unwrapped), [`DROP_SUBTREE`] removed with its content,
//! the same generic and per-tag attributes, comments stripped, no `id`, no
//! `class`, relative URLs denied, `rel` set on every link. Every surviving
//! attribute value then passes this crate's validators through ammonia's
//! `attribute_filter` hook (the same fixed-point checks the final
//! verification applies), so a value ammonia lets through but the policy
//! does not is dropped here as well.
//!
//! What `ammonia` cannot express is handled around it (see the README):
//! its URL schemes are global, so `data` is enabled for `img src` and the
//! filter refuses `data:` everywhere except a validated raster image; `cid:`
//! resolution and remote-image counting happen in stage 2a; inline styles
//! are filtered by this crate's CSS filter, not by ammonia's.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use ammonia::{Builder, UrlRelative};

use crate::html::guard::guard_markup;

use super::css::StyleProfile;
use super::policy::{
    COMPOSE_POLICY, DROP_SUBTREE, EMAIL_POLICY, LINK_REL, Policy, validate_attribute,
};
use super::url::{is_canonical_data_image, is_canonical_https_url, sanitize_link_href};

/// The per-attribute check run inside ammonia (and equivalent to the final
/// verification of stage 4).
fn filter_attribute<'v>(
    policy: &Policy,
    allow_remote_images: bool,
    tag: &str,
    name: &str,
    value: &'v str,
) -> Option<Cow<'v, str>> {
    if !policy.allows_tag(tag) || !policy.allows_attribute(tag, name) || name.starts_with("on") {
        return None;
    }
    match name {
        "href" => (tag == "a")
            .then(|| sanitize_link_href(value))
            .flatten()
            .map(Cow::Owned),
        "src" => {
            let ok = tag == "img"
                && policy.images
                && (is_canonical_data_image(value)
                    || (allow_remote_images && is_canonical_https_url(value)));
            ok.then_some(Cow::Borrowed(value))
        }
        "rel" => (tag == "a" && value == LINK_REL).then_some(Cow::Borrowed(value)),
        _ => validate_attribute(tag, name, value, policy.profile).map(Cow::Owned),
    }
}

fn builder(policy: &'static Policy, allow_remote_images: bool) -> Builder<'static> {
    let tags: HashSet<&'static str> = policy.tags.iter().copied().collect();
    let clean_content: HashSet<&'static str> = DROP_SUBTREE
        .iter()
        .copied()
        .filter(|t| !tags.contains(t))
        .collect();
    let tag_attributes: HashMap<&'static str, HashSet<&'static str>> = policy
        .tag_attributes()
        .iter()
        .map(|(tag, names)| (*tag, names.iter().copied().collect()))
        .collect();
    let mut schemes: HashSet<&'static str> = ["http", "https", "mailto"].into_iter().collect();
    if policy.images {
        // ammonia's schemes apply to every URL attribute; `data:` is needed
        // for validated raster images and refused elsewhere by the filter.
        schemes.insert("data");
    }
    let mut b = Builder::empty();
    b.tags(tags)
        .clean_content_tags(clean_content)
        .generic_attributes(policy.generic_attributes().iter().copied().collect())
        .generic_attribute_prefixes(HashSet::new())
        .tag_attributes(tag_attributes)
        .tag_attribute_values(HashMap::new())
        .set_tag_attribute_values(HashMap::new())
        .allowed_classes(HashMap::new())
        .url_schemes(schemes)
        .url_relative(UrlRelative::Deny)
        .link_rel(Some(LINK_REL))
        .strip_comments(true)
        .id_prefix(None)
        .attribute_filter(move |tag, name, value| {
            filter_attribute(policy, allow_remote_images, tag, name, value)
        });
    b
}

static EMAIL_BLOCKED: LazyLock<Builder<'static>> = LazyLock::new(|| builder(&EMAIL_POLICY, false));
static EMAIL_REMOTE: LazyLock<Builder<'static>> = LazyLock::new(|| builder(&EMAIL_POLICY, true));
static COMPOSE: LazyLock<Builder<'static>> = LazyLock::new(|| builder(&COMPOSE_POLICY, false));

/// Runs `html` (the serialized output of stage 2a) through the configured
/// ammonia builder of `policy`.
pub(crate) fn clean(html: &str, policy: &Policy, allow_remote_images: bool) -> String {
    let builder: &Builder<'static> = match (policy.profile, allow_remote_images) {
        (StyleProfile::Compose, _) => &COMPOSE,
        (StyleProfile::Email, false) => &EMAIL_BLOCKED,
        (StyleProfile::Email, true) => &EMAIL_REMOTE,
    };
    // ammonia's parser gets the same per-tag bound as ours.
    let (guarded, _) = guard_markup(html);
    builder.clean(&guarded).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(html: &str) -> String {
        clean(html, &EMAIL_POLICY, false)
    }

    #[test]
    fn ammonia_enforces_the_allowlist() {
        assert_eq!(email("<p>a</p><script>alert(1)</script>"), "<p>a</p>");
        assert_eq!(
            email("<p id=\"x\" class=\"y\" onclick=\"z\">a</p>"),
            "<p>a</p>"
        );
        assert_eq!(email("<blink>b</blink><!-- c -->"), "b");
        assert_eq!(
            email("<a href=\"https://example.com/\" target=\"_blank\">a</a>"),
            "<a href=\"https://example.com/\" rel=\"noopener noreferrer nofollow\">a</a>"
        );
        assert_eq!(
            email("<a href=\"/relative\">a</a>"),
            "<a rel=\"noopener noreferrer nofollow\">a</a>"
        );
        assert_eq!(
            email("<a href=\"data:image/png;base64,iVBORw0KGgo=\">a</a>"),
            "<a rel=\"noopener noreferrer nofollow\">a</a>"
        );
        assert_eq!(email("<img src=\"https://tracker.test/x.png\">"), "<img>");
        assert_eq!(
            clean(
                "<img src=\"https://img.example.com/x.png\">",
                &EMAIL_POLICY,
                true
            ),
            "<img src=\"https://img.example.com/x.png\">"
        );
        assert_eq!(
            email("<p style=\"position:fixed;color:red\">a</p>"),
            "<p style=\"color:red\">a</p>"
        );
        assert_eq!(email("<svg><a href=\"javascript:x\">s</a></svg>"), "");
        assert_eq!(
            clean(
                "<img src=\"x\"><table><tr><td>c</td></tr></table>",
                &COMPOSE_POLICY,
                false
            ),
            "c"
        );
    }
}
