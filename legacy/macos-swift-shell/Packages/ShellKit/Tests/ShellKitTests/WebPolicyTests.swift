import Foundation
import JavaScriptCore
import XCTest

@testable import ShellKit

final class OriginTests: XCTestCase {
    func testTrustedLoopbackIsStrict() {
        XCTAssertEqual(Origin.trustedLoopback("http://127.0.0.1:4100", expectedPort: 4100)?.serialized, "http://127.0.0.1:4100")
        XCTAssertNotNil(Origin.trustedLoopback("http://127.0.0.1:4100/", expectedPort: 4100))
        let rejected = [
            "http://127.0.0.1:4101",  // port mismatch
            "http://localhost:4100", "http://[::1]:4100", "https://127.0.0.1:4100", "http://127.0.0.2:4100",
            "http://127.0.0.1.:4100", "http://user@127.0.0.1:4100", "http://127.0.0.1:4100/app",
            "http://127.0.0.1:4100?x", "http://127.0.0.1:4100#x", "http://127.0.0.1", "http://evil.example:4100",
            "http://127.0.0.1:4100@evil.example", "file:///", "http://127%2E0.0.1:4100", "",
        ]
        for s in rejected { XCTAssertNil(Origin.trustedLoopback(s, expectedPort: 4100), s) }
    }

    func testMatching() {
        let o = trustedOrigin
        XCTAssertTrue(o.matches(URL(string: "http://127.0.0.1:48123/inbox?x=1#y")!))
        XCTAssertTrue(o.matches(URL(string: "HTTP://127.0.0.1:48123/")!))
        XCTAssertFalse(o.matches(URL(string: "http://127.0.0.1:48124/")!))
        XCTAssertFalse(o.matches(URL(string: "http://localhost:48123/")!))
        XCTAssertFalse(o.matches(URL(string: "https://127.0.0.1:48123/")!))
        XCTAssertFalse(o.matches(URL(string: "http://u:p@127.0.0.1:48123/")!))
        XCTAssertFalse(o.matches(URL(string: "about:blank")!))
        XCTAssertFalse(o.matches(URL(string: "blob:http://127.0.0.1:48123/uuid")!))
        XCTAssertEqual(Origin(scheme: "https", host: "Example.COM", port: 0)?.serialized, "https://example.com")
    }
}

final class NavigationPolicyTests: XCTestCase {
    let policy = NavigationPolicy(trustedOrigin: trustedOrigin)
    let app = "http://127.0.0.1:48123/"

    private func req(
        _ url: String?, _ kind: NavigationKind = .other, _ target: NavigationTarget = .mainFrame, trusted: Bool = true,
        activation: Bool = false, download: Bool = false
    ) -> NavigationRequest {
        NavigationRequest(
            url: url.flatMap(URL.init(string:)), kind: kind, target: target, sourceIsTrustedMainFrame: trusted,
            hasUserActivation: activation, wantsDownload: download)
    }

