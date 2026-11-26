import Foundation
import Security
import SwiftRs
import Tauri
import UIKit
import UserNotifications

class SecureSetArgs: Decodable {
    let key: String
    let value: String
}

class SecureKeyArgs: Decodable {
    let key: String
}

/// Native mobile bridge: Keychain-backed credentials plus APNs registration,
/// foreground presentation and notification-tap capture.
class CrossrateMobilePlugin: Plugin, UNUserNotificationCenterDelegate {
    static weak var current: CrossrateMobilePlugin?

    private let service = "com.crossrate.mobile.credentials"
    private let defaults = UserDefaults.standard
    private let tokenKey = "crossrate.push.token"
    private let openedEventKey = "crossrate.push.opened.event"
    private let openedTsKey = "crossrate.push.opened.ts"

    // MARK: - Secure credentials

    private func baseQuery(_ key: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
        ]
    }

    @objc public func secure_set(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(SecureSetArgs.self)
        var query = baseQuery(args.key)
        SecItemDelete(query as CFDictionary)
        query[kSecValueData as String] = Data(args.value.utf8)
        query[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(query as CFDictionary, nil)
        if status == errSecSuccess {
            invoke.resolve(["ok": true])
        } else {
            invoke.reject("Keychain write failed (\(status))")
        }
    }

    @objc public func secure_get(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(SecureKeyArgs.self)
        var query = baseQuery(args.key)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne

        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound {
            invoke.resolve(["value": NSNull()])
            return
        }
        guard status == errSecSuccess, let data = item as? Data,
              let value = String(data: data, encoding: .utf8) else {
            invoke.reject("Keychain read failed (\(status))")
            return
        }
        invoke.resolve(["value": value])
    }

    @objc public func secure_delete(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(SecureKeyArgs.self)
        let status = SecItemDelete(baseQuery(args.key) as CFDictionary)
        if status == errSecSuccess || status == errSecItemNotFound {
            invoke.resolve(["ok": true])
        } else {
            invoke.reject("Keychain delete failed (\(status))")
        }
    }

    // MARK: - Push registration

    @objc public func push_register(_ invoke: Invoke) throws {
        installNotificationOwnership()
        let center = UNUserNotificationCenter.current()
        center.requestAuthorization(options: [.alert, .sound, .badge]) { granted, error in
            if granted {
                DispatchQueue.main.async {
                    UIApplication.shared.registerForRemoteNotifications()
                }
            }
            let result = self.status(error: error?.localizedDescription)
            DispatchQueue.main.async {
                invoke.resolve(result)
            }
        }
    }

    @objc public func push_status(_ invoke: Invoke) throws {
        installNotificationOwnership()
        invoke.resolve(status(error: nil))
    }

    private func installNotificationOwnership() {
        DispatchQueue.main.async {
            CrossrateMobilePlugin.current = self
            UNUserNotificationCenter.current().delegate = self
            self.installAppDelegateHooks()
        }
    }

    /// Tauri has no app-supplied AppDelegate for APNs callbacks, so add the two
    /// optional UIApplicationDelegate methods to the existing delegate class.
    private func installAppDelegateHooks() {
        guard let delegate = UIApplication.shared.delegate else { return }
        let cls: AnyClass = type(of: delegate)

        let tokenSelector = NSSelectorFromString(
            "application:didRegisterForRemoteNotificationsWithDeviceToken:")
        let tokenBlock: @convention(block) (AnyObject, UIApplication, Data) -> Void = {
            _, _, token in
            CrossrateMobilePlugin.current?.store(token: token)
        }
        install(cls: cls, selector: tokenSelector, block: tokenBlock, types: "v@:@@")

        let failSelector = NSSelectorFromString(
            "application:didFailToRegisterForRemoteNotificationsWithError:")
        let failBlock: @convention(block) (AnyObject, UIApplication, NSError) -> Void = {
            _, _, _ in
            // Token registration failed; push_status still reports permission.
        }
        install(cls: cls, selector: failSelector, block: failBlock, types: "v@:@@")
    }

    private func install(
        cls: AnyClass,
        selector: Selector,
        block: Any,
        types: String
    ) {
        let imp = imp_implementationWithBlock(block)
        if let method = class_getInstanceMethod(cls, selector) {
            // Our plugin owns remote-push callbacks; replace a prior handler so
            // the token is not silently lost to another delegate.
            method_setImplementation(method, imp)
        } else {
            types.withCString { class_addMethod(cls, selector, imp, $0) }
        }
    }

    private func store(token: Data) {
        let hex = token.map { String(format: "%02x", $0) }.joined()
        defaults.set(hex, forKey: tokenKey)
    }

    private func apnsEnvironment() -> String {
        if let path = Bundle.main.path(forResource: "embedded", ofType: "mobileprovision"),
           let data = FileManager.default.contents(atPath: path),
           let text = String(data: data, encoding: .isoLatin1),
           let key = text.range(of: "<key>aps-environment</key>") {
            let tail = text[key.upperBound...].prefix(200)
            if tail.contains("<string>production</string>") {
                return "production"
            }
        }
        return "sandbox"
    }

    private func permissionString(_ value: UNAuthorizationStatus) -> String {
        switch value {
        case .authorized, .provisional, .ephemeral:
            return "granted"
        case .denied:
            return "denied"
        case .notDetermined:
            return "prompt"
        @unknown default:
            return "prompt"
        }
    }

    /// Builds the payload and consumes a pending notification tap exactly once.
    private func status(error: String?) -> [String: Any] {
        let semaphore = DispatchSemaphore(value: 0)
        var permission = "prompt"
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            permission = self.permissionString(settings.authorizationStatus)
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + 2)

        var result: [String: Any] = [
            "permission": permission,
            "apnsEnvironment": apnsEnvironment(),
        ]
        if let token = defaults.string(forKey: tokenKey), !token.isEmpty {
            result["token"] = token
        }
        if let eventId = defaults.string(forKey: openedEventKey), !eventId.isEmpty {
            result["openedEventId"] = eventId
            let ts = defaults.object(forKey: openedTsKey) as? NSNumber
            if let ts = ts {
                result["openedObservationTs"] = ts.int64Value
            }
            defaults.removeObject(forKey: openedEventKey)
            defaults.removeObject(forKey: openedTsKey)
        }
        if let error = error {
            result["error"] = error
        }
        return result
    }

    // MARK: - UNUserNotificationCenterDelegate

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler:
            @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        // Foreground: show the remote alert once; do not schedule a second one.
        completionHandler([.banner, .sound, .list])
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let info = response.notification.request.content.userInfo
        if let eventId = info["eventId"] as? String {
            defaults.set(eventId, forKey: openedEventKey)
            if let ts = info["observationTs"] as? NSNumber {
                defaults.set(ts, forKey: openedTsKey)
            } else if let ts = info["observationTs"] as? String, let value = Int64(ts) {
                defaults.set(NSNumber(value: value), forKey: openedTsKey)
            }
        }
        completionHandler()
    }
}

@_cdecl("init_plugin_crossrate_mobile")
public func initPlugin() -> Plugin {
    let plugin = CrossrateMobilePlugin()
    CrossrateMobilePlugin.current = plugin
    DispatchQueue.main.async {
        UNUserNotificationCenter.current().delegate = plugin
    }
    return plugin
}
