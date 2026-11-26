package com.crossrate.mobile.plugin

import android.app.Activity
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class SecureSetArgs {
    var key: String? = null
    var value: String? = null
}

@InvokeArg
class SecureKeyArgs {
    var key: String? = null
}

/**
 * Credentials live in EncryptedSharedPreferences whose master key is held by
 * the Android Keystore. The plaintext bearer token never reaches app storage.
 */
@TauriPlugin
class CrossrateMobilePlugin(private val activity: Activity) : Plugin(activity) {
    private val prefs by lazy {
        val masterKey = MasterKey.Builder(activity)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            activity,
            "crossrate_secure",
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM
        )
    }

    @Command
    fun secure_set(invoke: Invoke) {
        val args = invoke.parseArgs(SecureSetArgs::class.java)
        val key = args.key
        val value = args.value
        if (key.isNullOrBlank() || value == null) {
            invoke.reject("key and value are required")
            return
        }
        prefs.edit().putString(key, value).apply()
        invoke.resolve(JSObject())
    }

    @Command
    fun secure_get(invoke: Invoke) {
        val args = invoke.parseArgs(SecureKeyArgs::class.java)
        val key = args.key
        if (key.isNullOrBlank()) {
            invoke.reject("key is required")
            return
        }
        val result = JSObject()
        result.put("value", prefs.getString(key, null) ?: org.json.JSONObject.NULL)
        invoke.resolve(result)
    }

    @Command
    fun secure_delete(invoke: Invoke) {
        val args = invoke.parseArgs(SecureKeyArgs::class.java)
        val key = args.key
        if (key.isNullOrBlank()) {
            invoke.reject("key is required")
            return
        }
        prefs.edit().remove(key).apply()
        invoke.resolve(JSObject())
    }
}
