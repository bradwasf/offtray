//! Mail folders: the well-known folders found at connect (their ids map to
//! Offtray roles), the full folder listing through `mailFolders/delta`, and
//! the mailboxes reported to the engine.
//!
//! | Graph well-known name | role |
//! | --- | --- |
//! | `inbox` | inbox |
//! | `archive` | archive |
//! | `sentitems` | sent |
//! | `drafts` | drafts |
//! | `deleteditems` | trash |
//! | `junkemail` | junk |
//!
//! `outbox` and `syncissues` (with their subfolders) and folders Graph
//! marks `isHidden` are never shown. Every other folder is a user folder.

use std::collections::{BTreeMap, BTreeSet};

use offtray_contracts::domain::{MailboxKind, MailboxRole};
use offtray_contracts::provider::{CancellationToken, ProviderError, ProviderMailbox};
use serde_json::Value;

use crate::api::{Api, FolderJson, LinkKind, is_graph_id};

/// Most pages of a folder listing (100 folders each).
const MAX_FOLDER_PAGES: usize = 50;
/// Deepest folder path followed.
const MAX_DEPTH: usize = 64;

/// Ids of the well-known folders of one mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WellKnown {
    pub inbox: String,
    pub archive: Option<String>,
    pub sent: Option<String>,
    pub drafts: Option<String>,
    pub trash: Option<String>,
    pub junk: Option<String>,
    /// Outbox and Sync Issues: never shown.
    pub hidden: BTreeSet<String>,
}

impl WellKnown {
    /// Looks the well-known folders up (one request each).
    pub(crate) async fn fetch(
        api: &Api,
        cancel: &CancellationToken,
    ) -> Result<Self, ProviderError> {
        let get = async |name: &str| -> Result<Option<String>, ProviderError> {
            Ok(api
                .well_known(name, cancel)
                .await?
                .map(|f| f.id)
                .filter(|id| is_graph_id(id)))
        };
        let inbox = get("inbox").await?.ok_or_else(|| {
            ProviderError::permanent("Microsoft Graph reports no Inbox for this mailbox.")
                .with_diagnostic("folders:no-inbox")
        })?;
        let mut hidden = BTreeSet::new();
        for name in ["outbox", "syncissues"] {
            if let Some(id) = get(name).await? {
                hidden.insert(id);
            }
        }
        Ok(Self {
            inbox,
            archive: get("archive").await?,
            sent: get("sentitems").await?,
            drafts: get("drafts").await?,
            trash: get("deleteditems").await?,
            junk: get("junkemail").await?,
            hidden,
        })
    }

    pub(crate) fn role(&self, id: &str) -> Option<MailboxRole> {
        let is = |o: &Option<String>| o.as_deref() == Some(id);
        if self.inbox == id {
            Some(MailboxRole::Inbox)
        } else if is(&self.archive) {
            Some(MailboxRole::Archive)
        } else if is(&self.sent) {
            Some(MailboxRole::Sent)
        } else if is(&self.drafts) {
            Some(MailboxRole::Drafts)
        } else if is(&self.trash) {
            Some(MailboxRole::Trash)
        } else if is(&self.junk) {
            Some(MailboxRole::Junk)
        } else {
            None
        }
    }
}

/// Sync order: the folders people look at first come first.
fn role_rank(role: Option<MailboxRole>) -> u8 {
    match role {
        Some(MailboxRole::Inbox) => 0,
        Some(MailboxRole::Sent) => 1,
        Some(MailboxRole::Drafts) => 2,
        Some(MailboxRole::Archive) => 3,
        Some(MailboxRole::Junk) => 5,
        Some(MailboxRole::Trash) => 6,
        _ => 4,
    }
}

/// The visible folders, parents before children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FolderSnapshot {
    pub mailboxes: Vec<ProviderMailbox>,
    /// Fingerprint of each mailbox (name, path, parent, role).
    pub fingerprints: BTreeMap<String, u32>,
}

impl FolderSnapshot {
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.fingerprints.contains_key(id)
    }

    /// Folder ids in the order their messages are synced.
    pub(crate) fn sync_order(&self) -> Vec<String> {
        let mut ids: Vec<(u8, usize, &str)> = self
            .mailboxes
            .iter()
            .enumerate()
            .map(|(i, m)| (role_rank(m.role), i, m.key.as_str()))
            .collect();
        ids.sort_unstable();
        ids.into_iter().map(|(_, _, id)| id.to_owned()).collect()
    }
}

fn fingerprint(m: &ProviderMailbox) -> u32 {
    let text =
        serde_json::to_string(&(&m.name, &m.path, &m.parent_key, &m.role)).unwrap_or_default();
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, text.as_bytes());
    let b = digest.as_ref();
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn clean_name(name: Option<&str>) -> String {
    let n: String = name
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(256)
        .collect();
    let n = n.trim();
    if n.is_empty() {
        "(unnamed folder)".to_owned()
    } else {
        n.to_owned()
    }
}