    func testMatrix() {
        let ext = URL(string: "https://example.com/a")!
        let cases: [(String, NavigationRequest, NavigationDecision)] = [
            // Main frame at the trusted origin.
            ("initial load", req(app), .allow(javaScript: true)),
            ("in-app link", req(app + "inbox", .linkActivated), .allow(javaScript: true)),
            ("reload", req(app, .reload), .allow(javaScript: true)),
            ("back/forward", req(app, .backForward), .allow(javaScript: true)),
            ("download from app", req(app + "api/v1/a", .linkActivated, download: true), .download),
            ("download from untrusted source", req(app + "api/v1/a", .linkActivated, trusted: false, download: true), .cancel(.downloadNotAllowed)),
            // Main frame elsewhere.
            ("user click to https", req("https://example.com/a", .linkActivated, activation: true), .openExternally(ext)),
            ("user click to mailto", req("mailto:a@example.com", .linkActivated, activation: true), .openExternally(URL(string: "mailto:a@example.com")!)),
            ("synthetic click", req("https://example.com/a", .linkActivated, activation: false), .cancel(.noUserActivation)),
            ("script navigation", req("https://example.com/a", .other, activation: true), .cancel(.foreignOrigin)),
            ("form to foreign", req("https://example.com/a", .formSubmitted, activation: true), .cancel(.foreignOrigin)),
            ("click from untrusted frame", req("https://example.com/a", .linkActivated, trusted: false, activation: true), .cancel(.untrustedSource)),
            ("other loopback port", req("http://127.0.0.1:48124/", .other), .cancel(.foreignOrigin)),
            ("localhost alias", req("http://localhost:48123/", .other), .cancel(.foreignOrigin)),
            ("credentials in app url", req("http://u:p@127.0.0.1:48123/", .other), .cancel(.foreignOrigin)),
            ("credentials external", req("https://bank.example@evil.example/", .linkActivated, activation: true), .cancel(.invalidExternalURL)),
            ("javascript:", req("javascript:alert(1)", .linkActivated, activation: true), .cancel(.forbiddenScheme)),
            ("file:", req("file:///etc/hosts", .linkActivated, activation: true), .cancel(.forbiddenScheme)),
            ("data:", req("data:text/html,x", .linkActivated, activation: true), .cancel(.forbiddenScheme)),
            ("blob:", req("blob:http://127.0.0.1:48123/x", .other), .cancel(.forbiddenScheme)),
            ("custom scheme", req("x-app://open", .linkActivated, activation: true), .cancel(.forbiddenScheme)),
            ("about:blank main", req("about:blank"), .cancel(.forbiddenScheme)),
            ("no url", req(nil), .cancel(.noURL)),
            // New windows.
            ("window.open", req("https://example.com/a", .other, .newWindow, activation: true), .cancel(.newWindowDenied)),
            ("window.open same origin", req(app, .other, .newWindow, activation: true), .cancel(.newWindowDenied)),
            ("target=_blank click", req("https://example.com/a", .linkActivated, .newWindow, activation: true), .openExternally(ext)),
            ("target=_blank no activation", req("https://example.com/a", .linkActivated, .newWindow), .cancel(.noUserActivation)),
            ("window.open javascript:", req("javascript:1", .other, .newWindow), .cancel(.forbiddenScheme)),
            // Subframes.
            ("srcdoc mail frame", req("about:srcdoc", .other, .subframe, trusted: false), .allow(javaScript: false)),
            ("about:blank frame", req("about:blank", .other, .subframe), .allow(javaScript: false)),
            ("same-origin frame", req(app + "frame", .other, .subframe), .allow(javaScript: true)),
            ("frame download", req(app + "a", .other, .subframe, download: true), .cancel(.subframeNavigation)),
            ("frame to foreign", req("https://example.com/", .other, .subframe), .cancel(.subframeNavigation)),
            ("mail link click in frame", req("https://example.com/", .linkActivated, .subframe, trusted: false, activation: true), .cancel(.subframeNavigation)),
            ("frame to data:", req("data:text/html,x", .other, .subframe), .cancel(.subframeNavigation)),
            ("frame to javascript:", req("javascript:1", .other, .subframe), .cancel(.subframeNavigation)),
            ("frame to file:", req("file:///", .other, .subframe), .cancel(.subframeNavigation)),
            ("frame to other port", req("http://127.0.0.1:1/", .other, .subframe), .cancel(.subframeNavigation)),
        ]
        for (name, request, expected) in cases {
            XCTAssertEqual(policy.decide(request), expected, name)
        }
    }

    func testResponses() {
        let app = URL(string: self.app + "x")!
        XCTAssertEqual(policy.decideResponse(url: app, isMainFrame: true, canShowMIMEType: true, isAttachment: false), .allow)
        XCTAssertEqual(policy.decideResponse(url: app, isMainFrame: true, canShowMIMEType: true, isAttachment: true), .download)
        XCTAssertEqual(policy.decideResponse(url: app, isMainFrame: true, canShowMIMEType: false, isAttachment: false), .download)
        XCTAssertEqual(policy.decideResponse(url: app, isMainFrame: false, canShowMIMEType: true, isAttachment: true), .cancel)
        XCTAssertEqual(policy.decideResponse(url: URL(string: "https://example.com/")!, isMainFrame: true, canShowMIMEType: true, isAttachment: true), .cancel)
        XCTAssertEqual(policy.decideResponse(url: nil, isMainFrame: true, canShowMIMEType: true, isAttachment: false), .cancel)
    }

