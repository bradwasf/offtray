import Foundation
import XCTest

@testable import ShellKit

enum Repo {
    /// Repository root, derived from this file's location
    /// (apps/macos/Packages/ShellKit/Tests/ShellKitTests/TestSupport.swift).
    static let root: URL = {
        var url = URL(fileURLWithPath: #filePath)
        for _ in 0..<7 { url.deleteLastPathComponent() }
        return url
    }()

    static func read(_ relative: String) throws -> String {
        try String(contentsOf: root.appendingPathComponent(relative), encoding: .utf8)
    }

    static var stubServer: URL { root.appendingPathComponent("apps/macos/dev/stub-server.mjs") }

    static func config() throws -> ProjectConfig {
        try ProjectConfig.decode(Data(contentsOf: root.appendingPathComponent("project.config.json")))
    }
}

/// Creates a private temporary directory (0700) and removes it on deinit.
final class TempDir {
    let url: URL
    init() throws {
        url = FileManager.default.temporaryDirectory.appendingPathComponent("shellkit-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    }
    deinit { try? FileManager.default.removeItem(at: url) }
}

/// Finds a Node binary for integration tests without relying on the
/// developer's shell environment: SHM_TEST_NODE, then common install paths.
enum NodeLocator {
    static func find() -> URL? {
        var candidates: [String] = []
        if let env = ProcessInfo.processInfo.environment["SHM_TEST_NODE"], !env.isEmpty { candidates.append(env) }
        candidates += ["/opt/homebrew/bin/node", "/usr/local/bin/node"]
        return candidates.map { URL(fileURLWithPath: $0) }.first { FileManager.default.isExecutableFile(atPath: $0.path) }
    }
}

let trustedOrigin = Origin(scheme: "http", host: "127.0.0.1", port: 48123)!

@MainActor
func drainMainQueue(times: Int = 3) async {
    for _ in 0..<times {
        await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in DispatchQueue.main.async { c.resume() } }
    }
}

@MainActor
func waitUntil(
    timeout: TimeInterval = 10, file: StaticString = #filePath, line: UInt = #line, _ condition: @MainActor () -> Bool
) async {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        if Date() > deadline {
            XCTFail("condition not met within \(timeout)s", file: file, line: line)
            return
        }
        try? await Task.sleep(for: .milliseconds(20))
    }
}
