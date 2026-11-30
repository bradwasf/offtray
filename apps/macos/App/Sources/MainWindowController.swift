import AppKit
import Combine
import ShellKit
import SwiftUI

/// The main window: the web UI under a transparent title bar, with a native
/// welcome / loading / error layer on top until the UI is ready.
@MainActor
final class MainWindowController: NSWindowController, NSWindowDelegate, WebHost {
    let host: HostController
    let web: WebContainer
    private let webHolder = NSView()
    private let statusView: NSHostingView<AnyView>
    private let dragBand = TitlebarDragView()
    private var cancellables: Set<AnyCancellable> = []
    private var revealTimer: Timer?

    init(host: HostController, web: WebContainer, openHostSettings: @escaping () -> Void) {
        self.host = host
        self.web = web
        statusView = NSHostingView(rootView: AnyView(HostStatusView(host: host, openHostSettings: openHostSettings).preferredColorScheme(.dark)))

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 780),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        window.title = host.env.identity.displayName
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.backgroundColor = Palette.background
        window.minSize = NSSize(width: 860, height: 560)
        window.collectionBehavior.insert(.fullScreenPrimary)
        window.tabbingMode = .disallowed
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        super.init(window: window)
        window.delegate = self

        let root = NSView()
        root.wantsLayer = true
        root.layer?.backgroundColor = Palette.background.cgColor
        window.contentView = root
        for view in [webHolder, statusView as NSView] {
            view.frame = root.bounds
            view.autoresizingMask = [.width, .height]
            root.addSubview(view)
        }
        dragBand.autoresizingMask = [.width, .minYMargin]
        dragBand.frame = NSRect(x: 0, y: root.bounds.height - TitlebarDragView.height, width: root.bounds.width, height: TitlebarDragView.height)
        dragBand.targetBelow = { [weak self] point in self?.viewBelowBand(at: point) }
        root.addSubview(dragBand)

        if !host.env.isSmoke {
            window.setFrameAutosaveName("MainWindow")
            if !window.setFrameUsingName("MainWindow") { window.center() }
        }

        host.$phase.sink { [weak self] _ in DispatchQueue.main.async { MainActor.assumeIsolated { self?.updateLayers() } } }
            .store(in: &cancellables)
        web.onUIReady = { [weak self] in self?.updateLayers() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    // MARK: WebHost

    func presentApp(origin: Origin, cookie: HTTPCookie) async throws {
        try await web.load(origin: origin, cookie: cookie, into: webHolder)
        // Reveal on `ui_ready`, or shortly after load for a UI that never sends it.
        revealTimer?.invalidate()
        revealTimer = Timer.scheduledTimer(withTimeInterval: 2, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.updateLayers(force: true) }
        }
        updateLayers()
    }

    func tearDownWebApp() {
        revealTimer?.invalidate()
        web.tearDown()
        updateLayers()
    }

    private var forcedReveal = false

    private func updateLayers(force: Bool = false) {
        if force { forcedReveal = true }
        let showWeb = host.phase == .ready && web.isLoaded && (web.uiReadyReceived || forcedReveal)
        if host.phase != .ready { forcedReveal = false }
        web.webView?.isHidden = !showWeb
        statusView.isHidden = showWeb
    }

    private func viewBelowBand(at windowPoint: NSPoint) -> NSView? {
        guard let root = window?.contentView else { return nil }
        let p = root.convert(windowPoint, from: nil)
        if let wv = web.webView, !wv.isHidden { return wv.hitTest(wv.superview!.convert(p, from: root)) ?? wv }
        if !statusView.isHidden { return statusView.hitTest(p) }
        return nil
    }

    // MARK: Window

    func showMain() {
        showWindow(nil)
        window?.makeKeyAndOrderFront(nil)
    }
}

/// A strip over the transparent title bar. Dragging moves the window, a
/// double-click follows the system title-bar setting, and a plain click is
/// passed to the view underneath (so web controls in that strip still work).
/// WKWebView has no `-webkit-app-region`, so the web UI cannot mark drag
/// regions itself; it reserves this strip instead (see README).
final class TitlebarDragView: NSView {
    static let height: CGFloat = 28
    var targetBelow: ((NSPoint) -> NSView?)?

    override func mouseDown(with event: NSEvent) {
        guard let window else { return }
        if window.styleMask.contains(.fullScreen) {
            forward(event, nil)
            return
        }
        if event.clickCount == 2 {
            let action = UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") ?? "Maximize"
            switch action {
            case "Minimize": window.performMiniaturize(nil)
            case "None": break
            default: window.performZoom(nil)
            }
            return
        }
        let start = event.locationInWindow
        while let next = window.nextEvent(matching: [.leftMouseDragged, .leftMouseUp], until: .distantFuture, inMode: .eventTracking, dequeue: true) {
            if next.type == .leftMouseUp {
                forward(event, next)
                return
            }
            let p = next.locationInWindow
            if hypot(p.x - start.x, p.y - start.y) > 3 {
                window.performDrag(with: event)
                return
            }
        }
    }

    private func forward(_ down: NSEvent, _ up: NSEvent?) {
        guard let target = targetBelow?(down.locationInWindow) else { return }
        target.mouseDown(with: down)
        if let up { target.mouseUp(with: up) }
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}
