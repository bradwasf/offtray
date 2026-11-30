import Foundation

/// Exponential backoff with a crash-loop cap. Crashes older than `window`
/// are forgotten, so a server that has run stably for a while gets a fresh
/// budget.
public struct RestartPolicy: Sendable, Equatable {
    public var baseDelay: Duration
    public var multiplier: Double
    public var maxDelay: Duration
    /// Automatic restarts allowed within `window` before giving up.
    public var maxRestarts: Int
    public var window: Duration

    public init(
        baseDelay: Duration = .milliseconds(500), multiplier: Double = 2, maxDelay: Duration = .seconds(30),
        maxRestarts: Int = 5, window: Duration = .seconds(300)
    ) {
        precondition(multiplier >= 1 && maxRestarts >= 0)
        self.baseDelay = baseDelay
        self.multiplier = multiplier
        self.maxDelay = maxDelay
        self.maxRestarts = maxRestarts
        self.window = window
    }

    public enum Decision: Equatable, Sendable {
        case restart(attempt: Int, after: Duration)
        case giveUp(crashes: Int)
    }

    /// `crashTimes` includes the crash being decided (seconds on a monotonic clock).
    public func decide(crashTimes: [TimeInterval], now: TimeInterval) -> Decision {
        let windowSeconds = Double(window.components.seconds) + Double(window.components.attoseconds) / 1e18
        let recent = crashTimes.filter { now - $0 <= windowSeconds }.count
        guard recent <= maxRestarts else { return .giveUp(crashes: recent) }
        return .restart(attempt: max(recent, 1), after: delay(forAttempt: max(recent, 1)))
    }

    public func delay(forAttempt attempt: Int) -> Duration {
        let factor = pow(multiplier, Double(max(attempt - 1, 0)))
        let scaled = baseDelay * factor
        return scaled > maxDelay ? maxDelay : scaled
    }
}
