import Foundation
import XCTest

@testable import ShellKit

/// A fake process that records what the supervisor writes and lets the test
/// play the server's side.
final class FakeProcess: ServerProcessHandle, @unchecked Sendable {
    let pid: Int32
    private let lock = NSLock()
    private var _writes: [Data] = []
    private var _stdinClosed = false
    private var _signals: [Int32] = []
    let onEvent: @Sendable (ServerProcessEvent) -> Void

    init(pid: Int32, onEvent: @escaping @Sendable (ServerProcessEvent) -> Void) {
        self.pid = pid
        self.onEvent = onEvent
    }

    var writes: [Data] { lock.withLock { _writes } }
    var stdinClosed: Bool { lock.withLock { _stdinClosed } }
    var signals: [Int32] { lock.withLock { _signals } }
    var messages: [[String: Any]] {
        writes.compactMap { try? JSONSerialization.jsonObject(with: $0.dropLast()) as? [String: Any] }
    }

    func write(_ data: Data) { lock.withLock { _writes.append(data) } }
    func closeStdin() { lock.withLock { _stdinClosed = true } }
    func signal(_ signal: Int32) { lock.withLock { _signals.append(signal) } }

    func emit(_ line: String) { onEvent(.stdout(Data((line + "\n").utf8))) }
    func emitRaw(_ data: Data) { onEvent(.stdout(data)) }
    func exit(_ status: ProcessExit) { onEvent(.exited(status)) }
}

final class FakeLauncher: ServerProcessLauncher, @unchecked Sendable {
    private let lock = NSLock()
    private var _processes: [FakeProcess] = []
    var failNext: Error?
    var processes: [FakeProcess] { lock.withLock { _processes } }

    func launch(_ spec: ServerLaunchSpec, onEvent: @escaping @Sendable (ServerProcessEvent) -> Void) throws -> any ServerProcessHandle {
        try lock.withLock {
            if let e = failNext {
                failNext = nil
                throw e
            }
            let p = FakeProcess(pid: Int32(1000 + _processes.count), onEvent: onEvent)
            _processes.append(p)
            return p
        }
    }
}

@MainActor
final class ManualScheduler: SupervisorScheduler {
    private(set) var now: Double = 0
    private var items: [(due: Double, action: @MainActor () -> Void)] = []

    func schedule(after delay: Duration, _ action: @escaping @MainActor () -> Void) {
        let s = Double(delay.components.seconds) + Double(delay.components.attoseconds) / 1e18
        items.append((now + s, action))
    }

    func advance(by seconds: Double) {
        now += seconds
        while let index = items.indices.filter({ items[$0].due <= now }).min(by: { items[$0].due < items[$1].due }) {
            let item = items.remove(at: index)
            item.action()
        }
    }
}

@MainActor
final class RecordingDelegate: ServerSupervisorDelegate {
    var states: [SupervisorState] = []
    var readies: [(ServerReady, String, Int)] = []
    var badges: [Int] = []
    var notifications: [(String, String)] = []
    var pids: [Int32] = []
    var clearedPort = 0

    func supervisor(_ s: ServerSupervisor, didChange state: SupervisorState) { states.append(state) }
    func supervisor(_ s: ServerSupervisor, serverReady ready: ServerReady, bootstrapSecret: Redacted<String>, generation: Int) {
        readies.append((ready, bootstrapSecret.reveal, generation))
    }
    func supervisor(_ s: ServerSupervisor, badge count: Int) { badges.append(count) }
    func supervisor(_ s: ServerSupervisor, notifyTitle title: String, body: String) { notifications.append((title, body)) }
    func supervisor(_ s: ServerSupervisor, launchedProcess pid: Int32) { pids.append(pid) }
    func supervisorShouldClearPreferredPort(_ s: ServerSupervisor) { clearedPort += 1 }
}

@MainActor
final class ServerSupervisorTests: XCTestCase {
    var launcher: FakeLauncher!
    var scheduler: ManualScheduler!
    var delegate: RecordingDelegate!
    var store: InMemorySecretStore!
    var launches = 0

