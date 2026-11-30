//! Menu items that map to `ShellCommand`s, as data, so the shortcut rules
//! are unit-tested:
//! - every command is reachable from a menu;
//! - every shortcut uses Command or Control (nothing fires while typing);
//! - no shortcut collides with another item or a standard text-editing or
//!   system shortcut.
//!
//! `WKWebView` offers key events to the page first: a page that calls
//! `preventDefault()` keeps a shortcut (for example Command-K for "insert
//! link" in the composer). Only unhandled events reach these menu items.

use std::collections::BTreeSet;
use std::fmt;

use offtray_ipc::ShellCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Menu {
    App,
    File,
    Edit,
    View,
    Mailbox,
    Message,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Modifier {
    Control,
    Option,
    Shift,
    Command,
}

/// A key equivalent: a lowercase character or `up`/`down`/`left`/`right`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Shortcut {
    pub key: &'static str,
    pub modifiers: BTreeSet<Modifier>,
}

impl Shortcut {
    pub fn new(key: &'static str, modifiers: &[Modifier]) -> Self {
        Self {
            key,
            modifiers: modifiers.iter().copied().collect(),
        }
    }

    /// Tauri/muda accelerator string, e.g. `Shift+Super+R`.
    pub fn accelerator(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for m in &self.modifiers {
            parts.push(match m {
                Modifier::Control => "Control",
                Modifier::Option => "Alt",
                Modifier::Shift => "Shift",
                Modifier::Command => "Super",
            });
        }
        let key = match self.key {
            "up" => "ArrowUp".to_owned(),
            "down" => "ArrowDown".to_owned(),
            "left" => "ArrowLeft".to_owned(),
            "right" => "ArrowRight".to_owned(),
            "," => "Comma".to_owned(),
            "/" => "Slash".to_owned(),
            k => k.to_uppercase(),
        };
        let mut out = parts.join("+");
        if !out.is_empty() {
            out.push('+');
        }
        out.push_str(&key);
        out
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for m in &self.modifiers {
            f.write_str(match m {
                Modifier::Control => "⌃",
                Modifier::Option => "⌥",
                Modifier::Shift => "⇧",
                Modifier::Command => "⌘",
            })?;
        }
        f.write_str(&self.key.to_uppercase())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub command: ShellCommand,
    /// Stable menu-item id (`cmd.<wire value>[.n]`).
    pub id: &'static str,
    pub title: &'static str,
    pub menu: Menu,
    pub shortcut: Option<Shortcut>,
}

/// Every command-bearing menu item.
#[allow(clippy::too_many_lines)] // a data table
pub fn items() -> Vec<Item> {
    use Modifier::{Command as Cmd, Control as Ctrl, Option as Opt, Shift};
    use ShellCommand as C;
    let item = |command, id, title, menu, shortcut| Item {
        command,
        id,
        title,
        menu,
        shortcut,
    };
    vec![
        item(
            C::Settings,
            "cmd.settings",
            "Settings…",
            Menu::App,
            Some(Shortcut::new(",", &[Cmd])),
        ),
        item(
            C::Compose,
            "cmd.compose",
            "New Message",
            Menu::File,
            Some(Shortcut::new("n", &[Cmd])),
        ),
        item(
            C::Search,
            "cmd.search",
            "Search Mail…",
            Menu::Edit,
            Some(Shortcut::new("f", &[Cmd])),
        ),
        item(
            C::ToggleSidebar,
            "cmd.toggle_sidebar",
            "Toggle Sidebar",
            Menu::View,
            Some(Shortcut::new("s", &[Ctrl, Cmd])),
        ),
        item(
            C::CommandPalette,
            "cmd.command_palette",
            "Command Palette…",
            Menu::View,
            Some(Shortcut::new("k", &[Cmd])),
        ),
        item(
            C::Refresh,
            "cmd.refresh",
            "Get New Mail",
            Menu::Mailbox,
            Some(Shortcut::new("n", &[Shift, Cmd])),
        ),
        item(
            C::Search,
            "cmd.search.2",
            "Search Mailbox",
            Menu::Mailbox,
            Some(Shortcut::new("f", &[Opt, Cmd])),
        ),
        item(
            C::Next,
            "cmd.next",
            "Next Conversation",
            Menu::Mailbox,
            Some(Shortcut::new("down", &[Ctrl, Cmd])),
        ),
        item(
            C::Previous,
            "cmd.previous",
            "Previous Conversation",
            Menu::Mailbox,
            Some(Shortcut::new("up", &[Ctrl, Cmd])),
        ),
        item(
            C::Reply,
            "cmd.reply",
            "Reply",
            Menu::Message,
            Some(Shortcut::new("r", &[Cmd])),
        ),
        item(
            C::ReplyAll,
            "cmd.reply_all",
            "Reply All",
            Menu::Message,
            Some(Shortcut::new("r", &[Shift, Cmd])),
        ),
        item(
            C::Forward,
            "cmd.forward",
            "Forward",
            Menu::Message,
            Some(Shortcut::new("f", &[Shift, Cmd])),
        ),
        item(
            C::Done,
            "cmd.done",
            "Done (Archive)",
            Menu::Message,
            Some(Shortcut::new("a", &[Ctrl, Cmd])),
        ),
        item(
            C::ToggleRead,
            "cmd.toggle_read",
            "Mark as Read/Unread",
            Menu::Message,
            Some(Shortcut::new("u", &[Shift, Cmd])),
        ),
        // Command-Z belongs to text editing; the web UI handles undo of mail
        // actions itself when no text field is focused.
        item(
            C::Undo,
            "cmd.undo",
            "Undo Last Mail Action",
            Menu::Message,
            None,
        ),
        item(
            C::Shortcuts,
            "cmd.shortcuts",
            "Keyboard Shortcuts",
            Menu::Help,
            Some(Shortcut::new("/", &[Cmd])),
        ),
    ]
}

/// Native (non-command) items with shortcuts, owned by the shell.
pub fn native_shortcuts() -> Vec<(&'static str, Shortcut)> {
    use Modifier::{Command as Cmd, Option as Opt, Shift};
    vec![
        ("host_settings", Shortcut::new(",", &[Opt, Cmd])),
        ("servers", Shortcut::new("s", &[Shift, Cmd])),
        ("reload", Shortcut::new("r", &[Opt, Cmd])),
    ]
}

/// Shortcuts owned by `AppKit`, text editing or the predefined menu items.
pub fn reserved() -> Vec<(Shortcut, &'static str)> {
    use Modifier::{Command as Cmd, Control as Ctrl, Option as Opt, Shift};
    vec![
        (Shortcut::new("z", &[Cmd]), "Undo"),
        (Shortcut::new("z", &[Shift, Cmd]), "Redo"),
        (Shortcut::new("x", &[Cmd]), "Cut"),
        (Shortcut::new("c", &[Cmd]), "Copy"),
        (Shortcut::new("v", &[Cmd]), "Paste"),
        (
            Shortcut::new("v", &[Opt, Shift, Cmd]),
            "Paste and Match Style",
        ),
        (Shortcut::new("a", &[Cmd]), "Select All"),
        (Shortcut::new("q", &[Cmd]), "Quit"),
        (Shortcut::new("w", &[Cmd]), "Close Window"),
        (Shortcut::new("h", &[Cmd]), "Hide"),
        (Shortcut::new("h", &[Opt, Cmd]), "Hide Others"),
        (Shortcut::new("m", &[Cmd]), "Minimize"),
        (Shortcut::new("f", &[Ctrl, Cmd]), "Enter Full Screen"),
        (Shortcut::new("g", &[Cmd]), "Find Next"),
        (Shortcut::new("g", &[Shift, Cmd]), "Find Previous"),
        (Shortcut::new("e", &[Ctrl, Cmd]), "Emoji & Symbols"),
        (Shortcut::new("left", &[Cmd]), "Line start"),
        (Shortcut::new("right", &[Cmd]), "Line end"),
        (Shortcut::new("up", &[Cmd]), "Document start"),
        (Shortcut::new("down", &[Cmd]), "Document end"),
        (Shortcut::new("left", &[Opt]), "Word left"),
        (Shortcut::new("right", &[Opt]), "Word right"),
        (Shortcut::new("b", &[Cmd]), "Bold"),
        (Shortcut::new("i", &[Cmd]), "Italic"),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn every_command_is_reachable() {
        let covered: BTreeSet<_> = items().iter().map(|i| i.command).collect();
        let all: BTreeSet<_> = ShellCommand::ALL.into_iter().collect();
        assert_eq!(covered, all);
        let ids: BTreeSet<_> = items().iter().map(|i| i.id).collect();
        assert_eq!(ids.len(), items().len(), "menu ids are unique");
    }

    #[test]
    fn shortcuts_do_not_break_typing() {
        let reserved: HashMap<Shortcut, &str> = reserved().into_iter().collect();
        let mut seen: HashMap<Shortcut, &str> = HashMap::new();
        let with_native = items()
            .into_iter()
            .filter_map(|i| i.shortcut.map(|s| (i.title, s)))
            .chain(native_shortcuts());
        for (title, s) in with_native {
            assert!(
                s.modifiers.contains(&Modifier::Command)
                    || s.modifiers.contains(&Modifier::Control),
                "{title} {s} would fire while typing"
            );
            assert!(
                !reserved.contains_key(&s),
                "{title} {s} collides with {:?}",
                reserved.get(&s)
            );
            assert!(
                !seen.contains_key(&s),
                "{title} {s} duplicates {:?}",
                seen.get(&s)
            );
            seen.insert(s, title);
        }
        let find = |key, mods: &[Modifier]| seen.get(&Shortcut::new(key, mods)).copied();
        assert_eq!(find("r", &[Modifier::Command]), Some("Reply"));
        assert_eq!(
            find("r", &[Modifier::Shift, Modifier::Command]),
            Some("Reply All")
        );
        assert_eq!(
            find("f", &[Modifier::Shift, Modifier::Command]),
            Some("Forward")
        );
        assert_eq!(find("k", &[Modifier::Command]), Some("Command Palette…"));
        assert_eq!(find("n", &[Modifier::Command]), Some("New Message"));
        assert!(
            items()
                .iter()
                .any(|i| i.command == ShellCommand::Undo && i.shortcut.is_none())
        );
    }

    #[test]
    fn accelerators_render() {
        assert_eq!(
            Shortcut::new("r", &[Modifier::Shift, Modifier::Command]).accelerator(),
            "Shift+Super+R"
        );
        assert_eq!(
            Shortcut::new("down", &[Modifier::Control, Modifier::Command]).accelerator(),
            "Control+Super+ArrowDown"
        );
        assert_eq!(
            Shortcut::new(",", &[Modifier::Option, Modifier::Command]).accelerator(),
            "Alt+Super+Comma"
        );
        assert_eq!(
            Shortcut::new("r", &[Modifier::Shift, Modifier::Command]).to_string(),
            "⇧⌘R"
        );
    }
}
