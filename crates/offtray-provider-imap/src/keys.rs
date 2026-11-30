//! Provider key encoding.
//!
//! Mailbox key: base64url (no padding) of the folder's **wire name** exactly
//! as the server lists it (modified UTF-7, delimiter included). The wire name
//! is what every command needs, so the key round-trips without re-encoding.
//!
//! Message key: `<mailboxKey>:<UIDVALIDITY>:<UID>`. base64url never contains
//! `:`, so the parts split unambiguously. Message-ID is never identity.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use offtray_contracts::provider::ProviderError;

/// A parsed message key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageLocation {
    pub mailbox_key: String,
    /// Server wire name of the folder.
    pub path: String,
    pub uid_validity: u32,
    pub uid: u32,
}

pub fn mailbox_key(path: &str) -> String {
    URL_SAFE_NO_PAD.encode(path.as_bytes())
}

/// The wire name behind a mailbox key (`not_found` for anything malformed).
pub fn mailbox_path(key: &str) -> Result<String, ProviderError> {
    let bad =
        || ProviderError::not_found("The folder does not exist.").with_diagnostic("key:mailbox");
    if key.is_empty() || key.len() > 4096 {
        return Err(bad());
    }
    let bytes = URL_SAFE_NO_PAD.decode(key).map_err(|_| bad())?;
    let path = String::from_utf8(bytes).map_err(|_| bad())?;
    if path.is_empty() || mailbox_key(&path) != key || path.contains(['\r', '\n', '\0']) {
        return Err(bad());
    }
    Ok(path)
}

pub fn message_key(path: &str, uid_validity: u32, uid: u32) -> String {
    format!("{}:{uid_validity}:{uid}", mailbox_key(path))
}

fn parse_u32(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 10 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok().filter(|v| *v >= 1)
}

pub fn parse_message_key(key: &str) -> Result<MessageLocation, ProviderError> {
    let bad =
        || ProviderError::not_found("The message does not exist.").with_diagnostic("key:message");
    let mut parts = key.split(':');
    let (Some(mbox), Some(uv), Some(uid), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    let (Some(uid_validity), Some(uid)) = (parse_u32(uv), parse_u32(uid)) else {
        return Err(bad());
    };
    let path = mailbox_path(mbox).map_err(|_| bad())?;
    Ok(MessageLocation {
        mailbox_key: mbox.to_owned(),
        path,
        uid_validity,
        uid,
    })
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_any_folder_path() {
        for path in [
            "INBOX",
            "Archive/2026",
            "a:b:c",
            "&AMk-quipe/R&AOk-unions",
            "dots.and/slashes\\back",
            "日本語",
        ] {
            let key = message_key(path, 4_294_967_295, 7);
            assert_eq!(key.split(':').count(), 3);
            let loc = parse_message_key(&key).unwrap_or_else(|e| panic!("{e:?}"));
            assert_eq!(loc.path, path);
            assert_eq!(loc.uid_validity, 4_294_967_295);
            assert_eq!(loc.uid, 7);
            assert_eq!(mailbox_path(&mailbox_key(path)).ok().as_deref(), Some(path));
        }
        assert_eq!(mailbox_key("Archive"), "QXJjaGl2ZQ");
    }

    #[test]
    fn rejects_malformed_keys_as_not_found() {
        for key in [
            "",
            "abc",
            "SU5CT1g:0:1",
            "SU5CT1g:1:0",
            "SU5CT1g:1:2:3",
            "SU5CT1g:x:1",
            "!!:1:1",
            "SU5CT1g:99999999999:1",
            "SU5CT1g:+1:1",
        ] {
            let err = parse_message_key(key).err();
            assert_eq!(
                err.map(|e| e.category),
                Some(offtray_contracts::ErrorCategory::NotFound),
                "{key}"
            );
        }
    }
}
