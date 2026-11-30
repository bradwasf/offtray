import AppKit
import ShellKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuItemValidation {
    private var env: AppEnvironment!
    private var settings: AppSettings!
    private var host: HostController!
    private var web: WebContainer!
    private var mainWindow: MainWindowController!
    private var settingsWindow: SettingsWindowController?
    private var loginItems: LoginItemController?
    private var notifications: NotificationPresenter!
    private var smoke: SmokeTestRunner?
    private var signalSources: [DispatchSourceSignal] = []
    private var terminationRequested = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            env = try AppEnvironment.make(arguments: CommandLine.arguments)
        } catch {
            let alert = NSAlert()
            alert.messageText = "This copy of the app is incomplete"
            alert.informativeText = String(describing: error)
            alert.runModal()
            exit(1)
        }
        installSignalHandlers()

        settings = AppSettings(defaults: env.defaults, firstRunCompleted: env.isSmoke ? true : nil)
        host = HostController(env: env, settings: settings)
        web = WebContainer(identity: env.identity)
        notifications = NotificationPresenter(appName: env.identity.displayName)
        mainWindow = MainWindowController(host: host, web: web) { [weak self] in self?.openHostSettings(nil) }
        host.webHost = mainWindow
        web.onShowHostSettings = { [weak self] in self?.openHostSettings(nil) }
        NSApp.mainMenu = MainMenu.build(appName: env.identity.displayName, target: self)

        if case .smoke(let output) = env.mode {
            let runner = SmokeTestRunner(env: env, host: host, web: web, window: mainWindow, outputPath: output)
            smoke = runner
            runner.start()
            return
        }

        loginItems = LoginItemController()
        host.onBadge = { NotificationPresenter.setBadge($0) }
        host.onNotify = { [weak self] title, body in self?.notifications.post(title: title, body: body) }
        mainWindow.showMain()
        NSApp.activate()
        host.begin()
    }

    /// SIGTERM/SIGINT (logout, `kill`, Ctrl-C in a terminal) go through the
    /// normal quit path so the server is shut down gracefully.
    private func installSignalHandlers() {
        for sig in [SIGTERM, SIGINT] {
            signal(sig, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
            source.setEventHandler { MainActor.assumeIsolated { NSApp.terminate(nil) } }
            source.resume()
            signalSources.append(source)
        }
    }

    // MARK: Lifecycle

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        // Background hosting: closing the window keeps the server (and the app) running.
        !(settings?.keepRunningInBackground ?? true)
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag { mainWindow?.showMain() }
        return true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let host, !env.isSmoke, host.serverState.isActive else { return .terminateNow }
        if terminationRequested { return .terminateLater }
        terminationRequested = true
        // Quitting always stops the server. The supervisor escalates
        // shutdown -> SIGTERM -> SIGKILL on its own; the watchdog only
        // guarantees the app is never stuck.
        var replied = false
        let reply = {
            guard !replied else { return }
            replied = true
            NSApp.reply(toApplicationShouldTerminate: true)
        }
        host.stopServer { reply() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 12) {
            MainActor.assumeIsolated {
                host.abandonServer()
                reply()
            }
        }
        return .terminateLater
    }

    func applicationWillTerminate(_ notification: Notification) {
        // Belt and braces: if anything is still running, stdin EOF makes it exit.
        host?.abandonServer()
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool { true }

    // MARK: Menu actions

    @objc func performShellCommand(_ sender: Any?) {
        guard let raw = (sender as? NSMenuItem)?.representedObject as? String, let command = ShellCommand(rawValue: raw) else { return }
        web.dispatch(command)
    }

    @objc func openSettings(_ sender: Any?) {
        // The web UI owns account settings; before it is up, show the native host settings.
        if host.phase == .ready, web.isLoaded {
            web.dispatch(.settings)
        } else {
            openHostSettings(sender)
        }
    }

    @objc func openHostSettings(_ sender: Any?) {
        guard !env.isSmoke else { return }
        if settingsWindow == nil, let loginItems {
            settingsWindow = SettingsWindowController(host: host, settings: settings, loginItems: loginItems)
        }
        loginItems?.refresh()
        settingsWindow?.showWindow(nil)
        settingsWindow?.window?.makeKeyAndOrderFront(nil)
    }

    @objc func reloadPage(_ sender: Any?) { web.reload() }

    @objc func showLogs(_ sender: Any?) {
        NSWorkspace.shared.activateFileViewerSelecting([host.logFileURL])
    }

    @objc func showMainWindow(_ sender: Any?) { mainWindow.showMain() }

    @objc func showAbout(_ sender: Any?) {
        var credits = "A self-hosted mail client. Apache License 2.0.\nThe product name is provisional."
        switch env.identity.buildKind {
        case .developerID: break
        case .localDevelopment: credits = "LOCAL DEVELOPMENT BUILD\nNot signed with a Developer ID and not notarized.\n\n" + credits
        case .debug: credits = "DEBUG BUILD\n\n" + credits
        }
        let style = NSMutableParagraphStyle()
        style.alignment = .center
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: env.identity.displayName,
            .applicationVersion: env.identity.version + (env.identity.isDevelopmentBuild ? " (dev)" : ""),
            .version: "",
            .credits: NSAttributedString(
                string: credits,
                attributes: [.font: NSFont.systemFont(ofSize: 11), .foregroundColor: NSColor.secondaryLabelColor, .paragraphStyle: style]),
        ])
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        switch menuItem.action {
        case #selector(performShellCommand(_:)):
            return host?.phase == .ready && web?.isLoaded == true
        case #selector(reloadPage(_:)):
            return web?.isLoaded == true
        default:
            return true
        }
    }
}
