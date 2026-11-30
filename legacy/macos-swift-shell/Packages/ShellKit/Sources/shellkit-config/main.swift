import Foundation
import ShellKit

// Usage: shellkit-config <path/to/project.config.json> <output.xcconfig>
// Writes the xcconfig only when its content changes, so Xcode does not
// rebuild needlessly.

let arguments = CommandLine.arguments
guard arguments.count == 3 else {
    FileHandle.standardError.write(Data("usage: shellkit-config <project.config.json> <output.xcconfig>\n".utf8))
    exit(64)
}
let input = URL(fileURLWithPath: arguments[1])
let output = URL(fileURLWithPath: arguments[2])

do {
    let config = try ProjectConfig.decode(try Data(contentsOf: input))
    let rendered = try ConfigGenerator.xcconfig(for: config)
    let existing = try? String(contentsOf: output, encoding: .utf8)
    if existing != rendered {
        try FileManager.default.createDirectory(
            at: output.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(rendered.utf8).write(to: output, options: .atomic)
        print("shellkit-config: wrote \(output.lastPathComponent)")
    } else {
        print("shellkit-config: \(output.lastPathComponent) is up to date")
    }
} catch {
    FileHandle.standardError.write(Data("shellkit-config: \(error)\n".utf8))
    exit(1)
}
