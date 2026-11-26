import Foundation
import Security
import SwiftRs
import Tauri
import UIKit

class SecureSetArgs: Decodable {
    let key: String
    let value: String
}

class SecureKeyArgs: Decodable {
    let key: String
}

/// Keychain-backed secret storage for the CrossRate server bearer token.
/// Items are device-only and available after first unlock so a background
/// refresh cannot read them while the phone is locked at boot.
class CrossrateMobilePlugin: Plugin {
    private let service = "com.crossrate.mobile.credentials"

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
}

@_cdecl("init_plugin_crossrate_mobile")
public func initPlugin() -> Plugin {
    return CrossrateMobilePlugin()
}
