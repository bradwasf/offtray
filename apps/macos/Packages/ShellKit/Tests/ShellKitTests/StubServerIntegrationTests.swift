import Foundation
import XCTest

@testable import ShellKit

/// Runs the real supervisor, real process launcher and real session
/// handshake against `apps/macos/dev/stub-server.mjs`. Needs a Node binary
/// (SHM_TEST_NODE or a standard install path); skipped otherwise.
@MainActor
final class StubServerIntegrationTests: XCTestCase {
    var tmp: TempDir!
    var layout: DataLayout!
    var delegate: RecordingDelegate!
    var store: InMemorySecretStore!
    var supervisor: ServerSupervisor?

    override func tearDown() async throws {
        if let s = supervisor, s.state.isActive {
            s.stop()
            let deadline = Date().addingTimeInterval(10)
            while s.state.isActive, Date() < deadline { try? await Task.sleep(for: .milliseconds(20)) }
        }
        supervisor = nil
        // XCTest keeps test case instances alive; release the temp dir now.
        tmp = nil
        layout = nil
    }

    func makeSupervisor(extraArguments: [String] = [], timings: SupervisorTimings = SupervisorTimings(readyTimeout: .seconds(10)), maxRestarts: Int = 3) throws -> ServerSupervisor {
        guard let node = NodeLocator.find() else { throw XCTSkip("No Node binary found; set SHM_TEST_NODE") }
        tmp = try TempDir()
        layout = DataLayout(root: tmp.url.appendingPathComponent("data"))
        try layout.prepare()
        let web = tmp.url.appendingPathComponent("web")
        try FileManager.default.createDirectory(at: web, withIntermediateDirectories: true)
        let log = try RotatingLogWriter(fileURL: layout.serverLogURL)
        delegate = RecordingDelegate()
        store = InMemorySecretStore()
        let spec = ServerLaunchSpec(
            executable: node, arguments: [Repo.stubServer.path, LaunchResolver.modeArgument] + extraArguments,
            workingDirectory: Repo.stubServer.deletingLastPathComponent(),
            environment: LaunchResolver.minimalEnvironment(home: tmp.url.path, temporaryDirectory: tmp.url.path, development: true),
            webRoot: web)
        let dataDir = layout.root.path
        let keyProvider = DatabaseKeyProvider(store: store)
        let s = ServerSupervisor(
            launcher: FoundationProcessLauncher(stderrLog: log), broker: SecretBroker(store: store),
            policy: RestartPolicy(baseDelay: .milliseconds(100), maxRestarts: maxRestarts), timings: timings
        ) {
            LaunchRequest(
                spec: spec,
                payload: InitPayload(
                    dataDir: dataDir, webRoot: web.path, databaseKey: try keyProvider.loadOrCreate().key,
                    bootstrapSecret: try SecureRandom.bootstrapSecret(), preferredPort: 0, demo: true))
        }
        s.delegate = delegate
        supervisor = s
        return s
    }

    private func waitForRunning(_ s: ServerSupervisor, readies: Int = 1) async -> ServerReady? {
        await waitUntil(timeout: 15) { self.delegate.readies.count >= readies }
        if case .running(let r) = s.state { return r }
        XCTFail("not running: \(s.state)")
        return nil
    }

