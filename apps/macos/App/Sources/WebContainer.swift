import AppKit
import OSLog
import ShellKit
import WebKit

/// Counts security-relevant web view events (no URLs, no content). Used by
/// the smoke test and visible in debug logs.
@MainActor
final class WebEventRecorder {
    private(set) var counts: [String: Int] = [:]
    func record(_ key: String) { counts[key, default: 0] += 1 }
    func count(_ key: String) -> Int { counts[key] ?? 0 }
}

/// Weak trampoline so the user content controller does not retain the container.
private final class ScriptMessageProxy: NSObject, WKScriptMessageHandler {
    weak var target: WebContainer?
    init(target: WebContainer) { self.target = target }
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        MainActor.assumeIsolated { target?.handleScriptMessage(message) }
    }
}

extension Origin {
    @MainActor
    init?(securityOrigin: WKSecurityOrigin) {
        self.init(scheme: securityOrigin.protocol, host: securityOrigin.host, port: securityOrigin.port)
    }
}

/// Hosts the locked-down WKWebView for one server origin. A new web view
/// (fresh non-persistent data store, fresh rule list) is created for every
/// server launch.
@MainActor
final class WebContainer: NSObject, WKNavigationDelegate, WKUIDelegate, WKDownloadDelegate {
    let identity: ShellIdentity
    private let log = Logger(subsystem: Bundle.main.bundleIdentifier ?? "shell", category: "web")

    private(set) var webView: WKWebView?
    private(set) var origin: Origin?
    private var policy: NavigationPolicy?
    private var validator: BridgeValidator?
    private var activation = UserActivation()
    private var openGate = ExternalOpenGate()
    private var inputMonitor: Any?
    private var loadContinuation: CheckedContinuation<Void, Error>?
    private var downloadDestinations: [ObjectIdentifier: URL] = [:]
    private(set) var uiReadyReceived = false

    var onUIReady: (() -> Void)?
    var onShowHostSettings: (() -> Void)?
    /// Opens a validated URL in the default browser. Replaced in smoke mode.
    var openExternal: (URL) -> Void = { NSWorkspace.shared.open($0) }
    /// Asks the user where to save a download. Replaced in smoke mode.
    var chooseDownloadDestination: ((String, NSWindow?) async -> URL?)?
    /// Where compiled content rule lists live; nil = WebKit's default store.
    var ruleStoreURL: URL?
    let recorder = WebEventRecorder()