    func makeSupervisor(maxRestarts: Int = 3) -> ServerSupervisor {
        launcher = FakeLauncher()
        scheduler = ManualScheduler()
        delegate = RecordingDelegate()
        store = InMemorySecretStore()
        launches = 0
        let spec = ServerLaunchSpec(
            executable: URL(fileURLWithPath: "/fake/node"), arguments: ["/fake/server.mjs", LaunchResolver.modeArgument],
            workingDirectory: URL(fileURLWithPath: "/fake"), environment: [:], webRoot: URL(fileURLWithPath: "/fake/web"))
        let scheduler = self.scheduler!
        let s = ServerSupervisor(
            launcher: launcher, broker: SecretBroker(store: store), scheduler: scheduler,
            policy: RestartPolicy(baseDelay: .seconds(1), maxRestarts: maxRestarts, window: .seconds(60)),
            timings: SupervisorTimings(readyTimeout: .seconds(10), shutdownGrace: .seconds(5), termGrace: .seconds(3), killGrace: .seconds(2)),
            now: { scheduler.now }
        ) { [unowned self] in
            launches += 1
            return LaunchRequest(
                spec: spec,
                payload: InitPayload(
                    dataDir: "/data", webRoot: "/fake/web", databaseKey: Redacted(String(repeating: "K", count: 43) + "="),
                    bootstrapSecret: try SecureRandom.bootstrapSecret(), preferredPort: 0, demo: false))
        }
        s.delegate = delegate
        return s
    }

    func ready(_ p: FakeProcess, port: Int = 4100, origin: String? = nil) {
        p.emit(#"{"type":"ready","protocol":1,"port":\#(port),"origin":"\#(origin ?? "http://127.0.0.1:\(port)")","serverVersion":"t"}"#)
    }

    func testStartSendsInitAndReadyHandsOverSecretOnce() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        let initMsg = try XCTUnwrap(p.messages.first)
        XCTAssertEqual(initMsg["type"] as? String, "init")
        let secret = try XCTUnwrap(initMsg["bootstrapSecret"] as? String)
        XCTAssertEqual(delegate.pids, [1000])

        ready(p)
        ready(p)  // duplicate ready is out of state
        await drainMainQueue()
        XCTAssertEqual(s.state, .running(ServerReady(port: 4100, origin: Origin.trustedLoopback("http://127.0.0.1:4100", expectedPort: 4100)!, serverVersion: "t")))
        XCTAssertEqual(delegate.readies.count, 1)
        XCTAssertEqual(delegate.readies.first?.1, secret)
        XCTAssertEqual(s.stats.outOfState, 1)
    }

