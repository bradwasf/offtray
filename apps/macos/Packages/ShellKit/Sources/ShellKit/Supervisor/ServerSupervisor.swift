import Foundation

/// What the supervisor needs for one launch, produced fresh for every attempt.
public struct LaunchRequest: Sendable {
    public var spec: ServerLaunchSpec
    public var payload: InitPayload
    public init(spec: ServerLaunchSpec, payload: InitPayload) {
        self.spec = spec
        self.payload = payload
    }
}

/// Counters for protocol anomalies. Contents of bad lines are never kept.
public struct ProtocolStats: Equatable, Sendable {
    public var malformed = 0
    public var invalid = 0
    public var oversized = 0
    public var truncated = 0
    public var unknownType = 0
    /// Valid messages that arrived in a state where they mean nothing (e.g. a second `ready`).
    public var outOfState = 0
    public var secretRequests = 0
    public init() {}
}

@MainActor
public protocol ServerSupervisorDelegate: AnyObject {
    func supervisor(_ supervisor: ServerSupervisor, didChange state: SupervisorState)
    /// The server is ready. The bootstrap secret is handed over exactly once.
    func supervisor(_ supervisor: ServerSupervisor, serverReady ready: ServerReady, bootstrapSecret: Redacted<String>, generation: Int)
    func supervisor(_ supervisor: ServerSupervisor, badge count: Int)
    func supervisor(_ supervisor: ServerSupervisor, notifyTitle title: String, body: String)
    func supervisor(_ supervisor: ServerSupervisor, launchedProcess pid: Int32)
    func supervisorShouldClearPreferredPort(_ supervisor: ServerSupervisor)
}

@MainActor
public protocol SupervisorScheduler: AnyObject {
    func schedule(after delay: Duration, _ action: @escaping @MainActor () -> Void)
}

/// Main-queue timers.
@MainActor
public final class DispatchSupervisorScheduler: SupervisorScheduler {
    public init() {}
    public func schedule(after delay: Duration, _ action: @escaping @MainActor () -> Void) {
        let seconds = Double(delay.components.seconds) + Double(delay.components.attoseconds) / 1e18
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { MainActor.assumeIsolated { action() } }
    }
}

/// Runs the `SupervisorCore` state machine against real (or fake) processes.
@MainActor
public final class ServerSupervisor {
    public weak var delegate: ServerSupervisorDelegate?
    public private(set) var stats = ProtocolStats()
    public var state: SupervisorState { core.state }
    public var generation: Int { core.generation }
    public private(set) var currentPID: Int32?

    private var core: SupervisorCore
    private let launcher: ServerProcessLauncher
    private let broker: SecretBroker
    private let scheduler: SupervisorScheduler
    private let prepareLaunch: @MainActor () throws -> LaunchRequest
    private let now: @MainActor () -> TimeInterval

    private var handles: [Int: any ServerProcessHandle] = [:]
    private var framers: [Int: LineFramer] = [:]
    private var bootstrapSecrets: [Int: Redacted<String>] = [:]
    private var queue: [SupervisorEvent] = []
    private var dispatching = false

    public init(
        launcher: ServerProcessLauncher,
        broker: SecretBroker,
        scheduler: SupervisorScheduler? = nil,
        policy: RestartPolicy = RestartPolicy(),
        timings: SupervisorTimings = SupervisorTimings(),
        now: @escaping @MainActor () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
        prepareLaunch: @escaping @MainActor () throws -> LaunchRequest
    ) {
        self.core = SupervisorCore(policy: policy, timings: timings)
        self.launcher = launcher
        self.broker = broker
        self.scheduler = scheduler ?? DispatchSupervisorScheduler()
        self.now = now
        self.prepareLaunch = prepareLaunch
    }

    public func start() { send(.start) }
    public func stop() { send(.stop) }
    public func restart() { send(.restart) }

    /// Called by the host when `/healthz` or the session exchange failed.
    public func reportPostReadyFailure(generation: Int, reason: String) {
        send(.postReadyFailed(generation: generation, reason: reason))
    }

    /// Last-resort cleanup from `applicationWillTerminate`: close every stdin
    /// (the server exits on EOF) and send SIGTERM. Does not wait.
    public func abandonAll() {
        for handle in handles.values {
            handle.closeStdin()
            handle.signal(SIGTERM)
        }
    }

    // MARK: Event loop

    func send(_ event: SupervisorEvent) {
        queue.append(event)
        guard !dispatching else { return }
        dispatching = true
        defer { dispatching = false }
        while !queue.isEmpty {
            let next = queue.removeFirst()
            let before = core.state
            let effects = core.handle(next, now: now())
            for effect in effects { perform(effect) }
            if core.state != before { delegate?.supervisor(self, didChange: core.state) }
            if case .running(let ready) = core.state, before != core.state, case .ready(let gen, _) = next {
                if let secret = bootstrapSecrets.removeValue(forKey: gen) {
                    delegate?.supervisor(self, serverReady: ready, bootstrapSecret: secret, generation: gen)
                }
            }
        }
    }

