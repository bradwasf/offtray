//! App settings (nothing secret), stored in `shell/settings.json`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowFrame {
    pub const MIN_WIDTH: f64 = 900.0;
    pub const MIN_HEIGHT: f64 = 560.0;

    /// A frame worth restoring: finite, at least the minimum size, not absurd.
    pub fn sane(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && (Self::MIN_WIDTH..=20_000.0).contains(&self.width)
            && (Self::MIN_HEIGHT..=20_000.0).contains(&self.height)
            && self.x.abs() < 50_000.0
            && self.y.abs() < 50_000.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Closing the window keeps the local server running; the app stays in
    /// the menu bar.
    pub keep_running_in_background: bool,
    /// The one-time explanation of that behaviour was shown.
    pub background_notice_shown: bool,
    /// Start the local server on synthetic demo data.
    pub demo: bool,
    pub window: Option<WindowFrame>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            keep_running_in_background: true,
            background_notice_shown: false,
            demo: false,
            window: None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_partial_files() {
        let s: Settings = serde_json::from_str(r#"{"demo":true}"#).unwrap();
        assert!(s.demo && s.keep_running_in_background && !s.background_notice_shown);
        let f = WindowFrame {
            x: 10.0,
            y: 20.0,
            width: 1200.0,
            height: 800.0,
            maximized: false,
        };
        assert!(f.sane());
        assert!(!WindowFrame { width: 10.0, ..f }.sane());
        assert!(!WindowFrame { x: f64::NAN, ..f }.sane());
    }
}
