//! Header-based conversation assignment for providers without native threads.
//!
//! A conservative, lookup-driven variant of JWZ threading: a message belongs
//! to the conversation(s) that already hold any message whose Message-ID, or
//! whose References/In-Reply-To, mention one of this message's ids. Subjects
//! are never used. Every lookup is scoped to one account.

use offtray_contracts::{AccountId, ConversationId};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::mime::{bound_references, normalize_message_id, parse_message_id_list};
use crate::text::has_control;

/// Storage lookup injected by the caller.
pub trait ThreadLookup {
    type Error;

    /// The conversations **of `account` only** that have any of `ids` indexed
    /// as a thread key (see [`ThreadDecision::thread_keys`]).
    fn find_conversations_by_message_ids(
        &self,
        account: &AccountId,
        ids: &[String],
    ) -> Result<Vec<ConversationId>, Self::Error>;
}

/// The headers of one message, raw or normalized (they are normalized again).
#[derive(Debug, Clone, Copy)]
pub struct ThreadingInput<'a> {
    pub account_id: &'a AccountId,
    pub message_id: Option<&'a str>,
    pub in_reply_to: Option<&'a str>,
    /// References values; each may hold several ids.
    pub references: &'a [String],
    /// Set by the caller when a DIFFERENT message of this account (not a copy
    /// of this one in another folder) already uses this Message-ID. The id is
    /// then unusable: neither looked up nor indexed, so a reused or forged
    /// Message-ID cannot pull this message into, or merge, unrelated
    /// conversations.
    pub message_id_collision: bool,
}

/// Bounds of [`assign_conversation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadingOptions {
    /// References considered (root plus most recent ancestors). Default 50.
    pub max_references: usize,
    /// Most conversations one message may merge. A message that would merge
    /// more is treated as touching a "hub" id shared by unrelated mail: it
    /// joins only its direct parent's conversation, or starts a new one.
    /// Default 8.
    pub max_merge: usize,
}

impl Default for ThreadingOptions {
    fn default() -> Self {
        Self {
            max_references: 50,
            max_merge: 8,
        }
    }
}

/// What the caller does with the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadDecision {
    Create {
        thread_keys: Vec<String>,
    },
    Join {
        conversation_id: ConversationId,
        thread_keys: Vec<String>,
    },
    /// Fold `merge` into `conversation_id` (the smallest id: deterministic,
    /// the oldest for time-ordered ids), then join it.
    Merge {
        conversation_id: ConversationId,
        merge: Vec<ConversationId>,
        thread_keys: Vec<String>,
    },
}

impl ThreadDecision {
    /// Normalized ids the caller must index for the message's conversation:
    /// its own Message-ID unless it collided, its In-Reply-To and bounded
    /// References, so later relatives find it even out of order.
    pub fn thread_keys(&self) -> &[String] {
        match self {
            Self::Create { thread_keys }
            | Self::Join { thread_keys, .. }
            | Self::Merge { thread_keys, .. } => thread_keys,
        }
    }
}

/// Content-free diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThreadingWarning {
    NoMessageId,
    MessageIdCollision,
    SelfReference,
    MergeLimit,
    ReferencesTruncated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadingResult {
    pub decision: ThreadDecision,
    pub warnings: Vec<ThreadingWarning>,
}

fn unique_sorted(mut ids: Vec<ConversationId>) -> Vec<ConversationId> {
    ids.sort();
    ids.dedup();
    ids
}

