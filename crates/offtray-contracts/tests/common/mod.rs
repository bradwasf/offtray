//! Shared helpers: the committed `openapi.json` / `examples.json` and cached
//! JSON Schema validators for any pointer into the `OpenAPI` components.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

pub const OPENAPI_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/contracts/openapi.json"
));
pub const EXAMPLES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/contracts/examples.json"
));

pub fn openapi() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| serde_json::from_str(OPENAPI_JSON).expect("openapi.json parses"))
}

pub fn examples() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| serde_json::from_str(EXAMPLES_JSON).expect("examples.json parses"))
}

/// Names of every component schema in `openapi.json`.
pub fn component_names() -> Vec<String> {
    openapi()["components"]["schemas"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

/// The examples of one component: `(name, value, expected serialization)`.
pub fn examples_of(component: &str) -> Vec<(String, Value, Value)> {
    let list = examples()["schemas"][component]
        .as_array()
        .unwrap_or_else(|| panic!("no examples for {component}"));
    list.iter()
        .map(|e| {
            let name = e["name"].as_str().unwrap().to_owned();
            let value = e["value"].clone();
            let canonical = e.get("canonical").cloned().unwrap_or_else(|| value.clone());
            (name, value, canonical)
        })
        .collect()
}

/// A validator for the schema at `pointer` (a JSON pointer fragment into
/// `openapi.json`, e.g. `#/components/schemas/Account`), with formats on.
pub fn validator(pointer: &str) -> Arc<jsonschema::Validator> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap().get(pointer) {
        return Arc::clone(v);
    }
    let root = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$ref": pointer,
        "components": openapi()["components"],
    });
    let built = Arc::new(
        jsonschema::Validator::options()
            .with_draft(jsonschema::Draft::Draft202012)
            .should_validate_formats(true)
            .build(&root)
            .unwrap_or_else(|e| panic!("schema {pointer} does not compile: {e}")),
    );
    cache
        .lock()
        .unwrap()
        .insert(pointer.to_owned(), Arc::clone(&built));
    built
}

pub fn component_pointer(name: &str) -> String {
    format!("#/components/schemas/{name}")
}

/// Panics with every schema violation of `instance`.
pub fn assert_schema_valid(pointer: &str, instance: &Value, context: &str) {
    let v = validator(pointer);
    let errors: Vec<String> = v
        .iter_errors(instance)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{context}: {instance} violates {pointer}:\n  {}",
        errors.join("\n  ")
    );
}

pub fn schema_rejects(pointer: &str, instance: &Value) -> bool {
    !validator(pointer).is_valid(instance)
}

/// Resolve a `#/...` pointer inside `openapi.json`.
pub fn resolve(pointer: &str) -> &'static Value {
    openapi()
        .pointer(pointer.trim_start_matches('#'))
        .unwrap_or_else(|| panic!("{pointer} not found in openapi.json"))
}
