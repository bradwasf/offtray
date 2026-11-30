import Darwin
import Foundation

/// An exclusive, non-blocking `flock` on a file in the data directory. Held
/// for the lifetime of the shell; released automatically by the kernel if the
/// shell dies. Opened with O_CLOEXEC so the server never inherits it.
public final class InstanceLock: @unchecked Sendable {
    public enum Failure: Error, Equatable {
        case alreadyLocked
        case io(Int32)
    }

    private let lock = NSLock()
    private var fd: Int32

    private init(fd: Int32) { self.fd = fd }

    public static func acquire(at url: URL) throws -> InstanceLock {
        let fd = open(url.path, O_RDWR | O_CREAT | O_CLOEXEC, 0o600)
        guard fd >= 0 else { throw Failure.io(errno) }
        if flock(fd, LOCK_EX | LOCK_NB) != 0 {
            let err = errno
            close(fd)
            throw err == EWOULDBLOCK ? Failure.alreadyLocked : Failure.io(err)
        }
        return InstanceLock(fd: fd)
    }

    public func release() {
        lock.withLock {
            guard fd >= 0 else { return }
            flock(fd, LOCK_UN)
            close(fd)
            fd = -1
        }
    }

    deinit { release() }
}

/// Identity of a server process, recorded so a later shell can recognise a
/// stale server left behind by a crash without risking a reused pid.
public struct ServerPidRecord: Codable, Equatable, Sendable {
    public var pid: Int32
    public var startSeconds: Int64
    public var startMicroseconds: Int64

    public init(pid: Int32, startSeconds: Int64, startMicroseconds: Int64) {
        self.pid = pid
        self.startSeconds = startSeconds
        self.startMicroseconds = startMicroseconds
    }

    public func save(to url: URL) throws {
        try JSONEncoder().encode(self).write(to: url, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }

    public static func load(from url: URL) -> ServerPidRecord? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(ServerPidRecord.self, from: data)
    }
}

public protocol ProcessInspector: Sendable {
    /// Start time of a live process, or nil if it does not exist / is not visible.
    func startTime(of pid: Int32) -> (seconds: Int64, microseconds: Int64)?
    func isAlive(_ pid: Int32) -> Bool
    @discardableResult func signal(_ pid: Int32, _ signal: Int32) -> Bool
}

public struct DarwinProcessInspector: ProcessInspector {
    public init() {}

    public func startTime(of pid: Int32) -> (seconds: Int64, microseconds: Int64)? {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size else { return nil }
        return (Int64(info.pbi_start_tvsec), Int64(info.pbi_start_tvusec))
    }

    public func isAlive(_ pid: Int32) -> Bool {
        kill(pid, 0) == 0 || errno == EPERM
    }

    public func signal(_ pid: Int32, _ signal: Int32) -> Bool { kill(pid, signal) == 0 }
}

/// Stops a server left running by a previous shell that crashed. Only a
/// process whose pid *and* start time match the record is signalled.
public struct StaleServerReaper: Sendable {
    public enum Outcome: Equatable, Sendable {
        case noRecord
        case notRunning
        /// The pid now belongs to a different process; it was left alone.
        case pidReused
        case terminated
        case killed
        case survived
    }

    public let inspector: ProcessInspector
    public var termWait: Duration
    public var killWait: Duration
    public var pollInterval: Duration

    public init(
        inspector: ProcessInspector = DarwinProcessInspector(), termWait: Duration = .seconds(3),
        killWait: Duration = .seconds(2), pollInterval: Duration = .milliseconds(50)
    ) {
        self.inspector = inspector
        self.termWait = termWait
        self.killWait = killWait
        self.pollInterval = pollInterval
    }

    /// Blocking; call off the main thread. Removes the record when done.
    public func reap(recordAt url: URL) -> Outcome {
        guard let record = ServerPidRecord.load(from: url) else {
            try? FileManager.default.removeItem(at: url)
            return .noRecord
        }
        defer { try? FileManager.default.removeItem(at: url) }
        guard record.pid > 1, let start = inspector.startTime(of: record.pid) else { return .notRunning }
        guard start.seconds == record.startSeconds, start.microseconds == record.startMicroseconds else {
            return .pidReused
        }
        inspector.signal(record.pid, SIGTERM)
        if waitForExit(record, within: termWait) { return .terminated }
        inspector.signal(record.pid, SIGKILL)
        if waitForExit(record, within: killWait) { return .killed }
        return .survived
    }

    private func waitForExit(_ record: ServerPidRecord, within limit: Duration) -> Bool {
        let clock = ContinuousClock()
        let deadline = clock.now + limit
        while clock.now < deadline {
            guard let start = inspector.startTime(of: record.pid),
                start.seconds == record.startSeconds, start.microseconds == record.startMicroseconds
            else { return true }
            Thread.sleep(forTimeInterval: Double(pollInterval.components.attoseconds) / 1e18 + Double(pollInterval.components.seconds))
        }
        return false
    }
}
