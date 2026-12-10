//! Rust-built values validate against the JSON Schemas of `openapi.json`:
//! every enum variant (in both directions: the Rust variant set equals the
//! schema's), hand-built values, and proptest-generated domain values.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::similar_names
)]

mod common;

use std::collections::BTreeSet;

use offtray_contracts::api::*;
use offtray_contracts::capabilities::*;
use offtray_contracts::domain::*;
use offtray_contracts::errors::*;
use offtray_contracts::events::*;
use offtray_contracts::ids::*;
use offtray_contracts::validate::Validate;
use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use common::{assert_schema_valid, component_pointer, resolve};

/// All variants of a fieldless enum. The `match` makes the list exhaustive at
/// compile time: adding a variant without listing it fails to build.
macro_rules! all_variants {
    ($ty:ident { $($v:ident),* $(,)? }) => {{
        #[allow(clippy::match_same_arms)]
        fn _exhaustive(x: $ty) {
            match x {
                $($ty::$v => {})*
            }
        }
        vec![$($ty::$v),*]
    }};
}

/// The enum (or const) strings a schema allows.
fn schema_strings(pointer: &str) -> BTreeSet<String> {
    let schema = resolve(pointer);
    let schema = match schema.get("$ref").and_then(Value::as_str) {
        Some(target) => resolve(target),
        None => schema,
    };
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        values
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    } else if let Some(c) = schema.get("const").and_then(Value::as_str) {
        BTreeSet::from([c.to_owned()])
    } else {
        panic!("{pointer} is neither an enum nor a const: {schema}")
    }
}

/// Rust variants and schema strings are the same set, and each one round-trips.
fn check_enum<T>(pointer: &str, variants: Vec<T>)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let mut rust = BTreeSet::new();
    for v in &variants {
        let json = serde_json::to_value(v).unwrap();
        assert_schema_valid(pointer, &json, &format!("{v:?}"));
        let back: T = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(&back, v);
        assert!(
            rust.insert(json.as_str().unwrap().to_owned()),
            "{pointer}: duplicate string"
        );
    }
    let schema = schema_strings(pointer);
    assert_eq!(
        rust, schema,
        "{pointer}: Rust variants differ from the schema"
    );
    for s in &schema {
        let _: T = serde_json::from_value(json!(s))
            .unwrap_or_else(|e| panic!("{pointer}: {s} does not deserialize: {e}"));
    }
}

fn prop(component: &str, property: &str) -> String {
    format!("#/components/schemas/{component}/properties/{property}")
}

