package com.crossrate.mobile.plugin

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle

/**
 * Invisible trampoline for notification taps. It records the event for the Rust
 * poller, then brings the real app to the front. Keeping this separate means the
 * generated MainActivity does not need manual onNewIntent plumbing.
 */
class CrossrateTapActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val prefs = getSharedPreferences(CrossrateMobilePlugin.PUSH_PREFS, Context.MODE_PRIVATE)
        val eventId = intent.getStringExtra("eventId") ?: ""
        val observationTs = intent.getStringExtra("observationTs") ?: ""
        prefs.edit()
            .putString(CrossrateMobilePlugin.OPENED_EVENT_KEY, eventId)
            .putString(CrossrateMobilePlugin.OPENED_TS_KEY, observationTs)
            .apply()

        val launch = packageManager.getLaunchIntentForPackage(packageName)
        if (launch != null) {
            launch.flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
            startActivity(launch)
        }
        finish()
    }
}
