import Foundation
import Security

public enum SecureRandom {
    public struct Failure: Error, Equatable { public let status: OSStatus }

    /// Cryptographically secure random bytes from `SecRandomCopyBytes`.
    public static func bytes(_ count: Int) throws -> Data {
        precondition(count > 0)
        var data = Data(count: count)
        let status = data.withUnsafeMutableBytes { buffer -> OSStatus in
            guard let base = buffer.baseAddress else { return errSecAllocate }
            return SecRandomCopyBytes(kSecRandomDefault, count, base)
        }
        guard status == errSecSuccess else { throw Failure(status: status) }
        return data
    }

    /// A fresh 256-bit per-launch bootstrap secret, base64url without padding (43 chars).
    public static func bootstrapSecret() throws -> Redacted<String> {
        Redacted(base64URL(try bytes(32)))
    }

    public static func base64URL(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}
