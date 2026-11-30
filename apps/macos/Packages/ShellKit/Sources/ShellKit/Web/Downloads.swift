import CoreServices
import Foundation

/// Attachment downloads: filename hygiene and the quarantine attribute.
public enum DownloadNaming {
    public static let fallback = "Attachment"
    public static let maxLength = 200

    /// Produces a safe default name for the save panel from a server- or
    /// mail-controlled suggestion: last path component only, no control or
    /// bidirectional-override characters (extension spoofing), no leading
    /// dots (hidden files), no path separators, bounded length.
    public static func sanitize(_ suggested: String?) -> String {
        guard var name = suggested else { return fallback }
        name = name.replacingOccurrences(of: "\\", with: "/")
        name = String(name.split(separator: "/").last ?? "")
        let bidi: ClosedRange<UInt32> = 0x202A...0x202E
        let isolates: ClosedRange<UInt32> = 0x2066...0x2069
        name = String(
            String.UnicodeScalarView(
                name.unicodeScalars.filter { s in
                    !s.properties.generalCategory.isControlOrFormat && !bidi.contains(s.value)
                        && !isolates.contains(s.value) && s.value != 0x200E && s.value != 0x200F && s != ":"
                }))
        name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        while name.hasPrefix(".") { name.removeFirst() }
        if name.count > maxLength {
            let ext = (name as NSString).pathExtension
            let keep = ext.isEmpty || ext.count > 16 ? "" : "." + ext
            name = String(name.prefix(maxLength - keep.count)) + keep
        }
        return name.isEmpty ? fallback : name
    }
}

public enum Quarantine {
    /// Properties for `URLResourceValues.quarantineProperties` marking a file
    /// as downloaded by this app. The source URL is deliberately omitted
    /// (attachment URLs are not logged or persisted anywhere).
    public static func properties(agentName: String) -> [String: Any] {
        [
            kLSQuarantineTypeKey as String: kLSQuarantineTypeWebDownload as String,
            kLSQuarantineAgentNameKey as String: agentName,
        ]
    }

    public static func apply(to url: URL, agentName: String) throws {
        var values = URLResourceValues()
        values.quarantineProperties = properties(agentName: agentName)
        var target = url
        try target.setResourceValues(values)
    }

    /// True when the `com.apple.quarantine` extended attribute is present.
    public static func isQuarantined(_ url: URL) -> Bool {
        url.withUnsafeFileSystemRepresentation { path -> Bool in
            guard let path else { return false }
            return getxattr(path, "com.apple.quarantine", nil, 0, 0, 0) > 0
        }
    }
}
