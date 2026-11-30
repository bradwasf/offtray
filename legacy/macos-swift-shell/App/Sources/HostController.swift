import AppKit
import OSLog
import ShellKit

/// Where the web UI gets shown. Implemented by the main window.
@MainActor
protocol WebHost: AnyObject {
    /// Installs the session cookie, loads the origin and returns once the
    /// main frame finished loading.
    func presentApp(origin: Origin, cookie: HTTPCookie) async throws
    func tearDownWebApp()
}

/// Owns the server lifecycle in host mode: data directory, single-instance
/// lock, database key, supervisor, and the post-ready session handshake.
@MainActor
final class HostController: ObservableObject, ServerSupervisorDelegate {
    enum Phase: Equatable {
        case idle
        case welcome
        case starting(String)
        case ready
        case stopped
        case failed(Failure)
    }

    struct Failure: Equatable {
        var title: String
        var message: String
    }

    @Published private(set) var phase: Phase = .idle
    @Published private(set) var serverState: SupervisorState = .idle
    @Published private(set) var ready: ServerReady?
    @Published private(set) var runningSince: Date?
    @Published private(set) var session: SessionSummary?

    let env: AppEnvironment
    let settings: AppSettings
    weak var webHost: WebHost?
    var onBadge: ((Int) -> Void)?
    var onNotify: ((String, String) -> Void)?
    /// Smoke-test hook: the handshake completed and the page loaded.
    var onAppPresented: ((ServerReady) -> Void)?

    private let log = Logger(subsystem: Bundle.main.bundleIdentifier ?? "shell", category: "host")
    private lazy var supervisor: ServerSupervisor = makeSupervisor()
    private var lock: InstanceLock?
    private let logSink = LogSinkBox()
    private var stopWaiters: [() -> Void] = []
    private var handshake: Task<Void, Never>?

    init(env: AppEnvironment, settings: AppSettings) {
        self.env = env
        self.settings = settings
    }

    var logFileURL: URL { env.layout.serverLogURL }
    var dataDirectoryURL: URL { env.layout.root }
    var protocolStats: ProtocolStats { supervisor.stats }
    var serverPID: Int32? { supervisor.currentPID }

    // MARK: Lifecycle

    func begin() {
        if settings.firstRunCompleted {
            startServer()
        } else {
            phase = .welcome
        }
    }

    /// First run: create the data directory and database key, then start.
    func completeWelcome(demo: Bool) {
        settings.demoMode = demo
        settings.firstRunCompleted = true
        startServer()
    }

    private var startPending = false

    func startServer() {
        guard !supervisor.state.isActive, !startPending else { return }
        do {
            try env.layout.prepare()
            if lock == nil { lock = try InstanceLock.acquire(at: env.layout.lockURL) }
            if logSink.current == nil { logSink.set(try RotatingLogWriter(fileURL: env.layout.serverLogURL)) }
        } catch InstanceLock.Failure.alreadyLocked {
            fail("Already running", "Another copy of \(env.identity.displayName) is already hosting this data. Quit it first.")
            return
        } catch {
            fail("The data folder could not be prepared", (error as NSError).localizedDescription)
            return
        }
        phase = .starting("Starting your mail server…")
        let pidURL = env.layout.pidURL
        startPending = true
        Task {
            defer { startPending = false }
            // A server left behind by a crashed shell must not keep running
            // beside the new one.
            let outcome = await Task.detached { StaleServerReaper().reap(recordAt: pidURL) }.value
            if outcome != .noRecord { log.notice("stale server check: \(String(describing: outcome), privacy: .public)") }
            supervisor.start()
        }
    }

    func stopServer(then completion: (() -> Void)? = nil) {
        handshake?.cancel()
        if supervisor.state.isActive {
            if let completion { stopWaiters.append(completion) }
            supervisor.stop()
        } else {
            supervisor.stop()
            completion?()
        }
    }

    func restartServer() {
        handshake?.cancel()
        if supervisor.state.isActive {
            supervisor.restart()
        } else {
            startServer()
        }
    }

