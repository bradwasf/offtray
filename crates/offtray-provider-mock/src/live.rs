//! The live demo: an occasional new synthetic message, so a demo inbox
//! feels alive.
//!
//! Off by default; when off there is no task and no timer at all. When on,
//! one task sleeps on a timer of the server's clock (a Tokio timer, or a
//! [`VirtualClock`](crate::VirtualClock) sleeper that only `advance` wakes)
//! and never polls. Arrival times are planned from the previous arrival, not
//! from when the task happened to run, and content depends only on the seed
//! and the arrival number, so a virtual clock gives identical results every
//! run. The task holds the server weakly and ends with it.

use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::ProviderError;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Persona;
use crate::mime::{SimpleMessage, compose};
use crate::server::{DeliverOptions, MockMailServer};
use crate::util::{Rng, fnv1a64, mix64, stable_hex};

/// Live demo settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveDemoOptions {
    /// Mean time between arrivals; each gap is 0.5x to 1.5x of it.
    pub mean_interval: Duration,
    /// Stop after this many arrivals (`None`: no limit).
    pub max_messages: Option<u64>,
}

impl Default for LiveDemoOptions {
    fn default() -> Self {
        Self {
            mean_interval: Duration::from_mins(5),
            max_messages: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LiveStatus {
    /// Planned instant of the next arrival the task is sleeping until.
    parked_until: Option<i64>,
    finished: bool,
}

#[derive(Debug)]
struct Running {
    stop: CancellationToken,
    status: watch::Receiver<LiveStatus>,
}

/// The server's live-demo task, if one runs.
#[derive(Debug, Default)]
pub(crate) struct LiveDemoSlot(Mutex<Option<Running>>);

impl LiveDemoSlot {
    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for LiveDemoSlot {
    fn drop(&mut self) {
        if let Some(r) = self.lock().take() {
            r.stop.cancel();
        }
    }
}

struct Template {
    from_name: &'static str,
    from_address: &'static str,
    zone: i32,
    subject: &'static str,
    text: &'static str,
}

const PERSONAL: [Template; 6] = [
    Template {
        from_name: "Iris Okonkwo",
        from_address: "iris.okonkwo@mail.example",
        zone: 0,
        subject: "Coffee tomorrow?",
        text: "I am near your office tomorrow around eleven. Coffee at the kiosk by the river?\n\nIris",
    },
    Template {
        from_name: "Theo Castellan",
        from_address: "theo.castellan@example.org",
        zone: 60,
        subject: "Found the old photo albums",
        text: "Mum found the photo albums from the lake house. You in a yellow raincoat, aged six, looking furious. I will bring them on Friday.\n\nTheo",
    },
    Template {
        from_name: "Parcelwren Deliveries",
        from_address: "tracking@parcelwren.example",
        zone: 0,
        subject: "Your parcel is out for delivery",
        text: "Your parcel is out for delivery and should arrive within the next two hours.\n\nParcelwren Deliveries",
    },
    Template {
        from_name: "Samir Haddad",
        from_address: "samir.haddad@example.com",
        zone: 60,
        subject: "New problems on the slab wall",
        text: "They reset the slab wall. There is a purple one you will hate and then love. Thursday?",
    },
    Template {
        from_name: "Eastgate Public Library",
        from_address: "notices@eastgate-library.example",
        zone: 60,
        subject: "A hold is ready for pickup",
        text: "Hello Nora,\n\nAn item you reserved is ready at the Eastgate branch and will be held for seven days.\n\nEastgate Public Library",
    },
    Template {
        from_name: "Margit Castellan",
        from_address: "margit.castellan@example.net",
        zone: 60,
        subject: "The bird feeder is a success",
        text: "Two blue tits and a robin this morning. Your father is unbearable about it.\n\nLove, Mum",
    },
];

const WORK: [Template; 6] = [
    Template {
        from_name: "Amara Nwosu",
        from_address: "amara.nwosu@quillmere.example",
        zone: 0,
        subject: "Staging is green again",
        text: "The flaky import test was a timezone assumption. Fixed and staging is green. Thanks for the pointer.",
    },
    Template {
        from_name: "Kenji Watanabe",
        from_address: "kenji.watanabe@quillmere.example",
        zone: 0,
        subject: "Lag alert fired (expected)",
        text: "The new sync-lag alert fired during the rehearsal, as designed. Acknowledged, no action needed.",
    },
    Template {
        from_name: "Lucía Fernández",
        from_address: "lucia.fernandez@quillmere.example",
        zone: 60,
        subject: "Gwen says thank you",
        text: "Gwen forwarded a note from their operations team: the preview link saved them a full afternoon. Sharing in case you need a good moment today.",
    },
    Template {
        from_name: "Forgeyard",
        from_address: "notifications@forgeyard.example",
        zone: 0,
        subject: "[quillmere/harbor] Review requested: tidy the cutover logs (#506)",
        text: "Kenji Watanabe requested your review on #506: tidy the cutover logs.\n\nView it on Forgeyard: https://forgeyard.example/quillmere/harbor/pulls/506",
    },
    Template {
        from_name: "Rafael Duarte",
        from_address: "rafael.duarte@quillmere.example",
        zone: 0,
        subject: "Banner copy, two options",
        text: "Two options for the freeze banner:\n\nA) Edits are paused until 22:00 while we move to the new timetable.\nB) Back at 22:00: we are moving your timetable.\n\nI lean A.",
    },
    Template {
        from_name: "Hannah Oyelaran",
        from_address: "hannah.oyelaran@quillmere.example",
        zone: 0,
        subject: "Numbers for Thursday",
        text: "Ridership for the pilot routes is up 4% week over week. Chart in the doc.",
    },
];

/// The n-th live-demo arrival, received at `at_ms`. Deterministic.
pub(crate) fn live_message(
    persona: Persona,
    seed: &str,
    n: u64,
    at_ms: i64,
    owner: &EmailAddress,
) -> Vec<u8> {
    let pool: &[Template] = match persona {
        Persona::Personal => &PERSONAL,
        Persona::Work => &WORK,
    };
    let mut rng = Rng::new(&format!("{seed}:live:{}:{n}", persona.as_str()));
    let offset = usize::try_from(n % 1024).unwrap_or(0) + rng.index(pool.len());
    let Some(t) = pool.get(offset % pool.len().max(1)) else {
        return Vec::new();
    };
    let domain = t.from_address.rsplit('@').next().unwrap_or("mail.example");
    let message_id = format!(
        "<live-{}@{domain}>",
        stable_hex(&format!("{seed}:{}:{n}", persona.as_str()), 16)
    );
    let from = EmailAddress {
        name: Some(t.from_name.to_owned()),
        address: t.from_address.to_owned(),
    };
    let delay = i64::try_from(rng.int(2, 30)).unwrap_or(2) * 1000;
    compose(&SimpleMessage {
        message_id: &message_id,
        date_ms: (at_ms - delay).div_euclid(1000) * 1000,
        zone_minutes: t.zone,
        from: &from,
        to: std::slice::from_ref(owner),
        subject: t.subject,
        text: t.text,
        in_reply_to: None,
        references: &[],
    })
}

/// Gap before arrival `n`: 0.5x to 1.5x of the mean, from the seed.
fn gap_ms(seed: &str, n: u64, mean: Duration) -> i64 {
    let mean_ms = i64::try_from(mean.as_millis())
        .unwrap_or(i64::MAX / 4)
        .max(1);
    let r = mix64(fnv1a64(format!("{seed}:live-delay:{n}").as_bytes())) % 1001;
    let r = i64::try_from(r).unwrap_or(500);
    (mean_ms / 2 + mean_ms * r / 1000).max(1)
}

async fn run(
    server: Weak<MockMailServer>,
    options: LiveDemoOptions,
    stop: CancellationToken,
    status: watch::Sender<LiveStatus>,
) {
    let Some(first) = server.upgrade() else {
        return;
    };
    let time = first.time().clone();
    let seed = first.seed().to_owned();
    let persona = first.dataset().persona().unwrap_or(Persona::Personal);
    let owner = first.owner();
    drop(first);
    let mut at = time.now_ms();
    let mut delivered = 0u64;
    loop {
        if options.max_messages.is_some_and(|max| delivered >= max) {
            break;
        }
        let n = match server.upgrade() {
            Some(s) => s.peek_live_counter(),
            None => break,
        };
        at = at.saturating_add(gap_ms(&seed, n, options.mean_interval));
        status.send_replace(LiveStatus {
            parked_until: Some(at),
            finished: false,
        });
        // Stop wins over a timer that is due at the same time.
        tokio::select! {
            biased;
            () = stop.cancelled() => break,
            () = time.sleep_until(at) => {}
        }
        if stop.is_cancelled() {
            break;
        }
        let Some(s) = server.upgrade() else { break };
        let n = s.next_live_counter();
        let raw = live_message(persona, &seed, n, at, &owner);
        let options = DeliverOptions {
            received_at: Instant::from_millis(at).ok(),
            ..DeliverOptions::default()
        };
        if let Err(e) = s.deliver(Bytes::from(raw), &options) {
            tracing::debug!(category = ?e.category, "live demo delivery failed");
        }
        delivered += 1;
    }
    status.send_replace(LiveStatus {
        parked_until: None,
        finished: true,
    });
}

impl MockMailServer {
    /// Starts delivering a new synthetic message now and then (replacing a
    /// running live demo). Needs a Tokio runtime.
    pub fn start_live_demo(
        self: &Arc<Self>,
        options: LiveDemoOptions,
    ) -> Result<(), ProviderError> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| ProviderError::permanent("The live demo needs a Tokio runtime."))?;
        self.stop_live_demo();
        let stop = CancellationToken::new();
        let (tx, rx) = watch::channel(LiveStatus::default());
        handle.spawn(run(Arc::downgrade(self), options, stop.clone(), tx));
        *self.live.lock() = Some(Running { stop, status: rx });
        Ok(())
    }

    pub fn stop_live_demo(&self) {
        if let Some(r) = self.live.lock().take() {
            r.stop.cancel();
        }
    }

    /// True while a live-demo task exists (it sleeps between arrivals).
    pub fn live_demo_running(&self) -> bool {
        self.live
            .lock()
            .as_ref()
            .is_some_and(|r| !r.status.borrow().finished && !r.stop.is_cancelled())
    }

    /// Resolves once every arrival due by the clock's "now" has been stored
    /// (the task is asleep until a later instant, or finished).
    pub async fn live_demo_idle(&self) {
        let Some(mut rx) = self.live.lock().as_ref().map(|r| r.status.clone()) else {
            return;
        };
        loop {
            let status = *rx.borrow_and_update();
            if status.finished
                || status
                    .parked_until
                    .is_some_and(|p| p > self.time().now_ms())
            {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    pub(crate) fn peek_live_counter(&self) -> u64 {
        self.lock().live_counter
    }
}
