import AppKit
import ServiceManagement
import ShellKit
import SwiftUI

/// "Open at login" through SMAppService.mainApp. Never touched in smoke mode.
@MainActor
final class LoginItemController: ObservableObject {
    @Published private(set) var status: SMAppService.Status = .notRegistered
    @Published private(set) var lastError: String?

    init() { refresh() }

    func refresh() { status = SMAppService.mainApp.status }

    var isOn: Bool { status == .enabled || status == .requiresApproval }

    func set(_ on: Bool) {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            lastError = nil
        } catch {
            lastError = (error as NSError).localizedDescription
        }
        refresh()
    }

    func unregisterIfNeeded() {
        if isOn { set(false) }
    }

    func openSystemSettings() { SMAppService.openSystemSettingsLoginItems() }
}

struct SettingsView: View {
    @ObservedObject var host: HostController
    @ObservedObject var settings: AppSettings
    @ObservedObject var loginItems: LoginItemController
    @State private var confirmDelete = false
    @State private var deleteError: String?
    @State private var removedRegistration = false

    var body: some View {
        Form {
            Section("Server") {
                LabeledContent("Status") {
                    HStack(spacing: 6) {
                        Circle().fill(statusColor).frame(width: 8, height: 8)
                        Text(statusText)
                    }
                }
                LabeledContent("Address", value: host.ready.map { "127.0.0.1:\($0.port)" } ?? "—")
                LabeledContent("Server version", value: host.ready?.displayVersion ?? "—")
                LabeledContent("Uptime") {
                    if let since = host.runningSince {
                        TimelineView(.periodic(from: .now, by: 1)) { context in
                            Text(Duration.seconds(Int(context.date.timeIntervalSince(since))).formatted(.time(pattern: .hourMinuteSecond)))
                                .monospacedDigit()
                        }
                    } else {
                        Text("—")
                    }
                }
                HStack {
                    Button("Start") { host.startServer() }.disabled(host.serverState.isActive)
                    Button("Stop") { host.stopServer() }.disabled(!host.serverState.isActive)
                    Button("Restart") { host.restartServer() }
                }
            }

            Section("Data") {
                LabeledContent("Location") {
                    Text(host.dataDirectoryURL.path).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                }
                HStack {
                    Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting([host.dataDirectoryURL]) }
                    Button("Show Logs") { NSWorkspace.shared.activateFileViewerSelecting([host.logFileURL]) }
                }
                Text("Your mail is stored encrypted. The key is kept in your Keychain, never next to the data.")
                    .font(.caption).foregroundStyle(.secondary)
            }

            Section("Running") {
                Toggle("Keep the server running when the window is closed", isOn: $settings.keepRunningInBackground)
                Text(
                    settings.keepRunningInBackground
                        ? "Closing the window keeps syncing. Quit the app to stop the server."
                        : "Closing the window quits the app and stops the server."
                ).font(.caption).foregroundStyle(.secondary)
                Toggle("Open at login", isOn: Binding(get: { loginItems.isOn }, set: { loginItems.set($0) }))
                if loginItems.status == .requiresApproval {
                    HStack {
                        Text("Waiting for approval in System Settings.").font(.caption)
                        Button("Open Login Items") { loginItems.openSystemSettings() }
                    }
                }
                if let e = loginItems.lastError { Text(e).font(.caption).foregroundStyle(.red) }
            }

            Section("Demo") {
                Toggle("Demo mode (synthetic data, no real accounts)", isOn: $settings.demoMode)
                    .onChange(of: settings.demoMode) { _, _ in
                        if host.serverState.isActive { host.restartServer() }
                    }
                Text("Changing this restarts the server.").font(.caption).foregroundStyle(.secondary)
            }

            Section("Uninstall") {
                Text(
                    "To uninstall, stop the server and remove the login registration here, then move the app to the Trash. Your encrypted mail data and its Keychain key are kept unless you delete them below."
                ).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                Button("Stop Server and Remove Login Registration") {
                    host.stopServer()
                    loginItems.unregisterIfNeeded()
                    removedRegistration = true
                }
                if removedRegistration { Text("Server stopped. The app is no longer registered to open at login.").font(.caption) }
                Button("Delete Local Data…", role: .destructive) { confirmDelete = true }
                if let deleteError { Text(deleteError).font(.caption).foregroundStyle(.red) }
            }

            if host.env.identity.isDevelopmentBuild {
                Section {
                    Text("Local development build: not signed with a Developer ID and not notarized.")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
        }
        .formStyle(.grouped)
        .frame(minWidth: 520, minHeight: 600)
        .confirmationDialog("Delete all local data?", isPresented: $confirmDelete) {
            Button("Delete Local Data", role: .destructive) {
                host.deleteLocalData { error in deleteError = error.map { ($0 as NSError).localizedDescription } }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(
                "This stops the server and permanently deletes the encrypted mail database, settings and logs in \(host.dataDirectoryURL.path), plus the database key and stored account passwords in your Keychain. Mail on your providers is not affected. This cannot be undone."
            )
        }
    }

    private var statusText: String {
        switch host.serverState {
        case .idle: return "Not started"
        case .starting: return "Starting"
        case .running: return host.session?.demo == true ? "Running (demo data)" : "Running"
        case .stopping: return "Stopping"
        case .stopped: return "Stopped"
        case .restarting: return "Restarting after a crash"
        case .crashed: return "Failed"
        }
    }

    private var statusColor: Color {
        switch host.serverState {
        case .running: return .green
        case .starting, .stopping, .restarting: return .yellow
        case .crashed: return .red
        case .idle, .stopped: return .gray
        }
    }
}

@MainActor
final class SettingsWindowController: NSWindowController {
    init(host: HostController, settings: AppSettings, loginItems: LoginItemController) {
        let controller = NSHostingController(rootView: SettingsView(host: host, settings: settings, loginItems: loginItems))
        let window = NSWindow(contentViewController: controller)
        window.title = "\(host.env.identity.displayName) Server Settings"
        window.styleMask = [.titled, .closable, .miniaturizable, .resizable]
        window.isReleasedWhenClosed = false
        window.setContentSize(NSSize(width: 560, height: 680))
        super.init(window: window)
        window.center()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }
}
