import AppKit
import ShellKit

/// Builds the main menu. Items that map to `ShellCommand`s come from
/// `MenuCatalog` (unit-tested for shortcut collisions); the rest are the
/// standard AppKit actions sent down the responder chain, so text fields in
/// the web view get undo/cut/copy/paste/select-all as usual.
@MainActor
enum MainMenu {
    static let commandKey = "shellCommand"

    static func build(appName: String, target: AppDelegate) -> NSMenu {
        let main = NSMenu()

        // App
        let app = submenu(main, appName)
        app.addItem(item("About \(appName)", #selector(AppDelegate.showAbout(_:)), "", target: target))
        app.addItem(.separator())
        for entry in MenuCatalog.items where entry.menu == .app { app.addItem(commandItem(entry, target)) }
        app.addItem(item("Server Settings…", #selector(AppDelegate.openHostSettings(_:)), ",", [.option, .command], target: target))
        app.addItem(.separator())
        let services = NSMenu(title: "Services")
        let servicesItem = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
        servicesItem.submenu = services
        NSApp.servicesMenu = services
        app.addItem(servicesItem)
        app.addItem(.separator())
        app.addItem(item("Hide \(appName)", #selector(NSApplication.hide(_:)), "h"))
        app.addItem(item("Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h", [.option, .command]))
        app.addItem(item("Show All", #selector(NSApplication.unhideAllApplications(_:)), ""))
        app.addItem(.separator())
        app.addItem(item("Quit \(appName)", #selector(NSApplication.terminate(_:)), "q"))

        // File
        let file = submenu(main, "File")
        for entry in MenuCatalog.items where entry.menu == .file { file.addItem(commandItem(entry, target)) }
        file.addItem(.separator())
        file.addItem(item("Close Window", #selector(NSWindow.performClose(_:)), "w"))

        // Edit: standard selectors, nil target (first responder).
        let edit = submenu(main, "Edit")
        edit.addItem(item("Undo", Selector(("undo:")), "z"))
        edit.addItem(item("Redo", Selector(("redo:")), "z", [.shift, .command]))
        edit.addItem(.separator())
        edit.addItem(item("Cut", #selector(NSText.cut(_:)), "x"))
        edit.addItem(item("Copy", #selector(NSText.copy(_:)), "c"))
        edit.addItem(item("Paste", #selector(NSText.paste(_:)), "v"))
        edit.addItem(item("Paste and Match Style", #selector(NSTextView.pasteAsPlainText(_:)), "v", [.option, .shift, .command]))
        edit.addItem(item("Delete", #selector(NSText.delete(_:)), ""))
        edit.addItem(item("Select All", #selector(NSText.selectAll(_:)), "a"))
        edit.addItem(.separator())
        let findItem = NSMenuItem(title: "Find", action: nil, keyEquivalent: "")
        let find = NSMenu(title: "Find")
        findItem.submenu = find
        for entry in MenuCatalog.items where entry.menu == .edit { find.addItem(commandItem(entry, target)) }
        edit.addItem(findItem)

        // View
        let view = submenu(main, "View")
        for entry in MenuCatalog.items where entry.menu == .view { view.addItem(commandItem(entry, target)) }
        view.addItem(.separator())
        view.addItem(item("Reload Page", #selector(AppDelegate.reloadPage(_:)), "r", [.option, .command], target: target))
        view.addItem(.separator())
        view.addItem(item("Enter Full Screen", #selector(NSWindow.toggleFullScreen(_:)), "f", [.control, .command]))

        // Mailbox, Message
        let mailbox = submenu(main, "Mailbox")
        for entry in MenuCatalog.items where entry.menu == .mailbox { mailbox.addItem(commandItem(entry, target)) }
        let message = submenu(main, "Message")
        for entry in MenuCatalog.items where entry.menu == .message { message.addItem(commandItem(entry, target)) }

        // Window
        let window = submenu(main, "Window")
        window.addItem(item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m"))
        window.addItem(item("Zoom", #selector(NSWindow.performZoom(_:)), ""))
        window.addItem(.separator())
        window.addItem(item(appName, #selector(AppDelegate.showMainWindow(_:)), "", target: target))
        window.addItem(.separator())
        window.addItem(item("Bring All to Front", #selector(NSApplication.arrangeInFront(_:)), ""))
        NSApp.windowsMenu = window

        // Help
        let help = submenu(main, "Help")
        for entry in MenuCatalog.items where entry.menu == .help { help.addItem(commandItem(entry, target)) }
        help.addItem(item("Show Server Log", #selector(AppDelegate.showLogs(_:)), "", target: target))
        NSApp.helpMenu = help

        return main
    }

    private static func submenu(_ main: NSMenu, _ title: String) -> NSMenu {
        let menu = NSMenu(title: title)
        let holder = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        holder.submenu = menu
        main.addItem(holder)
        return menu
    }

    private static func item(
        _ title: String, _ action: Selector, _ key: String, _ modifiers: NSEvent.ModifierFlags = [.command], target: AnyObject? = nil
    ) -> NSMenuItem {
        let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
        i.keyEquivalentModifierMask = key.isEmpty ? [] : modifiers
        i.target = target
        return i
    }

    private static func commandItem(_ entry: MenuCatalog.Item, _ target: AppDelegate) -> NSMenuItem {
        let action =
            entry.command == .settings
            ? #selector(AppDelegate.openSettings(_:)) : #selector(AppDelegate.performShellCommand(_:))
        let i = NSMenuItem(title: entry.title, action: action, keyEquivalent: keyEquivalent(entry.shortcut))
        if let s = entry.shortcut { i.keyEquivalentModifierMask = modifiers(s.modifiers) }
        i.representedObject = entry.command.rawValue
        i.target = target
        return i
    }

    static func keyEquivalent(_ shortcut: MenuCatalog.Shortcut?) -> String {
        guard let key = shortcut?.key else { return "" }
        func scalar(_ v: Int) -> String { String(UnicodeScalar(UInt16(v)).map(Character.init) ?? " ") }
        switch key {
        case "up": return scalar(NSUpArrowFunctionKey)
        case "down": return scalar(NSDownArrowFunctionKey)
        case "left": return scalar(NSLeftArrowFunctionKey)
        case "right": return scalar(NSRightArrowFunctionKey)
        default: return key
        }
    }

    static func modifiers(_ set: Set<MenuCatalog.Modifier>) -> NSEvent.ModifierFlags {
        var flags: NSEvent.ModifierFlags = []
        if set.contains(.command) { flags.insert(.command) }
        if set.contains(.shift) { flags.insert(.shift) }
        if set.contains(.option) { flags.insert(.option) }
        if set.contains(.control) { flags.insert(.control) }
        return flags
    }
}
