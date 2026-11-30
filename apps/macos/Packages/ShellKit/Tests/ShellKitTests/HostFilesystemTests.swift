import Foundation
import XCTest

@testable import ShellKit

final class DataLayoutTests: XCTestCase {
    func testPrepareCreatesPrivateDirectories() throws {
        let tmp = try TempDir()
        let layout = DataLayout(root: tmp.url.appendingPathComponent("org.example.Mail"))
        try layout.prepare()
        for dir in [layout.root, layout.shellDirectory, layout.logsDirectory] {
            XCTAssertEqual(layout.permissions(of: dir), 0o700, dir.lastPathComponent)
        }
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: layout.root.path)
        try layout.prepare()
        XCTAssertEqual(layout.permissions(of: layout.root), 0o700, "loosened permissions are tightened")
    }

    func testShellStateRoundTrip() throws {
        let tmp = try TempDir()
        let url = tmp.url.appendingPathComponent("state.json")
        XCTAssertEqual(ShellState.load(from: url), ShellState(preferredPort: 0))
        try ShellState(preferredPort: 4321).save(to: url)
        XCTAssertEqual(ShellState.load(from: url).preferredPort, 4321)
        XCTAssertEqual(DataLayout(root: tmp.url).permissions(of: url), 0o600)
        try Data(#"{"preferredPort":99999}"#.utf8).write(to: url)
        XCTAssertEqual(ShellState.load(from: url).preferredPort, 0, "out-of-range port ignored")
    }
}

final class InstanceLockTests: XCTestCase {
    func testExclusive() throws {
        let tmp = try TempDir()
        let url = tmp.url.appendingPathComponent("instance.lock")
        let first = try InstanceLock.acquire(at: url)
        XCTAssertThrowsError(try InstanceLock.acquire(at: url)) { XCTAssertEqual($0 as? InstanceLock.Failure, .alreadyLocked) }
        first.release()
        let second = try InstanceLock.acquire(at: url)
        second.release()
    }
}

final class StaleServerReaperTests: XCTestCase {
    final class FakeInspector: ProcessInspector, @unchecked Sendable {
        let lock = NSLock()
        var processes: [Int32: (Int64, Int64)] = [:]
        var ignoresTerm = false
        var signals: [(Int32, Int32)] = []
        func startTime(of pid: Int32) -> (seconds: Int64, microseconds: Int64)? { lock.withLock { processes[pid].map { ($0.0, $0.1) } } }
        func isAlive(_ pid: Int32) -> Bool { lock.withLock { processes[pid] != nil } }
        func signal(_ pid: Int32, _ signal: Int32) -> Bool {
            lock.withLock {
                signals.append((pid, signal))
                if signal == SIGKILL || (signal == SIGTERM && !ignoresTerm) { processes[pid] = nil }
            }
            return true
        }
    }

    private func reaper(_ inspector: FakeInspector) -> StaleServerReaper {
        StaleServerReaper(inspector: inspector, termWait: .milliseconds(100), killWait: .milliseconds(100), pollInterval: .milliseconds(10))
    }

