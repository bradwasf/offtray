//! Web Push routes (`/push...`): key, subscriptions of device sessions,
//! preferences and the test push. Delivery lives in [`crate::push`].
//!
//! Every route is a session route (cookie plus session token header, origin
//! checks). Endpoints and keys are validated by `offtray-push` before
//! anything is stored; endpoints are never returned or logged.

use std::sync::Arc;

use offtray_contracts::push::{
    PushDevice, PushKey, PushPreferencesPatch, PushState, PushSubscribeRequest, PushSubscriptionId,
    PushTestOutcome, PushTestResult, PushTestResultItem,
};
use offtray_contracts::validate::Validator;
use offtray_contracts::{ApiErrorCode, Validate};
use offtray_push::{PushEndpoint, PushPayload, SubscriptionKeys};
use offtray_storage::StorageError;
use offtray_storage::repos::push::{NewPushSubscription, PushSubscriptionRecord, Registered};
use serde::Deserialize;

use super::{HandlerResult, ok};
use crate::http::dispatch::Ctx;
use crate::http::error::ApiFailure;
use crate::http::{no_content, request};
use crate::push::{Outcome, PushError, PushService, service_name};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubscriptionPath {
    subscription_id: PushSubscriptionId,
}

impl Validate for SubscriptionPath {
    fn validate_into(&self, _: &mut Validator) {}
}

impl From<PushError> for ApiFailure {
    fn from(e: PushError) -> Self {
        match e {
            PushError::Storage(e) => e.into(),
            PushError::Secrets(_) => {
                tracing::warn!(target: "offtray_server::push", "the secret store failed");
                Self::unavailable("The server's secret store is not available. Try again.")
            }
            PushError::Key => Self::internal(),
        }
    }
}

fn service(ctx: &Ctx) -> Result<&Arc<PushService>, ApiFailure> {
    ctx.state.push.get().ok_or_else(|| {
        ApiFailure::unavailable("Push notifications are not available on this server.")
    })
}

fn device(r: PushSubscriptionRecord, device_name: String, current: bool) -> PushDevice {
    PushDevice {
        id: r.id,
        service: r.service,
        session_id: r.session_id,
        device_name,
        current,
        created_at: r.created_at,
        last_success_at: r.last_success_at,
        last_failure_at: r.last_failure_at,
    }
}

pub async fn get_push_state(ctx: &Ctx) -> HandlerResult {
    let svc = service(ctx)?;
    let me = ctx.session()?.record.id.clone();
    let key = svc.key(&ctx.state.store, false).await?;
    let (preferences, rows) = ctx
        .state
        .store
        .read(|rx| {
            let prefs = rx.push_settings().preferences()?;
            let mut rows = Vec::new();
            for s in rx.push_subscriptions().list()? {
                let name = rx
                    .sessions()
                    .get(&s.session_id)?
                    .map_or_else(String::new, |r| r.device_name);
                rows.push((s, name));
            }
            Ok::<_, StorageError>((prefs, rows))
        })
        .await?;
    let devices = rows
        .into_iter()
        .map(|(s, name)| {
            let current = s.session_id == me;
            device(s, name, current)
        })
        .collect();
    ok(&PushState {
        vapid_public_key: key.map(|k| k.public_key().to_owned()),
        preferences,
        devices,
        max_devices: svc.config().max_devices,
    })
}

pub async fn enable_push(ctx: &Ctx) -> HandlerResult {
    let svc = service(ctx)?;
    let key = svc
        .key(&ctx.state.store, true)
        .await?
        .ok_or_else(ApiFailure::internal)?;
    ok(&PushKey {
        vapid_public_key: key.public_key().to_owned(),
    })
}

pub async fn create_push_subscription(ctx: &Ctx) -> HandlerResult {
    let req: PushSubscribeRequest = request::json(&ctx.body)?;
    let svc = service(ctx)?;
    let session = &ctx.session()?.record;
    let endpoint = PushEndpoint::parse(&req.endpoint).map_err(|_| {
        ApiFailure::invalid(
            "endpoint",
            "is not an HTTPS address of a push service this server sends to",
        )
    })?;
    let keys = SubscriptionKeys::parse(&req.keys.p256dh, &req.keys.auth)
        .map_err(|_| ApiFailure::invalid("keys", "are not a valid subscription key pair"))?;
    if svc.key(&ctx.state.store, false).await?.is_none() {
        return Err(ApiFailure::new(
            ApiErrorCode::Conflict,
            "Push notifications are not enabled on this server yet.",
        ));
    }
    let new = NewPushSubscription {
        session_id: session.id.clone(),
        endpoint: endpoint.as_str().to_owned(),
        service: service_name(endpoint.service()),
        p256dh: keys.p256dh,
        auth: keys.auth,
    };
    let max = svc.config().max_devices;
    let registered = ctx
        .state
        .store
        .transaction(move |tx| tx.push_subscriptions().register(&new, max))
        .await?;
    match registered {
        Registered::Stored { record, .. } => {
            svc.forget(&record.id);
            tracing::info!(target: "offtray_server::push", service = record.service.as_str(), "registered a push subscription");
            ok(&device(record, session.device_name.clone(), true))
        }
        Registered::Full => Err(ApiFailure::new(
            ApiErrorCode::Conflict,
            "Too many devices receive notifications. Remove one in Settings first.",
        )),
    }
}

pub async fn delete_push_subscription(ctx: &Ctx) -> HandlerResult {
    let path: SubscriptionPath = request::path(&ctx.params)?;
    let svc = service(ctx)?;
    let id = path.subscription_id.clone();
    let deleted = ctx
        .state
        .store
        .transaction(move |tx| tx.push_subscriptions().delete(&id))
        .await?;
    if !deleted {
        return Err(ApiFailure::not_found());
    }
    svc.forget(&path.subscription_id);
    Ok(no_content())
}

pub async fn test_push(ctx: &Ctx) -> HandlerResult {
    let svc = service(ctx)?;
    let me = ctx.session()?.record.id.clone();
    svc.allow_test(&me).map_err(ApiFailure::rate_limited)?;
    let session = me.clone();
    let subs = ctx
        .state
        .store
        .read(move |rx| rx.push_subscriptions().for_session(&session))
        .await?;
    if subs.is_empty() {
        return Err(ApiFailure::new(
            ApiErrorCode::Conflict,
            "This device is not subscribed to notifications.",
        ));
    }
    let Some(key) = svc.key(&ctx.state.store, false).await? else {
        return Err(ApiFailure::new(
            ApiErrorCode::Conflict,
            "Push notifications are not enabled on this server yet.",
        ));
    };
    let mut results = Vec::with_capacity(subs.len());
    for s in subs {
        let outcome = match svc.send(&ctx.state, &key, &s, PushPayload::Test).await {
            Outcome::Delivered => PushTestOutcome::Delivered,
            Outcome::Removed => PushTestOutcome::Removed,
            Outcome::Refused
            | Outcome::RateLimited(_)
            | Outcome::Transient
            | Outcome::Cancelled => PushTestOutcome::Failed,
        };
        results.push(PushTestResultItem {
            subscription_id: s.id,
            outcome,
        });
    }
    ok(&PushTestResult { results })
}

pub async fn update_push_preferences(ctx: &Ctx) -> HandlerResult {
    let patch: PushPreferencesPatch = request::json(&ctx.body)?;
    service(ctx)?;
    let prefs = ctx
        .state
        .store
        .transaction(move |tx| tx.push_settings().patch_preferences(patch))
        .await?;
    ok(&prefs)
}
