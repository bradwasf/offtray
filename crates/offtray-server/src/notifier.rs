//! Desktop host mode: the Dock badge, the menu-bar activity state and
//! native notifications, driven by engine events.
//!
//! - `badge`: unread inbox conversations, recomputed at most once per
//!   [`BADGE_DEBOUNCE`] after an event, sent only when it changes.
//! - `activity`: `attention` if any account needs the owner (authorization
//!   or a persistent error), else `syncing` while any account is in its
//!   initial or incremental sync, else `idle`; sent when it changes.
//! - `notify` on `new_mail`, only when `Preferences.notifications.enabled`
//!   (off by default) and outside the quiet hours (in the owner's
//!   timezone). The title is the generic "New mail"; the body is empty
//!   unless `showSender`, then it is the newest unread sender's name (or
//!   address). Never a subject or body text. At most one per
//!   [`NOTIFY_INTERVAL`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::domain::{Preferences, SyncPhase};
use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_contracts::provider::Clock;
use offtray_contracts::{AccountId, Instant};
use offtray_engine::MailEngine;
use offtray_ipc::{
    Activity, ActivityState, Badge, MAX_NOTIFY_BODY_UTF16, Notify, NotifyBody, NotifyTitle,
    ServerToShell,
};
use offtray_storage::Store;
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio_util::sync::CancellationToken;

pub const BADGE_DEBOUNCE: Duration = Duration::from_millis(1500);
pub const NOTIFY_INTERVAL: Duration = Duration::from_secs(10);

/// Activity from the accounts' sync phases.
pub fn activity_of<'a>(phases: impl IntoIterator<Item = &'a SyncPhase>) -> ActivityState {
    let mut syncing = false;
    for p in phases {
        match p {
            SyncPhase::AuthRequired | SyncPhase::Error => return ActivityState::Attention,
            SyncPhase::Initial | SyncPhase::Incremental => syncing = true,
            SyncPhase::Idle | SyncPhase::Backoff | SyncPhase::Paused => {}
        }
    }
    if syncing {
        ActivityState::Syncing
    } else {
        ActivityState::Idle
    }
}

/// Whether `now` falls in the quiet hours of `prefs` (in its timezone;
/// `start == end` means no quiet hours).
pub fn in_quiet_hours(prefs: &Preferences, now: Instant) -> bool {
    let Some(q) = prefs.notifications.quiet_hours else {
        return false;
    };
    if q.start == q.end {
        return false;
    }
    let tz = offtray_mail::time::time_zone(&prefs.timezone)
        .or_else(|_| offtray_mail::time::time_zone("UTC"));
    let Ok(tz) = tz else { return false };
    let Some(parts) = offtray_mail::time::zoned_parts(now, &tz) else {
        return false;
    };
    let h = u8::try_from(parts.hour).unwrap_or(0);
    if q.start < q.end {
        (q.start..q.end).contains(&h)
    } else {
        h >= q.start || h < q.end
    }
}