    func testOutcomes() throws {
        let tmp = try TempDir()
        let url = tmp.url.appendingPathComponent("server.pid")
        let inspector = FakeInspector()
        XCTAssertEqual(reaper(inspector).reap(recordAt: url), .noRecord)

        try ServerPidRecord(pid: 500, startSeconds: 10, startMicroseconds: 5).save(to: url)
        XCTAssertEqual(reaper(inspector).reap(recordAt: url), .notRunning)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path), "record removed")

        // pid reused by an unrelated process: never signalled.
        inspector.processes[500] = (99, 0)
        try ServerPidRecord(pid: 500, startSeconds: 10, startMicroseconds: 5).save(to: url)
        XCTAssertEqual(reaper(inspector).reap(recordAt: url), .pidReused)
        XCTAssertTrue(inspector.signals.isEmpty)

        inspector.processes[500] = (10, 5)
        try ServerPidRecord(pid: 500, startSeconds: 10, startMicroseconds: 5).save(to: url)
        XCTAssertEqual(reaper(inspector).reap(recordAt: url), .terminated)

        inspector.processes[500] = (10, 5)
        inspector.ignoresTerm = true
        try ServerPidRecord(pid: 500, startSeconds: 10, startMicroseconds: 5).save(to: url)
        XCTAssertEqual(reaper(inspector).reap(recordAt: url), .killed)
        XCTAssertEqual(inspector.signals.suffix(2).map(\.1), [SIGTERM, SIGKILL])
    }

    func testReapsARealOrphanedChild() throws {
        let tmp = try TempDir()
        let url = tmp.url.appendingPathComponent("server.pid")
        let child = Process()
        child.executableURL = URL(fileURLWithPath: "/bin/sleep")
        child.arguments = ["30"]
        child.environment = [:]
        try child.run()
        defer { if child.isRunning { kill(child.processIdentifier, SIGKILL) } }
        let inspector = DarwinProcessInspector()
        let start = try XCTUnwrap(inspector.startTime(of: child.processIdentifier))
        try ServerPidRecord(pid: child.processIdentifier, startSeconds: start.seconds, startMicroseconds: start.microseconds).save(to: url)
        XCTAssertEqual(StaleServerReaper(termWait: .seconds(2)).reap(recordAt: url), .terminated)
        child.waitUntilExit()
        XCTAssertEqual(child.terminationReason, .uncaughtSignal)
    }
}

final class RotatingLogWriterTests: XCTestCase {
    func testRotationAndCap() throws {
        let tmp = try TempDir()
        let url = tmp.url.appendingPathComponent("server.log")
        let log = try RotatingLogWriter(fileURL: url, maxBytes: 100, maxFiles: 3)
        for i in 0..<10 { log.write(Data(String(repeating: "\(i)", count: 40).utf8)) }
        log.write(Data(repeating: 0x5A, count: 500))  // single oversize chunk is truncated to the cap
        log.close()
        let fm = FileManager.default
        XCTAssertTrue(fm.fileExists(atPath: url.path))
        XCTAssertTrue(fm.fileExists(atPath: url.path + ".1"))
        XCTAssertTrue(fm.fileExists(atPath: url.path + ".2"))
        XCTAssertFalse(fm.fileExists(atPath: url.path + ".3"))
        for path in [url.path, url.path + ".1", url.path + ".2"] {
            let size = try XCTUnwrap(fm.attributesOfItem(atPath: path)[.size] as? NSNumber).intValue
            XCTAssertLessThanOrEqual(size, 100, path)
        }
        XCTAssertEqual(DataLayout(root: tmp.url).permissions(of: url), 0o600)
        XCTAssertEqual(try Data(contentsOf: url), Data(repeating: 0x5A, count: 100))
    }
}

final class LaunchResolverTests: XCTestCase {
    let bundle = BundleLayout(contentsURL: URL(fileURLWithPath: "/Applications/Mail.app/Contents"))

    func testReleaseLayoutAndMinimalEnvironment() throws {
        let spec = try LaunchResolver.resolve(
            bundle: bundle, environment: ["SHM_DEV_NODE": "/opt/node", "PATH": "/evil", "NODE_OPTIONS": "--require /evil.js"],
            allowDeveloperOverrides: false, home: "/home", temporaryDirectory: "/tmp/x", fileExists: { _ in true })
        XCTAssertEqual(spec.executable.path, "/Applications/Mail.app/Contents/Helpers/node")
        XCTAssertEqual(spec.arguments, ["/Applications/Mail.app/Contents/Resources/server/server.mjs", "--mode=desktop-host"])
        XCTAssertEqual(spec.workingDirectory.path, "/Applications/Mail.app/Contents/Resources/server")
        XCTAssertEqual(spec.webRoot.path, "/Applications/Mail.app/Contents/Resources/web")
        XCTAssertEqual(spec.environment, ["PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": "/home", "TMPDIR": "/tmp/x", "NODE_ENV": "production"])
        for arg in spec.arguments { XCTAssertFalse(arg.contains("secret") || arg.contains("key")) }
    }

