//! `GET /api/v1/events`: server-sent events.
//!
//! - Authenticated and Origin-checked by the dispatcher like every route.
//! - `hello` first; then the engine's events and the server's own, fanned
//!   out from broadcast channels. A lagging connection gets "refetch"
//!   `changed` events (one per scope) instead of the missed ones, so the
//!   per-connection buffer is the channel's bounded ring.
//! - The session is re-validated before every send and at every heartbeat;
//!   logout and revocation end the stream at once with `session_ended`.
//! - At most `MAX_STREAMS_PER_SESSION` streams per session.
//! - Frames are `data:` only (the web client listens with `onmessage`).

use std::convert::Infallible;
use std::time::Duration;

use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use http::{HeaderValue, header};
use offtray_contracts::SessionId;
use offtray_contracts::events::{ChangeScope, ServerEvent};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio_util::sync::CancellationToken;

use super::SharedState;
use super::dispatch::Ctx;
use super::error::ApiFailure;
use super::handlers::HandlerResult;
use crate::meta;
use crate::state::StreamSlot;

/// Interval of the keep-alive comment (and of the session re-check while
/// nothing else happens).
pub const HEARTBEAT: Duration = Duration::from_secs(50);

const REFETCH: [ChangeScope; 6] = [
    ChangeScope::Accounts,
    ChangeScope::Mailboxes,
    ChangeScope::Conversations,
    ChangeScope::Drafts,
    ChangeScope::Outbox,
    ChangeScope::Preferences,
];

struct Stream {
    state: SharedState,
    session: SessionId,
    engine: broadcast::Receiver<ServerEvent>,
    server: broadcast::Receiver<ServerEvent>,
    ended: broadcast::Receiver<SessionId>,
    shutdown: CancellationToken,
    heartbeat: tokio::time::Interval,
    pending: Vec<Bytes>,
    hello_sent: bool,
    done: bool,
    _slot: StreamSlot,
}

fn frame(event: &ServerEvent) -> Option<Bytes> {
    let json = serde_json::to_string(event).ok()?;
    Some(Bytes::from(format!("data: {json}\n\n")))
}

fn refetch_frames() -> Vec<Bytes> {
    REFETCH
        .iter()
        .filter_map(|scope| {
            frame(&ServerEvent::Changed {
                scope: *scope,
                account_id: None,
                conversation_ids: None,
            })
        })
        .collect()
}

enum Step {
    Send(Vec<Bytes>),
    Check,
    End,
}

impl Stream {
    fn ended_frame(&mut self) -> Option<Bytes> {
        self.done = true;
        frame(&ServerEvent::SessionEnded {})
    }

    async fn next_step(&mut self) -> Step {
        tokio::select! {
            () = self.shutdown.cancelled() => Step::End,
            r = self.ended.recv() => match r {
                Ok(id) if id == self.session => Step::Check,
                Ok(_) => Step::Send(Vec::new()),
                Err(RecvError::Lagged(_)) => Step::Check,
                Err(RecvError::Closed) => Step::End,
            },
            r = self.engine.recv() => match r {
                Ok(ev) => Step::Send(frame(&ev).into_iter().collect()),
                Err(RecvError::Lagged(_)) => Step::Send(refetch_frames()),
                Err(RecvError::Closed) => Step::End,
            },
            r = self.server.recv() => match r {
                Ok(ev) => Step::Send(frame(&ev).into_iter().collect()),
                Err(RecvError::Lagged(_)) => Step::Send(refetch_frames()),
                Err(RecvError::Closed) => Step::End,
            },
            _ = self.heartbeat.tick() => Step::Send(vec![Bytes::from_static(b": keep-alive\n\n")]),
        }
    }

    async fn next_frame(&mut self) -> Option<Bytes> {
        if self.done {
            return None;
        }
        if !self.hello_sent {
            self.hello_sent = true;
            return frame(&ServerEvent::Hello {
                server_version: meta::SERVER_VERSION.to_owned(),
                api_version: meta::API_VERSION.to_owned(),
            });
        }
        loop {
            if !self.pending.is_empty() {
                // Re-validate before every send.
                if !self.state.auth.session_alive(&self.session).await {
                    return self.ended_frame();
                }
                return Some(self.pending.remove(0));
            }
            match self.next_step().await {
                Step::End => {
                    self.done = true;
                    return None;
                }
                Step::Check => {
                    if !self.state.auth.session_alive(&self.session).await {
                        return self.ended_frame();
                    }
                }
                Step::Send(frames) => self.pending.extend(frames),
            }
        }
    }
}

pub fn events(ctx: &Ctx) -> HandlerResult {
    let s = ctx.session()?;
    let session = s.record.id.clone();
    let Some(slot) = ctx.state.open_stream(&session) else {
        return Err(ApiFailure::rate_limited(5));
    };
    let start = tokio::time::Instant::now() + HEARTBEAT;
    let mut heartbeat = tokio::time::interval_at(start, HEARTBEAT);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let stream = Stream {
        engine: ctx.state.engine.subscribe(),
        server: ctx.state.server_events.subscribe(),
        ended: ctx.state.ended.subscribe(),
        shutdown: ctx.state.shutdown.clone(),
        state: ctx.state.clone(),
        session,
        heartbeat,
        pending: Vec::new(),
        hello_sent: false,
        done: false,
        _slot: slot,
    };
    let body = futures_util::stream::unfold(stream, |mut st| async move {
        let f = st.next_frame().await?;
        Some((Ok::<Bytes, Infallible>(f), st))
    });
    let mut r = Response::new(Body::from_stream(body));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(r)
}
