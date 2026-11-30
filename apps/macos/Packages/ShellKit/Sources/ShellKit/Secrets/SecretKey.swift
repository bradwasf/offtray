import Foundation

/// A secret-store key the server may address, validated exactly like the
/// contract's `SecretKey` (`^[a-z0-9][a-z0-9._/-]{0,127}$`, ASCII only).
/// Constructing one is the only way to reach the Keychain through the broker.
public struct SecretKey: Hashable, Sendable, CustomStringConvertible {
    public let rawValue: String

    public init?(_ rawValue: String) {
        guard Self.isValid(rawValue) else { return nil }
        self.rawValue = rawValue
    }

    public static let maxLength = 128

    public static func isValid(_ candidate: String) -> Bool {
        let bytes = Array(candidate.utf8)
        guard (1...maxLength).contains(bytes.count) else { return false }
        func lowerAlnum(_ b: UInt8) -> Bool { (b >= 0x61 && b <= 0x7A) || (b >= 0x30 && b <= 0x39) }
        guard lowerAlnum(bytes[0]) else { return false }
        return bytes.dropFirst().allSatisfy { b in
            lowerAlnum(b) || b == 0x2E /* . */ || b == 0x5F /* _ */ || b == 0x2F /* / */ || b == 0x2D /* - */
        }
    }

    /// Keys are not secret, but they can name accounts; keep them out of logs anyway.
    public var description: String { "SecretKey(<\(rawValue.utf8.count) bytes>)" }
}