    func testFullHandshakeSecretsAndGracefulShutdown() async throws {
        let s = try makeSupervisor()
        s.start()
        guard let ready = await waitForRunning(s), let grant = delegate.readies.first else { return }
        XCTAssertEqual(ready.serverVersion, "0.0.0-stub")
        let pid = try XCTUnwrap(s.currentPID)

        let handshake = SessionHandshake(origin: ready.origin)
        try await handshake.checkHealth()
        let session = try await handshake.exchange(bootstrapSecret: Redacted(grant.1), deviceName: "This Mac")
        XCTAssertEqual(session.cookie.name, "shm_session")
        XCTAssertTrue(session.cookie.isHTTPOnly)
        XCTAssertEqual(session.summary.kind, "desktop")
        XCTAssertTrue(session.summary.demo)

        // The bootstrap secret is single use.
        do {
            _ = try await handshake.exchange(bootstrapSecret: Redacted(grant.1), deviceName: "This Mac")
            XCTFail("second exchange accepted")
        } catch let e as SessionHandshakeError {
            XCTAssertEqual(e, .exchangeFailed("HTTP 401"))
        }

        // Session route: 401 without cookie, 200 with it. Wrong Host: 421.
        let plain = URLSession(configuration: .ephemeral)
        let sessionURL = URL(string: ready.origin.serialized + ServerAPI.sessionPath)!
        var (_, response) = try await plain.data(from: sessionURL)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 401)
        var withCookie = URLRequest(url: sessionURL)
        withCookie.setValue("shm_session=\(session.cookie.value)", forHTTPHeaderField: "Cookie")
        (_, response) = try await plain.data(for: withCookie)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 200)
        (_, response) = try await plain.data(from: URL(string: "http://localhost:\(ready.port)/healthz")!)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 421, "Host header validated")

        // The stub's secret self-test round-trips through the broker; the
        // invalid-key request is dropped without a reply.
        var selftest: [String: Any] = [:]
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            (selftest, _) = try await fetchJSON(plain, withCookie, path: "/api/v1/stub/selftest")
            if selftest["invalidKeyIgnored"] as? String != "pending" { break }
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertEqual(selftest["secrets"] as? String, "ok")
        XCTAssertEqual(selftest["invalidKeyIgnored"] as? String, "ok")
        let initInfo = try XCTUnwrap(selftest["init"] as? [String: Any])
        XCTAssertEqual(initInfo["dataDirMode"] as? String, "700")
        XCTAssertEqual(initInfo["databaseKeyBytes"] as? Int, 32)
        XCTAssertEqual(initInfo["bootstrapSecretLength"] as? Int, 43)
        // CoreFoundation inside the child adds __CF_USER_TEXT_ENCODING to its
        // own environment at startup; everything else came from the shell.
        let envKeys = Set(initInfo["envKeys"] as? [String] ?? []).subtracting(["__CF_USER_TEXT_ENCODING"])
        XCTAssertEqual(envKeys, ["HOME", "NODE_ENV", "PATH", "TMPDIR"], "environment is not inherited")
        XCTAssertEqual(store.count, 1, "only the database key remains; the self-test secret was deleted")
        XCTAssertEqual(s.stats.unknownType, 1, "stub.hello ignored")
        XCTAssertEqual(delegate.badges, [3])

        s.stop()
        await waitUntil { s.state == .stopped }
        XCTAssertFalse(DarwinProcessInspector().isAlive(pid) && DarwinProcessInspector().startTime(of: pid) != nil, "server exited")
        let log = try String(contentsOf: layout.serverLogURL, encoding: .utf8)
        XCTAssertTrue(log.contains("shutting down (shutdown message)"))
        XCTAssertFalse(log.contains(grant.1), "bootstrap secret never logged")
        XCTAssertFalse(log.contains(session.cookie.value), "cookie never logged")
    }

    private func fetchJSON(_ session: URLSession, _ base: URLRequest, path: String) async throws -> ([String: Any], Int) {
        var request = base
        request.url = URL(string: path, relativeTo: base.url)!.absoluteURL
        let (data, response) = try await session.data(for: request)
        return ((try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:], (response as? HTTPURLResponse)?.statusCode ?? 0)
    }

    func testCrashIsRestartedWithAFreshBootstrapSecret() async throws {
        let s = try makeSupervisor()
        s.start()
        guard await waitForRunning(s) != nil else { return }
        let pid = try XCTUnwrap(s.currentPID)
        kill(pid, SIGKILL)
        await waitUntil { if case .restarting = s.state { return true } else { return self.delegate.readies.count > 1 } }
        guard let second = await waitForRunning(s, readies: 2) else { return }
        XCTAssertNotEqual(delegate.readies[0].1, delegate.readies[1].1)
        XCTAssertNotEqual(try XCTUnwrap(s.currentPID), pid)
        let grant = try await SessionHandshake(origin: second.origin).exchange(bootstrapSecret: Redacted(delegate.readies[1].1), deviceName: "This Mac")
        XCTAssertFalse(grant.cookie.value.isEmpty)
    }

    func testStdinEOFStopsTheServer() async throws {
        let s = try makeSupervisor()
        s.start()
        guard await waitForRunning(s) != nil else { return }
        let pid = try XCTUnwrap(s.currentPID)
        s.abandonAll()  // closes stdin (and sends SIGTERM)
        await waitUntil { if case .restarting = s.state { return true } else { return false } }
        XCTAssertNil(DarwinProcessInspector().startTime(of: pid))
        s.stop()
    }

    /// Force-quit: when the parent dies (SIGKILL, no cleanup at all) the
    /// kernel closes the pipe, the server sees stdin EOF and exits.
    func testServerExitsWhenItsParentIsKilled() async throws {
        guard let node = NodeLocator.find() else { throw XCTSkip("No Node binary found; set SHM_TEST_NODE") }
        let tmp = try TempDir()
        let script = """
            const { spawn } = require('node:child_process');
            const child = spawn(process.execPath, [process.argv[1], '--mode=desktop-host'], { stdio: ['pipe', 'pipe', 'ignore'], env: {} });
            child.stdout.on('data', (d) => { if (String(d).includes('"ready"')) process.stdout.write('child ' + child.pid + '\\n'); });
            child.stdin.write(JSON.stringify({ type: 'init', protocol: 1, dataDir: process.argv[2], webRoot: process.argv[2],
              databaseKey: 'A'.repeat(43) + '=', bootstrapSecret: 'b'.repeat(43), preferredPort: 0, demo: true }) + '\\n');
            setInterval(() => {}, 1000);
            """
        let parent = Process()
        parent.executableURL = node
        parent.arguments = ["-e", script, Repo.stubServer.path, tmp.url.path]
        parent.environment = [:]
        let out = Pipe()
        parent.standardOutput = out
        try parent.run()
        defer { if parent.isRunning { kill(parent.processIdentifier, SIGKILL) } }

        var line = ""
        let deadline = Date().addingTimeInterval(10)
        while !line.contains("\n"), Date() < deadline {
            let chunk = out.fileHandleForReading.availableData
            if chunk.isEmpty { break }
            line += String(decoding: chunk, as: UTF8.self)
        }
        let childPID = try XCTUnwrap(Int32(line.split(separator: " ").last?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""))
        let inspector = DarwinProcessInspector()
        XCTAssertNotNil(inspector.startTime(of: childPID))

        kill(parent.processIdentifier, SIGKILL)
        parent.waitUntilExit()
        await waitUntil(timeout: 5) { inspector.startTime(of: childPID) == nil }
        if inspector.startTime(of: childPID) != nil { kill(childPID, SIGKILL) }
    }

    func testProtocolNoiseFromARealProcess() async throws {
        let s = try makeSupervisor(extraArguments: ["--protocol-noise"])
        s.start()
        guard await waitForRunning(s) != nil else { return }
        XCTAssertEqual(s.stats.malformed, 1)
        // negative badge, the noise's invalid key, and the self-test's invalid key
        await waitUntil { s.stats.invalid >= 3 }
        XCTAssertEqual(s.stats.invalid, 3)
        XCTAssertEqual(s.stats.oversized, 1)
        XCTAssertEqual(s.stats.unknownType, 2)  // stub.unknown + stub.hello
    }

    func testFatalIsReportedAndNotRetried() async throws {
        let s = try makeSupervisor(extraArguments: ["--fatal=database_key_rejected"])
        s.start()
        await waitUntil { if case .crashed = s.state { return true } else { return false } }
        XCTAssertEqual(s.state, .crashed(.fatal(.databaseKeyRejected, "Stub configured to fail.")))
    }

    func testReadyTimeoutAndCrashLoopCap() async throws {
        let s = try makeSupervisor(extraArguments: ["--no-ready"], timings: SupervisorTimings(readyTimeout: .milliseconds(600), termGrace: .seconds(2)), maxRestarts: 1)
        s.start()
        await waitUntil(timeout: 20) { if case .crashed = s.state { return true } else { return false } }
        guard case .crashed(.crashLoop(let crashes, _, let reason)) = s.state else { return XCTFail("\(s.state)") }
        XCTAssertEqual(crashes, 2)
        XCTAssertEqual(reason, "no ready message in time")
    }

    func testStopEscalatesToSIGKILLForAnUnresponsiveServer() async throws {
        let s = try makeSupervisor(
            extraArguments: ["--ignore-shutdown"],
            timings: SupervisorTimings(readyTimeout: .seconds(10), shutdownGrace: .milliseconds(300), termGrace: .milliseconds(300), killGrace: .seconds(2)))
        s.start()
        guard await waitForRunning(s) != nil else { return }
        let started = Date()
        s.stop()
        await waitUntil { s.state == .stopped }
        XCTAssertGreaterThan(Date().timeIntervalSince(started), 0.5, "went through shutdown and SIGTERM first")
        let log = try String(contentsOf: layout.serverLogURL, encoding: .utf8)
        XCTAssertTrue(log.contains("shutdown ignored"))
        XCTAssertTrue(log.contains("SIGTERM ignored"))
    }
}
