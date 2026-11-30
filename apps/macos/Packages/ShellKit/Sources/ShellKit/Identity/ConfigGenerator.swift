import Foundation

/// Renders the one generated file that carries product identity into the
/// Xcode build (`apps/macos/Generated/Identity.xcconfig`). Info.plist refers
/// to these build settings; nothing else in the app hardcodes identity.
public enum ConfigGenerator {
    public static func xcconfig(for config: ProjectConfig) throws -> String {
        try config.validate()
        let lines = [
            "// Generated from project.config.json by shellkit-config. Do not edit; do not commit.",
            "SHM_BUNDLE_ID = \(config.bundleId)",
            "SHM_DISPLAY_NAME = \(config.displayName)",
            "SHM_VERSION = \(config.version)",
            "SHM_SERVICE_LABEL = \(config.serviceLabel)",
            "SHM_COPYRIGHT_HOLDER = \(config.copyrightHolder)",
            "SHM_PROVISIONAL_IDENTITY = \(config.provisional ? "YES" : "NO")",
            "MACOSX_DEPLOYMENT_TARGET = \(config.minimumMacOS)",
            "",
        ]
        return lines.joined(separator: "\n")
    }
}

/// Identity of the running app, read from its Info.plist at runtime.
public struct ShellIdentity: Equatable, Sendable {
    public enum BuildKind: String, Sendable {
        case debug
        case localDevelopment = "local-development"
        case developerID = "developer-id"
    }

    public var bundleId: String
    public var displayName: String
    public var version: String
    public var serviceLabel: String
    public var buildKind: BuildKind

    public init(bundleId: String, displayName: String, version: String, serviceLabel: String, buildKind: BuildKind) {
        self.bundleId = bundleId
        self.displayName = displayName
        self.version = version
        self.serviceLabel = serviceLabel
        self.buildKind = buildKind
    }

    /// Returns nil when a required key is missing or unexpanded (`$(...)`).
    public init?(infoDictionary info: [String: Any]) {
        func value(_ key: String) -> String? {
            guard let v = info[key] as? String, !v.isEmpty, !v.contains("$(") else { return nil }
            return v
        }
        guard let bundleId = value("CFBundleIdentifier"),
            let name = value("CFBundleDisplayName") ?? value("CFBundleName"),
            let version = value("CFBundleShortVersionString"),
            let label = value("SHMServiceLabel"),
            ProjectConfig.isReverseDNS(bundleId), ProjectConfig.isReverseDNS(label)
        else { return nil }
        self.init(
            bundleId: bundleId, displayName: name, version: version, serviceLabel: label,
            buildKind: value("SHMBuildKind").flatMap(BuildKind.init(rawValue:)) ?? .localDevelopment
        )
    }

    /// True for every build that is not signed with a Developer ID and notarized.
    public var isDevelopmentBuild: Bool { buildKind != .developerID }
}
