import Foundation

/// Splits a byte stream into newline-terminated frames with a hard cap on
/// line length. An over-long line is reported once and then discarded up to
/// and including its terminating newline, so a misbehaving peer can neither
/// exhaust memory nor desynchronise framing.
public struct LineFramer: Sendable {
    public enum Frame: Equatable, Sendable {
        /// A complete line without its terminator (a trailing `\r` is removed).
        case line(Data)
        /// A line exceeded `maxLineBytes` and was dropped.
        case oversized
        /// The stream ended in the middle of a line; the partial line is dropped.
        case truncatedAtEOF
    }

    public let maxLineBytes: Int
    private var buffer: [UInt8] = []
    private var discarding = false

    public init(maxLineBytes: Int) {
        precondition(maxLineBytes > 0)
        self.maxLineBytes = maxLineBytes
    }

    public mutating func append(_ data: Data) -> [Frame] {
        var frames: [Frame] = []
        var start = data.startIndex
        while start < data.endIndex {
            if let newline = data[start...].firstIndex(of: 0x0A) {
                let chunk = data[start..<newline]
                start = data.index(after: newline)
                if discarding {
                    discarding = false
                    buffer.removeAll(keepingCapacity: false)
                    continue
                }
                if buffer.count + chunk.count > maxLineBytes {
                    buffer.removeAll(keepingCapacity: false)
                    frames.append(.oversized)
                    continue
                }
                buffer.append(contentsOf: chunk)
                if buffer.last == 0x0D { buffer.removeLast() }
                if !buffer.isEmpty { frames.append(.line(Data(buffer))) }
                buffer.removeAll(keepingCapacity: true)
            } else {
                let chunk = data[start..<data.endIndex]
                start = data.endIndex
                if discarding { continue }
                if buffer.count + chunk.count > maxLineBytes {
                    buffer.removeAll(keepingCapacity: false)
                    discarding = true
                    frames.append(.oversized)
                } else {
                    buffer.append(contentsOf: chunk)
                }
            }
        }
        return frames
    }

    /// Call at end of stream.
    public mutating func finish() -> [Frame] {
        defer {
            buffer.removeAll()
            discarding = false
        }
        if !discarding, !buffer.isEmpty, buffer != [0x0D] { return [.truncatedAtEOF] }
        return []
    }
}
