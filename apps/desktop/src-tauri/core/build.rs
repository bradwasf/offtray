//! Exposes the product identity from `project.config.json` (the single source
//! of truth) as compile-time environment variables.

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let config = manifest.join("../../../../project.config.json");
    println!("cargo:rerun-if-changed={}", config.display());
    let text = std::fs::read_to_string(&config)?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    for (key, var) in [
        ("slug", "OFFTRAY_SLUG"),
        ("displayName", "OFFTRAY_DISPLAY_NAME"),
        ("bundleId", "OFFTRAY_BUNDLE_ID"),
        ("version", "OFFTRAY_VERSION"),
        ("apiVersion", "OFFTRAY_API_VERSION"),
        ("minimumMacOS", "OFFTRAY_MINIMUM_MACOS"),
        ("copyrightHolder", "OFFTRAY_COPYRIGHT_HOLDER"),
        ("repositoryUrl", "OFFTRAY_REPOSITORY_URL"),
    ] {
        let value = json
            .get(key)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("project.config.json: missing string `{key}`"))?;
        if value.contains(['\n', '\r']) {
            return Err(format!("project.config.json: `{key}` contains a newline").into());
        }
        println!("cargo:rustc-env={var}={value}");
    }
    Ok(())
}
