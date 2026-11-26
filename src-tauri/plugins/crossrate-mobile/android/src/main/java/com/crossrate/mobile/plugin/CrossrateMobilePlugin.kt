package com.crossrate.mobile.plugin

import android.Manifest
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.firebase.messaging.FirebaseMessaging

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
 * the Android Keystore. Push state (device token, last tapped event) is not
 * secret and uses ordinary private preferences.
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

    private val pushPrefs by lazy {
        activity.getSharedPreferences(PUSH_PREFS, Context.MODE_PRIVATE)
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

    @Command
    fun push_register(invoke: Invoke) {
        ensureChannel(activity)

        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 7001)
        }

        try {
            FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
                val result = status()
                if (task.isSuccessful) {
                    val token = task.result
                    pushPrefs.edit().putString(TOKEN_KEY, token).apply()
                    result.put("token", token)
                } else {
                    result.put("error", task.exception?.message ?: "FCM token unavailable")
                }
                invoke.resolve(result)
            }
        } catch (error: Throwable) {
            // Missing google-services.json or Play services: report without
            // crashing the app. Push stays unconfigured until fixed.
            val result = status()
            result.put("error", error.message ?: "Firebase is not configured")
            invoke.resolve(result)
        }
    }

    @Command
    fun push_status(invoke: Invoke) {
        invoke.resolve(status())
    }

    private fun status(): JSObject {
        val result = JSObject()
        result.put("permission", permissionState())
        pushPrefs.getString(TOKEN_KEY, null)?.takeIf { it.isNotEmpty() }?.let {
            result.put("token", it)
        }
        pushPrefs.getString(OPENED_EVENT_KEY, null)?.takeIf { it.isNotEmpty() }?.let { eventId ->
            result.put("openedEventId", eventId)
            pushPrefs.getString(OPENED_TS_KEY, null)?.toLongOrNull()?.let {
                result.put("openedObservationTs", it)
            }
            pushPrefs.edit().remove(OPENED_EVENT_KEY).remove(OPENED_TS_KEY).apply()
        }
        return result
    }

    private fun permissionState(): String {
        if (Build.VERSION.SDK_INT < 33) return "granted"
        return if (ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED
        ) "granted" else "prompt"
    }

    companion object {
        const val PUSH_PREFS = "crossrate_push"
        const val TOKEN_KEY = "token"
        const val OPENED_EVENT_KEY = "openedEventId"
        const val OPENED_TS_KEY = "openedObservationTs"
        const val CHANNEL_ID = "crossrate_alerts"

        fun ensureChannel(context: Context) {
            if (Build.VERSION.SDK_INT < 26) return
            val manager = context.getSystemService(NotificationManager::class.java)
            val existing = manager.getNotificationChannel(CHANNEL_ID)
            if (existing == null) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    "CrossRate alerts",
                    NotificationManager.IMPORTANCE_HIGH
                ).apply {
                    description = "Cross-rate opportunities from your monitor"
                    enableVibration(true)
                }
                manager.createNotificationChannel(channel)
            }
        }
    }
}
