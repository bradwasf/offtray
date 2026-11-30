//! LIST handling: roles, hierarchy, stable keys.
//!
//! Roles:
//! 1. `INBOX` is always `inbox`.
//! 2. RFC 6154 SPECIAL-USE attributes decide roles; each role at most once.
//! 3. Only when the server advertises neither SPECIAL-USE nor XLIST: a
//!    conservative map of well-known English names, top-level only (or
//!    directly under INBOX for INBOX-namespace servers), exact
//!    case-insensitive match, first candidate in preference order wins. A
//!    role an attribute already claimed is never guessed.

use std::collections::{HashMap, HashSet};

use offtray_contracts::domain::{MailboxKind, MailboxRole};
use offtray_contracts::provider::ProviderMailbox;

use crate::imap::ListEntry;
use crate::keys::mailbox_key;
use crate::mutf7;

/// Fallback names in preference order. Deliberately short.
pub const FALLBACK_NAMES: &[(MailboxRole, &[&str])] = &[
    (
        MailboxRole::Sent,
        &["Sent", "Sent Items", "Sent Messages", "Sent Mail"],
    ),
    (MailboxRole::Drafts, &["Drafts", "Draft"]),
    (
        MailboxRole::Trash,
        &["Trash", "Deleted Items", "Deleted Messages"],
    ),
    (
        MailboxRole::Junk,
        &["Junk", "Spam", "Junk E-mail", "Junk Email"],
    ),
    (MailboxRole::Archive, &["Archive", "Archives"]),
];

fn special_use_role(attr: &str) -> Option<MailboxRole> {
    Some(match attr.to_ascii_lowercase().as_str() {
        "\\sent" => MailboxRole::Sent,
        "\\drafts" => MailboxRole::Drafts,
        "\\trash" => MailboxRole::Trash,
        "\\junk" => MailboxRole::Junk,
        "\\archive" => MailboxRole::Archive,
        "\\all" => MailboxRole::All,
        "\\flagged" => MailboxRole::Starred,
        "\\important" => MailboxRole::Important,
        _ => return None,
    })
}

/// Assigns roles by wire name.
pub fn assign_roles(
    entries: &[ListEntry],
    special_use_supported: bool,
) -> HashMap<String, MailboxRole> {
    let mut roles = HashMap::new();
    let mut claimed = HashSet::new();
    for e in entries {
        if e.name.eq_ignore_ascii_case("INBOX") {
            roles.insert(e.name.clone(), MailboxRole::Inbox);
            claimed.insert(MailboxRole::Inbox);
            continue;
        }
        if let Some(role) = e.special_use.and_then(special_use_role)
            && claimed.insert(role)
        {
            roles.insert(e.name.clone(), role);
        }
    }
    if special_use_supported {
        return roles;
    }
    for (role, names) in FALLBACK_NAMES {
        if claimed.contains(role) {
            continue;
        }
        'names: for name in *names {
            for e in entries {
                if roles.contains_key(&e.name) || e.no_select {
                    continue;
                }
                let delimiter = e.delimiter.as_deref().unwrap_or("");
                let under_inbox = format!("INBOX{delimiter}{name}");
                if e.name.eq_ignore_ascii_case(name)
                    || (!delimiter.is_empty() && e.name.eq_ignore_ascii_case(&under_inbox))
                {
                    roles.insert(e.name.clone(), *role);
                    claimed.insert(*role);
                    break 'names;
                }
            }
        }
    }
    roles
}

/// A folder as the adapter sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxInfo {
    pub key: String,
    /// Wire name, used in commands.
    pub path: String,
    pub role: Option<MailboxRole>,
    pub selectable: bool,
    pub provider: ProviderMailbox,
}

impl MailboxInfo {
    /// What a change of which must be reported (role, selectability, parent, name).
    pub fn signature(&self) -> String {
        let p = &self.provider;
        format!(
            "{}|{}|{}",
            p.role.map_or("", role_str),
            u8::from(p.selectable),
            p.parent_key.as_deref().unwrap_or("")
        )
    }
}

