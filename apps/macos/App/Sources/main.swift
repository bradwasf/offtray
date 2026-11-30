import AppKit

// Programmatic AppKit entry point (no storyboard).
let application = NSApplication.shared
// The smoke test must not show a Dock icon or take focus.
application.setActivationPolicy(LaunchMode.parse(CommandLine.arguments) == .normal ? .regular : .accessory)
let appDelegate = AppDelegate()
application.delegate = appDelegate
application.run()
