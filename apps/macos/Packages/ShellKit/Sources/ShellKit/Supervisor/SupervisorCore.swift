import Foundation

/// The validated content of a `ready` message.
public struct ServerReady: Equatable, Sendable {
    public let port: Int
    public let origin: Origin
    public let serverVersion: String

    public init(port: Int, origin: Origin, serverVersion: String) {
        self.port = port
        self.origin = origin
        self.serverVersion = serverVersion
    }

    /// `serverVersion` is server-controlled; keep it printable and short for display.
    public var displayVersion: String {
        let clean = String(
            String.UnicodeScalarView(serverVersion.unicodeScalars.filter { !$0.properties.generalCategory.isControlOrFormat }))
        return String(clean.prefix(64))
    }
}

public enum ProcessExit: Equatable, Sendable, CustomStringConvertible {
    case exited(Int32)
    case signaled(Int32)

    public var description: String {
        switch self {
        case .exited(let code): return "exit code \(code)"
        case .signaled(let sig): return "signal \(sig)"
        }
    }
}

public enum SupervisorFailure: Equatable, Sendable {
    /// The server could not be started at all (missing runtime, Keychain
    /// failure, data directory problem). Not retried automatically.
    case launchFailed(String)
    /// The server reported `fatal`. Not retried automatically (except one
    /// retry on a free port for `port_unavailable`).
    case fatal(FatalCode, String)
    /// Too many crashes within the restart window.
    case crashLoop(crashes: Int, lastExit: ProcessExit?, lastReason: String?)
}

public enum SupervisorState: Equatable, Sendable {
    case idle
    /// Process launched (or being launched); waiting for `ready`.
    case starting(attempt: Int)
    case running(ServerReady)
    /// Graceful shutdown in progress (shutdown -> SIGTERM -> SIGKILL).
    case stopping
    case stopped
    /// The server crashed; a new attempt is scheduled after `delay`.
    case restarting(attempt: Int, delay: Duration)
    /// Gave up; needs a user action (Retry).
    case crashed(SupervisorFailure)

    public var isActive: Bool {
        switch self {
        case .starting, .running, .stopping, .restarting: return true
        case .idle, .stopped, .crashed: return false
        }
    }
}

public enum StopStage: Equatable, Sendable {
    /// `shutdown` sent (or `fatal` received); waiting for the server to exit.
    case awaitingGracefulExit
    /// stdin closed and SIGTERM sent.
    case awaitingTerm
    /// SIGKILL sent.
    case awaitingKill
}

public enum SupervisorEvent: Equatable, Sendable {
    case start
    case stop
    case restart
    case launched(generation: Int)
    case launchFailed(generation: Int, reason: String)
    case ready(generation: Int, ServerReady)
    /// The `ready` message was syntactically valid but not acceptable (e.g. a non-loopback origin).
    case readyInvalid(generation: Int, reason: String)
    case fatal(generation: Int, code: FatalCode, message: String)
    case readyTimeout(generation: Int)
    /// `/healthz` or the session exchange failed after `ready`.
    case postReadyFailed(generation: Int, reason: String)
    case exited(generation: Int, ProcessExit)
    case restartTimerFired(token: Int)
    case stopTimerFired(generation: Int, stage: StopStage)
}

public enum SupervisorEffect: Equatable, Sendable {
    /// Prepare the launch (fresh bootstrap secret, key, port), spawn the
    /// process and write `init`. Reports `launched` or `launchFailed`.
    case launch(generation: Int)
    case scheduleReadyTimeout(generation: Int, after: Duration)
    case sendShutdown(generation: Int)
    case closeStdin(generation: Int)
    case signal(generation: Int, Int32)
    case scheduleStopTimer(generation: Int, stage: StopStage, after: Duration)
    case scheduleRestart(token: Int, after: Duration)
    /// Forget the persisted preferred port (after `port_unavailable`).
    case clearPreferredPort
}

public struct SupervisorTimings: Equatable, Sendable {
    public var readyTimeout: Duration
    public var shutdownGrace: Duration
    public var termGrace: Duration
    public var killGrace: Duration

    public init(
        readyTimeout: Duration = .seconds(30), shutdownGrace: Duration = .seconds(5),
        termGrace: Duration = .seconds(3), killGrace: Duration = .seconds(2)
    ) {
        self.readyTimeout = readyTimeout
        self.shutdownGrace = shutdownGrace
        self.termGrace = termGrace
        self.killGrace = killGrace
    }
}

/// The supervisor lifecycle as a pure state machine. Timers and process
/// operations are effects; stale timers and exits of previous processes are
/// recognised by their generation/token and ignored.
public struct SupervisorCore: Sendable {
    public private(set) var state: SupervisorState = .idle
    public private(set) var generation = 0
    public private(set) var processAlive = false
    public private(set) var crashTimes: [TimeInterval] = []

    public let policy: RestartPolicy
    public let timings: SupervisorTimings

    private enum Intent { case none, stop, restart }
    private var intent: Intent = .none
    private var restartToken = 0
    private var pendingFatal: (code: FatalCode, message: String)?
    private var lastCrashReason: String?
    private var portRetryUsed = false

    public init(policy: RestartPolicy = RestartPolicy(), timings: SupervisorTimings = SupervisorTimings()) {
        self.policy = policy
        self.timings = timings
    }

