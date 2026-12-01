//! Engine-wide tasks: the snooze waker and the event flusher.
//!
//! The waker arms exactly one timer, for the earliest active snooze; it
//! re-reads the store when a snooze changes. Overdue snoozes (the server
//! was down, the host slept, the clock jumped) wake at once, in the order
//! they would have woken (`plan_missed_wakes`). An overdue snooze already
//! stops hiding its conversation in every view, so a failed timer can
//! never hide mail.

use std::sync::Arc;

use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::AccountId;
use offtray_contracts::provider::CancellationToken;
use offtray_mail::time::{DueSnooze, plan_missed_wakes};
use offtray_storage::StorageError;

use crate::events::Affected;
use crate::shared::Shared;

pub(crate) async fn snooze_waker(shared: Arc<Shared>, root: CancellationToken) {
    loop {
        if let Err(e) = wake_due(&shared).await {
            if matches!(e, StorageError::Closed) {
                return;
            }
            tracing::warn!(event = "snooze_wake_failed", code = e.code());
        }
        let next = shared
            .store
            .read(|rx| rx.snoozes().next_wake_at())
            .await
            .ok()
            .flatten();
        let timer = async {
            match next {
                Some(at) => shared.sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = root.cancelled() => return,
            () = shared.wake_snoozes.notified() => {}
            () = timer => {}
        }
    }
}

/// Marks every due snooze woken, oldest wake time first.
async fn wake_due(shared: &Shared) -> Result<(), StorageError> {
    let now = shared.now();
    let woken = shared
        .store
        .transaction(move |tx| {
            let due = tx.snoozes().list_due(Some(now))?;
            if due.is_empty() {
                return Ok(Vec::new());
            }
            let plan = plan_missed_wakes(
                &due.iter()
                    .map(|s| DueSnooze {
                        id: s.id.clone(),
                        wake_at: s.wake_at,
                        created_at: s.created_at,
                    })
                    .collect::<Vec<_>>(),
                now,
            );
            let mut woken = Vec::new();
            for w in plan.wake_now {
                if tx.snoozes().mark_woken(&w.id)?
                    && let Some(s) = due.iter().find(|s| s.id == w.id)
                {
                    woken.push((s.account_id.clone(), s.conversation_id.clone()));
                }
            }
            Ok::<_, StorageError>(woken)
        })
        .await?;
    if woken.is_empty() {
        return Ok(());
    }
    tracing::info!(event = "snoozes_woken", count = woken.len());
    let mut by_account: std::collections::BTreeMap<AccountId, Affected> =
        std::collections::BTreeMap::new();
    for (a, c) in &woken {
        by_account.entry(a.clone()).or_default().add(c);
    }
    for (a, affected) in by_account {
        shared
            .events
            .changed(ChangeScope::Conversations, Some(&a), &affected);
    }
    shared.invalidate_counts();
    Ok(())
}

/// Turns recorded changes into coalesced events.
pub(crate) async fn event_flusher(shared: Arc<Shared>, root: CancellationToken) {
    loop {
        tokio::select! {
            () = root.cancelled() => {
                shared.events.flush();
                return;
            }
            () = shared.events.recorded() => {
                // Let the rest of a burst land before sending.
                tokio::task::yield_now().await;
                shared.events.flush();
            }
        }
    }
}
