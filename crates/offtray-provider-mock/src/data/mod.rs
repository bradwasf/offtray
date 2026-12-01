//! Seed data a mock server starts from: an embedded demo persona, an empty
//! account, the generated `large` dataset, or a caller-supplied custom
//! dataset (used by the conformance harness). Seeded messages are never
//! stored per server; the server derives them on demand from a [`Seed`].

pub(crate) mod large;
pub(crate) mod pack;

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::domain::{EmailAddress, MailboxRole};
use offtray_contracts::provider::{
    ProviderError, ProviderIdentity, ProviderMessageFlags, ProviderMessageHeaders,
};
use serde::{Deserialize, Serialize};

use crate::Persona;
use crate::mime::{ParsedMeta, parse_metadata};
use crate::util::{WEEK_MS, fnv1a64};
use large::LargeSeed;
use pack::DemoPack;

/// Where a message lives, independent of the mailbox model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    Inbox,
    Archive,
    Sent,
    Drafts,
    Junk,
    Trash,
}

impl Location {
    /// Logical mailbox id of the system mailbox (`inbox`, `archive`, ...).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Archive => "archive",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Junk => "junk",
            Self::Trash => "trash",
        }
    }

    const fn role(self) -> MailboxRole {
        match self {
            Self::Inbox => MailboxRole::Inbox,
            Self::Archive => MailboxRole::Archive,
            Self::Sent => MailboxRole::Sent,
            Self::Drafts => MailboxRole::Drafts,
            Self::Junk => MailboxRole::Junk,
            Self::Trash => MailboxRole::Trash,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Inbox => "Inbox",
            Self::Archive => "Archive",
            Self::Sent => "Sent",
            Self::Drafts => "Drafts",
            Self::Junk => "Junk",
            Self::Trash => "Trash",
        }
    }
}

/// A dataset mailbox by logical id (`inbox`, `label:Projects/Harbor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogicalMailbox {
    pub id: String,
    pub role: Option<MailboxRole>,
    pub name: String,
    pub path: Vec<String>,
}

/// Owner, identities and mailboxes (for both models) of a dataset.
#[derive(Debug, Clone)]
pub(crate) struct Profile {
    pub owner: EmailAddress,
    pub identities: Vec<ProviderIdentity>,
    /// Labels model: no archive mailbox.
    pub labels: Vec<LogicalMailbox>,
    /// Folders model: every system folder.
    pub folders: Vec<LogicalMailbox>,
}

fn system_mailboxes(with_archive: bool) -> Vec<LogicalMailbox> {
    [
        Location::Inbox,
        Location::Archive,
        Location::Sent,
        Location::Drafts,
        Location::Junk,
        Location::Trash,
    ]
    .into_iter()
    .filter(|l| with_archive || *l != Location::Archive)
    .map(|l| LogicalMailbox {
        id: l.id().to_owned(),
        role: Some(l.role()),
        name: l.name().to_owned(),
        path: vec![l.name().to_owned()],
    })
    .collect()
}

fn user_mailbox(path: &str) -> LogicalMailbox {
    let segments: Vec<String> = path.split('/').map(str::to_owned).collect();
    LogicalMailbox {
        id: format!("label:{path}"),
        role: None,
        name: segments.last().cloned().unwrap_or_default(),
        path: segments,
    }
}

impl Profile {
    fn from_pack(p: &pack::PackProfile, extra_user: &[&str]) -> Self {
        let convert = |list: &[pack::PackMailbox]| -> Vec<LogicalMailbox> {
            list.iter()
                .map(|m| LogicalMailbox {
                    id: m.key.clone(),
                    role: m.role,
                    name: m.name.clone(),
                    path: m.path.clone(),
                })
                .chain(extra_user.iter().map(|u| user_mailbox(u)))
                .collect()
        };
        Self {
            owner: p.owner.clone(),
            identities: p
                .identities
                .iter()
                .map(|i| ProviderIdentity {
                    key: i.key.clone(),
                    name: i.name.clone(),
                    address: i.address.clone(),
                    is_default: i.is_default,
                    provider_confirmed: i.provider_confirmed,
                })
                .collect(),
            labels: convert(&p.mailboxes.labels),
            folders: convert(&p.mailboxes.folders),
        }
    }