/// Display-safe single line, cut to the notification limit.
fn one_line(s: &str) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in s.chars() {
        let c = if c.is_control() { ' ' } else { c };
        units += c.len_utf16();
        if units > MAX_NOTIFY_BODY_UTF16 {
            break;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

/// Inputs of [`run`].
#[derive(Debug)]
pub struct Notifier {
    pub engine: Arc<dyn MailEngine>,
    pub store: Store,
    pub clock: Arc<dyn Clock>,
    pub out: mpsc::Sender<ServerToShell>,
    pub shutdown: CancellationToken,
}

impl Notifier {
    async fn badge(&self, last: &mut Option<u64>) {
        let Ok(count) = self.engine.unread_inbox_count().await else {
            return;
        };
        if *last != Some(count) {
            *last = Some(count);
            let _ = self.out.try_send(ServerToShell::Badge(Badge { count }));
        }
    }

    async fn sender_line(&self, account: AccountId) -> String {
        let query = ConversationListQuery {
            view: Some(ViewId::Inbox),
            account_id: Some(account),
            unread: Some(true),
            limit: 1,
            ..ConversationListQuery::default()
        };
        let Ok(page) = self.store.list_conversations(query).await else {
            return String::new();
        };
        page.items
            .first()
            .and_then(|c| c.participants.last())
            .map_or_else(String::new, |a| {
                one_line(
                    a.name
                        .as_deref()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or(&a.address),
                )
            })
    }

    async fn notify(&self, account: AccountId, last: &mut Option<tokio::time::Instant>) {
        if last.is_some_and(|t| t.elapsed() < NOTIFY_INTERVAL) {
            return;
        }
        let Ok(prefs) = self.store.read(|rx| rx.preferences().get()).await else {
            return;
        };
        if !prefs.notifications.enabled || in_quiet_hours(&prefs, self.clock.now()) {
            return;
        }
        let body = if prefs.notifications.show_sender {
            self.sender_line(account).await
        } else {
            String::new()
        };
        let (Ok(title), Ok(body)) = (NotifyTitle::new("New mail"), NotifyBody::new(body)) else {
            return;
        };
        *last = Some(tokio::time::Instant::now());
        let _ = self
            .out
            .try_send(ServerToShell::Notify(Notify { title, body }));
    }

    /// Runs until shutdown or until the engine's event channel closes.
    pub async fn run(self) {
        let mut events = self.engine.subscribe();
        let mut phases: HashMap<AccountId, SyncPhase> = HashMap::new();
        if let Ok(accounts) = self.engine.list_accounts().await {
            for a in accounts {
                phases.insert(a.id.clone(), a.sync.phase);
            }
        }
        let mut activity = activity_of(phases.values());
        let _ = self
            .out
            .try_send(ServerToShell::Activity(Activity { state: activity }));
        let mut last_badge = None;
        self.badge(&mut last_badge).await;
        let mut last_notify = None;
        let mut badge_due: Option<tokio::time::Instant> = None;
        loop {
            let deadline = badge_due;
            let sleep = async move {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = self.shutdown.cancelled() => return,
                () = sleep => {
                    badge_due = None;
                    self.badge(&mut last_badge).await;
                }
                r = events.recv() => {
                    let mut recount = true;
                    match r {
                        Ok(ServerEvent::Sync { account_id, sync }) => {
                            phases.insert(account_id, sync.phase);
                            let next = activity_of(phases.values());
                            if next != activity {
                                activity = next;
                                let _ = self.out.try_send(ServerToShell::Activity(Activity { state: next }));
                            }
                        }
                        Ok(ServerEvent::NewMail { account_id, .. }) => {
                            self.notify(account_id, &mut last_notify).await;
                        }
                        Ok(ServerEvent::Changed { scope: ChangeScope::Accounts, .. }) => {
                            if let Ok(accounts) = self.engine.list_accounts().await {
                                phases = accounts.into_iter().map(|a| (a.id, a.sync.phase)).collect();
                            }
                        }
                        Ok(
                            ServerEvent::Changed { scope: ChangeScope::Preferences | ChangeScope::Drafts, .. }
                            | ServerEvent::Hello { .. }
                            | ServerEvent::SessionEnded {},
                        ) => recount = false,
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => return,
                    }
                    if recount && badge_due.is_none() {
                        badge_due = Some(tokio::time::Instant::now() + BADGE_DEBOUNCE);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use offtray_contracts::domain::{QuietHours, default_preferences};

    use super::*;

    #[test]
    fn activity_priority() {
        assert_eq!(activity_of(&[]), ActivityState::Idle);
        assert_eq!(
            activity_of(&[SyncPhase::Idle, SyncPhase::Incremental]),
            ActivityState::Syncing
        );
        assert_eq!(
            activity_of(&[SyncPhase::Initial, SyncPhase::AuthRequired]),
            ActivityState::Attention
        );
    }

    #[test]
    fn quiet_hours_wrap_midnight() {
        let mut p = default_preferences();
        // 2026-01-01T23:30:00Z
        let late = Instant::from_millis(1_767_310_200_000).unwrap_or(Instant::MAX);
        assert!(!in_quiet_hours(&p, late));
        p.notifications.quiet_hours = Some(QuietHours { start: 22, end: 7 });
        assert!(in_quiet_hours(&p, late));
        p.notifications.quiet_hours = Some(QuietHours { start: 8, end: 18 });
        assert!(!in_quiet_hours(&p, late));
        p.timezone = "Asia/Tokyo".to_owned(); // 08:30 local
        assert!(in_quiet_hours(&p, late));
    }

    #[test]
    fn one_line_strips_controls() {
        assert_eq!(one_line("A\nB\u{7}"), "A B");
        assert_eq!(one_line(&"x".repeat(500)).len(), MAX_NOTIFY_BODY_UTF16);
    }
}
