//! Reading request inputs into validated contract values.
//!
//! Error messages never echo the offending values: serde's messages (which
//! may quote input) are replaced by fixed text, and `Validate` messages
//! carry only paths and bounds.

use axum::body::Body;
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt as _;
use http::{HeaderMap, header, request::Parts};
use offtray_contracts::{Validate, ValidationErrors};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::error::ApiFailure;

/// How a route's request body is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    /// No body expected; anything above `NO_BODY_LIMIT` bytes is refused.
    None,
    /// `application/json` up to the limit (bytes).
    Json(usize),
    /// Raw bytes (draft attachment upload) up to the limit.
    Raw(usize),
}

/// Bytes tolerated on routes without a body (`{}` and the like).
pub const NO_BODY_LIMIT: usize = 1024;

fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

/// True for `application/json` with optional parameters.
pub fn is_json_content_type(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let (Some(v), None) = (values.next(), values.next()) else {
        return false;
    };
    let Ok(v) = v.to_str() else { return false };
    let essence = v.split(';').next().unwrap_or("").trim();
    essence.eq_ignore_ascii_case("application/json")
}

/// Reads at most `limit` bytes, aborting as soon as more arrive.
pub async fn read_limited(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Result<Bytes, ApiFailure> {
    if declared_length(headers).is_some_and(|n| n > limit as u64) {
        return Err(ApiFailure::payload_too_large());
    }
    let mut stream = body.into_data_stream();
    let mut buf = BytesMut::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|_| ApiFailure::invalid("", "the request body could not be read"))?;
        if buf.len() + chunk.len() > limit {
            return Err(ApiFailure::payload_too_large());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

/// Reads the body as `kind` requires.
pub async fn read_body(parts: &Parts, body: Body, kind: BodyKind) -> Result<Bytes, ApiFailure> {
    match kind {
        BodyKind::None => read_limited(&parts.headers, body, NO_BODY_LIMIT).await,
        BodyKind::Json(limit) => {
            let bytes = read_limited(&parts.headers, body, limit).await?;
            if !is_json_content_type(&parts.headers) {
                return Err(ApiFailure::invalid(
                    "",
                    "the request body must be sent as application/json",
                ));
            }
            Ok(bytes)
        }
        BodyKind::Raw(limit) => read_limited(&parts.headers, body, limit).await,
    }
}

/// Deserializes and validates a JSON body.
pub fn json<T: DeserializeOwned + Validate>(bytes: &[u8]) -> Result<T, ApiFailure> {
    let value: T = serde_json::from_slice(bytes).map_err(|_| {
        ApiFailure::invalid("", "the request body does not match the expected shape")
    })?;
    value.validate().map_err(ApiFailure::validation)?;
    Ok(value)
}

/// Deserializes and validates the query string.
pub fn query<T: DeserializeOwned + Validate>(parts: &Parts) -> Result<T, ApiFailure> {
    let raw = parts.uri.query().unwrap_or("");
    let value: T = serde_urlencoded::from_str(raw).map_err(|_| {
        ApiFailure::invalid(
            "",
            "the query string does not match the expected parameters",
        )
    })?;
    value.validate().map_err(ApiFailure::validation)?;
    Ok(value)
}

/// The decoded path parameters, deserialized into one of the contract's
/// `*Path` structs and validated.
pub fn path<T: DeserializeOwned + Validate>(params: &[(String, String)]) -> Result<T, ApiFailure> {
    let mut map = Map::new();
    for (k, v) in params {
        map.insert(k.clone(), Value::String(v.clone()));
    }
    let value: T = serde_json::from_value(Value::Object(map)).map_err(|_| {
        let name = params.first().map_or(String::new(), |(k, _)| k.clone());
        // Find the parameter at fault without echoing it.
        let at = params
            .iter()
            .find(|(_, v)| !offtray_contracts::ids::is_opaque_id(v))
            .map_or(name, |(k, _)| k.clone());
        ApiFailure::validation(ValidationErrors::single(at, "is not a valid identifier"))
    })?;
    value.validate().map_err(ApiFailure::validation)?;
    Ok(value)
}

/// Every value of a header that is valid visible text.
pub fn header_lines<'a>(headers: &'a HeaderMap, name: &str) -> Vec<&'a str> {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect()
}
