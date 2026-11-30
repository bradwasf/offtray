//! `project.config.json` is the single source of identity. `build.sh` passes
//! it to `tauri build`; `tauri dev` reads `tauri.conf.json`, so the two must
//! not drift.
#![allow(clippy::unwrap_used)]

use offtray_desktop_core::identity;

#[test]
fn tauri_conf_matches_project_config() {
    let conf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../tauri.conf.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(conf["productName"], identity::DISPLAY_NAME);
    assert_eq!(conf["mainBinaryName"], identity::DISPLAY_NAME);
    assert_eq!(conf["identifier"], identity::BUNDLE_ID);
    assert_eq!(conf["version"], identity::VERSION);
    assert_eq!(
        conf["bundle"]["macOS"]["minimumSystemVersion"],
        identity::MINIMUM_MACOS
    );
    // Only the setup capability is static; remote access is added at runtime.
    assert_eq!(
        conf["app"]["security"]["capabilities"],
        serde_json::json!(["setup"])
    );
    assert_eq!(conf["app"]["withGlobalTauri"], false);
}

#[test]
fn setup_capability_is_local_only_and_minimal() {
    let cap: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../capabilities/setup.json"
        ))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(cap["local"], true);
    assert!(
        cap.get("remote").is_none(),
        "the setup capability must never apply to remote URLs"
    );
    assert_eq!(cap["windows"], serde_json::json!(["home"]));
    let perms: Vec<&str> = cap["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    for p in &perms {
        assert!(
            p.starts_with("allow-")
                || matches!(
                    *p,
                    "core:event:allow-listen"
                        | "core:event:allow-unlisten"
                        | "core:window:allow-start-dragging"
                ),
            "unexpected permission {p}"
        );
        assert!(
            !p.contains("shell-post") && !p.contains("shell-window"),
            "bridge commands are remote-only"
        );
    }
}
