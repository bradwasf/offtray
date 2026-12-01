//! Identity strings and versions. The values mirror `project.config.json`
//! (a test keeps them in sync).

/// `slug` in `project.config.json`.
pub const PRODUCT_SLUG: &str = "offtray";
/// `serviceLabel` in `project.config.json`: the default Keychain service and
/// the name of the default data directory on macOS.
pub const SERVICE_LABEL: &str = "app.offtray.server";
/// The server version (the workspace version, equal to `version` in
/// `project.config.json`).
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// `apiVersion` in `project.config.json`.
pub const API_VERSION: &str = "v1";
/// Name of the executable, as users type it.
pub const BINARY: &str = "offtray-server";

/// Whether the production web UI is embedded in this binary.
pub fn web_ui_bundled() -> bool {
    crate::web_assets::BUNDLED
}