    /// Last resort from applicationWillTerminate: stdin EOF + SIGTERM.
    func abandonServer() {
        supervisor.abandonAll()
    }

    // MARK: Uninstall helpers

    /// Stops the server, deletes the data directory and this app's Keychain
    /// items (database key and stored provider credentials). Mail on the
    /// providers is not touched.
    func deleteLocalData(completion: @escaping (Error?) -> Void) {
        stopServer { [self] in
            do {
                lock?.release()
                lock = nil
                logSink.current?.close()
                logSink.set(nil)
                if FileManager.default.fileExists(atPath: env.layout.root.path) {
                    try FileManager.default.removeItem(at: env.layout.root)
                }
                try env.databaseStore.deleteAll()
                try env.secretsStore.deleteAll()
                settings.firstRunCompleted = false
                ready = nil
                phase = .welcome
                completion(nil)
            } catch {
                completion(error)
            }
        }
    }

    /// Smoke cleanup: remove the test Keychain items and the temp data dir.
    func smokeCleanup() -> (keychainItemsRemoved: Int, dataRemoved: Bool, keyGone: Bool) {
        lock?.release()
        lock = nil
        logSink.current?.close()
        logSink.set(nil)
        let removed = ((try? env.databaseStore.deleteAll()) ?? 0) + ((try? env.secretsStore.deleteAll()) ?? 0)
        try? FileManager.default.removeItem(at: env.layout.root)
        let keyGone = ((try? DatabaseKeyProvider(store: env.databaseStore).exists()) ?? true) == false
        return (removed, !FileManager.default.fileExists(atPath: env.layout.root.path), keyGone)
    }

    // MARK: Supervisor

    private func makeSupervisor() -> ServerSupervisor {
        let s = ServerSupervisor(
            launcher: FoundationProcessLauncher(stderrSink: { [logSink] in logSink.write($0) }),
            broker: SecretBroker(store: env.secretsStore)
        ) { [unowned self] in try prepareLaunch() }
        s.delegate = self
        return s
    }

    private func prepareLaunch() throws -> LaunchRequest {
        let spec = try LaunchResolver.resolve(
            bundle: env.bundleLayout, environment: ProcessInfo.processInfo.environment,
            allowDeveloperOverrides: env.allowDeveloperOverrides, home: NSHomeDirectory(),
            temporaryDirectory: NSTemporaryDirectory())
        let key: Redacted<String>
        do {
            key = try DatabaseKeyProvider(store: env.databaseStore).loadOrCreate().key
        } catch let error as KeychainError {
            throw LaunchProblem("The database key could not be read from the Keychain. \(error.description)")
        } catch DatabaseKeyProvider.Failure.corruptKey {
            throw LaunchProblem("The database key in the Keychain is damaged. It was left untouched so your data is not lost.")
        }
        let state = ShellState.load(from: env.layout.stateURL)
        return LaunchRequest(
            spec: spec,
            payload: InitPayload(
                dataDir: env.layout.root.path, webRoot: spec.webRoot.path, databaseKey: key,
                bootstrapSecret: try SecureRandom.bootstrapSecret(), preferredPort: state.preferredPort, demo: settings.demoMode))
    }

    struct LaunchProblem: Error, CustomStringConvertible {
        let description: String
        init(_ description: String) { self.description = description }
    }

    private func fail(_ title: String, _ message: String) {
        phase = .failed(Failure(title: title, message: message))
    }

