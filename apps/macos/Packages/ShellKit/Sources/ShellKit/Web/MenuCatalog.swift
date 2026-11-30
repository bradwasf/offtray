import Foundation

/// The menu items that map to `ShellCommand`s, as data, so the shortcut
/// rules can be unit-tested:
/// - every shortcut uses Command or Control (no bare or Shift-only keys that
///   would fire while typing);
/// - no shortcut collides with another item or with a standard
///   text-editing/system shortcut (`MenuCatalog.reserved`).
///
/// WKWebView gives the page the key event first; a page that calls
/// `preventDefault()` keeps the shortcut (for example a composer that uses
/// Command-K for "insert link"). Only unhandled events reach these items.
public enum MenuCatalog {
    public enum Menu: String, Sendable, CaseIterable {
        case app, file, edit, view, mailbox, message, help
    }

    public enum Modifier: String, Sendable, Hashable, CaseIterable {
        case command, shift, option, control
    }

    public struct Shortcut: Hashable, Sendable, CustomStringConvertible {
        /// The key equivalent: a lowercase character, or one of
        /// "up", "down", "left", "right" for arrow keys.
        public let key: String
        public let modifiers: Set<Modifier>
        public init(_ key: String, _ modifiers: Set<Modifier>) {
            self.key = key
            self.modifiers = modifiers
        }
        public var description: String {
            let order: [Modifier] = [.control, .option, .shift, .command]
            let symbols: [Modifier: String] = [.control: "⌃", .option: "⌥", .shift: "⇧", .command: "⌘"]
            return order.filter(modifiers.contains).compactMap { symbols[$0] }.joined() + key.uppercased()
        }
    }

    public struct Item: Sendable, Equatable {
        public let command: ShellCommand
        public let title: String
        public let menu: Menu
        public let shortcut: Shortcut?
    }

    public static let items: [Item] = [
        Item(command: .settings, title: "Settings…", menu: .app, shortcut: Shortcut(",", [.command])),
        Item(command: .compose, title: "New Message", menu: .file, shortcut: Shortcut("n", [.command])),
        Item(command: .search, title: "Search Mail…", menu: .edit, shortcut: Shortcut("f", [.command])),
        Item(command: .toggleSidebar, title: "Toggle Sidebar", menu: .view, shortcut: Shortcut("s", [.control, .command])),
        Item(command: .commandPalette, title: "Command Palette…", menu: .view, shortcut: Shortcut("k", [.command])),
        Item(command: .refresh, title: "Get New Mail", menu: .mailbox, shortcut: Shortcut("n", [.shift, .command])),
        Item(command: .search, title: "Search Mailbox", menu: .mailbox, shortcut: Shortcut("f", [.option, .command])),
        Item(command: .next, title: "Next Conversation", menu: .mailbox, shortcut: Shortcut("down", [.control, .command])),
        Item(command: .previous, title: "Previous Conversation", menu: .mailbox, shortcut: Shortcut("up", [.control, .command])),
        Item(command: .reply, title: "Reply", menu: .message, shortcut: Shortcut("r", [.command])),
        Item(command: .replyAll, title: "Reply All", menu: .message, shortcut: Shortcut("r", [.shift, .command])),
        Item(command: .forward, title: "Forward", menu: .message, shortcut: Shortcut("f", [.shift, .command])),
        Item(command: .done, title: "Archive (Done)", menu: .message, shortcut: Shortcut("a", [.control, .command])),
        Item(command: .toggleRead, title: "Mark as Read/Unread", menu: .message, shortcut: Shortcut("u", [.shift, .command])),
        // Command-Z belongs to text editing; the web UI handles undo of mail
        // actions itself when no text field is focused.
        Item(command: .undo, title: "Undo Last Mail Action", menu: .message, shortcut: nil),
        Item(command: .shortcuts, title: "Keyboard Shortcuts", menu: .help, shortcut: Shortcut("/", [.command])),
    ]

    /// Shortcuts owned by AppKit, text editing or the native menus.
    public static let reserved: [Shortcut: String] = [
        Shortcut("z", [.command]): "Undo",
        Shortcut("z", [.shift, .command]): "Redo",
        Shortcut("x", [.command]): "Cut",
        Shortcut("c", [.command]): "Copy",
        Shortcut("v", [.command]): "Paste",
        Shortcut("v", [.option, .shift, .command]): "Paste and Match Style",
        Shortcut("a", [.command]): "Select All",
        Shortcut("q", [.command]): "Quit",
        Shortcut("w", [.command]): "Close Window",
        Shortcut("h", [.command]): "Hide",
        Shortcut("h", [.option, .command]): "Hide Others",
        Shortcut("m", [.command]): "Minimize",
        Shortcut("f", [.control, .command]): "Enter Full Screen",
        Shortcut("r", [.option, .command]): "Reload Page",
        Shortcut("g", [.command]): "Find Next",
        Shortcut("g", [.shift, .command]): "Find Previous",
        Shortcut(",", [.option, .command]): "Host Settings",
        Shortcut("e", [.control, .command]): "Emoji & Symbols",
        Shortcut("left", [.command]): "Line start",
        Shortcut("right", [.command]): "Line end",
        Shortcut("up", [.command]): "Document start",
        Shortcut("down", [.command]): "Document end",
        Shortcut("left", [.option]): "Word left",
        Shortcut("right", [.option]): "Word right",
        Shortcut("b", [.command]): "Bold",
        Shortcut("i", [.command]): "Italic",
    ]
}