    func testExternalURLPolicy() {
        for ok in ["https://example.com", "http://example.com/a?b=c#d", "mailto:a@example.com", "mailto:a@example.com?subject=x"] {
            XCTAssertNoThrow(try ExternalURLPolicy.validate(string: ok).get(), ok)
        }
        let bad: [(String, ExternalURLPolicy.Rejection)] = [
            ("javascript:alert(1)", .forbiddenScheme), ("file:///etc/hosts", .forbiddenScheme), ("data:,x", .forbiddenScheme),
            ("ftp://example.com", .forbiddenScheme), ("x-callback://x", .forbiddenScheme), ("https://u:p@example.com", .credentialsInURL),
            ("https://example.com@evil.example", .credentialsInURL), ("https://", .malformed), ("mailto:", .malformed),
            ("https://example.com/" + String(repeating: "a", count: 8200), .tooLong),
        ]
        for (s, reason) in bad {
            switch ExternalURLPolicy.validate(string: s) {
            case .success: XCTFail("accepted \(s.prefix(60))")
            case .failure(let r): XCTAssertTrue(r == reason || r == .malformed, "\(s.prefix(40)): \(r)")
            }
        }
        // Whitespace, controls and bidi overrides in the raw string.
        for s in ["https://example.com/a b", "https://example.com/\u{202E}fdp.exe", "https://example.com/\n", " https://example.com"] {
            XCTAssertEqual(ExternalURLPolicy.validate(string: s), .failure(.malformed), s.debugDescription)
        }
    }

    func testUserActivationAndRateLimit() {
        var activation = UserActivation()
        XCTAssertFalse(activation.isActive(now: 100))
        activation.record(at: 100)
        XCTAssertTrue(activation.isActive(now: 100))
        XCTAssertTrue(activation.isActive(now: 105))
        XCTAssertFalse(activation.isActive(now: 105.1))
        XCTAssertFalse(activation.isActive(now: 99), "clock went backwards")

        var gate = ExternalOpenGate()
        XCTAssertEqual(gate.evaluate(now: 101, activation: activation), .permit)
        XCTAssertEqual(gate.evaluate(now: 101.5, activation: activation), .rateLimited)
        XCTAssertEqual(gate.evaluate(now: 102.1, activation: activation), .permit)
        XCTAssertEqual(gate.evaluate(now: 110, activation: activation), .noUserActivation)
    }
}

final class BridgeValidatorTests: XCTestCase {
    let validator = BridgeValidator(trustedOrigin: trustedOrigin)
    let good = BridgeContext(isMainFrame: true, frameOrigin: trustedOrigin, pageURL: URL(string: "http://127.0.0.1:48123/inbox"))

    func testAcceptsTheThreeContractMessages() {
        XCTAssertEqual(try validator.validate(body: ["type": "ui_ready"], context: good).get(), .uiReady)
        XCTAssertEqual(try validator.validate(body: ["type": "show_host_settings"], context: good).get(), .showHostSettings)
        XCTAssertEqual(
            try validator.validate(body: ["type": "open_external", "url": "https://example.com/x"], context: good).get(),
            .openExternal(URL(string: "https://example.com/x")!))
        XCTAssertEqual(
            try validator.validate(body: ["type": "open_external", "url": "mailto:a@example.com"] as NSDictionary, context: good).get(),
            .openExternal(URL(string: "mailto:a@example.com")!))
    }

