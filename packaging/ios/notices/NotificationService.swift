// Icebow's notice extension. A host seals what a notice it pushes says with the per-host key this
// device derived for it, authenticated against the routing envelope, so that Apple's push service
// and Icebow's carry only "A session has news."; the extension opens it before iOS shows the notice.

import CryptoKit
import Foundation
import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
    /// The group whose folder holds the master key, shared with the app (`notices.key`).
    static let group = "group.dev.icebow.app"

    /// Shared thread identifier so all Icebow notifications stack into one group on iOS Lock
    /// Screen and Notification Center while per-session `apns-collapse-id` still replaces updates
    /// for the same session.
    static let groupThreadID = "icebow"

    private static let strippedActionKeys = [
        "sealed", "request", "allow", "deny", "verified", "icebow_local", "home",
    ]

    private let lock = NSLock()
    private var contentHandler: ((UNNotificationContent) -> Void)?
    private var sanitizedFallback: UNMutableNotificationContent?

    private func takeContentHandler() -> ((UNNotificationContent) -> Void)? {
        lock.lock()
        defer { lock.unlock() }
        let handler = contentHandler
        contentHandler = nil
        sanitizedFallback = nil
        return handler
    }

    override func didReceive(
        _ request: UNNotificationRequest,
        withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        guard let fallbackContent = request.content.mutableCopy() as? UNMutableNotificationContent,
              let content = request.content.mutableCopy() as? UNMutableNotificationContent
        else {
            contentHandler(request.content)
            return
        }
        let masterKey = Self.loadMasterKey()
        let fallback = Self.stripped(fallbackContent, hasMasterKey: masterKey != nil)

        lock.lock()
        self.contentHandler = contentHandler
        self.sanitizedFallback = (fallback.mutableCopy() as? UNMutableNotificationContent) ?? fallback
        lock.unlock()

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
            takeContentHandler()?(fallback)
            return
        }

        content.title = told["title"] as? String ?? "Icebow"
        content.body = told["body"] as? String ?? "A session has news."
        content.threadIdentifier = Self.groupThreadID
        var info = request.content.userInfo
        for key in Self.strippedActionKeys {
            info.removeValue(forKey: key)
        }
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
        takeContentHandler()?(content)
    }

    override func serviceExtensionTimeWillExpire() {
        lock.lock()
        let fallback = sanitizedFallback
        lock.unlock()
        if let fallback, let handler = takeContentHandler() {
            handler(fallback)
        }
    }

    /// Removes unauthenticated interactive-action fields from cleartext APNs `userInfo`.
    /// When `hasMasterKey` is true or a `"sealed"` payload is present (including Before-First-Unlock
    /// when `notices.key` cannot yet be read), also resets alert text to the generic sealed notice
    /// and strips unverified `opens`/`host`/`session` routing keys so forged pushes cannot phish or
    /// deep-link into sessions.
    static func stripped(_ content: UNMutableNotificationContent, hasMasterKey: Bool) -> UNMutableNotificationContent {
        let hasSealed = content.userInfo["sealed"] != nil
        content.categoryIdentifier = ""
        content.threadIdentifier = Self.groupThreadID
        var info = content.userInfo
        for key in strippedActionKeys {
            info.removeValue(forKey: key)
        }
        if hasMasterKey || hasSealed {
            content.title = "Icebow"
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
        case "app":
            return Data("app:\(host)".utf8)
        default:
            return nil
        }
    }

    static func derivedHostKey(masterKey: Data, host: String) -> SymmetricKey {
        let mac = HMAC<SHA256>.authenticationCode(
            for: Data("icebow-push-host:\(host)".utf8),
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
        var msg = Data("icebow-push-verified-v2".utf8)
        for field in [host, session, request, allow, deny] {
            let utf8 = Data(field.utf8)
            msg.append(Data(":\(utf8.count):".utf8))
            msg.append(utf8)
        }
        let mac = HMAC<SHA256>.authenticationCode(for: msg, using: SymmetricKey(data: masterKey))
        return mac.map { String(format: "%02x", $0) }.joined()
    }

    /// Maximum acceptable clock skew / delivery age for sealed push payloads (15 minutes).
    static let maxReplayWindowSeconds: TimeInterval = 15 * 60

    /// What `sealed` says, opened with the host-specific key derived from `notices.key` and `host`,
    /// authenticating `aad` and rejecting payloads outside the 15-minute replay window.
    static func opened(_ sealed: Any?, masterKey: Data, host: String, aad: Data, now: Date = Date()) -> [String: Any]? {
        guard let sealed = sealed as? String,
              let combined = Data(base64Encoded: sealed),
              let box = try? ChaChaPoly.SealedBox(combined: combined)
        else {
            return nil
        }
        let hostKey = derivedHostKey(masterKey: masterKey, host: host)
        guard let said = try? ChaChaPoly.open(box, using: hostKey, authenticating: aad),
              let parsed = (try? JSONSerialization.jsonObject(with: said)) as? [String: Any]
        else {
            return nil
        }
        let issuedAt: TimeInterval?
        if let num = parsed["iat"] as? NSNumber {
            issuedAt = num.doubleValue
        } else if let str = parsed["iat"] as? String {
            issuedAt = Double(str)
        } else {
            issuedAt = nil
        }
        guard let iat = issuedAt,
              abs(now.timeIntervalSince1970 - iat) <= maxReplayWindowSeconds
        else {
            return nil
        }
        return parsed
    }
}