    public mutating func handle(_ event: SupervisorEvent, now: TimeInterval) -> [SupervisorEffect] {
        switch event {
        case .start:
            switch state {
            case .idle, .stopped, .crashed:
                resetBudget()
                return beginLaunch(attempt: 0)
            case .restarting:
                restartToken += 1
                return beginLaunch(attempt: 0)
            case .stopping:
                intent = .restart
                return []
            case .starting, .running:
                return []
            }

        case .stop:
            switch state {
            case .starting, .running:
                intent = .stop
                state = .stopping
                return [
                    .sendShutdown(generation: generation),
                    .scheduleStopTimer(generation: generation, stage: .awaitingGracefulExit, after: timings.shutdownGrace),
                ]
            case .stopping:
                intent = .stop
                return []
            case .restarting:
                restartToken += 1
                state = .stopped
                return []
            case .idle, .stopped, .crashed:
                state = .stopped
                return []
            }

        case .restart:
            switch state {
            case .starting, .running:
                intent = .restart
                state = .stopping
                return [
                    .sendShutdown(generation: generation),
                    .scheduleStopTimer(generation: generation, stage: .awaitingGracefulExit, after: timings.shutdownGrace),
                ]
            case .stopping:
                intent = .restart
                return []
            case .restarting:
                restartToken += 1
                resetBudget()
                return beginLaunch(attempt: 0)
            case .idle, .stopped, .crashed:
                resetBudget()
                return beginLaunch(attempt: 0)
            }

        case .launched(let gen):
            guard gen == generation else { return [] }
            processAlive = true
            return []

        case .launchFailed(let gen, let reason):
            guard gen == generation else { return [] }
            processAlive = false
            if intent == .stop, state == .stopping {
                state = .stopped
            } else {
                state = .crashed(.launchFailed(reason))
            }
            intent = .none
            return []

        case .ready(let gen, let info):
            guard gen == generation, case .starting = state else { return [] }
            state = .running(info)
            return []

        case .readyInvalid(let gen, let reason):
            guard gen == generation, case .starting = state else { return [] }
            return terminateForRestart(reason: reason)

        case .readyTimeout(let gen):
            guard gen == generation, case .starting = state, processAlive else { return [] }
            return terminateForRestart(reason: "no ready message in time")

        case .postReadyFailed(let gen, let reason):
            guard gen == generation, case .running = state else { return [] }
            return terminateForRestart(reason: reason)

        case .fatal(let gen, let code, let message):
            guard gen == generation, processAlive else { return [] }
            switch state {
            case .starting, .running:
                pendingFatal = (code, message)
                return [.scheduleStopTimer(generation: gen, stage: .awaitingGracefulExit, after: timings.termGrace)]
            default:
                return []
            }

        case .exited(let gen, let exit):
            guard gen == generation else { return [] }
            return handleExit(exit, now: now)

        case .restartTimerFired(let token):
            guard token == restartToken, case .restarting(let attempt, _) = state else { return [] }
            return beginLaunch(attempt: attempt)

        case .stopTimerFired(let gen, let stage):
            guard gen == generation, processAlive else { return [] }
            switch stage {
            case .awaitingGracefulExit:
                return [
                    .closeStdin(generation: gen),
                    .signal(generation: gen, SIGTERM),
                    .scheduleStopTimer(generation: gen, stage: .awaitingTerm, after: timings.termGrace),
                ]
            case .awaitingTerm:
                return [
                    .signal(generation: gen, SIGKILL),
                    .scheduleStopTimer(generation: gen, stage: .awaitingKill, after: timings.killGrace),
                ]
            case .awaitingKill:
                // SIGKILL cannot be ignored; if no exit was observed, treat
                // the process as gone rather than wedging the state machine.
                return handleExit(.signaled(SIGKILL), now: now)
            }
        }
    }

    private mutating func resetBudget() {
        crashTimes.removeAll()
        portRetryUsed = false
    }

    private mutating func beginLaunch(attempt: Int) -> [SupervisorEffect] {
        generation += 1
        processAlive = false
        pendingFatal = nil
        lastCrashReason = nil
        intent = .none
        state = .starting(attempt: attempt)
        return [
            .launch(generation: generation),
            .scheduleReadyTimeout(generation: generation, after: timings.readyTimeout),
        ]
    }

    private mutating func terminateForRestart(reason: String) -> [SupervisorEffect] {
        lastCrashReason = reason
        return [
            .closeStdin(generation: generation),
            .signal(generation: generation, SIGTERM),
            .scheduleStopTimer(generation: generation, stage: .awaitingTerm, after: timings.termGrace),
        ]
    }

    private mutating func handleExit(_ exit: ProcessExit, now: TimeInterval) -> [SupervisorEffect] {
        processAlive = false
        switch state {
        case .stopping:
            if intent == .restart {
                resetBudget()
                return beginLaunch(attempt: 0)
            }
            intent = .none
            state = .stopped
            return []

        case .starting, .running:
            if let fatal = pendingFatal {
                pendingFatal = nil
                if fatal.code == .portUnavailable, !portRetryUsed {
                    portRetryUsed = true
                    return [.clearPreferredPort] + beginLaunch(attempt: 1)
                }
                state = .crashed(.fatal(fatal.code, fatal.message))
                return []
            }
            crashTimes.append(now)
            switch policy.decide(crashTimes: crashTimes, now: now) {
            case .restart(let attempt, let delay):
                restartToken += 1
                state = .restarting(attempt: attempt, delay: delay)
                return [.scheduleRestart(token: restartToken, after: delay)]
            case .giveUp(let crashes):
                state = .crashed(.crashLoop(crashes: crashes, lastExit: exit, lastReason: lastCrashReason))
                return []
            }

        case .idle, .stopped, .restarting, .crashed:
            return []
        }
    }
}