    fn custom(owner: &EmailAddress, identities: &[ProviderIdentity], user: &[String]) -> Self {
        let users: Vec<LogicalMailbox> = user.iter().map(|u| user_mailbox(u)).collect();
        let mut labels = system_mailboxes(false);
        labels.extend(users.iter().cloned());
        let mut folders = system_mailboxes(true);
        folders.extend(users);
        Self {
            owner: owner.clone(),
            identities: identities.to_vec(),
            labels,
            folders,
        }
    }
}

/// Mailbox placement of a seeded message, as logical mailbox ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeedPlacement {
    /// Labels model: system label for the location (none for archive) plus user labels.
    pub label_ids: Vec<String>,
    /// Folders model: the one folder (an archived message with user labels
    /// is filed in the first label's folder).
    pub folder_id: String,
}

fn placement_of(location: Location, labels: &[String]) -> SeedPlacement {
    let mut label_ids = Vec::with_capacity(labels.len() + 1);
    if location != Location::Archive {
        label_ids.push(location.id().to_owned());
    }
    label_ids.extend(labels.iter().cloned());
    let folder_id = match (location, labels.first()) {
        (Location::Archive, Some(first)) => first.clone(),
        _ => location.id().to_owned(),
    };
    SeedPlacement {
        label_ids,
        folder_id,
    }
}

/// Headers, preview and size of a seeded message.
#[derive(Debug, Clone)]
pub(crate) struct SeedMeta {
    pub headers: ProviderMessageHeaders,
    pub snippet: Option<String>,
    pub has_attachments: bool,
    pub size_bytes: u64,
}

/* ------------------------------------------------------------ custom data */

/// One message of a [`CustomDataset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomMessage {
    /// Complete RFC 5322 message; stored and served unchanged.
    pub raw: Bytes,
    pub location: Location,
    /// User mailbox paths (`Projects/Harbor`) the message carries.
    pub labels: Vec<String>,
    pub flags: ProviderMessageFlags,
    pub received_at: Instant,
}

/// A caller-supplied dataset (tests, the conformance harness). Raw
/// messages are served byte for byte; nothing is rebased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomDataset {
    pub owner: EmailAddress,
    pub identities: Vec<ProviderIdentity>,
    /// User mailboxes by path (`Projects`, `Projects/Harbor`), created empty.
    pub user_mailboxes: Vec<String>,
    pub messages: Vec<CustomMessage>,
}

#[derive(Debug)]
pub(crate) struct CustomSeed {
    messages: Vec<CustomMessage>,
    meta: Vec<ParsedMeta>,
    threads: Vec<String>,
    by_message_id: HashMap<String, u32>,
    pub fingerprint: String,
}

impl CustomSeed {
    fn new(dataset: &CustomDataset) -> Self {
        let meta: Vec<ParsedMeta> = dataset
            .messages
            .iter()
            .map(|m| parse_metadata(&m.raw))
            .collect();
        let mut by_message_id = HashMap::new();
        for (i, m) in meta.iter().enumerate() {
            if let (Some(id), Ok(i)) = (&m.headers.message_id, u32::try_from(i)) {
                by_message_id.entry(id.clone()).or_insert(i);
            }
        }
        // Thread = the oldest referenced message, else the message itself.
        let threads = meta
            .iter()
            .enumerate()
            .map(|(i, m)| {
                m.headers
                    .references
                    .first()
                    .or(m.headers.in_reply_to.as_ref())
                    .or(m.headers.message_id.as_ref())
                    .cloned()
                    .unwrap_or_else(|| format!("custom-{i}"))
            })
            .collect();
        let mut hash_input = Vec::new();
        for m in &dataset.messages {
            hash_input.extend_from_slice(&fnv1a64(&m.raw).to_le_bytes());
            hash_input.extend_from_slice(m.location.id().as_bytes());
            hash_input.extend_from_slice(&m.received_at.as_millis().to_le_bytes());
        }
        for u in &dataset.user_mailboxes {
            hash_input.extend_from_slice(u.as_bytes());
        }
        Self {
            messages: dataset.messages.clone(),
            meta,
            threads,
            by_message_id,
            fingerprint: format!("{:016x}", fnv1a64(&hash_input)),
        }
    }
}

/* -------------------------------------------------------------------- Seed */