    func supervisor(_ supervisor: ServerSupervisor, didChange state: SupervisorState) {
        serverState = state
        switch state {
        case .idle:
            break
        case .starting(let attempt):
            ready = nil
            runningSince = nil
            phase = .starting(attempt == 0 ? "Starting your mail server…" : "Restarting your mail server…")
        case .running(let r):
            ready = r
            runningSince = Date()
        case .stopping:
            phase = .starting("Stopping your mail server…")
            webHost?.tearDownWebApp()
        case .restarting(_, let delay):
            ready = nil
            runningSince = nil
            removePidRecord()
            webHost?.tearDownWebApp()
            phase = .starting("The mail server stopped unexpectedly. Restarting in \(delay.formatted(.units(allowed: [.seconds, .milliseconds], width: .abbreviated)))…")
        case .stopped:
            ready = nil
            runningSince = nil
            removePidRecord()
            webHost?.tearDownWebApp()
            phase = .stopped
            resumeStopWaiters()
        case .crashed(let failure):
            ready = nil
            runningSince = nil
            removePidRecord()
            webHost?.tearDownWebApp()
            phase = .failed(Self.describe(failure))
            resumeStopWaiters()
        }
    }

    static func describe(_ failure: SupervisorFailure) -> Failure {
        switch failure {
        case .launchFailed(let why):
            return Failure(title: "The mail server could not be started", message: why)
        case .fatal(let code, let message):
            let title: String
            switch code {
            case .badInit: title = "The mail server rejected its configuration"
            case .databaseKeyRejected: title = "Your mail database could not be unlocked"
            case .migrationFailed: title = "Your mail database could not be upgraded"
            case .portUnavailable: title = "No local port was available for the mail server"
            case .internal: title = "The mail server hit an internal error"
            }
            return Failure(title: title, message: message.isEmpty ? "Details are in the server log." : message)
        case .crashLoop(let crashes, let lastExit, let reason):
            var message = "It stopped \(crashes) times in a few minutes"
            if let lastExit { message += " (last: \(lastExit))" }
            if let reason { message += "; \(reason)" }
            return Failure(title: "The mail server keeps stopping", message: message + ". Details are in the server log.")
        }
    }

    private func resumeStopWaiters() {
        let waiters = stopWaiters
        stopWaiters.removeAll()
        for w in waiters { w() }
    }

    func supervisor(_ supervisor: ServerSupervisor, serverReady ready: ServerReady, bootstrapSecret: Redacted<String>, generation: Int) {
        try? ShellState(preferredPort: ready.port).save(to: env.layout.stateURL)
        phase = .starting("Connecting…")
        handshake?.cancel()
        handshake = Task { [weak self] in
            guard let self else { return }
            do {
                let client = SessionHandshake(origin: ready.origin)
                try await client.checkHealth()
                // A generic device label: the real computer name is not needed.
                let grant = try await client.exchange(bootstrapSecret: bootstrapSecret, deviceName: "This Mac")
                try Task.checkCancellation()
                guard self.supervisor.generation == generation, case .running = self.supervisor.state else { return }
                guard let webHost = self.webHost else { return }
                try await webHost.presentApp(origin: ready.origin, cookie: grant.cookie)
                guard self.supervisor.generation == generation else { return }
                self.session = grant.summary
                self.phase = .ready
                self.onAppPresented?(ready)
            } catch is CancellationError {
                return
            } catch {
                self.log.error("post-ready handshake failed: \(String(describing: error), privacy: .public)")
                self.supervisor.reportPostReadyFailure(generation: generation, reason: String(describing: error))
            }
        }
    }

    func supervisor(_ supervisor: ServerSupervisor, badge count: Int) { onBadge?(count) }

    func supervisor(_ supervisor: ServerSupervisor, notifyTitle title: String, body: String) { onNotify?(title, body) }

    func supervisor(_ supervisor: ServerSupervisor, launchedProcess pid: Int32) {
        guard let start = DarwinProcessInspector().startTime(of: pid) else { return }
        try? ServerPidRecord(pid: pid, startSeconds: start.seconds, startMicroseconds: start.microseconds).save(to: env.layout.pidURL)
    }

    func supervisorShouldClearPreferredPort(_ supervisor: ServerSupervisor) {
        try? ShellState(preferredPort: 0).save(to: env.layout.stateURL)
    }

    private func removePidRecord() {
        try? FileManager.default.removeItem(at: env.layout.pidURL)
    }
}
