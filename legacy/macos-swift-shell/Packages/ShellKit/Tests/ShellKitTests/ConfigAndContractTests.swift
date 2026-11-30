import Foundation
import XCTest

@testable import ShellKit

final class ConfigGenerationTests: XCTestCase {
    func testRepositoryConfigDecodesAndRenders() throws {
        let config = try Repo.config()
        let xcconfig = try ConfigGenerator.xcconfig(for: config)
        XCTAssertTrue(xcconfig.contains("SHM_BUNDLE_ID = \(config.bundleId)\n"))
        XCTAssertTrue(xcconfig.contains("SHM_DISPLAY_NAME = \(config.displayName)\n"))
        XCTAssertTrue(xcconfig.contains("SHM_VERSION = \(config.version)\n"))
        XCTAssertTrue(xcconfig.contains("SHM_SERVICE_LABEL = \(config.serviceLabel)\n"))
        XCTAssertTrue(xcconfig.contains("MACOSX_DEPLOYMENT_TARGET = \(config.minimumMacOS)\n"))
        XCTAssertEqual(config.minimumMacOS, "14.0")
        // Only comment lines may contain "//".
        for line in xcconfig.split(separator: "\n") where !line.hasPrefix("//") {
            XCTAssertFalse(line.contains("//"), "value would be truncated as a comment: \(line)")
            XCTAssertFalse(line.contains("$("), "value would be expanded: \(line)")
        }
    }

    private func config(_ mutate: (inout ProjectConfig) -> Void) -> ProjectConfig {
        var c = ProjectConfig(
            slug: "self-hosted-mail", displayName: "Mail", bundleId: "org.example.Mail", serviceLabel: "org.example.server",
            version: "0.1.0", minimumMacOS: "14.0", copyrightHolder: "The contributors", provisional: true)
        mutate(&c)
        return c
    }

    func testRejectsValuesThatCouldBreakTheBuildFiles() {
        let bad: [(String, (inout ProjectConfig) -> Void)] = [
            ("bundle id injection", { $0.bundleId = "org.example.Mail\nOTHER = 1" }),
            ("bundle id spaces", { $0.bundleId = "org.example Mail" }),
            ("bundle id one label", { $0.bundleId = "Mail" }),
            ("bundle id empty label", { $0.bundleId = "org..Mail" }),
            ("service label underscore", { $0.serviceLabel = "org.example.server_x" }),
            ("display name expansion", { $0.displayName = "Mail$(HOME)" }),
            ("display name slash", { $0.displayName = "Mail/../x" }),
            ("display name newline", { $0.displayName = "Mail\nX" }),
            ("display name leading dot", { $0.displayName = ".Mail" }),
            ("display name empty", { $0.displayName = "" }),
            ("version two parts", { $0.version = "1.0" }),
            ("version prerelease", { $0.version = "1.0.0-beta" }),
            ("minimum too low", { $0.minimumMacOS = "13.5" }),
            ("minimum garbage", { $0.minimumMacOS = "fourteen" }),
            ("copyright comment", { $0.copyrightHolder = "A // B" }),
            ("copyright quote", { $0.copyrightHolder = "A \"B\"" }),
        ]
        for (name, mutate) in bad {
            XCTAssertThrowsError(try ConfigGenerator.xcconfig(for: config(mutate)), name)
        }
        XCTAssertNoThrow(try ConfigGenerator.xcconfig(for: config { $0.minimumMacOS = "15.2" }))
        XCTAssertNoThrow(try ConfigGenerator.xcconfig(for: config { $0.displayName = "Mail Host 2" }))
    }

