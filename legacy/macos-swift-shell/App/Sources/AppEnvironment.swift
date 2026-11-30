import AppKit
import ShellKit
import SwiftUI

/// How this process was launched.
enum LaunchMode: Equatable {
    case normal
    /// `--smoke-test [--smoke-output <path>]`: automated end-to-end check that
    /// quits by itself. Uses a temporary data directory and a test-only
    /// Keychain service, never the real ones.
    case smoke(outputPath: String?)

    static func parse(_ arguments: [String]) -> LaunchMode {
        guard arguments.contains("--smoke-test") else { return .normal }
        var output: String?
        if let i = arguments.firstIndex(of: "--smoke-output"), i + 1 < arguments.count { output = arguments[i + 1] }
        return .smoke(outputPath: output)
    }
}

/// Everything that depends on build configuration and launch mode, resolved once.
@MainActor
struct AppEnvironment {
    let identity: ShellIdentity
    let mode: LaunchMode
    let keychain: KeychainNamespace
    let layout: DataLayout
    let bundleLayout: BundleLayout
    /// SHM_DEV_* overrides; compiled to `false` in release builds.
    let allowDeveloperOverrides: Bool
    /// The app itself must be able to show the standard Keychain access
    /// prompt; the smoke test must never block on one.
    let allowKeychainUI: Bool
    let defaults: UserDefaults?

    var isSmoke: Bool { if case .smoke = mode { return true } else { return false } }

    var databaseStore: KeychainStore { KeychainStore(service: keychain.databaseService, allowUserInteraction: allowKeychainUI) }
    var secretsStore: KeychainStore { KeychainStore(service: keychain.secretsService, allowUserInteraction: allowKeychainUI) }

    enum SetupError: Error, CustomStringConvertible {
        case badInfoPlist
        var description: String { "The app's Info.plist is incomplete. Rebuild it with apps/macos/scripts/build-app.sh." }
    }

    static func make(arguments: [String]) throws -> AppEnvironment {
        guard let identity = ShellIdentity(infoDictionary: Bundle.main.infoDictionary ?? [:]) else { throw SetupError.badInfoPlist }
        let mode = LaunchMode.parse(arguments)
        let bundleLayout = BundleLayout(contentsURL: Bundle.main.bundleURL.appendingPathComponent("Contents", isDirectory: true))

        #if DEBUG
            let developerOverrides = true
        #else
            let developerOverrides = false
        #endif

        switch mode {
        case .smoke:
            let run = "smoke-" + UUID().uuidString.prefix(8).lowercased()
            let root = FileManager.default.temporaryDirectory.appendingPathComponent("\(identity.bundleId).\(run)", isDirectory: true)
            return AppEnvironment(
                identity: identity, mode: mode, keychain: .tests(bundleId: identity.bundleId, run: run), layout: DataLayout(root: root),
                bundleLayout: bundleLayout, allowDeveloperOverrides: developerOverrides, allowKeychainUI: false, defaults: nil)
        case .normal:
            #if DEBUG
                let env = ProcessInfo.processInfo.environment
                let layout: DataLayout
                if let dir = env["SHM_DEV_DATA_DIR"], dir.hasPrefix("/") {
                    layout = DataLayout(root: URL(fileURLWithPath: dir, isDirectory: true))
                } else {
                    layout = try DataLayout.standard(bundleId: identity.bundleId + ".dev")
                }
                let keychain = KeychainNamespace.development(bundleId: identity.bundleId)
            #else
                let layout = try DataLayout.standard(bundleId: identity.bundleId)
                let keychain = KeychainNamespace.production(bundleId: identity.bundleId)
            #endif
            return AppEnvironment(
                identity: identity, mode: mode, keychain: keychain, layout: layout, bundleLayout: bundleLayout,
                allowDeveloperOverrides: developerOverrides, allowKeychainUI: true, defaults: .standard)
        }
    }
}

/// User-facing preferences. In smoke mode nothing is persisted.
@MainActor
final class AppSettings: ObservableObject {
    private let defaults: UserDefaults?

    private enum Key {
        static let background = "keepServerRunningWhenWindowClosed"
        static let demo = "demoMode"
        static let firstRun = "firstRunCompleted"
    }

    @Published var keepRunningInBackground: Bool { didSet { defaults?.set(keepRunningInBackground, forKey: Key.background) } }
    @Published var demoMode: Bool { didSet { defaults?.set(demoMode, forKey: Key.demo) } }
    @Published var firstRunCompleted: Bool { didSet { defaults?.set(firstRunCompleted, forKey: Key.firstRun) } }

    init(defaults: UserDefaults?, firstRunCompleted: Bool? = nil) {
        self.defaults = defaults
        keepRunningInBackground = defaults?.object(forKey: Key.background) as? Bool ?? true
        demoMode = defaults?.bool(forKey: Key.demo) ?? false
        self.firstRunCompleted = firstRunCompleted ?? defaults?.bool(forKey: Key.firstRun) ?? false
    }
}

enum Palette {
    static let background = NSColor(srgbRed: 0x0B / 255.0, green: 0x0C / 255.0, blue: 0x0E / 255.0, alpha: 1)
    static let accent = NSColor(srgbRed: 0x8A / 255.0, green: 0x9E / 255.0, blue: 0xFF / 255.0, alpha: 1)
}

extension Color {
    static let shellBackground = Color(nsColor: Palette.background)
    static let shellAccent = Color(nsColor: Palette.accent)
    static let shellSurface = Color(.sRGB, red: 0x15 / 255.0, green: 0x17 / 255.0, blue: 0x1B / 255.0)
    static let shellText = Color(.sRGB, red: 0xE6 / 255.0, green: 0xE8 / 255.0, blue: 0xEE / 255.0)
    static let shellSecondary = Color(.sRGB, red: 0x8B / 255.0, green: 0x90 / 255.0, blue: 0xA0 / 255.0)
}