/// What a server was seeded with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatasetSpec {
    /// The curated demo inbox of a persona (embedded fixture pack, rebased).
    Demo(Persona),
    /// The persona's mailboxes and identities, no mail.
    Empty(Persona),
    /// `count` (1 to 100 000) generated messages for the persona's owner.
    Large { persona: Persona, count: u32 },
    /// Caller-supplied messages.
    Custom(Arc<CustomDataset>),
}

impl DatasetSpec {
    /// Name used in snapshots and account config.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Demo(_) => "demo",
            Self::Empty(_) => "empty",
            Self::Large { .. } => "large",
            Self::Custom(_) => "custom",
        }
    }

    pub fn persona(&self) -> Option<Persona> {
        match self {
            Self::Demo(p) | Self::Empty(p) | Self::Large { persona: p, .. } => Some(*p),
            Self::Custom(_) => None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum SeedData {
    Demo { pack: Arc<DemoPack>, shift_ms: i64 },
    Large(LargeSeed),
    Empty,
    Custom(Arc<CustomSeed>),
}

/// A dataset bound to an anchor instant ("now" at seeding).
#[derive(Debug)]
pub(crate) struct Seed {
    pub data: SeedData,
    pub profile: Arc<Profile>,
    /// Identifies the dataset in snapshots (pack seed, large seed, custom fingerprint).
    pub id: String,
    pub anchor_ms: i64,
}

/// Whole-week shift that moves a pack generated at `reference_ms` to `anchor_ms`.
/// Rounded down, so no message lands in the future and weekday names in
/// bodies stay right.
pub(crate) fn week_shift(reference_ms: i64, anchor_ms: i64) -> i64 {
    (anchor_ms - reference_ms).div_euclid(WEEK_MS) * WEEK_MS
}

impl Seed {
    pub(crate) fn new(
        spec: &DatasetSpec,
        seed: &str,
        anchor_ms: i64,
    ) -> Result<Self, ProviderError> {
        Ok(match spec {
            DatasetSpec::Demo(persona) => {
                let pack = pack::demo_pack(*persona)?;
                let profile = Arc::new(Profile::from_pack(&pack.profile, &[]));
                let shift_ms = week_shift(pack.profile.reference_now, anchor_ms);
                Self {
                    id: pack.profile.seed.clone(),
                    data: SeedData::Demo { pack, shift_ms },
                    profile,
                    anchor_ms,
                }
            }
            DatasetSpec::Empty(persona) => {
                let p = pack::profile(*persona)?;
                Self {
                    id: p.seed.clone(),
                    profile: Arc::new(Profile::from_pack(&p, &[])),
                    data: SeedData::Empty,
                    anchor_ms,
                }
            }
            DatasetSpec::Large { persona, count } => {
                let p = pack::profile(*persona)?;
                Self {
                    id: seed.to_owned(),
                    profile: Arc::new(Profile::from_pack(&p, &["Bulk"])),
                    data: SeedData::Large(LargeSeed::new(seed, *count, anchor_ms, p.owner)),
                    anchor_ms,
                }
            }
            DatasetSpec::Custom(dataset) => {
                let custom = Arc::new(CustomSeed::new(dataset));
                Self {
                    id: custom.fingerprint.clone(),
                    profile: Arc::new(Profile::custom(
                        &dataset.owner,
                        &dataset.identities,
                        &dataset.user_mailboxes,
                    )),
                    data: SeedData::Custom(custom),
                    anchor_ms,
                }
            }
        })
    }

    pub(crate) fn len(&self) -> u32 {
        match &self.data {
            SeedData::Demo { pack, .. } => u32::try_from(pack.len()).unwrap_or(u32::MAX),
            SeedData::Large(l) => l.len(),
            SeedData::Empty => 0,
            SeedData::Custom(c) => u32::try_from(c.messages.len()).unwrap_or(u32::MAX),
        }
    }

    fn idx(i: u32) -> usize {
        usize::try_from(i).unwrap_or(usize::MAX)
    }

    pub(crate) fn received_at(&self, i: u32) -> i64 {
        match &self.data {
            SeedData::Demo { pack, shift_ms } => pack.received_at(Self::idx(i), *shift_ms),
            SeedData::Large(l) => l.received_at(i),
            SeedData::Empty => 0,
            SeedData::Custom(c) => c
                .messages
                .get(Self::idx(i))
                .map_or(0, |m| m.received_at.as_millis()),
        }
    }

    pub(crate) fn flags(&self, i: u32) -> ProviderMessageFlags {
        match &self.data {
            SeedData::Demo { pack, .. } => {
                pack.messages.get(Self::idx(i)).map_or_default(|m| m.flags)
            }
            SeedData::Large(l) => l.placement(i).2,
            SeedData::Empty => ProviderMessageFlags::default(),
            SeedData::Custom(c) => c.messages.get(Self::idx(i)).map_or_default(|m| m.flags),
        }
    }

    pub(crate) fn placement(&self, i: u32) -> SeedPlacement {
        match &self.data {
            SeedData::Demo { pack, .. } => pack.messages.get(Self::idx(i)).map_or_else(
                || placement_of(Location::Inbox, &[]),
                |m| SeedPlacement {
                    label_ids: m.label_keys.clone(),
                    folder_id: m.folder_key.clone(),
                },
            ),
            SeedData::Large(l) => {
                let (location, labels, _) = l.placement(i);
                placement_of(location, &labels)
            }
            SeedData::Empty => placement_of(Location::Inbox, &[]),
            SeedData::Custom(c) => c.messages.get(Self::idx(i)).map_or_else(
                || placement_of(Location::Inbox, &[]),
                |m| {
                    let labels: Vec<String> =
                        m.labels.iter().map(|l| format!("label:{l}")).collect();
                    placement_of(m.location, &labels)
                },
            ),
        }
    }

    pub(crate) fn thread_id(&self, i: u32) -> String {
        match &self.data {
            SeedData::Demo { pack, .. } => pack
                .messages
                .get(Self::idx(i))
                .map_or_default(|m| m.thread_key.clone()),
            SeedData::Large(l) => l.thread_id(i),
            SeedData::Empty => String::new(),
            SeedData::Custom(c) => c.threads.get(Self::idx(i)).cloned().unwrap_or_default(),
        }
    }

    pub(crate) fn meta(&self, i: u32) -> SeedMeta {
        match &self.data {
            SeedData::Demo { pack, shift_ms } => {
                let idx = Self::idx(i);
                let m = pack.messages.get(idx);
                SeedMeta {
                    headers: pack.headers(idx, *shift_ms),
                    snippet: m.and_then(|m| m.snippet.clone()),
                    has_attachments: m.is_some_and(|m| m.has_attachments),
                    size_bytes: pack.size_bytes(idx),
                }
            }
            SeedData::Large(l) => {
                let m = l.message(i);
                SeedMeta {
                    size_bytes: u64::try_from(m.raw.len()).unwrap_or(u64::MAX),
                    headers: m.headers,
                    snippet: m.snippet,
                    has_attachments: false,
                }
            }
            SeedData::Empty => SeedMeta {
                headers: ProviderMessageHeaders::default(),
                snippet: None,
                has_attachments: false,
                size_bytes: 0,
            },
            SeedData::Custom(c) => {
                let idx = Self::idx(i);
                let meta = c.meta.get(idx);
                SeedMeta {
                    headers: meta.map_or_default(|m| m.headers.clone()),
                    snippet: meta.and_then(|m| m.snippet.clone()),
                    has_attachments: meta.is_some_and(|m| m.has_attachments),
                    size_bytes: c
                        .messages
                        .get(idx)
                        .map_or(0, |m| u64::try_from(m.raw.len()).unwrap_or(u64::MAX)),
                }
            }
        }
    }

    pub(crate) fn raw(&self, i: u32) -> Bytes {
        match &self.data {
            SeedData::Demo { pack, shift_ms } => pack.raw(Self::idx(i), *shift_ms),
            SeedData::Large(l) => l.raw(i),
            SeedData::Empty => Bytes::new(),
            SeedData::Custom(c) => c
                .messages
                .get(Self::idx(i))
                .map_or_default(|m| m.raw.clone()),
        }
    }

    /// Seed index of the message with this Message-ID, if any.
    pub(crate) fn index_of_message_id(&self, message_id: &str) -> Option<u32> {
        match &self.data {
            SeedData::Demo { pack, .. } => pack.index_of_message_id(message_id),
            SeedData::Large(l) => l.index_of_message_id(message_id),
            SeedData::Empty => None,
            SeedData::Custom(c) => c.by_message_id.get(message_id).copied(),
        }
    }
}