/// Decides whether a message joins an existing conversation, starts a new one
/// or merges several. Never by subject, never across accounts (every lookup
/// carries the account). Self references are removed; References are bounded
/// to the root plus the most recent ancestors and huge values are scanned
/// head and tail only.
pub fn assign_conversation<L: ThreadLookup>(
    input: &ThreadingInput<'_>,
    lookup: &L,
    options: ThreadingOptions,
) -> Result<ThreadingResult, L::Error> {
    let max_references = options.max_references.max(1);
    let max_merge = options.max_merge.max(2);
    let mut warnings = Vec::new();

    let own_id = input.message_id.and_then(normalize_message_id);
    if own_id.is_none() {
        warnings.push(ThreadingWarning::NoMessageId);
    }
    let usable_own_id = own_id.clone().filter(|_| !input.message_id_collision);
    if own_id.is_some() && input.message_id_collision {
        warnings.push(ThreadingWarning::MessageIdCollision);
    }

    let (direct_parent, refs) = related_ids(input, own_id.as_ref(), max_references, &mut warnings);

    let mut keys: Vec<String> = Vec::new();
    for id in usable_own_id
        .iter()
        .chain(direct_parent.iter())
        .chain(refs.iter())
    {
        if !keys.contains(id) {
            keys.push(id.clone());
        }
    }
    if keys.is_empty() {
        return Ok(ThreadingResult {
            decision: ThreadDecision::Create { thread_keys: keys },
            warnings,
        });
    }

    let found = unique_sorted(lookup.find_conversations_by_message_ids(input.account_id, &keys)?);
    let decision = match found.len() {
        0 => ThreadDecision::Create { thread_keys: keys },
        1 => ThreadDecision::Join {
            conversation_id: found[0].clone(),
            thread_keys: keys,
        },
        n if n <= max_merge => {
            let mut it = found.into_iter();
            match it.next() {
                Some(target) => ThreadDecision::Merge {
                    conversation_id: target,
                    merge: it.collect(),
                    thread_keys: keys,
                },
                None => ThreadDecision::Create { thread_keys: keys },
            }
        }
        _ => {
            warnings.push(ThreadingWarning::MergeLimit);
            let mut decision = ThreadDecision::Create {
                thread_keys: usable_own_id.iter().cloned().collect(),
            };
            if let Some(parent) = &direct_parent {
                let hits = unique_sorted(lookup.find_conversations_by_message_ids(
                    input.account_id,
                    std::slice::from_ref(parent),
                )?);
                if let [only] = hits.as_slice() {
                    decision = ThreadDecision::Join {
                        conversation_id: only.clone(),
                        thread_keys: usable_own_id
                            .iter()
                            .chain(std::iter::once(parent))
                            .cloned()
                            .collect(),
                    };
                }
            }
            decision
        }
    };
    Ok(ThreadingResult { decision, warnings })
}

/// The direct parent (In-Reply-To, else the last reference) and the
/// de-duplicated, bounded References without the message's own id.
fn related_ids(
    input: &ThreadingInput<'_>,
    own_id: Option<&String>,
    max_references: usize,
    warnings: &mut Vec<ThreadingWarning>,
) -> (Option<String>, Vec<String>) {
    // Bound the work on hostile, enormous References before parsing them.
    let window = max_references.saturating_mul(4);
    let ref_values: Vec<&String> = if input.references.len() > window {
        let mut v = vec![&input.references[0]];
        v.extend(&input.references[input.references.len() - window..]);
        v
    } else {
        input.references.iter().collect()
    };
    let all_refs: Vec<String> = ref_values
        .iter()
        .flat_map(|r| parse_message_id_list(r))
        .collect();
    let refs_no_self: Vec<String> = all_refs
        .iter()
        .filter(|id| Some(*id) != own_id)
        .cloned()
        .collect();
    let parent = input.in_reply_to.and_then(normalize_message_id);
    if all_refs.len() != refs_no_self.len() || (parent.is_some() && parent.as_ref() == own_id) {
        warnings.push(ThreadingWarning::SelfReference);
    }
    let direct_parent = match parent {
        Some(p) if Some(&p) != own_id => Some(p),
        _ => refs_no_self.last().cloned(),
    };
    let mut deduped: Vec<String> = Vec::with_capacity(refs_no_self.len());
    let mut seen = std::collections::HashSet::new();
    for id in refs_no_self {
        if seen.insert(id.clone()) {
            deduped.push(id);
        }
    }
    if deduped.len() > max_references {
        warnings.push(ThreadingWarning::ReferencesTruncated);
    }
    (direct_parent, bound_references(&deduped, max_references))
}

const MAX_THREAD_KEY: usize = 512;

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Conversation key for providers with native thread ids (Gmail `threadId`,
/// Graph `conversationId`). The provider's key is only unique within one
/// account, so the key always carries the account id: two accounts reporting
/// the same provider thread id never share a conversation. `None` for an
/// empty, oversized (over 512 characters) or control-character key.
pub fn native_thread_key(account: &AccountId, provider_thread_key: &str) -> Option<String> {
    let key = provider_thread_key.trim();
    if key.is_empty() || key.chars().count() > MAX_THREAD_KEY || has_control(key) {
        return None;
    }
    Some(format!(
        "{account}:native:{}",
        utf8_percent_encode(key, COMPONENT)
    ))
}

/// True when `thread_key` was produced by [`native_thread_key`] for `account`.
pub fn thread_key_belongs_to(account: &AccountId, thread_key: &str) -> bool {
    thread_key
        .strip_prefix(account.as_str())
        .is_some_and(|rest| rest.starts_with(":native:"))
}
