import Darwin
import Foundation

public enum ServerProcessEvent: Sendable, Equatable {
    case stdout(Data)
    /// Delivered exactly once, after all stdout data (or shortly after exit if
    /// a descendant keeps stdout open).
    case exited(ProcessExit)
}

/// A running server process. All methods are thread-safe and non-blocking.
public protocol ServerProcessHandle: AnyObject, Sendable {
    var pid: Int32 { get }
    func write(_ data: Data)
    func closeStdin()
    func signal(_ signal: Int32)
}

public protocol ServerProcessLauncher: Sendable {
    /// Events are delivered serially, in order, on an arbitrary queue.
    func launch(_ spec: ServerLaunchSpec, onEvent: @escaping @Sendable (ServerProcessEvent) -> Void) throws
        -> any ServerProcessHandle
}

/// Launches the server with Foundation's `Process`: explicit executable,
/// arguments, working directory and a complete (non-inherited) environment;
/// stdin/stdout pipes for NDJSON; stderr into a rotating log.
public struct FoundationProcessLauncher: ServerProcessLauncher {
    public let stderrSink: (@Sendable (Data) -> Void)?

    public init(stderrSink: (@Sendable (Data) -> Void)?) { self.stderrSink = stderrSink }

    public init(stderrLog: RotatingLogWriter?) {
        if let stderrLog {
            self.stderrSink = { data in stderrLog.write(data) }
        } else {
            self.stderrSink = nil
        }
    }

    public func launch(_ spec: ServerLaunchSpec, onEvent: @escaping @Sendable (ServerProcessEvent) -> Void) throws
        -> any ServerProcessHandle
    {
        let process = FoundationServerProcess(spec: spec, onEvent: onEvent)
        try process.start(stderrSink: stderrSink)
        return process
    }
}

/// Thread-safe holder for the current log writer, so the launcher can be
/// created before the data directory exists and survive the log being
/// closed and reopened.
public final class LogSinkBox: @unchecked Sendable {
    private let lock = NSLock()
    private var writer: RotatingLogWriter?
    public init() {}
    public func set(_ writer: RotatingLogWriter?) { lock.withLock { self.writer = writer } }
    public var current: RotatingLogWriter? { lock.withLock { writer } }
    public func write(_ data: Data) { current?.write(data) }
}

final class FoundationServerProcess: ServerProcessHandle, @unchecked Sendable {
    private let process = Process()
    private let stdinPipe = Pipe()
    private let stdoutPipe = Pipe()
    private let stderrPipe = Pipe()
    private let writeQueue = DispatchQueue(label: "shell.server.stdin")
    private let eventQueue = DispatchQueue(label: "shell.server.events")
    private let onEvent: @Sendable (ServerProcessEvent) -> Void

    // Guarded by eventQueue.
    private var exitStatus: ProcessExit?
    private var stdoutClosed = false
    private var exitDelivered = false
    // Guarded by writeQueue.
    private var stdinOpen = true

    private(set) var pid: Int32 = 0

    init(spec: ServerLaunchSpec, onEvent: @escaping @Sendable (ServerProcessEvent) -> Void) {
        self.onEvent = onEvent
        process.executableURL = spec.executable
        process.arguments = spec.arguments
        process.currentDirectoryURL = spec.workingDirectory
        process.environment = spec.environment
        process.standardInput = stdinPipe
        process.standardOutput = stdoutPipe
        process.standardError = stderrPipe
        process.qualityOfService = .userInitiated

        // Writing to a pipe whose reader died must return EPIPE, not raise
        // SIGPIPE in the shell.
        _ = fcntl(stdinPipe.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
    }

    func start(stderrSink: (@Sendable (Data) -> Void)?) throws {
        let queue = eventQueue
        process.terminationHandler = { [weak self] proc in
            let status: ProcessExit =
                proc.terminationReason == .uncaughtSignal ? .signaled(proc.terminationStatus) : .exited(proc.terminationStatus)
            let owner = self
            queue.async {
                guard let strong = owner else { return }
                strong.exitStatus = status
                strong.deliverExitIfComplete()
            }
            // If a descendant keeps stdout open, do not wait forever.
            queue.asyncAfter(deadline: .now() + 1) {
                guard let strong = owner, !strong.exitDelivered else { return }
                strong.stdoutClosed = true
                strong.deliverExitIfComplete()
            }
        }

        try process.run()
        pid = process.processIdentifier

        // The child's ends are no longer needed in this process.
        try? stdinPipe.fileHandleForReading.close()
        try? stdoutPipe.fileHandleForWriting.close()
        try? stderrPipe.fileHandleForWriting.close()

        startReader(stdoutPipe.fileHandleForReading, name: "shell.server.stdout") { [weak self] data in
            guard let self else { return }
            if let data {
                queue.async { if !self.exitDelivered { self.onEvent(.stdout(data)) } }
            } else {
                queue.async {
                    self.stdoutClosed = true
                    self.deliverExitIfComplete()
                }
            }
        }
        startReader(stderrPipe.fileHandleForReading, name: "shell.server.stderr") { data in
            if let data { stderrSink?(data) }
        }
    }

    private func deliverExitIfComplete() {
        guard !exitDelivered, stdoutClosed, let status = exitStatus else { return }
        exitDelivered = true
        onEvent(.exited(status))
    }

    /// Blocking read loop on a dedicated thread; `nil` signals EOF.
    private func startReader(_ fileHandle: FileHandle, name: String, _ handler: @escaping @Sendable (Data?) -> Void) {
        let fd = fileHandle.fileDescriptor
        let thread = Thread {
            var buffer = [UInt8](repeating: 0, count: 64 * 1024)
            while true {
                let n = buffer.withUnsafeMutableBytes { read(fd, $0.baseAddress, $0.count) }
                if n > 0 {
                    handler(Data(buffer[0..<n]))
                } else if n < 0, errno == EINTR {
                    continue
                } else {
                    break
                }
            }
            // Close through the FileHandle so it is not closed twice on dealloc.
            try? fileHandle.close()
            handler(nil)
        }
        thread.name = name
        thread.start()
    }

    func write(_ data: Data) {
        let handle = stdinPipe.fileHandleForWriting
        writeQueue.async { [self] in
            guard stdinOpen else { return }
            do { try handle.write(contentsOf: data) } catch { /* the exit will be observed */ }
        }
    }

    func closeStdin() {
        let handle = stdinPipe.fileHandleForWriting
        writeQueue.async { [self] in
            guard stdinOpen else { return }
            stdinOpen = false
            try? handle.close()
        }
    }

    func signal(_ signal: Int32) {
        guard process.isRunning else { return }
        kill(pid, signal)
    }
}