fn role_str(role: MailboxRole) -> &'static str {
    match role {
        MailboxRole::Inbox => "inbox",
        MailboxRole::Archive => "archive",
        MailboxRole::Drafts => "drafts",
        MailboxRole::Sent => "sent",
        MailboxRole::Trash => "trash",
        MailboxRole::Junk => "junk",
        MailboxRole::All => "all",
        MailboxRole::Starred => "starred",
        MailboxRole::Important => "important",
    }
}

/// Builds the folder list from LIST entries.
pub fn build(entries: &[ListEntry], special_use_supported: bool) -> Vec<MailboxInfo> {
    let roles = assign_roles(entries, special_use_supported);
    let names: HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        if !seen.insert(e.name.clone()) {
            continue;
        }
        let raw_segments: Vec<&str> = match e.delimiter.as_deref() {
            Some(d) if !d.is_empty() => e.name.split(d).collect(),
            _ => vec![e.name.as_str()],
        };
        let parent = match e.delimiter.as_deref() {
            Some(d) if !d.is_empty() && raw_segments.len() > 1 => {
                e.name.rfind(d).map(|i| &e.name[..i])
            }
            _ => None,
        };
        let path: Vec<String> = raw_segments
            .iter()
            .map(|s| truncate(&mutf7::decode(s), 512))
            .collect();
        let selectable = !e.no_select;
        let role = roles.get(&e.name).copied();
        let key = mailbox_key(&e.name);
        out.push(MailboxInfo {
            key: key.clone(),
            path: e.name.clone(),
            role,
            selectable,
            provider: ProviderMailbox {
                key,
                kind: MailboxKind::Folder,
                role,
                name: path.last().cloned().unwrap_or_default(),
                path,
                parent_key: parent.filter(|p| names.contains(p)).map(mailbox_key),
                selectable,
            },
        });
    }
    out
}

fn truncate(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

pub fn find_role(mailboxes: &[MailboxInfo], role: MailboxRole) -> Option<&MailboxInfo> {
    mailboxes
        .iter()
        .find(|m| m.role == Some(role) && m.selectable)
}

/// Order in which folders are synced: inbox first, junk and trash last.
pub const fn sync_priority(role: Option<MailboxRole>) -> u8 {
    match role {
        Some(MailboxRole::Inbox) => 0,
        Some(MailboxRole::Sent) => 1,
        Some(MailboxRole::Drafts) => 2,
        Some(MailboxRole::Archive) => 3,
        None => 4,
        Some(MailboxRole::Starred | MailboxRole::Important | MailboxRole::All) => 5,
        Some(MailboxRole::Junk) => 6,
        Some(MailboxRole::Trash) => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, delimiter: &str, special_use: Option<&'static str>) -> ListEntry {
        ListEntry {
            name: name.to_owned(),
            delimiter: Some(delimiter.to_owned()),
            no_select: false,
            special_use,
        }
    }

    #[test]
    fn prefers_special_use_and_assigns_each_role_once() {
        let roles = assign_roles(
            &[
                entry("INBOX", "/", None),
                entry("Sent", "/", None),
                entry("Gesendet", "/", Some("\\Sent")),
                entry("Other", "/", Some("\\Sent")),
            ],
            true,
        );
        assert_eq!(roles.get("Gesendet"), Some(&MailboxRole::Sent));
        assert_eq!(roles.get("Other"), None);
        assert_eq!(roles.get("Sent"), None);
    }

    #[test]
    fn falls_back_to_inbox_namespace_names() {
        let roles = assign_roles(
            &[
                entry("INBOX", ".", None),
                entry("INBOX.Sent", ".", None),
                entry("INBOX.Trash", ".", None),
                entry("INBOX.Projects.Trash", ".", None),
            ],
            false,
        );
        assert_eq!(roles.get("INBOX.Sent"), Some(&MailboxRole::Sent));
        assert_eq!(roles.get("INBOX.Trash"), Some(&MailboxRole::Trash));
        assert_eq!(roles.get("INBOX.Projects.Trash"), None);
    }
}
