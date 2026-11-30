//! Product identity, from `project.config.json` at build time.

/// URL-safe product slug.
pub const SLUG: &str = env!("OFFTRAY_SLUG");
/// User-facing product name.
pub const DISPLAY_NAME: &str = env!("OFFTRAY_DISPLAY_NAME");
/// macOS bundle identifier; also the base of Keychain services and the data directory name.
pub const BUNDLE_ID: &str = env!("OFFTRAY_BUNDLE_ID");
/// Product version.
pub const VERSION: &str = env!("OFFTRAY_VERSION");
/// The HTTP API version this app speaks (`ServerMeta.apiVersion` must match).
pub const API_VERSION: &str = env!("OFFTRAY_API_VERSION");
/// Lowest supported macOS version.
pub const MINIMUM_MACOS: &str = env!("OFFTRAY_MINIMUM_MACOS");
/// Copyright holder for the About panel.
pub const COPYRIGHT_HOLDER: &str = env!("OFFTRAY_COPYRIGHT_HOLDER");
/// Source repository.
pub const REPOSITORY_URL: &str = env!("OFFTRAY_REPOSITORY_URL");

/// Generic label sent as `deviceName` in the desktop exchange. Deliberately
/// not the computer's name: no personal data leaves the app.
pub const DESKTOP_DEVICE_NAME: &str = "This Mac";

/// Build flavour, used to separate data directories and Keychain services so
/// a development build never touches a release install's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Release,
    Development,
}

impl Flavor {
    /// The flavour of the running binary.
    pub const fn current() -> Self {
        if cfg!(debug_assertions) {
            Self::Development
        } else {
            Self::Release
        }
    }

    /// Base name for the data directory and Keychain services.
    pub fn namespace(self) -> String {
        match self {
            Self::Release => BUNDLE_ID.to_owned(),
            Self::Development => format!("{BUNDLE_ID}.dev"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_present_and_plain() {
        for v in [
            SLUG,
            DISPLAY_NAME,
            BUNDLE_ID,
            VERSION,
            API_VERSION,
            MINIMUM_MACOS,
        ] {
            assert_ne!(v, "");
            assert!(v.chars().all(|c| !c.is_control()));
        }
        assert!(BUNDLE_ID.contains('.'));
        assert_eq!(Flavor::Development.namespace(), format!("{BUNDLE_ID}.dev"));
    }
}
