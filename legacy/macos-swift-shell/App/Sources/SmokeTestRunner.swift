import AppKit
import ShellKit

/// `--smoke-test`: starts the bundled (stub) server in a temporary data
/// directory with a test-only Keychain service, runs the full handshake,
/// exercises the bridge and the navigation policy through the stub's test
/// page, stops the server, cleans up, prints one JSON object and exits
/// (0 = pass, 1 = a check failed, 2 = watchdog timeout).
///
/// It never shows notifications, never opens the browser, never shows a
/// save panel and never touches login items.
@MainActor
final class SmokeTestRunner {
    private struct Check {
        let name: String
        let ok: Bool
        let detail: String
    }

    private let env: AppEnvironment
    private let host: HostController
    private let web: WebContainer
    private let window: MainWindowController
    private let outputPath: String?
    private var checks: [Check] = []
    private var info: [String: Any] = [:]
    private var badges: [Int] = []
    private var notifications = 0
    private var externalOpens = 0
    private var savePanelsSuppressed = 0
    private let started = Date()
    private var finished = false

    init(env: AppEnvironment, host: HostController, web: WebContainer, window: MainWindowController, outputPath: String?) {
        self.env = env
        self.host = host
        self.web = web
        self.window = window
        self.outputPath = outputPath
    }

