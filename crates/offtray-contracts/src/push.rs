//! Web Push notifications (`push.ts`): the owner's push preferences, the
//! subscription request and the Settings view of subscribed devices.
//!
//! The push message itself is not part of the HTTP contract; it is built by
//! `offtray-push` (`{"v":1,"kind":"new_mail"[,"count":n]}` or
//! `{"v":1,"kind":"test"}`, encrypted per RFC 8291) and never carries mail
//! content.

use serde::{Deserialize, Serialize};

use crate::domain::QuietHours;
use crate::ids::{AccountId, Instant, SessionId, is_opaque_id, validated_string};
use crate::validate::{Validate, Validator};

validated_string!(
    /// Identifier of a push subscription, minted by the server.
    PushSubscriptionId,
    is_opaque_id,
    "expected 1-64 characters of A-Z, a-z, 0-9, '_' or '-'"
);

/// The push service a subscription belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushServiceName {
    Apple,
    Google,
    Mozilla,
    Microsoft,
}

impl PushServiceName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Google => "google",
            Self::Mozilla => "mozilla",
            Self::Microsoft => "microsoft",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "apple" => Some(Self::Apple),
            "google" => Some(Self::Google),
            "mozilla" => Some(Self::Mozilla),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }
}

/// `PushQuietHours`: the same shape as the notification quiet hours.
pub type PushQuietHours = QuietHours;

/// Most muted accounts.
pub const MAX_MUTED_ACCOUNTS: usize = 100;

/// The owner's push preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushPreferences {
    /// Master switch; devices stay subscribed while it is off.
    pub enabled: bool,
    /// Put the number of new messages in the notification (off by default).
    pub include_count: bool,
    /// No notifications in these hours of the owner's timezone.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub quiet_hours: Option<QuietHours>,
    /// Accounts whose new mail never notifies (at most 100).
    pub muted_account_ids: Vec<AccountId>,
}

/// The TypeScript `DEFAULT_PUSH_PREFERENCES`.
pub fn default_push_preferences() -> PushPreferences {
    PushPreferences {
        enabled: true,
        include_count: false,
        quiet_hours: None,
        muted_account_ids: Vec::new(),
    }
}

impl PushPreferences {
    /// Apply a validated patch (shallow, like `PATCH /push/preferences`).
    pub fn apply(&mut self, patch: PushPreferencesPatch) {
        let PushPreferencesPatch {
            enabled,
            include_count,
            quiet_hours,
            muted_account_ids,
        } = patch;
        if let Some(x) = enabled {
            self.enabled = x;
        }
        if let Some(x) = include_count {
            self.include_count = x;
        }
        if let Some(x) = quiet_hours {
            self.quiet_hours = x;
        }
        if let Some(x) = muted_account_ids {
            self.muted_account_ids = x;
        }
    }

    /// Whether new mail of `account` may notify (master switch and mute).
    pub fn notifies(&self, account: &AccountId) -> bool {
        self.enabled && !self.muted_account_ids.contains(account)
    }
}

/// `PushPreferences.partial()`: the body of `updatePushPreferences`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushPreferencesPatch {
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<bool>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub include_count: Option<bool>,
    #[allow(clippy::option_option)]
    #[serde(
        default,
        deserialize_with = "crate::wire::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub quiet_hours: Option<Option<QuietHours>>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub muted_account_ids: Option<Vec<AccountId>>,
}

/// `keys` of [`PushSubscribeRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushSubscriptionKeys {
    /// base64url uncompressed P-256 public key (at most 88 characters).
    pub p256dh: String,
    /// base64url authentication secret (at most 24 characters).
    pub auth: String,
}

/// The browser's `PushSubscription.toJSON()` (endpoint and keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushSubscribeRequest {
    /// At most 2048 characters; validated against the push-service
    /// allowlist by the server.
    pub endpoint: String,
    pub keys: PushSubscriptionKeys,
}

/// A subscribed device (never its endpoint).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushDevice {
    pub id: PushSubscriptionId,
    pub service: PushServiceName,
    pub session_id: SessionId,
    pub device_name: String,
    pub current: bool,
    pub created_at: Instant,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub last_success_at: Option<Instant>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub last_failure_at: Option<Instant>,
}

/// `GET /push`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushState {
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub vapid_public_key: Option<String>,
    pub preferences: PushPreferences,
    pub devices: Vec<PushDevice>,
    /// At least 1.
    pub max_devices: u64,
}

/// `POST /push/key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushKey {
    /// 1-128 characters.
    pub vapid_public_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushTestOutcome {
    Delivered,
    Removed,
    Failed,
}

/// One entry of [`PushTestResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushTestResultItem {
    pub subscription_id: PushSubscriptionId,
    pub outcome: PushTestOutcome,
}

/// `POST /push/test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushTestResult {
    pub results: Vec<PushTestResultItem>,
}

crate::no_bounds!(
    PushServiceName,
    PushTestOutcome,
    PushTestResultItem,
    PushTestResult
);

impl Validate for PushPreferences {
    fn validate_into(&self, v: &mut Validator) {
        v.child("quietHours", &self.quiet_hours);
        v.max_items(
            "mutedAccountIds",
            self.muted_account_ids.len(),
            MAX_MUTED_ACCOUNTS,
        );
    }
}

impl Validate for PushPreferencesPatch {
    fn validate_into(&self, v: &mut Validator) {
        if let Some(q) = &self.quiet_hours {
            v.child("quietHours", q);
        }
        if let Some(ids) = &self.muted_account_ids {
            v.max_items("mutedAccountIds", ids.len(), MAX_MUTED_ACCOUNTS);
        }
    }
}

impl Validate for PushSubscriptionKeys {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("p256dh", &self.p256dh, 1, 88);
        v.str_len("auth", &self.auth, 1, 24);
    }
}

impl Validate for PushSubscribeRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("endpoint", &self.endpoint, 1, 2048);
        v.child("keys", &self.keys);
    }
}

impl Validate for PushDevice {
    fn validate_into(&self, _: &mut Validator) {}
}

impl Validate for PushState {
    fn validate_into(&self, v: &mut Validator) {
        v.child("preferences", &self.preferences);
        v.uint("maxDevices", self.max_devices, 1, u64::MAX);
    }
}

impl Validate for PushKey {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("vapidPublicKey", &self.vapid_public_key, 1, 128);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn patch_applies_shallowly() {
        let mut p = default_push_preferences();
        let a = AccountId::new("acct1").unwrap();
        assert!(p.notifies(&a));
        p.apply(
            serde_json::from_str(
                r#"{"quietHours":{"start":22,"end":7},"mutedAccountIds":["acct1"]}"#,
            )
            .unwrap(),
        );
        assert_eq!(p.quiet_hours, Some(QuietHours { start: 22, end: 7 }));
        assert!(!p.notifies(&a));
        p.apply(serde_json::from_str(r#"{"quietHours":null}"#).unwrap());
        assert_eq!(p.quiet_hours, None);
        assert_eq!(p.muted_account_ids.len(), 1, "absent fields are kept");
        assert!(serde_json::from_str::<PushPreferencesPatch>(r#"{"enabled":null}"#).is_err());
        let too_many = PushPreferencesPatch {
            muted_account_ids: Some(vec![a; MAX_MUTED_ACCOUNTS + 1]),
            ..PushPreferencesPatch::default()
        };
        assert!(too_many.validate().is_err());
    }
}
