import Foundation

/// Wraps a secret so that string interpolation, `print`, `dump` and debugger
/// descriptions never reveal it. Use `.reveal` only at the point where the
/// value is serialised onto the private pipe or handed to the Keychain.
public struct Redacted<Value: Sendable & Equatable>: Sendable, Equatable, CustomStringConvertible,
    CustomDebugStringConvertible, CustomReflectable
{
    private let value: Value
    public init(_ value: Value) { self.value = value }
    public var reveal: Value { value }
    public var description: String { "<redacted>" }
    public var debugDescription: String { "<redacted>" }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}