#[test]
fn every_enum_variant_matches_the_schema() {
    let c = component_pointer;
    check_enum(
        &c("ApiErrorCode"),
        all_variants!(ApiErrorCode {
            Unauthenticated,
            Forbidden,
            NotFound,
            ValidationFailed,
            Conflict,
            PreconditionFailed,
            RateLimited,
            OriginRejected,
            CsrfFailed,
            PayloadTooLarge,
            Unsupported,
            ProviderError,
            Unavailable,
            Internal,
        }),
    );
    check_enum(&c("ApiErrorCode"), ApiErrorCode::ALL.to_vec());
    check_enum(
        &c("ErrorCategory"),
        all_variants!(ErrorCategory {
            Auth,
            Transient,
            RateLimited,
            InvalidCursor,
            Conflict,
            NotFound,
            Unsupported,
            Tls,
            Ambiguous,
            Permanent,
        }),
    );
    check_enum(&c("ErrorCategory"), ErrorCategory::ALL.to_vec());
    check_enum(
        &c("ProviderKind"),
        all_variants!(ProviderKind {
            Mock,
            ImapSmtp,
            Gmail,
            MicrosoftGraph
        }),
    );
    check_enum(
        &c("SupportStatus"),
        all_variants!(SupportStatus {
            LiveTested,
            FixtureTested,
            Implemented,
            Planned,
            Unsupported
        }),
    );
    check_enum(
        &c("TransportSecurity"),
        all_variants!(TransportSecurity { Tls, Starttls }),
    );
    check_enum(
        &c("AuthMethod"),
        all_variants!(AuthMethod {
            AppPassword,
            Password,
            Oauth2
        }),
    );
    check_enum(
        &prop("ProviderCapabilities", "mailboxModel"),
        all_variants!(MailboxModel { Folders, Labels }),
    );
    check_enum(
        &prop("ProviderCapabilities", "incrementalSync"),
        all_variants!(IncrementalSync {
            History,
            Delta,
            Condstore,
            UidPoll,
            None
        }),
    );
    check_enum(
        &c("SyncPhase"),
        all_variants!(SyncPhase {
            Idle,
            Initial,
            Incremental,
            Backoff,
            AuthRequired,
            Error,
            Paused
        }),
    );
    check_enum(
        &c("MailboxRole"),
        all_variants!(MailboxRole {
            Inbox,
            Archive,
            Drafts,
            Sent,
            Trash,
            Junk,
            All,
            Starred,
            Important,
        }),
    );
    check_enum(
        &prop("Mailbox", "kind"),
        all_variants!(MailboxKind { Folder, Label }),
    );
    check_enum(
        &c("Priority"),
        all_variants!(Priority { High, Normal, Low }),
    );
    check_enum(
        &prop("AttachmentMeta", "preview"),
        all_variants!(AttachmentPreview {
            None,
            Image,
            Pdf,
            Text
        }),
    );
    check_enum(
        &c("BodyState"),
        all_variants!(BodyState {
            Pending,
            Ready,
            TooLarge,
            Error
        }),
    );
    check_enum(
        &c("DraftKind"),
        all_variants!(DraftKind {
            New,
            Reply,
            ReplyAll,
            Forward
        }),
    );
    check_enum(
        &prop("Draft", "syncState"),
        all_variants!(DraftSyncState {
            Local,
            Syncing,
            Synced,
            Error
        }),
    );
    check_enum(
        &c("OutboxAction"),
        all_variants!(OutboxAction {
            MarkSent,
            RestoreDraft,
            SendNow
        }),
    );
    check_enum(
        &c("OutboxStatus"),
        all_variants!(OutboxStatus {
            UndoWindow,
            Scheduled,
            Sending,
            Sent,
            Failed,
            Unknown,
            Cancelled,
        }),
    );
    check_enum(
        &prop("Preferences", "theme"),
        all_variants!(Theme {
            System,
            Dark,
            Oled,
            Light
        }),
    );
    check_enum(
        &prop("Preferences", "density"),
        all_variants!(Density {
            Comfortable,
            Compact
        }),
    );
    check_enum(
        &prop("Preferences", "accent"),
        all_variants!(Accent {
            Indigo,
            Blue,
            Teal,
            Green,
            Amber,
            Rose,
            Graphite
        }),
    );
    check_enum(
        &prop("Preferences", "remoteImages"),
        all_variants!(RemoteImages { Never, Ask }),
    );
    check_enum(
        &prop("Preferences", "afterTriage"),
        all_variants!(AfterTriage { Next, List }),
    );
    check_enum(
        &c("ServerMode"),
        all_variants!(ServerMode {
            DesktopHost,
            Headless
        }),
    );
    check_enum(
        &prop("SessionInfo", "kind"),
        all_variants!(DeviceKind { Desktop, Browser }),
    );
    check_enum(
        &prop("DeviceSession", "kind"),
        all_variants!(DeviceKind { Desktop, Browser }),
    );
    check_enum(
        &prop("ServerMeta", "product"),
        all_variants!(Product { Offtray }),
    );
    check_enum(
        &prop("ServerMeta", "setup"),
        all_variants!(SetupState { NeedsOwner, Ready }),
    );
    check_enum(
        "#/components/schemas/HostConfig/properties/listen/properties/tls",
        all_variants!(ListenTls { None, Builtin }),
    );
    check_enum(
        &prop("Health", "status"),
        all_variants!(HealthStatus { Ok }),
    );
    check_enum(
        &prop("PasswordAuth", "type"),
        all_variants!(PasswordAuthType { Password }),
    );
    check_enum(
        "#/components/schemas/CreateAccountRequest/oneOf/0/properties/dataset",
        all_variants!(MockDataset { Demo, Empty, Large }),
    );
    check_enum(
        "#/components/schemas/AccountTestResult/properties/steps/items/properties/name",
        all_variants!(AccountTestStepName {
            Resolve,
            ImapConnect,
            ImapAuth,
            ImapCapabilities,
            SmtpConnect,
            SmtpAuth,
        }),
    );
    check_enum(
        &c("ViewId"),
        all_variants!(ViewId {
            Inbox,
            Unread,
            Priority,
            Pinned,
            Snoozed,
            Done,
            Drafts,
            Scheduled,
            Sent,
            Junk,
            Trash,
            All,
        }),
    );
    check_enum(&c("ViewId"), ViewId::ALL.to_vec());
    check_enum(
        &c("ActionType"),
        all_variants!(ActionType {
            Done,
            Restore,
            MarkRead,
            MarkUnread,
            Star,
            Unstar,
            Pin,
            Unpin,
            Trash,
            Spam,
            NotSpam,
            Move,
            AddLabel,
            RemoveLabel,
            Snooze,
            Unsnooze,
            SetPriority,
            SetFolder,
        }),
    );
    check_enum(&c("ActionType"), ActionType::ALL.to_vec());
    check_enum(
        &prop("ActionResult", "status"),
        all_variants!(ActionStatus {
            Queued,
            Applied,
            PartiallyFailed,
            Failed
        }),
    );
    check_enum(
        &prop("StartOAuthRequest", "provider"),
        all_variants!(OAuthProvider {
            Gmail,
            MicrosoftGraph
        }),
    );
    check_enum(
        &prop("OAuthAuthorization", "status"),
        all_variants!(OAuthStatus {
            Pending,
            Complete,
            Denied,
            Failed,
            Expired
        }),
    );
    check_enum(
        "#/components/schemas/ServerEvent/oneOf/2/properties/scope",
        all_variants!(ChangeScope {
            Conversations,
            Mailboxes,
            Accounts,
            Drafts,
            Outbox,
            Preferences,
            Folders
        }),
    );
    check_enum(&c("ProviderKind"), ProviderKind::ALL.to_vec());
}