    func testDeveloperOverrides() throws {
        let env = ["SHM_DEV_NODE": "/opt/node", "SHM_DEV_SERVER_ENTRY": "/repo/dev/stub-server.mjs", "SHM_DEV_WEB_ROOT": "/repo/web"]
        let spec = try LaunchResolver.resolve(bundle: bundle, environment: env, allowDeveloperOverrides: true, home: "/h", temporaryDirectory: "/t", fileExists: { _ in true })
        XCTAssertEqual(spec.executable.path, "/opt/node")
        XCTAssertEqual(spec.arguments.first, "/repo/dev/stub-server.mjs")
        XCTAssertEqual(spec.environment["NODE_ENV"], "development")
        XCTAssertThrowsError(
            try LaunchResolver.resolve(bundle: bundle, environment: ["SHM_DEV_NODE": "node"], allowDeveloperOverrides: true, home: "/h", temporaryDirectory: "/t", fileExists: { _ in true }))
    }

    func testMissingBundledFiles() {
        XCTAssertThrowsError(
            try LaunchResolver.resolve(bundle: bundle, environment: [:], allowDeveloperOverrides: false, home: "/h", temporaryDirectory: "/t", fileExists: { !$0.path.hasSuffix("/node") })
        ) { XCTAssertEqual($0 as? LaunchResolver.Failure, .missing("server runtime")) }
    }
}

final class SessionParsingTests: XCTestCase {
    func testHealth() {
        XCTAssertTrue(SessionParsing.isHealthy(status: 200, body: Data(#"{"status":"ok"}"#.utf8)))
        XCTAssertFalse(SessionParsing.isHealthy(status: 500, body: Data(#"{"status":"ok"}"#.utf8)))
        XCTAssertFalse(SessionParsing.isHealthy(status: 200, body: Data(#"{"status":"ok","db":"x"}"#.utf8)))
        XCTAssertFalse(SessionParsing.isHealthy(status: 200, body: Data("ok".utf8)))
    }

    func testCookieExtraction() {
        let o = trustedOrigin
        let c = SessionParsing.sessionCookie(setCookieHeaders: ["shm_session=abc; Path=/; HttpOnly; SameSite=Strict"], origin: o)
        XCTAssertEqual(c?.value, "abc")
        XCTAssertEqual(c?.isHTTPOnly, true)
        XCTAssertEqual(c?.sameSitePolicy, .sameSiteStrict)
        XCTAssertNil(SessionParsing.sessionCookie(setCookieHeaders: ["other=abc; Path=/"], origin: o))
        XCTAssertNil(SessionParsing.sessionCookie(setCookieHeaders: ["shm_session=; Path=/"], origin: o))
        XCTAssertNil(SessionParsing.sessionCookie(setCookieHeaders: ["shm_session=abc; Domain=example.com; Path=/"], origin: o))
        XCTAssertNil(SessionParsing.sessionCookie(setCookieHeaders: [], origin: o))
    }

    func testSummary() {
        let good = #"{"sessionId":"s","deviceName":"d","kind":"desktop","csrfToken":"c","expiresAt":"2026-01-01T00:00:00.000Z","serverVersion":"1","apiVersion":"v1","mode":"desktop-host","demo":true}"#
        XCTAssertEqual(SessionParsing.sessionSummary(Data(good.utf8))?.demo, true)
        XCTAssertNil(SessionParsing.sessionSummary(Data(good.replacingOccurrences(of: "\"desktop\"", with: "\"browser\"").utf8)))
        XCTAssertNil(SessionParsing.sessionSummary(Data("{}".utf8)))
    }
}
