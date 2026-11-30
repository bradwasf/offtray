import AppKit
import UserNotifications

/// Posts the server's `notify` messages. Permission is requested the first
/// time a notification is actually needed, never at launch. The content is
/// whatever the server sends (minimal by default: no sender, no subject).
@MainActor
final class NotificationPresenter {
    private let appName: String

    init(appName: String) { self.appName = appName }

    func post(title: String, body: String) {
        let center = UNUserNotificationCenter.current()
        let appName = self.appName
        Task {
            var status = await center.notificationSettings().authorizationStatus
            if status == .notDetermined {
                _ = try? await center.requestAuthorization(options: [.alert, .sound])
                status = await center.notificationSettings().authorizationStatus
            }
            guard status == .authorized || status == .provisional else { return }
            let content = UNMutableNotificationContent()
            content.title = title.isEmpty ? appName : title
            content.body = body
            try? await center.add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
        }
    }

    static func setBadge(_ count: Int) {
        NSApp.dockTile.badgeLabel = count > 0 ? (count > 9999 ? "9999+" : String(count)) : nil
    }
}
