//! A small in-memory cache of sanitized HTML, so reopening a message does
//! not run the sanitizer again (security review, F-04 follow-up: a hostile
//! message can make one sanitizer run expensive).
//!
//! Keyed by message, remote-images mode, [`SANITIZER_VERSION`] and a digest
//! of the stored (unsanitized) HTML: a changed body, another mode or a new
//! sanitizer never hits a stale entry. Bounded by entry count and total
//! bytes; the least recently used entries go first. Nothing persists.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use offtray_contracts::MessageId;
use offtray_security::tokens::sha384;

/// Bump when the sanitizer's output for the same input may change.
///
/// - 2: the input's private markers (`data-offtray-*`) are removed (review
///   note I-1).
pub const SANITIZER_VERSION: u32 = 2;
/// Most entries kept.
pub const MAX_ENTRIES: usize = 64;
/// Most bytes of sanitized HTML kept.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    message: MessageId,
    remote: bool,
    version: u32,
    source: [u8; 16],
}

/// What the sanitizer produced for one key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sanitized {
    pub html: String,
    pub blocked_remote_images: u64,
    pub truncated: bool,
}

#[derive(Debug, Default)]
struct Inner {
    map: HashMap<Key, Sanitized>,
    order: VecDeque<Key>,
    bytes: usize,
}

/// See the module docs.
#[derive(Debug, Default)]
pub struct HtmlCache {
    inner: Mutex<Inner>,
}

fn key(message: &MessageId, remote: bool, source: &str) -> Key {
    let digest = sha384(source.as_bytes());
    let mut s = [0u8; 16];
    s.copy_from_slice(&digest[..16]);
    Key {
        message: message.clone(),
        remote,
        version: SANITIZER_VERSION,
        source: s,
    }
}

impl HtmlCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn get(&self, message: &MessageId, remote: bool, source: &str) -> Option<Sanitized> {
        let k = key(message, remote, source);
        let mut g = self.lock();
        let hit = g.map.get(&k).cloned()?;
        g.order.retain(|x| x != &k);
        g.order.push_back(k);
        Some(hit)
    }

    pub fn put(&self, message: &MessageId, remote: bool, source: &str, value: Sanitized) {
        if value.html.len() > MAX_BYTES / 4 {
            return;
        }
        let k = key(message, remote, source);
        let mut g = self.lock();
        if let Some(old) = g.map.remove(&k) {
            g.bytes -= old.html.len();
            g.order.retain(|x| x != &k);
        }
        g.bytes += value.html.len();
        g.map.insert(k.clone(), value);
        g.order.push_back(k);
        while g.map.len() > MAX_ENTRIES || g.bytes > MAX_BYTES {
            let Some(oldest) = g.order.pop_front() else {
                break;
            };
            if let Some(v) = g.map.remove(&oldest) {
                g.bytes -= v.html.len();
            }
        }
    }

    /// Drops every entry of a message (its body changed or it was removed).
    pub fn forget(&self, message: &MessageId) {
        let mut g = self.lock();
        let gone: Vec<Key> = g
            .map
            .keys()
            .filter(|k| &k.message == message)
            .cloned()
            .collect();
        for k in gone {
            if let Some(v) = g.map.remove(&k) {
                g.bytes -= v.html.len();
            }
            g.order.retain(|x| x != &k);
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.lock().map.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn s(html: &str) -> Sanitized {
        Sanitized {
            html: html.to_owned(),
            blocked_remote_images: 0,
            truncated: false,
        }
    }

    #[test]
    fn keyed_by_message_mode_and_source_and_bounded() {
        let c = HtmlCache::default();
        let m = MessageId::new("m1").unwrap();
        c.put(&m, false, "<p>a</p>", s("A"));
        assert_eq!(c.get(&m, false, "<p>a</p>").unwrap().html, "A");
        assert!(c.get(&m, true, "<p>a</p>").is_none(), "other mode");
        assert!(c.get(&m, false, "<p>b</p>").is_none(), "changed body");
        c.forget(&m);
        assert!(c.is_empty());
        for i in 0..(MAX_ENTRIES + 10) {
            let id = MessageId::new(format!("m{i}")).unwrap();
            c.put(&id, false, "x", s("y"));
        }
        assert_eq!(c.len(), MAX_ENTRIES);
        assert!(c.get(&MessageId::new("m0").unwrap(), false, "x").is_none());
    }

    #[test]
    fn bounded_by_bytes() {
        let c = HtmlCache::default();
        let big = "x".repeat(MAX_BYTES / 4);
        for i in 0..8 {
            c.put(
                &MessageId::new(format!("b{i}")).unwrap(),
                false,
                "x",
                s(&big),
            );
        }
        assert!(c.len() <= 4);
    }
}
