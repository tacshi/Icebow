// Gannet's notice extension. A host seals what a notice it pushes says with the key this device gave
// it, so that Apple's push service and Gannet's carry only "A session has news."; the extension opens
// it before iOS shows the notice. A notice it cannot open shows as it came.

import CryptoKit
import Foundation
import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
    /// The group whose folder holds the key, shared with the app (`notices.key`).
    static let group = "group.app.capyvibe.gannet"

    override func didReceive(
        _ request: UNNotificationRequest,
        withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        guard let content = request.content.mutableCopy() as? UNMutableNotificationContent,
              let told = Self.opened(request.content.userInfo["sealed"])
        else {
            contentHandler(request.content)
            return
        }
        content.title = told["title"] as? String ?? content.title
        content.body = told["body"] as? String ?? content.body
        if let category = told["category"] as? String {
            content.categoryIdentifier = category
        }
        var info = content.userInfo
        info.removeValue(forKey: "sealed")
        for key in ["request", "allow", "deny"] {
            info[key] = told[key]
        }
        content.userInfo = info
        contentHandler(content)
    }

    /// What `sealed` says, opened with the key this device gave its hosts.
    static func opened(_ sealed: Any?) -> [String: Any]? {
        guard let sealed = sealed as? String,
              let combined = Data(base64Encoded: sealed),
              let folder = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group),
              let key = try? Data(contentsOf: folder.appendingPathComponent("notices.key")),
              key.count == 32,
              let box = try? ChaChaPoly.SealedBox(combined: combined),
              let said = try? ChaChaPoly.open(box, using: SymmetricKey(data: key))
        else {
            return nil
        }
        return (try? JSONSerialization.jsonObject(with: said)) as? [String: Any]
    }
}