    init(identity: ShellIdentity) {
        self.identity = identity
        super.init()
        inputMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown]) {
            [weak self] event in
            MainActor.assumeIsolated {
                // Only real input in our own window grants activation.
                if let self, let window = self.webView?.window, event.window === window {
                    self.activation.record(at: event.timestamp)
                }
            }
            return event
        }
    }

    var isLoaded: Bool { webView != nil && origin != nil }

    // MARK: Loading

    func load(origin: Origin, cookie: HTTPCookie, into container: NSView) async throws {
        tearDown()
        let ruleList = try await compileRules(for: origin)

        let preferences = WKPreferences()
        preferences.javaScriptCanOpenWindowsAutomatically = false
        preferences.isFraudulentWebsiteWarningEnabled = false  // would contact a third-party service
        preferences.isElementFullscreenEnabled = false
        preferences.isSiteSpecificQuirksModeEnabled = false

        let content = WKUserContentController()
        content.addUserScript(
            WKUserScript(
                source: ShellScripts.bootstrap(version: identity.version, trustedOrigin: origin),
                injectionTime: .atDocumentStart, forMainFrameOnly: true, in: .page))
        content.add(ScriptMessageProxy(target: self), contentWorld: .page, name: BridgeValidator.handlerName)
        content.add(ruleList)

        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.preferences = preferences
        config.userContentController = content
        // JavaScript is off by default and switched on per navigation for
        // documents at the trusted origin only (see decidePolicyFor).
        config.defaultWebpagePreferences.allowsContentJavaScript = false
        config.mediaTypesRequiringUserActionForPlayback = .all
        config.allowsAirPlayForMediaPlayback = false

        await config.websiteDataStore.httpCookieStore.setCookie(cookie)

        let webView = WKWebView(frame: container.bounds, configuration: config)
        webView.autoresizingMask = [.width, .height]
        webView.allowsLinkPreview = false
        webView.allowsBackForwardNavigationGestures = false
        webView.allowsMagnification = true
        webView.underPageBackgroundColor = Palette.background
        #if DEBUG
            webView.isInspectable = true
        #else
            webView.isInspectable = false
        #endif
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.isHidden = true
        container.addSubview(webView, positioned: .below, relativeTo: nil)

        self.webView = webView
        self.origin = origin
        self.policy = NavigationPolicy(trustedOrigin: origin)
        self.validator = BridgeValidator(trustedOrigin: origin)
        self.uiReadyReceived = false

        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            loadContinuation = continuation
            webView.load(URLRequest(url: origin.rootURL, cachePolicy: .reloadIgnoringLocalCacheData))
        }
    }

    private func compileRules(for origin: Origin) async throws -> WKContentRuleList {
        let store = ruleStoreURL.flatMap { WKContentRuleListStore(url: $0) } ?? WKContentRuleListStore.default()!
        let source = ContentRules.json(trustedOrigin: origin)
        guard let list = try await store.compileContentRuleList(forIdentifier: ContentRules.identifier, encodedContentRuleList: source) else {
            throw WebLoadError.ruleListUnavailable
        }
        recorder.record("contentRules.compiled")
        return list
    }

    enum WebLoadError: Error, CustomStringConvertible {
        case ruleListUnavailable
        case navigationFailed(String)
        case replaced
        var description: String {
            switch self {
            case .ruleListUnavailable: return "content blocking rules could not be compiled"
            case .navigationFailed(let why): return "the app page failed to load: \(why)"
            case .replaced: return "the page load was superseded"
            }
        }
    }

    func tearDown() {
        if let c = loadContinuation {
            loadContinuation = nil
            c.resume(throwing: WebLoadError.replaced)
        }
        guard let webView else { return }
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        webView.configuration.userContentController.removeAllScriptMessageHandlers()
        webView.removeFromSuperview()
        self.webView = nil
        origin = nil
        policy = nil
        validator = nil
        uiReadyReceived = false
    }

    func reload() {
        guard let webView, let origin, let url = webView.url, origin.matches(url) else { return }
        webView.reload()
    }

    func installedCookieNames() async -> [String] {
        guard let store = webView?.configuration.websiteDataStore.httpCookieStore else { return [] }
        return await store.allCookies().map(\.name)
    }

    // MARK: Commands into the page

    func dispatch(_ command: ShellCommand) {
        guard let webView, let origin, let url = webView.url, origin.matches(url) else { return }
        webView.evaluateJavaScript(ShellScripts.dispatch(command), in: nil, in: .page) { _ in }
    }

    /// Smoke test only: evaluate an async function body in the page world.
    func callAsync(_ body: String) async throws -> Any? {
        guard let webView else { return nil }
        return try await webView.callAsyncJavaScript(body, arguments: [:], in: nil, contentWorld: .page)
    }

    // MARK: Bridge

    fileprivate func handleScriptMessage(_ message: WKScriptMessage) {
        guard let webView, message.webView === webView, let validator else { return }
        let frame = message.frameInfo
        let context = BridgeContext(
            isMainFrame: frame.isMainFrame, frameOrigin: Origin(securityOrigin: frame.securityOrigin), pageURL: webView.url)
        switch validator.validate(body: message.body, context: context) {
        case .success(.uiReady):
            recorder.record("bridge.accepted.ui_ready")
            uiReadyReceived = true
            onUIReady?()
        case .success(.showHostSettings):
            recorder.record("bridge.accepted.show_host_settings")
            onShowHostSettings?()
        case .success(.openExternal(let url)):
            recorder.record("bridge.accepted.open_external")
            openExternally(url, source: "bridge")
        case .failure(let reason):
            recorder.record("bridge.rejected.\(reason.rawValue)")
            log.notice("bridge message rejected: \(reason.rawValue, privacy: .public)")
        }
    }

    private func openExternally(_ url: URL, source: String) {
        switch openGate.evaluate(now: ProcessInfo.processInfo.systemUptime, activation: activation) {
        case .permit:
            recorder.record("external.opened.\(source)")
            openExternal(url)
        case .noUserActivation:
            recorder.record("external.refused.noUserActivation")
        case .rateLimited:
            recorder.record("external.refused.rateLimited")
        }
    }

    // MARK: Navigation policy

    private func request(for action: WKNavigationAction) -> NavigationRequest {
        let kind: NavigationKind
        switch action.navigationType {
        case .linkActivated: kind = .linkActivated
        case .formSubmitted: kind = .formSubmitted
        case .backForward: kind = .backForward
        case .reload: kind = .reload
        case .formResubmitted: kind = .formResubmitted
        default: kind = .other
        }
        let target: NavigationTarget
        if let frame = action.targetFrame { target = frame.isMainFrame ? .mainFrame : .subframe } else { target = .newWindow }
        // Declared non-null in the SDK but not guaranteed at runtime.
        let source: WKFrameInfo? = action.sourceFrame
        let sourceTrusted = source.map { $0.isMainFrame && Origin(securityOrigin: $0.securityOrigin) == origin } ?? false
        return NavigationRequest(
            url: action.request.url, kind: kind, target: target, sourceIsTrustedMainFrame: sourceTrusted,
            hasUserActivation: activation.isActive(now: ProcessInfo.processInfo.systemUptime),
            wantsDownload: action.shouldPerformDownload)
    }

    private func record(_ decision: NavigationDecision, target: NavigationTarget) {
        let t: String
        switch target {
        case .mainFrame: t = "main"
        case .subframe: t = "sub"
        case .newWindow: t = "window"
        }
        switch decision {
        case .allow: recorder.record("nav.\(t).allow")
        case .download: recorder.record("nav.\(t).download")
        case .openExternally: recorder.record("nav.\(t).openExternally")
        case .cancel(let reason): recorder.record("nav.\(t).cancel.\(reason.rawValue)")
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction, preferences: WKWebpagePreferences)
        async -> (WKNavigationActionPolicy, WKWebpagePreferences)
    {
        guard webView === self.webView, let policy else { return (.cancel, preferences) }
        let request = request(for: navigationAction)
        let decision = policy.decide(request)
        record(decision, target: request.target)
        switch decision {
        case .allow(let javaScript):
            preferences.allowsContentJavaScript = javaScript
            return (.allow, preferences)
        case .download:
            return (.download, preferences)
        case .openExternally(let url):
            openExternally(url, source: "link")
            return (.cancel, preferences)
        case .cancel:
            return (.cancel, preferences)
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor navigationResponse: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        guard webView === self.webView, let policy else { return .cancel }
        let disposition = (navigationResponse.response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition") ?? ""
        let isAttachment = disposition.lowercased().trimmingCharacters(in: .whitespaces).hasPrefix("attachment")
        switch policy.decideResponse(
            url: navigationResponse.response.url, isMainFrame: navigationResponse.isForMainFrame,
            canShowMIMEType: navigationResponse.canShowMIMEType, isAttachment: isAttachment)
        {
        case .allow: return .allow
        case .download:
            recorder.record("response.download")
            return .download
        case .cancel:
            recorder.record("response.cancel")
            return .cancel
        }
    }

    func webView(_ webView: WKWebView, navigationAction: WKNavigationAction, didBecome download: WKDownload) {
        recorder.record("download.started")
        download.delegate = self
    }

    func webView(_ webView: WKWebView, navigationResponse: WKNavigationResponse, didBecome download: WKDownload) {
        recorder.record("download.started")
        download.delegate = self
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard webView === self.webView, let c = loadContinuation else { return }
        loadContinuation = nil
        if let url = webView.url, origin?.matches(url) == true {
            c.resume()
        } else {
            c.resume(throwing: WebLoadError.navigationFailed("unexpected location"))
        }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        failLoad(webView, error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        failLoad(webView, error)
    }

    private func failLoad(_ webView: WKWebView, _ error: Error) {
        // Cancelled navigations (policy decisions) also land here; only the
        // initial load matters.
        guard webView === self.webView, let c = loadContinuation else { return }
        let ns = error as NSError
        if ns.domain == NSURLErrorDomain, ns.code == NSURLErrorCancelled { return }
        if ns.domain == "WebKitErrorDomain", ns.code == 102 { return }  // frame load interrupted by policy change
        loadContinuation = nil
        c.resume(throwing: WebLoadError.navigationFailed(ns.localizedDescription))
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        guard webView === self.webView else { return }
        recorder.record("webcontent.terminated")
        reload()
    }

    // MARK: UI delegate

    func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        guard webView === self.webView, let policy else { return nil }
        var request = request(for: navigationAction)
        request.target = .newWindow
        let decision = policy.decide(request)
        record(decision, target: .newWindow)
        if case .openExternally(let url) = decision { openExternally(url, source: "link") }
        return nil  // never a second web view
    }

    private func isTrustedMainFrame(_ frame: WKFrameInfo) -> Bool {
        frame.isMainFrame && Origin(securityOrigin: frame.securityOrigin) == origin
    }

    func webView(_ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String, initiatedByFrame frame: WKFrameInfo) async {
        guard isTrustedMainFrame(frame), let window = webView.window else { return }
        let alert = NSAlert()
        alert.messageText = String(message.prefix(500))
        _ = await alert.beginSheetModal(for: window)
    }

    func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String, initiatedByFrame frame: WKFrameInfo) async -> Bool {
        guard isTrustedMainFrame(frame), let window = webView.window else { return false }
        let alert = NSAlert()
        alert.messageText = String(message.prefix(500))
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        return await alert.beginSheetModal(for: window) == .alertFirstButtonReturn
    }

    func webView(
        _ webView: WKWebView, runJavaScriptTextInputPanelWithPrompt prompt: String, defaultText: String?, initiatedByFrame frame: WKFrameInfo
    ) async -> String? { nil }

    /// File picker for attachments in the composer (user-selected files only).
    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters, initiatedByFrame frame: WKFrameInfo) async -> [URL]? {
        guard isTrustedMainFrame(frame), let window = webView.window else { return nil }
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        panel.resolvesAliases = true
        guard await panel.beginSheetModal(for: window) == .OK else { return nil }
        return panel.urls
    }

    func webView(
        _ webView: WKWebView, decideMediaCapturePermissionsFor origin: WKSecurityOrigin, initiatedBy frame: WKFrameInfo,
        type: WKMediaCaptureType
    ) async -> WKPermissionDecision { .deny }

    // MARK: Downloads (attachments)

    func download(_ download: WKDownload, decideDestinationUsing response: URLResponse, suggestedFilename: String) async -> URL? {
        guard let source = download.originalRequest?.url, origin?.matches(source) == true else {
            recorder.record("download.refused.foreignOrigin")
            return nil
        }
        recorder.record("download.requested")
        let name = DownloadNaming.sanitize(suggestedFilename)
        let destination: URL?
        if let chooser = chooseDownloadDestination {
            destination = await chooser(name, webView?.window)
        } else {
            destination = await Self.savePanel(name: name, window: webView?.window)
        }
        if let destination { downloadDestinations[ObjectIdentifier(download)] = destination }
        return destination
    }

    static func savePanel(name: String, window: NSWindow?) async -> URL? {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = name
        panel.canCreateDirectories = true
        panel.isExtensionHidden = false
        let response: NSApplication.ModalResponse
        if let window { response = await panel.beginSheetModal(for: window) } else { response = panel.runModal() }
        guard response == .OK, let url = panel.url else { return nil }
        // The user confirmed replacing; WKDownload requires a fresh path.
        if FileManager.default.fileExists(atPath: url.path) { try? FileManager.default.removeItem(at: url) }
        return url
    }

    func downloadDidFinish(_ download: WKDownload) {
        guard let url = downloadDestinations.removeValue(forKey: ObjectIdentifier(download)) else { return }
        do {
            try Quarantine.apply(to: url, agentName: identity.displayName)
            recorder.record("download.finished.quarantined")
        } catch {
            recorder.record("download.finished.quarantineFailed")
        }
        // Never opened automatically.
    }

    func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
        downloadDestinations.removeValue(forKey: ObjectIdentifier(download))
        recorder.record("download.failed")
    }
}