    func testDecodeRejectsMissingFields() {
        XCTAssertThrowsError(try ProjectConfig.decode(Data("[]".utf8)))
        XCTAssertThrowsError(try ProjectConfig.decode(Data(#"{"displayName":"Mail"}"#.utf8)))
    }

    func testShellIdentityFromInfoPlist() {
        let info: [String: Any] = [
            "CFBundleIdentifier": "org.example.Mail", "CFBundleName": "Mail", "CFBundleShortVersionString": "0.1.0",
            "SHMServiceLabel": "org.example.server", "SHMBuildKind": "developer-id",
        ]
        let identity = ShellIdentity(infoDictionary: info)
        XCTAssertEqual(identity?.bundleId, "org.example.Mail")
        XCTAssertEqual(identity?.buildKind, .developerID)
        XCTAssertEqual(identity?.isDevelopmentBuild, false)

        var unexpanded = info
        unexpanded["SHMServiceLabel"] = "$(SHM_SERVICE_LABEL)"
        XCTAssertNil(ShellIdentity(infoDictionary: unexpanded))

        var noKind = info
        noKind["SHMBuildKind"] = nil
        XCTAssertEqual(ShellIdentity(infoDictionary: noKind)?.buildKind, .localDevelopment)
    }
}

/// Fails when `packages/contracts/src/desktop-ipc.ts` or `api.ts` changes in a
/// way the Swift side has not followed.
final class ContractDriftTests: XCTestCase {
    private func enumValues(named name: String, in source: String) throws -> [String] {
        let pattern = "export const \(name) = z\\.enum\\(\\[([^\\]]*)\\]"
        let regex = try NSRegularExpression(pattern: pattern)
        guard let m = regex.firstMatch(in: source, range: NSRange(source.startIndex..., in: source)),
            let r = Range(m.range(at: 1), in: source)
        else { throw XCTSkip("enum \(name) not found") }
        return source[r].split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines).trimmingCharacters(in: CharacterSet(charactersIn: "'\"")) }
            .filter { !$0.isEmpty }
    }

    func testDesktopIPCMatches() throws {
        let ts = try Repo.read("packages/contracts/src/desktop-ipc.ts")
        XCTAssertTrue(ts.contains("export const DESKTOP_IPC_PROTOCOL = \(DesktopIPC.protocolVersion);"))
        XCTAssertTrue(ts.contains(#"z.string().regex(/^[a-z0-9][a-z0-9._/-]{0,127}$/)"#), "SecretKey pattern changed")
        XCTAssertTrue(ts.contains("value: z.string().max(\(DesktopIPC.maxSecretValueUTF16))"))
        XCTAssertTrue(ts.contains("title: z.string().max(\(DesktopIPC.maxNotifyTitleUTF16))"))
        XCTAssertTrue(ts.contains("body: z.string().max(\(DesktopIPC.maxNotifyBodyUTF16))"))
        XCTAssertTrue(ts.contains("url: z.string().url().max(\(BridgeValidator.maxURLLength))"))

        let commands = try enumValues(named: "ShellCommand", in: ts)
        XCTAssertEqual(commands, ShellCommand.allCases.map(\.rawValue))

        // fatal codes are an inline z.enum inside ServerToShell.
        let fatalRegex = try NSRegularExpression(pattern: "code: z\\.enum\\(\\[([^\\]]*)\\]")
        let m = try XCTUnwrap(fatalRegex.firstMatch(in: ts, range: NSRange(ts.startIndex..., in: ts)))
        let fatal = ts[Range(m.range(at: 1), in: ts)!].split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines).trimmingCharacters(in: CharacterSet(charactersIn: "'")) }
            .filter { !$0.isEmpty }
        XCTAssertEqual(Set(fatal), Set(FatalCode.allCases.map(\.rawValue)))

        // Message type literals.
        let literal = try NSRegularExpression(pattern: "type: z\\.literal\\('([a-z_.]+)'\\)")
        let types = Set(literal.matches(in: ts, range: NSRange(ts.startIndex..., in: ts)).compactMap {
            Range($0.range(at: 1), in: ts).map { String(ts[$0]) }
        })
        XCTAssertEqual(
            types,
            [
                "init", "secret.result", "shutdown", "ready", "fatal", "secret.get", "secret.set", "secret.delete", "badge",
                "notify", "open_external", "ui_ready", "show_host_settings",
            ])
    }

    func testAPIConstantsMatch() throws {
        let ts = try Repo.read("packages/contracts/src/api.ts")
        XCTAssertTrue(ts.contains("export const API_PREFIX = '\(ServerAPI.prefix)';"))
        XCTAssertTrue(ts.contains("export const SESSION_COOKIE = '\(ServerAPI.sessionCookie)';"))
        XCTAssertTrue(ts.contains("export const SESSION_COOKIE_SECURE = '\(ServerAPI.sessionCookieSecure)';"))
        XCTAssertTrue(ts.contains("path: '/auth/desktop/exchange'"))
        XCTAssertTrue(ts.contains("bootstrapSecret: z.string().min(32).max(256)"))
        XCTAssertTrue(ts.contains("deviceName: z.string().min(1).max(64)"))
        XCTAssertTrue(ts.contains("'desktop-host'"), "ServerMode desktop-host used as --mode argument")
    }
}
