//! JavaScript the app injects into, or evaluates in, the main webview. Every
//! dynamic value is JSON-encoded, never concatenated raw.

use offtray_ipc::ShellCommand;

use crate::origin::Origin;

/// Name of the one bridge command (see `capabilities` and `commands.rs`).
pub const BRIDGE_COMMAND: &str = "shell_post";
/// Name of the window-drag command used by the title-bar emulation.
pub const WINDOW_COMMAND: &str = "shell_window";
/// Height of the top strip that drags the window (the UI keeps it free of
/// drag-sensitive controls; see the README).
pub const DRAG_STRIP_PX: u32 = 28;

/// A JavaScript string literal for `value` (JSON, plus U+2028/2029 escaped).
pub fn js_string(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_owned())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Document-start script for the main frame of the main webview.
///
/// Defines a frozen, non-writable, non-configurable
/// `window.__OFFTRAY_SHELL__ = { platform, version, post }` only when the
/// document is the top frame at the active origin. `post` forwards exactly
/// one argument to the single bridge command; validation happens in Rust.
/// A reference to Tauri's `invoke` is captured here, before any page script
/// runs. It also emulates a title-bar drag strip (`WKWebView` has no
/// `-webkit-app-region`).
pub fn bridge(version: &str, origin: &Origin) -> String {
    format!(
        r"(function () {{
  'use strict';
  if (window.top !== window || window.location.origin !== {origin}) {{ return; }}
  var internals = window.__TAURI_INTERNALS__;
  if (!internals || typeof internals.invoke !== 'function') {{ return; }}
  var invoke = internals.invoke;
  var activation = navigator.userActivation;
  function post(message) {{
    var active = !!(activation && activation.isActive);
    return invoke({bridge}, {{ message: message, activation: active }}).then(
      function (accepted) {{ return accepted === true; }},
      function () {{ return false; }});
  }}
  var info = Object.freeze({{ platform: 'macos', version: {version}, post: post }});
  Object.defineProperty(window, '__OFFTRAY_SHELL__', {{ value: info, writable: false, configurable: false, enumerable: false }});

  var NO_DRAG = 'button,input,select,textarea,a,label,summary,[role=button],[role=link],[role=search],[role=textbox],[role=menuitem],[role=tab],[contenteditable],[draggable=true],.no-drag,[data-no-drag]';
  function draggable(target, y) {{
    if (!(target instanceof Element)) {{ return false; }}
    if (target.closest(NO_DRAG)) {{ return false; }}
    if (target.closest('[data-tauri-drag-region]')) {{ return true; }}
    return y <= {strip};
  }}
  window.addEventListener('mousedown', function (e) {{
    if (e.button !== 0 || e.defaultPrevented || !draggable(e.target, e.clientY)) {{ return; }}
    invoke({window_cmd}, {{ action: e.detail === 2 ? 'zoom' : 'drag' }}).catch(function () {{}});
  }}, false);
}})();",
        origin = js_string(&origin.serialized()),
        bridge = js_string(BRIDGE_COMMAND),
        window_cmd = js_string(WINDOW_COMMAND),
        version = js_string(version),
        strip = DRAG_STRIP_PX,
    )
}

/// Delivers a menu/shortcut command as
/// `CustomEvent('shell-command', { detail })`, only at the active origin.
pub fn dispatch(command: ShellCommand, origin: &Origin) -> String {
    format!(
        "if (window.location.origin === {origin}) {{ window.dispatchEvent(new CustomEvent('shell-command', {{ detail: {detail} }})); }} void 0;",
        origin = js_string(&origin.serialized()),
        detail = js_string(command.as_str()),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn values_are_json_encoded() {
        assert_eq!(
            js_string("a\"b</script>\u{2028}"),
            "\"a\\\"b</script>\\u2028\""
        );
        let o = Origin::trusted_loopback("http://127.0.0.1:4100", 4100).unwrap();
        let script = bridge("1.2.3\"'</script>\u{2028}", &o);
        assert!(script.contains("\"http://127.0.0.1:4100\""));
        assert!(script.contains("\"1.2.3\\\"'</script>\\u2028\""));
        assert!(script.contains("window.top !== window"));
        assert!(script.contains("writable: false, configurable: false"));
        for c in ShellCommand::ALL {
            let d = dispatch(c, &o);
            assert!(d.contains(&format!("detail: \"{}\"", c.as_str())));
            assert!(d.contains("'shell-command'"));
        }
    }
}
