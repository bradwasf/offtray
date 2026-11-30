import AppKit
import ShellKit
import SwiftUI

/// Native layer shown until the web UI is ready: welcome, loading, error.
struct HostStatusView: View {
    @ObservedObject var host: HostController
    let openHostSettings: () -> Void

    var body: some View {
        ZStack {
            Color.shellBackground.ignoresSafeArea()
            switch host.phase {
            case .welcome:
                WelcomeView(displayName: host.env.identity.displayName, initialDemo: host.settings.demoMode) { demo in
                    host.completeWelcome(demo: demo)
                }
            case .idle, .ready:
                LoadingView(message: "Starting…")
            case .starting(let message):
                LoadingView(message: message)
            case .stopped:
                MessageView(
                    symbol: "pause.circle", title: "The mail server is stopped",
                    message: "Mail does not sync while the server is stopped.",
                    primary: ("Start Server", { host.startServer() }),
                    secondary: [("Server Settings…", openHostSettings)])
            case .failed(let failure):
                MessageView(
                    symbol: "exclamationmark.triangle", title: failure.title, message: failure.message,
                    primary: ("Retry", { host.restartServer() }),
                    secondary: [
                        ("Show Logs", { NSWorkspace.shared.activateFileViewerSelecting([host.logFileURL]) }),
                        ("Server Settings…", openHostSettings),
                    ])
            }
        }
        .foregroundStyle(Color.shellText)
    }
}

struct LoadingView: View {
    let message: String
    var body: some View {
        VStack(spacing: 16) {
            AppMark().frame(width: 56, height: 56)
            ProgressView().controlSize(.small)
            Text(message).font(.system(size: 13)).foregroundStyle(Color.shellSecondary)
        }
        .padding(.top, 28)
    }
}

struct MessageView: View {
    let symbol: String
    let title: String
    let message: String
    let primary: (String, () -> Void)
    let secondary: [(String, () -> Void)]

    var body: some View {
        VStack(spacing: 14) {
            Image(systemName: symbol).font(.system(size: 34, weight: .light)).foregroundStyle(Color.shellAccent)
            Text(title).font(.system(size: 17, weight: .semibold)).multilineTextAlignment(.center)
            Text(message)
                .font(.system(size: 13)).foregroundStyle(Color.shellSecondary)
                .multilineTextAlignment(.center).textSelection(.enabled).frame(maxWidth: 440)
            HStack(spacing: 10) {
                ForEach(Array(secondary.enumerated()), id: \.offset) { _, item in
                    Button(item.0, action: item.1)
                }
                Button(primary.0, action: primary.1).keyboardShortcut(.defaultAction)
            }
            .padding(.top, 6)
        }
        .padding(40)
        .padding(.top, 28)
    }
}

/// First run: explain host mode, show client mode as not yet available.
struct WelcomeView: View {
    let displayName: String
    @State var demo: Bool
    let onContinue: (Bool) -> Void

    init(displayName: String, initialDemo: Bool, onContinue: @escaping (Bool) -> Void) {
        self.displayName = displayName
        self._demo = State(initialValue: initialDemo)
        self.onContinue = onContinue
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack(spacing: 14) {
                AppMark().frame(width: 48, height: 48)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Welcome to \(displayName)").font(.system(size: 22, weight: .semibold))
                    Text("Your mail, synced to a private server on this Mac.").foregroundStyle(Color.shellSecondary)
                }
            }
            ModeCard(
                selected: true, enabled: true, title: "Host on this Mac",
                detail: "This Mac runs your private mail server. It syncs your accounts into an encrypted database on this Mac and keeps keys and passwords in your Keychain. It only syncs while this Mac is on and you are logged in.")
            ModeCard(
                selected: false, enabled: false, title: "Connect to a server on another Mac",
                detail: "Not yet available. Secure remote access is planned for a later release.")
            Toggle("Start with demo data (synthetic messages, no real accounts)", isOn: $demo)
                .toggleStyle(.checkbox).foregroundStyle(Color.shellSecondary)
            HStack {
                Text("Next, you will add accounts in the app.").font(.system(size: 12)).foregroundStyle(Color.shellSecondary)
                Spacer()
                Button("Set Up This Mac") { onContinue(demo) }.keyboardShortcut(.defaultAction).controlSize(.large)
            }
        }
        .frame(maxWidth: 520)
        .padding(36)
        .padding(.top, 28)
    }
}

private struct ModeCard: View {
    let selected: Bool
    let enabled: Bool
    let title: String
    let detail: String

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: selected ? "largecircle.fill.circle" : "circle")
                .foregroundStyle(selected ? Color.shellAccent : Color.shellSecondary)
                .padding(.top, 2)
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(title).font(.system(size: 14, weight: .semibold))
                    if !enabled {
                        Text("Not yet available").font(.system(size: 11, weight: .medium))
                            .padding(.horizontal, 6).padding(.vertical, 2)
                            .background(Capsule().stroke(Color.shellSecondary.opacity(0.6)))
                            .foregroundStyle(Color.shellSecondary)
                    }
                }
                Text(detail).font(.system(size: 12.5)).foregroundStyle(Color.shellSecondary).fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(14)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.shellSurface))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(selected ? Color.shellAccent.opacity(0.7) : Color.white.opacity(0.06)))
        .opacity(enabled ? 1 : 0.55)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(enabled ? [] : .isStaticText)
    }
}

/// The app mark, drawn natively (same geometry as Design/make-icon.swift).
struct AppMark: View {
    var body: some View {
        GeometryReader { geo in
            let s = min(geo.size.width, geo.size.height)
            ZStack {
                Circle().stroke(Color.shellAccent.opacity(0.22), lineWidth: s * 0.086)
                    .frame(width: s * 0.976, height: s * 0.976)
                Circle().trim(from: 0.0, to: 0.361)
                    .stroke(Color.shellAccent, style: StrokeStyle(lineWidth: s * 0.086, lineCap: .round))
                    .rotationEffect(.degrees(189))
                    .frame(width: s * 0.976, height: s * 0.976)
                Circle().fill(Color.shellAccent).frame(width: s * 0.36, height: s * 0.36)
            }
            .frame(width: s, height: s)
        }
        .accessibilityHidden(true)
    }
}