    func testRejectionMatrix() {
        let cases: [(String, Any, BridgeContext, BridgeRejection)] = [
            ("subframe", ["type": "ui_ready"], BridgeContext(isMainFrame: false, frameOrigin: trustedOrigin, pageURL: good.pageURL), .notMainFrame),
            ("foreign frame origin", ["type": "ui_ready"], BridgeContext(isMainFrame: true, frameOrigin: Origin(scheme: "http", host: "127.0.0.1", port: 1), pageURL: good.pageURL), .untrustedOrigin),
            ("opaque origin", ["type": "ui_ready"], BridgeContext(isMainFrame: true, frameOrigin: nil, pageURL: good.pageURL), .untrustedOrigin),
            ("page elsewhere", ["type": "ui_ready"], BridgeContext(isMainFrame: true, frameOrigin: trustedOrigin, pageURL: URL(string: "https://example.com")), .untrustedOrigin),
            ("no page", ["type": "ui_ready"], BridgeContext(isMainFrame: true, frameOrigin: trustedOrigin, pageURL: nil), .untrustedOrigin),
            ("string", "ui_ready", good, .notAnObject),
            ("number", 42, good, .notAnObject),
            ("null", NSNull(), good, .notAnObject),
            ("array", [["type": "ui_ready"]], good, .notAnObject),
            ("empty", [String: Any](), good, .missingType),
            ("numeric type", ["type": 1], good, .missingType),
            ("unknown", ["type": "run_command", "cmd": "ls"], good, .unknownType),
            ("extra field", ["type": "ui_ready", "x": 1], good, .unexpectedField),
            ("settings extra", ["type": "show_host_settings", "path": "/"], good, .unexpectedField),
            ("missing url", ["type": "open_external"], good, .invalidField),
            ("numeric url", ["type": "open_external", "url": 5], good, .invalidField),
            ("null url", ["type": "open_external", "url": NSNull()], good, .invalidField),
            ("javascript", ["type": "open_external", "url": "javascript:alert(1)"], good, .forbiddenScheme),
            ("file", ["type": "open_external", "url": "file:///etc/passwd"], good, .forbiddenScheme),
            ("data", ["type": "open_external", "url": "data:text/html,x"], good, .forbiddenScheme),
            ("custom", ["type": "open_external", "url": "x-app://x"], good, .forbiddenScheme),
            ("credentials", ["type": "open_external", "url": "https://a:b@example.com/"], good, .invalidField),
            ("long url", ["type": "open_external", "url": "https://example.com/" + String(repeating: "a", count: 9000)], good, .invalidField),
            ("too large", ["type": "ui_ready", "pad": String(repeating: "x", count: 20_000)], good, .tooLarge),
            ("url plus extra", ["type": "open_external", "url": "https://example.com", "target": "_self"], good, .unexpectedField),
        ]
        for (name, body, context, expected) in cases {
            switch validator.validate(body: body, context: context) {
            case .success(let m): XCTFail("\(name): accepted \(m)")
            case .failure(let r): XCTAssertEqual(r, expected, name)
            }
        }
    }
}

final class ContentRulesAndScriptsTests: XCTestCase {
    func testContentRulesShape() throws {
        let json = ContentRules.json(trustedOrigin: trustedOrigin)
        let rules = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [[String: Any]])
        XCTAssertEqual(rules.count, 4)
        let first = try XCTUnwrap(rules.first)
        XCTAssertEqual((first["trigger"] as? [String: Any])?["url-filter"] as? String, ".*")
        XCTAssertEqual((first["action"] as? [String: Any])?["type"] as? String, "block")
        let filters = rules.compactMap { ($0["trigger"] as? [String: Any])?["url-filter"] as? String }
        XCTAssertTrue(filters.contains(#"^http://127\.0\.0\.1:48123/"#))
        XCTAssertTrue(filters.contains(#"^blob:http://127\.0\.0\.1:48123/"#))
        XCTAssertFalse(json.contains("https://"), "remote images are off by default")

        let withImages = ContentRules.json(trustedOrigin: trustedOrigin, allowRemoteHTTPSImages: true)
        let imageRules = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(withImages.utf8)) as? [[String: Any]])
        let last = try XCTUnwrap(imageRules.last?["trigger"] as? [String: Any])
        XCTAssertEqual(last["url-filter"] as? String, "^https://")
        XCTAssertEqual(last["resource-type"] as? [String], ["image"])

        // The origin regex actually matches only the origin.
        let regex = try NSRegularExpression(pattern: #"^http://127\.0\.0\.1:48123/"#)
        func m(_ s: String) -> Bool { regex.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) != nil }
        XCTAssertTrue(m("http://127.0.0.1:48123/app.js"))
        XCTAssertFalse(m("http://127.0.0.1:481234/"))
        XCTAssertFalse(m("http://127.0.0.1:48123.evil.example/"))
        XCTAssertFalse(m("http://127a0a0a1:48123/"))
    }

    /// Runs the injected scripts in JavaScriptCore with a minimal `window`.
    private func context(origin: String, top: Bool = true) -> JSContext {
        let ctx = JSContext()!
        ctx.evaluateScript(
            """
            var window = { location: { origin: '\(origin)' }, events: [],
              dispatchEvent: function (e) { this.events.push(e); return true; } };
            window.top = \(top ? "window" : "{}");
            function CustomEvent(type, init) { this.type = type; this.detail = init.detail; }
            """)
        return ctx
    }

    func testBootstrapScript() {
        let script = ShellScripts.bootstrap(version: "1.2.3\"'</script>\u{2028}", trustedOrigin: trustedOrigin)
        let ctx = context(origin: "http://127.0.0.1:48123")
        ctx.evaluateScript(script)
        XCTAssertNil(ctx.exception)
        XCTAssertEqual(ctx.evaluateScript("window.__SHELL__.platform").toString(), "macos")
        XCTAssertEqual(ctx.evaluateScript("window.__SHELL__.version").toString(), "1.2.3\"'</script>\u{2028}")
        XCTAssertTrue(ctx.evaluateScript("Object.isFrozen(window.__SHELL__)").toBool())
        ctx.evaluateScript("'use strict'; try { window.__SHELL__ = 1 } catch (e) {}; try { delete window.__SHELL__ } catch (e) {}")
        XCTAssertEqual(ctx.evaluateScript("window.__SHELL__.platform").toString(), "macos")

        let foreign = context(origin: "https://example.com")
        foreign.evaluateScript(script)
        XCTAssertTrue(foreign.evaluateScript("window.__SHELL__ === undefined").toBool())

        let framed = context(origin: "http://127.0.0.1:48123", top: false)
        framed.evaluateScript(script)
        XCTAssertTrue(framed.evaluateScript("window.__SHELL__ === undefined").toBool())
    }

    func testDispatchScript() {
        for command in ShellCommand.allCases {
            let ctx = context(origin: "http://127.0.0.1:48123")
            ctx.evaluateScript(ShellScripts.dispatch(command))
            XCTAssertNil(ctx.exception)
            XCTAssertEqual(ctx.evaluateScript("window.events.length").toInt32(), 1)
            XCTAssertEqual(ctx.evaluateScript("window.events[0].type").toString(), "shell-command")
            XCTAssertEqual(ctx.evaluateScript("window.events[0].detail").toString(), command.rawValue)
        }
    }
}

final class MenuCatalogTests: XCTestCase {
    func testEveryCommandIsReachable() {
        let covered = Set(MenuCatalog.items.map(\.command))
        XCTAssertEqual(covered, Set(ShellCommand.allCases))
    }

