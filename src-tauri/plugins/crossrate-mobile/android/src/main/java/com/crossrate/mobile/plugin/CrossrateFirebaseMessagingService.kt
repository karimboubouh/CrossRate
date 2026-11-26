package com.crossrate.mobile.plugin

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

/**
 * FCM messages are data-only, so this service creates the visible notification
 * exactly once in both foreground and background. No second local notification
 * is added for the same event.
 */
class CrossrateFirebaseMessagingService : FirebaseMessagingService() {
    override fun onNewToken(token: String) {
        getSharedPreferences(CrossrateMobilePlugin.PUSH_PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(CrossrateMobilePlugin.TOKEN_KEY, token)
            .apply()
    }

    override fun onMessageReceived(message: RemoteMessage) {
        val data = message.data
        val title = data["title"] ?: "CrossRate"
        val body = data["body"] ?: return
        val eventId = data["eventId"] ?: ""
        val observationTs = data["observationTs"] ?: ""

        CrossrateMobilePlugin.ensureChannel(this)

        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
            android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            return
        }

        val tap = Intent(this, CrossrateTapActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
            putExtra("eventId", eventId)
            putExtra("observationTs", observationTs)
        }
        val pending = PendingIntent.getActivity(
            this,
            eventId.hashCode(),
            tap,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val notification = NotificationCompat.Builder(this, CrossrateMobilePlugin.CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_crossrate_notification)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_ALARM)
            .setAutoCancel(true)
            .setContentIntent(pending)
            .build()

        NotificationManagerCompat.from(this).notify(eventId.hashCode(), notification)
    }
}
