//! The desktop app's platform glue that Tauri does not expose. Everything
//! unsafe lives in one module, [`ffi`] (see its header for the review notes);
//! this file is the safe surface.
//!
//! - `WKContentRuleList` on the main webview (default-deny request policy);
//! - a local `NSEvent` monitor recording the time of the last real key or
//!   mouse press (user activation for links that leave the app);
//! - native notifications (`UNUserNotificationCenter`), permission asked
//!   when first needed;
//! - launch at login (`SMAppService.mainApp`);
//! - opening `http(s)`/`mailto` URLs (`NSWorkspace`);
//! - the save panel and the quarantine attribute for downloads;
//! - for the app's own automated checks only: running a compiled-in script
//!   in the main frame and reading its result, and a webview snapshot.

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod ffi;

#[cfg(target_os = "macos")]
pub use ffi::{
    LoginItemStatus, apply_content_rules, call_async_js, choose_save_path, install_input_monitor,
    last_user_input, login_item_status, notifications_available, notify, open_url, quarantine,
    reveal_in_finder, set_dock_badge, set_login_item, show_notice, snapshot_png,
};

/// True when the `com.apple.quarantine` extended attribute is present.
pub fn is_quarantined(path: &std::path::Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        xattr::get(path, "com.apple.quarantine")
            .ok()
            .flatten()
            .is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

#[cfg(all(test, target_os = "macos"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_attribute_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("attachment.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(!is_quarantined(&file));
        quarantine(&file, "Offtray").unwrap();
        assert!(is_quarantined(&file));
        let value = xattr::get(&file, "com.apple.quarantine").unwrap().unwrap();
        // `flags;timestamp;agent;uuid`. Launch Services fills the agent from
        // the calling bundle (empty for an unbundled test binary).
        assert_eq!(String::from_utf8_lossy(&value).split(';').count(), 4);
    }

    #[test]
    fn no_input_recorded_without_a_monitor() {
        assert!(last_user_input().is_none());
    }
}
