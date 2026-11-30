import Foundation

/// Commands the shell dispatches into the web UI. Raw values mirror the
/// contract's `ShellCommand` enum exactly (checked by a drift test).
public enum ShellCommand: String, CaseIterable, Sendable {
    case compose
    case search
    case commandPalette = "command_palette"
    case reply
    case replyAll = "reply_all"
    case forward
    case done
    case toggleRead = "toggle_read"
    case undo
    case next
    case previous
    case settings
    case shortcuts
    case toggleSidebar = "toggle_sidebar"
    case refresh
}

/// JavaScript the shell injects or evaluates. Every dynamic value is JSON
/// encoded, never concatenated raw.
public enum ShellScripts {
    static func jsonString(_ value: String) -> String {
        // A top-level JSON string fragment; escapes quotes, backslashes and controls.
        let data = try! JSONSerialization.data(withJSONObject: [value], options: [.withoutEscapingSlashes])
        var s = String(decoding: data, as: UTF8.self)
        s.removeFirst()
        s.removeLast()
        // JSON allows U+2028/2029 raw; escape them anyway for older parsers.
        return s.replacingOccurrences(of: "\u{2028}", with: "\\u2028")
            .replacingOccurrences(of: "\u{2029}", with: "\\u2029")
    }

    /// Defines a frozen, non-writable `window.__SHELL__` at document start,
    /// and only when the document really is at the trusted origin.
    public static func bootstrap(version: String, trustedOrigin: Origin) -> String {
        """
        (function () {
          'use strict';
          if (window.top !== window || window.location.origin !== \(jsonString(trustedOrigin.serialized))) { return; }
          var info = Object.freeze({ platform: 'macos', version: \(jsonString(version)) });
          Object.defineProperty(window, '__SHELL__', { value: info, writable: false, configurable: false, enumerable: false });
        })();
        """
    }

    /// Delivers a menu/shortcut command as `CustomEvent('shell-command', { detail })`.
    public static func dispatch(_ command: ShellCommand) -> String {
        "window.dispatchEvent(new CustomEvent('shell-command', { detail: \(jsonString(command.rawValue)) })); void 0;"
    }
}