/// Builds the visible mailboxes from a folder listing.
pub(crate) fn snapshot(folders: &[FolderJson], wk: &WellKnown) -> FolderSnapshot {
    let by_id: BTreeMap<&str, &FolderJson> = folders
        .iter()
        .filter(|f| is_graph_id(&f.id))
        .map(|f| (f.id.as_str(), f))
        .collect();
    // A folder is hidden when it, or any ancestor, is hidden.
    let hidden = |id: &str| -> bool {
        let mut current = Some(id);
        for _ in 0..MAX_DEPTH {
            let Some(c) = current else { return false };
            if wk.hidden.contains(c) {
                return true;
            }
            let Some(f) = by_id.get(c) else { return false };
            if f.is_hidden == Some(true) {
                return true;
            }
            current = f.parent_folder_id.as_deref();
        }
        true
    };
    let visible: BTreeMap<&str, &FolderJson> = by_id
        .iter()
        .filter(|(id, _)| !hidden(id))
        .map(|(id, f)| (*id, *f))
        .collect();
    let mut out: Vec<(usize, ProviderMailbox)> = Vec::new();
    for (id, f) in &visible {
        let mut path = vec![clean_name(f.display_name.as_deref())];
        let mut seen = BTreeSet::from([*id]);
        let mut parent = f.parent_folder_id.as_deref();
        let parent_key = parent
            .filter(|p| visible.contains_key(p))
            .map(str::to_owned);
        while let Some(p) = parent {
            let Some(pf) = visible.get(p) else { break };
            if !seen.insert(p) || path.len() >= MAX_DEPTH {
                break;
            }
            path.insert(0, clean_name(pf.display_name.as_deref()));
            parent = pf.parent_folder_id.as_deref();
        }
        let role = wk.role(id);
        out.push((
            path.len(),
            ProviderMailbox {
                key: (*id).to_owned(),
                kind: MailboxKind::Folder,
                role,
                name: path.last().cloned().unwrap_or_default(),
                path,
                parent_key,
                selectable: true,
            },
        ));
    }
    out.sort_by(|(da, a), (db, b)| {
        da.cmp(db)
            .then(role_rank(a.role).cmp(&role_rank(b.role)))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then(a.key.cmp(&b.key))
    });
    let mailboxes: Vec<ProviderMailbox> = out.into_iter().map(|(_, m)| m).collect();
    let fingerprints = mailboxes
        .iter()
        .map(|m| (m.key.clone(), fingerprint(m)))
        .collect();
    FolderSnapshot {
        mailboxes,
        fingerprints,
    }
}

/// Lists every folder through `mailFolders/delta` (a fresh round each
/// time: the listing is small and this needs no stored folder state).
/// Returns the folders and the number of requests made.
pub(crate) async fn list(
    api: &Api,
    cancel: &CancellationToken,
) -> Result<(Vec<FolderJson>, usize), ProviderError> {
    let mut out = Vec::new();
    let mut target: Option<String> = None;
    for page_no in 1..=MAX_FOLDER_PAGES {
        let page = api.folders_page(target.take(), 100, cancel).await?;
        for item in page.value {
            if item.get("@removed").is_some() {
                continue;
            }
            if let Ok(f) = serde_json::from_value::<FolderJson>(item) {
                out.push(f);
            }
        }
        match (page.next_link, page.delta_link) {
            (Some(next), _) => {
                target = Some(api.checked_link(&next, LinkKind::Folders).ok_or_else(|| {
                    ProviderError::transient("Microsoft Graph sent an unusable folder link.")
                        .with_diagnostic("folders:link")
                })?);
            }
            (None, _) => return Ok((out, page_no)),
        }
    }
    Err(
        ProviderError::transient("The mailbox has more folders than Offtray lists.")
            .with_diagnostic("folders:too-many"),
    )
}

/// True for a delta item that reports a removal.
pub(crate) fn is_removed(item: &Value) -> bool {
    item.get("@removed").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str, name: &str, parent: &str) -> FolderJson {
        FolderJson {
            id: id.to_owned(),
            display_name: Some(name.to_owned()),
            parent_folder_id: Some(parent.to_owned()),
            is_hidden: None,
        }
    }

    #[test]
    fn builds_paths_roles_and_hides_system_folders() {
        let wk = WellKnown {
            inbox: "in".to_owned(),
            archive: Some("ar".to_owned()),
            hidden: BTreeSet::from(["out".to_owned()]),
            ..WellKnown::default()
        };
        let folders = vec![
            folder("in", "Inbox", "root"),
            folder("ar", "Archive", "root"),
            folder("p", "Projects", "in"),
            folder("q", "2026", "p"),
            folder("out", "Outbox", "root"),
            folder("o2", "Stuck", "out"),
            FolderJson {
                is_hidden: Some(true),
                ..folder("h", "Hidden", "root")
            },
        ];
        let s = snapshot(&folders, &wk);
        let keys: Vec<&str> = s.mailboxes.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, vec!["in", "ar", "p", "q"]);
        let q = &s.mailboxes[3];
        assert_eq!(q.path, vec!["Inbox", "Projects", "2026"]);
        assert_eq!(q.parent_key.as_deref(), Some("p"));
        assert_eq!(s.mailboxes[0].role, Some(MailboxRole::Inbox));
        assert_eq!(s.mailboxes[0].parent_key, None);
        assert_eq!(s.sync_order(), vec!["in", "ar", "p", "q"]);
        // Renaming a parent changes the child's fingerprint (its path).
        let renamed = snapshot(
            &[
                folder("in", "Inbox", "root"),
                folder("p", "Work", "in"),
                folder("q", "2026", "p"),
            ],
            &wk,
        );
        assert_ne!(renamed.fingerprints.get("q"), s.fingerprints.get("q"));
        assert_eq!(renamed.fingerprints.get("in"), s.fingerprints.get("in"));
    }
}
