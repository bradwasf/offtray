//! Gmail labels as mailboxes.
//!
//! - System labels with a role: `INBOX` (inbox), `SENT` (sent), `DRAFT`
//!   (drafts), `SPAM` (junk), `TRASH` (trash), `IMPORTANT` (important).
//! - Category labels (`CATEGORY_PERSONAL`, `_SOCIAL`, `_PROMOTIONS`,
//!   `_UPDATES`, `_FORUMS`): listed without a role, named after Gmail's tabs
//!   (Primary, Social, Promotions, Updates, Forums).
//! - `UNREAD` and `STARRED` are flags (`seen`, `flagged`), not mailboxes.
//! - Every other system label (`CHAT` and any Google adds later) is hidden:
//!   not listed and not reported as membership. Mutations never remove a
//!   hidden label, so Gmail keeps that membership.
//! - User labels are listed with their `/` hierarchy; the parent is the
//!   user label whose full name is the prefix, when it exists.
//! - There is no archive mailbox: archived means "no `INBOX` label".

use std::collections::{BTreeMap, BTreeSet};

use offtray_contracts::domain::{MailboxKind, MailboxRole};
use offtray_contracts::provider::ProviderMailbox;

use crate::api::{LabelJson, is_gmail_id};
use crate::message::{STARRED, UNREAD};

pub(crate) const INBOX: &str = "INBOX";
pub(crate) const SENT: &str = "SENT";
pub(crate) const SPAM: &str = "SPAM";
pub(crate) const TRASH: &str = "TRASH";

/// What a label is to the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LabelClass {
    Mailbox(ProviderMailbox),
    Flag,
    Hidden,
}

fn system(id: &str) -> Option<(Option<MailboxRole>, &'static str)> {
    Some(match id {
        "INBOX" => (Some(MailboxRole::Inbox), "Inbox"),
        "SENT" => (Some(MailboxRole::Sent), "Sent"),
        "DRAFT" => (Some(MailboxRole::Drafts), "Drafts"),
        "SPAM" => (Some(MailboxRole::Junk), "Spam"),
        "TRASH" => (Some(MailboxRole::Trash), "Trash"),
        "IMPORTANT" => (Some(MailboxRole::Important), "Important"),
        "CATEGORY_PERSONAL" => (None, "Primary"),
        "CATEGORY_SOCIAL" => (None, "Social"),
        "CATEGORY_PROMOTIONS" => (None, "Promotions"),
        "CATEGORY_UPDATES" => (None, "Updates"),
        "CATEGORY_FORUMS" => (None, "Forums"),
        _ => return None,
    })
}

fn is_system(label: &LabelJson) -> bool {
    label.kind.as_deref() != Some("user")
}

fn display(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(512)
        .collect()
}

/// Splits a user label name into hierarchy segments.
fn segments(name: &str) -> Vec<String> {
    let parts: Vec<String> = name
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(display)
        .collect();
    if parts.is_empty() {
        vec![display(name)]
    } else {
        parts
    }
}

/// Classifies every label and builds the mailbox list (sorted by key).
pub(crate) fn mailboxes(labels: &[LabelJson]) -> Vec<ProviderMailbox> {
    let user_names: BTreeMap<String, String> = labels
        .iter()
        .filter(|l| !is_system(l) && is_gmail_id(&l.id))
        .map(|l| (segments(&l.name).join("/"), l.id.clone()))
        .collect();
    let mut out: Vec<ProviderMailbox> = labels
        .iter()
        .filter_map(|l| match classify(l, &user_names) {
            LabelClass::Mailbox(m) => Some(m),
            LabelClass::Flag | LabelClass::Hidden => None,
        })
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out.dedup_by(|a, b| a.key == b.key);
    out
}

fn classify(label: &LabelJson, user_names: &BTreeMap<String, String>) -> LabelClass {
    if !is_gmail_id(&label.id) {
        return LabelClass::Hidden;
    }
    if is_system(label) {
        if label.id == UNREAD || label.id == STARRED {
            return LabelClass::Flag;
        }
        return match system(&label.id) {
            Some((role, name)) => LabelClass::Mailbox(ProviderMailbox {
                key: label.id.clone(),
                kind: MailboxKind::Label,
                role,
                name: name.to_owned(),
                path: vec![name.to_owned()],
                parent_key: None,
                selectable: true,
            }),
            None => LabelClass::Hidden,
        };
    }
    let path = segments(&label.name);
    let parent_key = (path.len() > 1)
        .then(|| user_names.get(&path[..path.len() - 1].join("/")).cloned())
        .flatten()
        .filter(|p| *p != label.id);
    LabelClass::Mailbox(ProviderMailbox {
        key: label.id.clone(),
        kind: MailboxKind::Label,
        role: None,
        name: path.last().cloned().unwrap_or_default(),
        path,
        parent_key,
        selectable: true,
    })
}

/// Keys of a mailbox list.
pub(crate) fn keys(list: &[ProviderMailbox]) -> BTreeSet<String> {
    list.iter().map(|m| m.key.clone()).collect()
}

/// 64-bit FNV-1a of the mailbox as announced (change detection only).
pub(crate) fn fingerprint(m: &ProviderMailbox) -> u64 {
    let text = serde_json::to_string(m).unwrap_or_default();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(id: &str, name: &str, kind: &str) -> LabelJson {
        LabelJson {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: Some(kind.to_owned()),
        }
    }

    #[test]
    fn classifies_labels() {
        let list = mailboxes(&[
            label("INBOX", "INBOX", "system"),
            label("UNREAD", "UNREAD", "system"),
            label("STARRED", "STARRED", "system"),
            label("CHAT", "CHAT", "system"),
            label("CATEGORY_SOCIAL", "CATEGORY_SOCIAL", "system"),
            label("Label_1", "Work", "user"),
            label("Label_2", "Work/Projects/Alpha", "user"),
            label("Label_3", "Work/Projects", "user"),
            label("Label_4", "Orphan/Child", "user"),
            label("bad/id", "x", "user"),
        ]);
        let keys: Vec<&str> = list.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "CATEGORY_SOCIAL",
                "INBOX",
                "Label_1",
                "Label_2",
                "Label_3",
                "Label_4"
            ]
        );
        let alpha = list.iter().find(|m| m.key == "Label_2");
        assert_eq!(
            alpha.map(|m| m.parent_key.as_deref()),
            Some(Some("Label_3"))
        );
        assert_eq!(alpha.map(|m| m.name.as_str()), Some("Alpha"));
        let orphan = list.iter().find(|m| m.key == "Label_4");
        assert_eq!(orphan.map(|m| m.parent_key.clone()), Some(None));
        assert_eq!(orphan.map(|m| m.path.len()), Some(2));
        assert!(list.iter().all(|m| m.role != Some(MailboxRole::Archive)));
        let social = list.iter().find(|m| m.key == "CATEGORY_SOCIAL");
        assert_eq!(social.map(|m| m.name.as_str()), Some("Social"));
    }
}
