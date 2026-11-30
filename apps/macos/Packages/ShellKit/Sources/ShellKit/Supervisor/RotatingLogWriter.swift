import Foundation

/// Size-capped, rotating log file for the server's stderr:
/// `server.log`, `server.log.1`, … `server.log.<maxFiles-1>`, each 0600.
/// The shell never writes secrets here; the server is responsible for its own
/// redaction (pino redaction per the architecture).
public final class RotatingLogWriter: @unchecked Sendable {
    public let fileURL: URL
    public let maxBytes: Int
    public let maxFiles: Int

    private let lock = NSLock()
    private var handle: FileHandle?
    private var size: Int = 0

    public init(fileURL: URL, maxBytes: Int = 2 * 1024 * 1024, maxFiles: Int = 3) throws {
        precondition(maxBytes > 0 && maxFiles >= 1)
        self.fileURL = fileURL
        self.maxBytes = maxBytes
        self.maxFiles = maxFiles
        try lock.withLock { try openCurrent() }
    }

    private func openCurrent() throws {
        let fm = FileManager.default
        if !fm.fileExists(atPath: fileURL.path) {
            guard fm.createFile(atPath: fileURL.path, contents: nil, attributes: [.posixPermissions: 0o600]) else {
                throw CocoaError(.fileWriteUnknown)
            }
        }
        let h = try FileHandle(forWritingTo: fileURL)
        size = Int(try h.seekToEnd())
        handle = h
    }

    func rotatedURL(_ index: Int) -> URL {
        fileURL.deletingLastPathComponent().appendingPathComponent(fileURL.lastPathComponent + ".\(index)")
    }

    private func rotate() throws {
        try handle?.close()
        handle = nil
        let fm = FileManager.default
        if maxFiles > 1 {
            try? fm.removeItem(at: rotatedURL(maxFiles - 1))
            if maxFiles > 2 {
                for i in stride(from: maxFiles - 2, through: 1, by: -1) where fm.fileExists(atPath: rotatedURL(i).path) {
                    try fm.moveItem(at: rotatedURL(i), to: rotatedURL(i + 1))
                }
            }
            try fm.moveItem(at: fileURL, to: rotatedURL(1))
        } else {
            try fm.removeItem(at: fileURL)
        }
        try openCurrent()
    }

    public func write(_ data: Data) {
        guard !data.isEmpty else { return }
        lock.withLock {
            var chunk = data
            if chunk.count > maxBytes { chunk = chunk.suffix(maxBytes) }
            if size + chunk.count > maxBytes, size > 0 {
                do { try rotate() } catch { return }
            }
            guard let handle else { return }
            do {
                try handle.write(contentsOf: chunk)
                size += chunk.count
            } catch {}
        }
    }

    public func close() {
        lock.withLock {
            try? handle?.close()
            handle = nil
        }
    }

    deinit { try? handle?.close() }
}