/// Discriminated unions: the Rust tags equal the schema's `const` tags.
#[test]
fn union_tags_match_the_schema() {
    let tags = |component: &str, field: &str| -> BTreeSet<String> {
        resolve(&component_pointer(component))["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|branch| {
                // A branch is inline or a `$ref` to a named component.
                let branch = branch["$ref"].as_str().map_or(branch, resolve);
                branch["properties"][field]["const"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    };
    let rust_events: BTreeSet<String> = [
        ServerEvent::Hello {
            server_version: String::new(),
            api_version: String::new(),
        },
        ServerEvent::Sync {
            account_id: "a".parse().unwrap(),
            sync: serde_json::from_value(common::examples_of("SyncState")[0].1.clone()).unwrap(),
        },
        ServerEvent::Changed {
            scope: ChangeScope::Drafts,
            account_id: None,
            conversation_ids: None,
        },
        ServerEvent::NewMail {
            account_id: "a".parse().unwrap(),
            count: 1,
        },
        ServerEvent::Outbox {
            item: serde_json::from_value(common::examples_of("OutboxItem")[0].1.clone()).unwrap(),
        },
        ServerEvent::SessionEnded {},
    ]
    .iter()
    .map(|e| {
        let json = serde_json::to_value(e).unwrap();
        assert_eq!(json["type"], e.event_type());
        assert_schema_valid(&component_pointer("ServerEvent"), &json, e.event_type());
        e.event_type().to_owned()
    })
    .collect();
    assert_eq!(rust_events, tags("ServerEvent", "type"));
    let providers: BTreeSet<String> = [
        ProviderKind::Mock,
        ProviderKind::ImapSmtp,
        ProviderKind::Gmail,
        ProviderKind::MicrosoftGraph,
    ]
    .iter()
    .map(|k| k.as_str().to_owned())
    .collect();
    assert_eq!(providers, tags("CreateAccountRequest", "provider"));
}

#[test]
fn hand_built_values_validate() {
    let account_id: AccountId = "01JK3V7Q9ZACCT000000000001".parse().unwrap();
    let t = Instant::from_millis(1_769_851_800_000).unwrap();
    let error = ApiError::validation(
        offtray_contracts::ValidationErrors::single("q", "must not be empty"),
        "req-1",
    );
    assert_schema_valid(
        &component_pointer("ApiError"),
        &serde_json::to_value(&error).unwrap(),
        "error",
    );
    let mut rate = ApiError::new(ApiErrorCode::RateLimited, "Slow down.", "req-2");
    rate.error.retry_after_seconds = Some(30);
    assert_schema_valid(
        &component_pointer("ApiError"),
        &serde_json::to_value(&rate).unwrap(),
        "rate",
    );

    let event = ServerEvent::NewMail {
        account_id: account_id.clone(),
        count: 2,
    };
    assert_schema_valid(
        &component_pointer("ServerEvent"),
        &serde_json::to_value(&event).unwrap(),
        "event",
    );

    let query = ConversationListQuery {
        view: Some(ViewId::Inbox),
        unread: Some(false),
        after: Some(t),
        ..ConversationListQuery::default()
    };
    query.validate().unwrap();
    let json = serde_json::to_value(&query).unwrap();
    assert_eq!(
        json,
        json!({"view": "inbox", "unread": "false", "after": t.to_string(), "limit": 50})
    );
    assert_schema_valid(&component_pointer("ConversationListQuery"), &json, "query");

    let action = ActionRequest {
        operation_id: "op-1".parse().unwrap(),
        action: ActionType::Snooze,
        conversation_ids: vec!["c1".parse().unwrap()],
        message_ids: vec![],
        mailbox_id: None,
        snooze_until: Some(t),
        priority: None,
        folder_id: None,
    };
    action.validate().unwrap();
    assert_schema_valid(
        &component_pointer("ActionRequest"),
        &serde_json::to_value(&action).unwrap(),
        "action",
    );
    let file = ActionRequest {
        action: ActionType::SetFolder,
        snooze_until: None,
        folder_id: Some(None),
        ..action.clone()
    };
    file.validate().unwrap();
    let json = serde_json::to_value(&file).unwrap();
    assert_eq!(json["folderId"], Value::Null);
    assert_schema_valid(&component_pointer("ActionRequest"), &json, "set_folder");
    let missing = ActionRequest {
        folder_id: None,
        ..file
    };
    assert!(missing.validate().unwrap_err().has_path("folderId"));

    let create = CreateAccountRequest::Mock(MockAccountRequest::default_demo());
    assert_eq!(
        serde_json::to_value(&create).unwrap(),
        json!({"provider": "mock", "dataset": "demo"})
    );

    let patch = PreferencesPatch {
        theme: Some(Theme::Light),
        ..PreferencesPatch::default()
    };
    let mut prefs = default_preferences();
    prefs.apply(patch.clone());
    assert_eq!(prefs.theme, Theme::Light);
    assert_schema_valid(
        &component_pointer("UpdatePreferencesBody"),
        &serde_json::to_value(&patch).unwrap(),
        "patch",
    );
    assert_schema_valid(
        &component_pointer("Preferences"),
        &serde_json::to_value(&prefs).unwrap(),
        "prefs",
    );

    let patch = DraftContentPatch {
        body_html: Some(None),
        ..DraftContentPatch::default()
    };
    assert_eq!(
        serde_json::to_value(&patch).unwrap(),
        json!({"bodyHtml": null})
    );
    let back: DraftContentPatch = serde_json::from_value(json!({"bodyHtml": null})).unwrap();
    assert_eq!(back, patch);
    let absent: DraftContentPatch = serde_json::from_value(json!({})).unwrap();
    assert_eq!(absent.body_html, None);

    let health = Health::default();
    assert_eq!(
        serde_json::to_value(health).unwrap(),
        json!({"status": "ok"})
    );
}

trait DefaultDemo {
    fn default_demo() -> Self;
}

impl DefaultDemo for MockAccountRequest {
    fn default_demo() -> Self {
        Self {
            display_name: None,
            dataset: MockDataset::default(),
        }
    }
}

/* ---------------------------------------------------------------- proptest */

fn id<T: std::str::FromStr + std::fmt::Debug>() -> impl Strategy<Value = T>
where
    T::Err: std::fmt::Debug,
{
    "[A-Za-z0-9_-]{1,64}".prop_map(|s| s.parse().unwrap())
}

fn instant() -> impl Strategy<Value = Instant> {
    (Instant::MIN.as_millis()..=Instant::MAX.as_millis())
        .prop_map(|ms| Instant::from_millis(ms).unwrap())
}

/// Any string of at most `max` UTF-16 code units (including astral characters).
fn text(max: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 0..=max.min(40)).prop_map(move |chars| {
        let mut out = String::new();
        let mut units = 0;
        for c in chars {
            if units + c.len_utf16() > max {
                break;
            }
            units += c.len_utf16();
            out.push(c);
        }
        out
    })
}

fn email() -> impl Strategy<Value = EmailAddress> {
    (proptest::option::of(text(998)), text(320))
        .prop_map(|(name, address)| EmailAddress { name, address })
}

fn error_category() -> impl Strategy<Value = ErrorCategory> {
    proptest::sample::select(ErrorCategory::ALL.to_vec())
}

fn safe_u64() -> impl Strategy<Value = u64> {
    0..=9_007_199_254_740_991_u64
}

fn sync_state() -> impl Strategy<Value = SyncState> {
    (
        (
            proptest::sample::select(vec![SyncPhase::Idle, SyncPhase::Backoff, SyncPhase::Paused]),
            proptest::option::of(instant()),
            proptest::option::of(instant()),
            proptest::option::of(instant()),
            proptest::option::of(error_category()),
            proptest::option::of(text(200)),
        ),
        (
            safe_u64(),
            safe_u64(),
            proptest::option::of((safe_u64(), proptest::option::of(safe_u64()))),
            proptest::option::of(instant()),
            any::<bool>(),
            safe_u64(),
            proptest::option::of((
                text(20),
                text(40),
                proptest::option::of(text(30)),
                any::<bool>(),
            )),
        ),
    )
        .prop_map(
            |(
                (phase, a, b, c, cat, msg),
                (pending, failed, progress, oldest, complete, count, tls),
            )| {
                SyncState {
                    phase,
                    last_success_at: a,
                    last_attempt_at: b,
                    next_retry_at: c,
                    error_category: cat,
                    error_message: msg,
                    pending_mutations: pending,
                    failed_mutations: failed,
                    progress: progress.map(|(done, total)| SyncProgress { done, total }),
                    coverage: SyncCoverage {
                        oldest_synced_at: oldest,
                        complete,
                        message_count: count,
                    },
                    tls: tls.map(
                        |(protocol, cipher, key_exchange_group, post_quantum)| TlsInfo {
                            protocol,
                            cipher,
                            key_exchange_group,
                            post_quantum,
                        },
                    ),
                }
            },
        )
}

fn conversation() -> impl Strategy<Value = ConversationSummary> {
    (
        (
            id::<ConversationId>(),
            id::<AccountId>(),
            text(100),
            text(100),
        ),
        (
            proptest::collection::vec(email(), 0..4),
            instant(),
            1..=1000_u64,
            0..=1000_u64,
            0..=10_u64,
        ),
        (
            any::<[bool; 5]>(),
            proptest::sample::select(vec![Priority::High, Priority::Normal, Priority::Low]),
            proptest::option::of(instant()),
            proptest::collection::vec(id::<MailboxId>(), 0..3),
            proptest::option::of(id::<FolderId>()),
        ),
    )
        .prop_map(
            |(
                (cid, aid, subject, snippet),
                (participants, last, mc, uc, dc),
                (flags, priority, snoozed, mailbox_ids, folder),
            )| {
                ConversationSummary {
                    id: cid,
                    account_id: aid,
                    subject,
                    snippet,
                    participants,
                    last_message_at: last,
                    message_count: mc,
                    unread_count: uc,
                    draft_count: dc,
                    has_attachments: flags[0],
                    starred: flags[1],
                    pinned: flags[2],
                    priority,
                    snoozed_until: snoozed,
                    folder_id: folder,
                    roles: vec![MailboxRole::Inbox],
                    mailbox_ids,
                    pending: flags[3],
                    failed: flags[4],
                }
            },
        )
}

fn draft() -> impl Strategy<Value = Draft> {
    (
        (
            id::<IdentityId>(),
            proptest::collection::vec(email(), 0..3),
            text(998),
            text(500),
        ),
        (
            proptest::option::of(text(500)),
            id::<DraftId>(),
            id::<AccountId>(),
        ),
        (
            proptest::option::of(id::<MessageId>()),
            proptest::option::of(id::<ConversationId>()),
        ),
        (1..=1_000_000_u64, instant(), any::<bool>()),
    )
        .prop_map(
            |(
                (identity, to, subject, body_text),
                (body_html, did, aid),
                (reply, conv),
                (revision, updated, synced),
            )| {
                Draft {
                    identity_id: identity,
                    to,
                    cc: vec![],
                    bcc: vec![],
                    subject,
                    body_text,
                    body_html,
                    id: did,
                    account_id: aid,
                    kind: if reply.is_some() {
                        DraftKind::Reply
                    } else {
                        DraftKind::New
                    },
                    in_reply_to_message_id: reply,
                    conversation_id: conv,
                    revision,
                    attachments: vec![],
                    updated_at: updated,
                    sync_state: if synced {
                        DraftSyncState::Synced
                    } else {
                        DraftSyncState::Local
                    },
                    sync_conflict: synced && revision % 2 == 0,
                }
            },
        )
}

fn preferences() -> impl Strategy<Value = Preferences> {
    (
        0..=60_u8,
        0..=23_u8,
        0..=23_u8,
        0..=6_u8,
        proptest::option::of((0..=23_u8, 0..=23_u8)),
        text(64),
    )
        .prop_map(|(undo, morning, evening, day, quiet, timezone)| {
            let mut p = default_preferences();
            p.undo_send_seconds = undo;
            p.snooze.morning_hour = morning;
            p.snooze.evening_hour = evening;
            p.snooze.weekend_day = day;
            p.notifications.quiet_hours = quiet.map(|(start, end)| QuietHours { start, end });
            p.timezone = timezone;
            p
        })
}

fn event() -> impl Strategy<Value = ServerEvent> {
    prop_oneof![
        (text(20), text(20)).prop_map(|(s, a)| ServerEvent::Hello {
            server_version: s,
            api_version: a
        }),
        (id::<AccountId>(), sync_state())
            .prop_map(|(account_id, sync)| ServerEvent::Sync { account_id, sync }),
        (
            proptest::option::of(id::<AccountId>()),
            proptest::option::of(proptest::collection::vec(id::<ConversationId>(), 0..3))
        )
            .prop_map(|(account_id, conversation_ids)| ServerEvent::Changed {
                scope: ChangeScope::Conversations,
                account_id,
                conversation_ids,
            }),
        (id::<AccountId>(), 1..=10_000_u64)
            .prop_map(|(account_id, count)| ServerEvent::NewMail { account_id, count }),
        Just(ServerEvent::SessionEnded {}),
    ]
}

/// Serialize, validate against the schema and `validate()`, and round-trip.
fn check_generated<T>(component: &str, value: &T)
where
    T: Serialize + DeserializeOwned + Validate + PartialEq + std::fmt::Debug,
{
    value
        .validate()
        .unwrap_or_else(|e| panic!("{component}: generated value fails validate(): {e}"));
    let json = serde_json::to_value(value).unwrap();
    assert_schema_valid(&component_pointer(component), &json, component);
    let back: T = serde_json::from_value(json).unwrap();
    assert_eq!(&back, value);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn generated_email_addresses(v in email()) { check_generated("EmailAddress", &v); }

    #[test]
    fn generated_sync_states(v in sync_state()) { check_generated("SyncState", &v); }

    #[test]
    fn generated_conversations(v in conversation()) { check_generated("ConversationSummary", &v); }

    #[test]
    fn generated_drafts(v in draft()) { check_generated("Draft", &v); }

    #[test]
    fn generated_preferences(v in preferences()) { check_generated("Preferences", &v); }

    #[test]
    fn generated_events(v in event()) { check_generated("ServerEvent", &v); }
}