    func start() {
        // Any Keychain operation that would prompt fails instead.
        KeychainInteraction.disableForProcess()
        web.openExternal = { [weak self] _ in self?.externalOpens += 1 }
        web.chooseDownloadDestination = { [weak self] _, _ in
            self?.savePanelsSuppressed += 1
            return nil
        }
        web.ruleStoreURL = FileManager.default.temporaryDirectory.appendingPathComponent("\(env.keychain.base).rules", isDirectory: true)
        host.onBadge = { [weak self] in self?.badges.append($0) }
        host.onNotify = { [weak self] _, _ in self?.notifications += 1 }

        DispatchQueue.main.asyncAfter(deadline: .now() + 60) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.finished else { return }
                self.check("watchdog", false, "smoke test did not finish within 60 s")
                self.host.abandonServer()
                _ = self.host.smokeCleanup()
                self.finish(code: 2)
            }
        }
        Task { await run() }
    }

    private func check(_ name: String, _ ok: Bool, _ detail: String = "") {
        checks.append(Check(name: name, ok: ok, detail: detail))
    }

    private func waitFor(_ timeout: TimeInterval, _ condition: () -> Bool) async -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            if Date() > deadline { return false }
            try? await Task.sleep(for: .milliseconds(50))
        }
        return true
    }

    private func run() async {
        let environment = ProcessInfo.processInfo.environment
        let shellSandboxed = environment["APP_SANDBOX_CONTAINER_ID"] != nil
        info["app"] = [
            "version": env.identity.version, "buildKind": env.identity.buildKind.rawValue, "sandboxed": shellSandboxed,
            "keychainServiceBase": env.keychain.base,
        ]

        // 1. Start: data dir, lock, database key (test service), spawn, init/ready.
        host.startServer()
        _ = await waitFor(30) {
            if case .failed = host.phase { return true }
            return host.phase == .ready
        }
        if case .failed(let f) = host.phase {
            check("server.start", false, "\(f.title): \(f.message)")
            return await stopAndFinish()
        }
        guard let ready = host.ready, host.phase == .ready else {
            check("server.start", false, "phase \(host.phase)")
            return await stopAndFinish()
        }
        check("server.ready", true, "origin \(ready.origin.serialized), server \(ready.displayVersion)")
        check("keychain.databaseKey", (try? DatabaseKeyProvider(store: env.databaseStore).exists()) == true, "created under the test service")
        check("dataDir.mode0700", env.layout.permissions(of: env.layout.root) == 0o700)
        check("handshake.healthzAndExchange", host.session?.kind == "desktop", "session kind \(host.session?.kind ?? "none")")
        let cookies = await web.installedCookieNames()
        check("cookie.installedInWebView", cookies.contains(ServerAPI.sessionCookie), "\(cookies.count) cookie(s) in the non-persistent store")
        check("page.loadedAtOrigin", web.webView?.url.map(ready.origin.matches) == true)
        check("bridge.uiReady", await waitFor(5) { web.uiReadyReceived })
        check("contentRules.compiled", web.recorder.count("contentRules.compiled") == 1)

        // 2. Drive the stub's test page.
        var page: [String: Any] = [:]
        do {
            page = (try await web.callAsync("return await window.__stubSmoke();") as? [String: Any]) ?? [:]
        } catch {
            check("page.smokeScript", false, (error as NSError).localizedDescription)
        }
        info["page"] = page
        check("api.sessionAuthenticated", (page["sessionStatus"] as? Int) == 200, "GET /api/v1/auth/session -> \(page["sessionStatus"] ?? "nil")")
        var selftest = page["selftest"] as? [String: Any] ?? [:]
        // The invalid-key probe resolves only after the stub's reply timeout.
        for _ in 0..<40 where selftest["invalidKeyIgnored"] as? String == "pending" {
            try? await Task.sleep(for: .milliseconds(100))
            if let fresh = try? await web.callAsync("return await (await fetch('/api/v1/stub/selftest')).json();") as? [String: Any] {
                selftest = fresh
            }
        }
        check("ipc.secretsRoundTrip", selftest["secrets"] as? String == "ok", "secret.set/get/delete via Keychain broker")
        check("ipc.invalidSecretKeyIgnored", selftest["invalidKeyIgnored"] as? String == "ok")
        let initInfo = selftest["init"] as? [String: Any] ?? [:]
        check(
            "ipc.initPayload",
            initInfo["databaseKeyBytes"] as? Int == 32 && initInfo["bootstrapSecretLength"] as? Int == 43 && initInfo["dataDirMode"] as? String == "700",
            "key 32 bytes, bootstrap secret 43 chars, dataDir 0700")
        let envKeys = Set(initInfo["envKeys"] as? [String] ?? []).subtracting(["__CF_USER_TEXT_ENCODING"])
        check("server.minimalEnvironment", envKeys == ["HOME", "NODE_ENV", "PATH", "TMPDIR"], envKeys.sorted().joined(separator: ","))
        let shell = page["shell"] as? [String: Any]
        check(
            "page.shellGlobal",
            shell?["platform"] as? String == "macos" && shell?["version"] as? String == env.identity.version && shell?["frozen"] as? Bool == true
                && page["shellTamperResisted"] as? Bool == true)
        check("page.shellGlobalNotInSubframe", page["subframeHasShell"] as? Bool == false)
        check("block.foreignImage", page["foreignImage"] as? String == "blocked")
        check("block.foreignFetch", page["foreignFetch"] as? String == "blocked")
        check("allow.dataImage", page["dataImage"] as? String == "loaded")
        check("deny.windowOpen", page["windowOpen"] as? String == "denied" && page["windowOpenJavascript"] as? String == "denied")
        check("deny.foreignHitsZero", page["foreignHits"] as? Int == 0, "requests that reached the second loopback origin: \(page["foreignHits"] ?? "nil")")
        check("deny.mainFrameStayedOnOrigin", page["stillOnOrigin"] as? Bool == true && web.webView?.url.map(ready.origin.matches) == true)

        // 3. Shell -> page command round trip.
        web.dispatch(.refresh)
        _ = await waitFor(2) { false }  // let the event and pending bridge messages settle
        let commands = (try? await web.callAsync("return window.__stubState.commands;")) as? [String] ?? []
        check("command.shellCommandEvent", commands.contains("refresh"), "received: \(commands)")

        // 4. What the shell's policies did.
        _ = await waitFor(5) { savePanelsSuppressed > 0 || web.recorder.count("download.refused.foreignOrigin") > 0 }
        let c = web.recorder.counts
        info["webEvents"] = c
        let rejected = c.filter { $0.key.hasPrefix("bridge.rejected.") }.values.reduce(0, +)
        let invalidPosted = page["invalidPayloadsPosted"] as? Int ?? 0
        check("bridge.invalidPayloadsRejected", rejected >= invalidPosted + 1, "\(rejected) rejected (\(invalidPosted) invalid + subframe)")
        check("bridge.subframeRejected", (c["bridge.rejected.notMainFrame"] ?? 0) >= 1)
        check("bridge.openExternalNeedsUserActivation", (c["external.refused.noUserActivation"] ?? 0) >= 1 && externalOpens == 0)
        check("nav.mainFrameForeignCancelled", (c["nav.main.cancel.foreignOrigin"] ?? 0) >= 2, "location change + form post")
        check("nav.syntheticClickNotOpened", (c["nav.main.cancel.noUserActivation"] ?? 0) >= 1)
        // WebKit itself refuses file: links from an http page before asking
        // the delegate; the custom scheme reaches the policy and is cancelled.
        check("nav.forbiddenSchemesCancelled", (c["nav.main.cancel.forbiddenScheme"] ?? 0) >= 1, "custom scheme cancelled by policy; page stayed on origin")
        check("nav.foreignSubframeCancelled", (c["nav.sub.cancel.subframeNavigation"] ?? 0) >= 1)
        check(
            "download.goesThroughSavePanel", (c["download.requested"] ?? 0) >= 1 && savePanelsSuppressed >= 1,
            "attachment download reached the save-panel step (suppressed in smoke mode)")
        check("native.badgeAndNotify", badges == [3] && notifications == 1, "badge \(badges), notify \(notifications) (not displayed)")
        let stats = host.protocolStats
        info["protocolStats"] = ["unknownType": stats.unknownType, "malformed": stats.malformed, "invalid": stats.invalid, "oversized": stats.oversized, "secretRequests": stats.secretRequests]
        check("ipc.unknownTypeIgnored", stats.unknownType >= 1)

        if let addon = selftest["nativeAddon"] as? [String: Any] {
            check("server.nativeAddonLoads", addon["loaded"] as? Bool == true, "signed N-API addon in Resources/server: \(addon)")
        }

        // 5. Sandbox inheritance: if the shell is sandboxed, the server must be too.
        let probe = selftest["sandbox"] as? [String: Any]
        let helperSandboxed = probe?["sandboxed"] as? Bool
        info["sandbox"] = ["shell": shellSandboxed, "server": helperSandboxed as Any]
        if shellSandboxed {
            check("sandbox.inheritedByServer", helperSandboxed == true, "server write probe outside the container was denied")
        }

        await stopAndFinish()
    }

    private func stopAndFinish() async {
        let pid = host.serverPID
        let t = Date()
        await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in host.stopServer { c.resume() } }
        let ms = Int(Date().timeIntervalSince(t) * 1000)
        check("server.gracefulStop", host.serverState == .stopped, "stopped in \(ms) ms")
        if let pid {
            check("server.processGone", DarwinProcessInspector().startTime(of: pid) == nil)
        }
        let cleanup = host.smokeCleanup()
        try? FileManager.default.removeItem(at: web.ruleStoreURL ?? URL(fileURLWithPath: "/nonexistent"))
        check("cleanup.keychain", cleanup.keyGone && cleanup.keychainItemsRemoved >= 1, "\(cleanup.keychainItemsRemoved) test item(s) deleted")
        check("cleanup.dataDir", cleanup.dataRemoved)
        finish(code: checks.allSatisfy(\.ok) ? 0 : 1)
    }

    private func finish(code: Int32) {
        guard !finished else { return }
        finished = true
        let result: [String: Any] = [
            "ok": code == 0,
            "durationMs": Int(Date().timeIntervalSince(started) * 1000),
            "passed": checks.filter(\.ok).count,
            "failed": checks.filter { !$0.ok }.map(\.name),
            "checks": checks.map { ["name": $0.name, "ok": $0.ok, "detail": $0.detail] },
            "info": info,
        ]
        let data = (try? JSONSerialization.data(withJSONObject: result, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]))
            ?? Data("{\"ok\":false}".utf8)
        if let outputPath, (try? data.write(to: URL(fileURLWithPath: outputPath))) != nil {
            // written
        } else {
            FileHandle.standardOutput.write(data)
            FileHandle.standardOutput.write(Data("\n".utf8))
        }
        exit(code)
    }
}