    func testShortcutsDoNotBreakTyping() {
        var seen: [MenuCatalog.Shortcut: String] = [:]
        for item in MenuCatalog.items {
            guard let s = item.shortcut else { continue }
            XCTAssertTrue(
                s.modifiers.contains(.command) || s.modifiers.contains(.control),
                "\(item.title) \(s) would fire while typing")
            XCTAssertNil(MenuCatalog.reserved[s], "\(item.title) \(s) collides with \(MenuCatalog.reserved[s] ?? "")")
            XCTAssertNil(seen[s], "\(item.title) \(s) duplicates \(seen[s] ?? "")")
            seen[s] = item.title
        }
        XCTAssertEqual(seen[MenuCatalog.Shortcut("r", [.command])], "Reply")
        XCTAssertEqual(seen[MenuCatalog.Shortcut("r", [.shift, .command])], "Reply All")
        XCTAssertEqual(seen[MenuCatalog.Shortcut("f", [.shift, .command])], "Forward")
        XCTAssertEqual(seen[MenuCatalog.Shortcut("k", [.command])], "Command Palette…")
        XCTAssertNil(MenuCatalog.items.first { $0.command == .undo }?.shortcut, "⌘Z stays with text editing")
    }
}

final class DownloadTests: XCTestCase {
    func testSanitize() {
        let cases: [(String?, String)] = [
            (nil, "Attachment"), ("", "Attachment"), ("report.pdf", "report.pdf"), ("../../etc/passwd", "passwd"),
            ("a\\b\\c.txt", "c.txt"), (".hidden", "hidden"), ("...", "Attachment"), ("in\u{202E}fdp.exe", "infdp.exe"),
            ("x\u{0}y\n.txt", "xy.txt"), ("a:b.txt", "ab.txt"), ("  spaced.txt  ", "spaced.txt"),
            ("photo\u{2066}.jpg", "photo.jpg"),
        ]
        for (input, expected) in cases { XCTAssertEqual(DownloadNaming.sanitize(input), expected, input ?? "nil") }
        let long = String(repeating: "n", count: 400) + ".pdf"
        let s = DownloadNaming.sanitize(long)
        XCTAssertEqual(s.count, DownloadNaming.maxLength)
        XCTAssertTrue(s.hasSuffix(".pdf"))
    }

    func testQuarantineAttributeIsApplied() throws {
        let dir = try TempDir()
        let file = dir.url.appendingPathComponent("attachment.txt")
        try Data("x".utf8).write(to: file)
        XCTAssertFalse(Quarantine.isQuarantined(file))
        try Quarantine.apply(to: file, agentName: "Mail")
        XCTAssertTrue(Quarantine.isQuarantined(file))
    }
}
