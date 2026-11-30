import Foundation

/// The provisional product identity, read from `project.config.json` at the
/// repository root. This is the single source of truth: the Xcode build gets
/// these values only through the xcconfig that `ConfigGenerator` renders, and
/// the running app reads them back from its Info.plist (`ShellIdentity`).
public struct ProjectConfig: Equatable, Sendable {
    public var slug: String
    public var displayName: String
    public var bundleId: String
    public var serviceLabel: String
    public var version: String
    public var minimumMacOS: String
    public var copyrightHolder: String
    public var provisional: Bool

    public init(
        slug: String, displayName: String, bundleId: String, serviceLabel: String,
        version: String, minimumMacOS: String, copyrightHolder: String, provisional: Bool
    ) {
        self.slug = slug
        self.displayName = displayName
        self.bundleId = bundleId
        self.serviceLabel = serviceLabel
        self.version = version
        self.minimumMacOS = minimumMacOS
        self.copyrightHolder = copyrightHolder
        self.provisional = provisional
    }

    public enum ConfigError: Error, Equatable, CustomStringConvertible {
        case notAnObject
        case missingField(String)
        case invalidField(String, String)

        public var description: String {
            switch self {
            case .notAnObject: return "project.config.json is not a JSON object"
            case .missingField(let f): return "project.config.json: missing or non-string field '\(f)'"
            case .invalidField(let f, let why): return "project.config.json: invalid '\(f)': \(why)"
            }
        }
    }

    /// The lowest macOS version ShellKit itself supports (Package.swift platform floor).
    public static let packageFloorMacOS = (major: 14, minor: 0)

    public static func decode(_ data: Data) throws -> ProjectConfig {
        guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw ConfigError.notAnObject
        }
        func string(_ key: String) throws -> String {
            guard let value = object[key] as? String else { throw ConfigError.missingField(key) }
            return value
        }
        let provisional = (object["provisional"] as? Bool) ?? false
        let config = ProjectConfig(
            slug: try string("slug"),
            displayName: try string("displayName"),
            bundleId: try string("bundleId"),
            serviceLabel: try string("serviceLabel"),
            version: try string("version"),
            minimumMacOS: try string("minimumMacOS"),
            copyrightHolder: try string("copyrightHolder"),
            provisional: provisional
        )
        try config.validate()
        return config
    }

    /// Rejects anything that could break out of an xcconfig value, an
    /// Info.plist string, a file name or a Keychain service name.
    public func validate() throws {
        if !Self.isReverseDNS(bundleId) {
            throw ConfigError.invalidField("bundleId", "must be reverse-DNS using [A-Za-z0-9-] labels")
        }
        if !Self.isReverseDNS(serviceLabel) {
            throw ConfigError.invalidField("serviceLabel", "must be reverse-DNS using [A-Za-z0-9-] labels")
        }
        if !Self.isSafeDisplayName(displayName) {
            throw ConfigError.invalidField("displayName", "1-64 letters, digits, spaces, '.', '_' or '-'")
        }
        if !Self.isMarketingVersion(version) {
            throw ConfigError.invalidField("version", "must be MAJOR.MINOR.PATCH (digits only)")
        }
        guard let minimum = Self.parseMajorMinor(minimumMacOS) else {
            throw ConfigError.invalidField("minimumMacOS", "must be MAJOR.MINOR")
        }
        if minimum.major < Self.packageFloorMacOS.major
            || (minimum.major == Self.packageFloorMacOS.major && minimum.minor < Self.packageFloorMacOS.minor)
        {
            throw ConfigError.invalidField("minimumMacOS", "must not be lower than the ShellKit floor 14.0")
        }
        if !Self.isSafeFreeText(copyrightHolder, maxLength: 128) {
            throw ConfigError.invalidField("copyrightHolder", "printable text without $ / \\ \" ; { }")
        }
        if !slug.isEmpty, !slug.unicodeScalars.allSatisfy({ Self.isAsciiAlnum($0) || $0 == "-" }) {
            throw ConfigError.invalidField("slug", "must be [a-z0-9-]")
        }
    }

    static func isAsciiAlnum(_ s: Unicode.Scalar) -> Bool {
        (s >= "a" && s <= "z") || (s >= "A" && s <= "Z") || (s >= "0" && s <= "9")
    }

    static func isReverseDNS(_ value: String) -> Bool {
        guard (3...155).contains(value.utf8.count) else { return false }
        let labels = value.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2 else { return false }
        return labels.allSatisfy { label in
            !label.isEmpty && !label.hasPrefix("-") && !label.hasSuffix("-")
                && label.unicodeScalars.allSatisfy { isAsciiAlnum($0) || $0 == "-" }
        }
    }

    static func isSafeDisplayName(_ value: String) -> Bool {
        guard (1...64).contains(value.count), value.trimmingCharacters(in: .whitespaces) == value else {
            return false
        }
        return value.unicodeScalars.allSatisfy { s in
            s.properties.isAlphabetic || s.properties.numericType != nil || s == " " || s == "." || s == "_"
                || s == "-"
        } && !value.hasPrefix(".")
    }

    static func isSafeFreeText(_ value: String, maxLength: Int) -> Bool {
        guard (1...maxLength).contains(value.count) else { return false }
        let forbidden: Set<Unicode.Scalar> = ["$", "/", "\\", "\"", ";", "{", "}", "<", ">", "&", "`"]
        return value.unicodeScalars.allSatisfy { s in
            !forbidden.contains(s) && !s.properties.generalCategory.isControlOrFormat
        }
    }

    static func isMarketingVersion(_ value: String) -> Bool {
        let parts = value.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 3 else { return false }
        return parts.allSatisfy { p in
            (1...5).contains(p.count) && p.unicodeScalars.allSatisfy { $0 >= "0" && $0 <= "9" }
        }
    }

    static func parseMajorMinor(_ value: String) -> (major: Int, minor: Int)? {
        let parts = value.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 2, let major = Int(parts[0]), let minor = Int(parts[1]),
            parts.allSatisfy({ !$0.isEmpty && $0.unicodeScalars.allSatisfy { $0 >= "0" && $0 <= "9" } })
        else { return nil }
        return (major, minor)
    }
}

extension Unicode.GeneralCategory {
    var isControlOrFormat: Bool {
        switch self {
        case .control, .format, .lineSeparator, .paragraphSeparator, .surrogate, .unassigned, .privateUse:
            return true
        default:
            return false
        }
    }
}
