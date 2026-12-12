// Alton's notice extension. A host seals what a notice it pushes says with the per-host key this
// device derived for it, authenticated against the routing envelope, so that Apple's push service
// and Alton's carry only "A session has news."; the extension opens it before iOS shows the notice.

import CryptoKit
import Foundation
import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
    /// The group whose folder holds the master key, shared with the app (`notices.key`).
    static let group = "group.app.capyvibe.alton"

    private var contentHandler: ((UNNotificationContent) -> Void)?
    private var sanitizedFallback: UNMutableNotificationContent?

    override func didReceive(
        _ request: UNNotificationRequest,
        withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        self.contentHandler = contentHandler
        guard let content = request.content.mutableCopy() as? UNMutableNotificationContent else {
            contentHandler(request.content)
            return
        }
        let masterKey = Self.loadMasterKey()
        let fallback = Self.stripped(content, hasMasterKey: masterKey != nil)
        self.sanitizedFallback = (fallback.mutableCopy() as? UNMutableNotificationContent)

        guard let masterKey,
              let aad = Self.aad(for: request.content.userInfo),
              let host = request.content.userInfo["host"] as? String,
              !host.isEmpty,
              let told = Self.opened(
                  request.content.userInfo["sealed"],
                  masterKey: masterKey,
                  host: host,
                  aad: aad
              )
        else {
            contentHandler(fallback)
            return
        }

        content.title = told["title"] as? String ?? "Alton"
        content.body = told["body"] as? String ?? "A session has news."
        var info = Self.stripped(
            (request.content.mutableCopy() as? UNMutableNotificationContent) ?? content,
            hasMasterKey: false
        ).userInfo
        if let category = told["category"] as? String,
           let session = info["session"] as? String,
           let reqId = told["request"] as? String,
           let allow = told["allow"] as? String,
           let deny = told["deny"] as? String,
           !session.isEmpty
        {
            content.categoryIdentifier = category
            info["request"] = reqId
            info["allow"] = allow
            info["deny"] = deny
            info["verified"] = Self.actionTag(
                masterKey: masterKey,
                host: host,
                session: session,
                request: reqId,
                allow: allow,
                deny: deny
            )
        } else {
            content.categoryIdentifier = ""
        }
        content.userInfo = info
        contentHandler(content)
    }

    override func serviceExtensionTimeWillExpire() {
        if let contentHandler, let sanitizedFallback {
            contentHandler(sanitizedFallback)
        }
    }

    /// Removes unauthenticated interactive-action fields from cleartext APNs `userInfo`.
    /// When `hasMasterKey` is true (decryption failed or timed out on a keyed device), also resets
    /// alert text to the generic sealed notice and strips unverified `opens`/`host`/`session`
    /// routing keys so forged pushes cannot phish or deep-link into sessions.
    static func stripped(_ content: UNMutableNotificationContent, hasMasterKey: Bool) -> UNMutableNotificationContent {
        content.categoryIdentifier = ""
        var info = content.userInfo
        for key in ["sealed", "request", "allow", "deny", "verified", "alton_local", "home"] {
            info.removeValue(forKey: key)
        }
        if hasMasterKey {
            content.title = "Alton"
            content.body = "A session has news."
            for key in ["opens", "host", "session"] {
                info.removeValue(forKey: key)
            }
        }
        content.userInfo = info
        return content
    }

    static func loadMasterKey() -> Data? {
        guard let folder = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group),
              let key = try? Data(contentsOf: folder.appendingPathComponent("notices.key")),
              key.count == 32
        else {
            return nil
        }
        return key
    }

    static func aad(for info: [AnyHashable: Any]) -> Data? {
        guard let opens = info["opens"] as? String,
              let host = info["host"] as? String,
              !host.isEmpty
        else {
            return nil
        }
        switch opens {
        case "session":
            guard let session = info["session"] as? String, !session.isEmpty else { return nil }
            return Data("session:\(host):\(session)".utf8)
        case "screen":
            return Data("screen:\(host)".utf8)
        case "rex":
            return Data("rex:\(host)".utf8)
        default:
            return nil
        }
    }

    static func derivedHostKey(masterKey: Data, host: String) -> SymmetricKey {
        let mac = HMAC<SHA256>.authenticationCode(
            for: Data("alton-push-host:\(host)".utf8),
            using: SymmetricKey(data: masterKey)
        )
        return SymmetricKey(data: Data(mac))
    }

    static func actionTag(
        masterKey: Data,
        host: String,
        session: String,
        request: String,
        allow: String,
        deny: String
    ) -> String {
        var msg = Data("alton-push-verified-v2".utf8)
        for field in [host, session, request, allow, deny] {
            let utf8 = Data(field.utf8)
            msg.append(Data(":\(utf8.count):".utf8))
            msg.append(utf8)
        }
        let mac = HMAC<SHA256>.authenticationCode(for: msg, using: SymmetricKey(data: masterKey))
        return mac.map { String(format: "%02x", $0) }.joined()
    }

    /// What `sealed` says, opened with the host-specific key derived from `notices.key` and `host`,
    /// authenticating `aad`.
    static func opened(_ sealed: Any?, masterKey: Data, host: String, aad: Data) -> [String: Any]? {
        guard let sealed = sealed as? String,
              let combined = Data(base64Encoded: sealed),
              let box = try? ChaChaPoly.SealedBox(combined: combined)
        else {
            return nil
        }
        let hostKey = derivedHostKey(masterKey: masterKey, host: host)
        guard let said = try? ChaChaPoly.open(box, using: hostKey, authenticating: aad) else {
            return nil
        }
        return (try? JSONSerialization.jsonObject(with: said)) as? [String: Any]
    }
}