    func testProtocolNoiseIsCountedAndIgnored() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        p.emit("garbage")
        p.emit(#"{"type":"badge","count":-5}"#)
        p.emit(#"{"type":"unheard.of"}"#)
        p.emitRaw(Data(repeating: 0x41, count: DesktopIPC.maxInboundLineBytes + 10))
        p.emitRaw(Data("still the same line\n".utf8))
        ready(p)
        p.emit(#"{"type":"badge","count":4}"#)
        p.emit(#"{"type":"notify","title":"New mail","body":""}"#)
        await drainMainQueue()
        XCTAssertEqual(s.stats.malformed, 1)
        XCTAssertEqual(s.stats.invalid, 1)
        XCTAssertEqual(s.stats.unknownType, 1)
        XCTAssertEqual(s.stats.oversized, 1)
        XCTAssertEqual(delegate.badges, [4])
        XCTAssertEqual(delegate.notifications.first?.0, "New mail")
        if case .running = s.state {} else { XCTFail("framing did not recover: \(s.state)") }
    }

    func testSecretRequestsAreAnsweredThroughTheBroker() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        p.emit(#"{"type":"secret.set","id":1,"key":"imap/a","value":"pw"}"#)
        p.emit(#"{"type":"secret.get","id":2,"key":"imap/a"}"#)
        p.emit(#"{"type":"secret.get","id":3,"key":"../nope"}"#)
        p.emit(#"{"type":"secret.delete","id":4,"key":"imap/a"}"#)
        await drainMainQueue()
        await waitUntil { p.messages.count >= 4 }
        let replies = p.messages.dropFirst()
        XCTAssertEqual(replies.map { $0["id"] as? Int }, [1, 2, 4], "invalid key gets no reply")
        XCTAssertEqual(replies.map { $0["ok"] as? Bool }, [true, true, true])
        XCTAssertEqual(Array(replies)[1]["value"] as? String, "pw")
        XCTAssertEqual(store.count, 0)
        XCTAssertEqual(s.stats.invalid, 1)
        XCTAssertEqual(s.stats.secretRequests, 3)
    }

    func testCrashRestartsWithNewSecretThenGivesUp() async throws {
        let s = makeSupervisor(maxRestarts: 1)
        s.start()
        let first = try XCTUnwrap(launcher.processes.first)
        ready(first)
        await drainMainQueue()
        first.exit(.exited(1))
        await drainMainQueue()
        XCTAssertEqual(s.state, .restarting(attempt: 1, delay: .seconds(1)))
        scheduler.advance(by: 1)
        XCTAssertEqual(launcher.processes.count, 2)
        let second = launcher.processes[1]
        XCTAssertNotEqual(first.messages.first?["bootstrapSecret"] as? String, second.messages.first?["bootstrapSecret"] as? String)
        ready(second, port: 4200)
        await drainMainQueue()
        XCTAssertEqual(delegate.readies.count, 2)
        second.exit(.signaled(SIGSEGV))
        await drainMainQueue()
        guard case .crashed(.crashLoop(let crashes, let lastExit, _)) = s.state else { return XCTFail("\(s.state)") }
        XCTAssertEqual(crashes, 2)
        XCTAssertEqual(lastExit, .signaled(SIGSEGV))
    }

    func testGracefulStopAndEscalation() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        ready(p)
        await drainMainQueue()
        s.stop()
        XCTAssertEqual(p.messages.last?["type"] as? String, "shutdown")
        scheduler.advance(by: 5)
        XCTAssertTrue(p.stdinClosed)
        XCTAssertEqual(p.signals, [SIGTERM])
        scheduler.advance(by: 3)
        XCTAssertEqual(p.signals, [SIGTERM, SIGKILL])
        p.exit(.signaled(SIGKILL))
        await drainMainQueue()
        XCTAssertEqual(s.state, .stopped)
        XCTAssertNil(s.currentPID)
    }

    func testNonLoopbackReadyIsRejected() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        ready(p, port: 4100, origin: "http://evil.example:4100")
        await drainMainQueue()
        XCTAssertEqual(delegate.readies.count, 0)
        XCTAssertTrue(p.stdinClosed)
        XCTAssertEqual(p.signals, [SIGTERM])
        XCTAssertEqual(s.state, .starting(attempt: 0))
    }

    func testReadyTimeout() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        scheduler.advance(by: 10)
        XCTAssertEqual(p.signals, [SIGTERM])
        p.exit(.signaled(SIGTERM))
        await drainMainQueue()
        XCTAssertEqual(s.state, .restarting(attempt: 1, delay: .seconds(1)))
    }

    func testFatalPortUnavailableClearsPortAndRetries() async throws {
        let s = makeSupervisor()
        s.start()
        let p = try XCTUnwrap(launcher.processes.first)
        p.emit(#"{"type":"fatal","code":"port_unavailable","message":"Port\u0007 busy"}"#)
        p.exit(.exited(1))
        await drainMainQueue()
        XCTAssertEqual(delegate.clearedPort, 1)
        XCTAssertEqual(launcher.processes.count, 2)
        launcher.processes[1].emit(#"{"type":"fatal","code":"migration_failed","message":"Migration\nfailed"}"#)
        launcher.processes[1].exit(.exited(1))
        await drainMainQueue()
        XCTAssertEqual(s.state, .crashed(.fatal(.migrationFailed, "Migrationfailed")), "control characters stripped")
    }

    func testLaunchFailure() async {
        let s = makeSupervisor()
        launcher.failNext = LaunchResolver.Failure.missing("server runtime")
        s.start()
        guard case .crashed(.launchFailed(let why)) = s.state else { return XCTFail("\(s.state)") }
        XCTAssertTrue(why.contains("server runtime"))
    }

    func testAbandonAllClosesStdin() throws {
        let s = makeSupervisor()
        s.start()
        s.abandonAll()
        let p = try XCTUnwrap(launcher.processes.first)
        XCTAssertTrue(p.stdinClosed)
        XCTAssertEqual(p.signals, [SIGTERM])
    }
}