    private func perform(_ effect: SupervisorEffect) {
        switch effect {
        case .launch(let gen):
            launch(generation: gen)
        case .scheduleReadyTimeout(let gen, let after):
            scheduler.schedule(after: after) { [weak self] in self?.send(.readyTimeout(generation: gen)) }
        case .sendShutdown(let gen):
            if let line = try? ShellMessage.shutdown.encodedLine() { handles[gen]?.write(line) }
        case .closeStdin(let gen):
            handles[gen]?.closeStdin()
        case .signal(let gen, let sig):
            handles[gen]?.signal(sig)
        case .scheduleStopTimer(let gen, let stage, let after):
            scheduler.schedule(after: after) { [weak self] in self?.send(.stopTimerFired(generation: gen, stage: stage)) }
        case .scheduleRestart(let token, let after):
            scheduler.schedule(after: after) { [weak self] in self?.send(.restartTimerFired(token: token)) }
        case .clearPreferredPort:
            delegate?.supervisorShouldClearPreferredPort(self)
        }
    }

    private func launch(generation gen: Int) {
        do {
            let request = try prepareLaunch()
            let initLine = try ShellMessage.`init`(request.payload).encodedLine()
            let handle = try launcher.launch(request.spec) { [weak self] event in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self?.processEvent(event, generation: gen) }
                }
            }
            handles[gen] = handle
            framers[gen] = LineFramer(maxLineBytes: DesktopIPC.maxInboundLineBytes)
            bootstrapSecrets[gen] = request.payload.bootstrapSecret
            currentPID = handle.pid
            handle.write(initLine)
            delegate?.supervisor(self, launchedProcess: handle.pid)
            queue.append(.launched(generation: gen))
        } catch {
            queue.append(.launchFailed(generation: gen, reason: Self.describe(error)))
        }
    }

    static func describe(_ error: Error) -> String {
        if type(of: error) is NSError.Type { return (error as NSError).localizedDescription }
        return String(describing: error)
    }

    // MARK: Process events

    private func processEvent(_ event: ServerProcessEvent, generation gen: Int) {
        switch event {
        case .stdout(let data):
            guard var framer = framers[gen] else { return }
            let frames = framer.append(data)
            framers[gen] = framer
            for frame in frames { handleFrame(frame, generation: gen) }
        case .exited(let exit):
            if var framer = framers[gen] {
                for frame in framer.finish() { handleFrame(frame, generation: gen) }
            }
            framers[gen] = nil
            handles[gen] = nil
            bootstrapSecrets[gen] = nil
            if gen == core.generation { currentPID = nil }
            send(.exited(generation: gen, exit))
        }
    }

    private func handleFrame(_ frame: LineFramer.Frame, generation gen: Int) {
        switch frame {
        case .oversized: stats.oversized += 1
        case .truncatedAtEOF: stats.truncated += 1
        case .line(let line):
            switch ServerMessageDecoder.decode(line) {
            case .failure(.malformed): stats.malformed += 1
            case .failure(.invalid): stats.invalid += 1
            case .success(let message): handleMessage(message, generation: gen)
            }
        }
    }

    private func handleMessage(_ message: ServerMessage, generation gen: Int) {
        guard gen == core.generation else {
            stats.outOfState += 1
            return
        }
        switch message {
        case .ready(_, let port, let origin, let version):
            guard case .starting = core.state else {
                stats.outOfState += 1
                return
            }
            if let trusted = Origin.trustedLoopback(origin, expectedPort: port) {
                send(.ready(generation: gen, ServerReady(port: port, origin: trusted, serverVersion: version)))
            } else {
                send(.readyInvalid(generation: gen, reason: "server reported a non-loopback origin"))
            }
        case .fatal(let code, let text):
            send(.fatal(generation: gen, code: code, message: Self.displaySafe(text)))
        case .secretGet(let id, let key):
            answer(.get(id: id, key: key), generation: gen)
        case .secretSet(let id, let key, let value):
            answer(.set(id: id, key: key, value: value), generation: gen)
        case .secretDelete(let id, let key):
            answer(.delete(id: id, key: key), generation: gen)
        case .badge(let count):
            delegate?.supervisor(self, badge: count)
        case .notify(let title, let body):
            delegate?.supervisor(self, notifyTitle: title, body: body)
        case .unknown:
            stats.unknownType += 1
        }
    }

    private func answer(_ request: SecretBroker.Request, generation gen: Int) {
        switch core.state {
        case .starting, .running: break
        default:
            stats.outOfState += 1
            return
        }
        guard let handle = handles[gen] else { return }
        stats.secretRequests += 1
        broker.handleAsync(request) { reply in
            if let line = try? reply.encodedLine() { handle.write(line) }
        }
    }

    static func displaySafe(_ text: String) -> String {
        let clean = String(String.UnicodeScalarView(text.unicodeScalars.filter { !$0.properties.generalCategory.isControlOrFormat }))
        return String(clean.prefix(500))
    }
}
