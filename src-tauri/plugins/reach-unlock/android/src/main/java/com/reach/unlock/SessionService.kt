package com.reach.unlock

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * Keeps Reach running while a session is open and another app is in front.
 *
 * Android freezes or ends an app soon after it leaves the screen, and its
 * connections go with it. A foreground service, with the notification that
 * comes with it, is how an app says it is still at work; Termux does the same.
 * It does nothing itself: the connections live in Reach's own process.
 *
 * Everything here runs on the main thread.
 */
class SessionService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Always, even when there is nothing left to keep: Android crashes an
        // app whose service was started and never came to the foreground.
        val notification = build(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(ID, notification)
        }
        running = this
        if (sessions == 0) stopSelf()
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        running = null
        super.onDestroy()
    }

    companion object {
        private const val TAG = "ReachSessions"
        private const val CHANNEL = "sessions"
        private const val ID = 1

        // The activity's result is not used, so any number will do.
        private const val ASK_NOTIFICATIONS = 7301

        // Set once it is in the foreground, so it can be stopped safely.
        @SuppressLint("StaticFieldLeak")
        private var running: SessionService? = null
        private var sessions = 0
        private var channelName = "Reach"
        private var text = ""
        private var asked = false

        /** Start, update or stop the service, for `count` open sessions. */
        fun update(activity: Activity, count: Int, channelName: String, text: String) {
            sessions = count
            this.channelName = channelName
            this.text = text

            if (count == 0) {
                // One still starting stops itself in onStartCommand.
                running?.stopSelf()
                return
            }
            askForNotifications(activity)
            if (running != null) {
                val manager = activity.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
                manager.notify(ID, build(activity))
                return
            }
            try {
                ContextCompat.startForegroundService(activity, Intent(activity, SessionService::class.java))
            } catch (e: IllegalStateException) {
                // Android 12 and later refuse it to an app already in the
                // background. The session goes on, unprotected.
                Log.w(TAG, "Android refused to keep the sessions running", e)
            }
        }

        /**
         * Android 13 shows the notification only if the user allows it. The
         * service runs either way, so this is asked once and not insisted on.
         */
        private fun askForNotifications(activity: Activity) {
            if (asked || Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
            asked = true
            if (activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), ASK_NOTIFICATIONS)
            }
        }

        private fun build(context: Context): Notification {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
                // Low: no sound. Creating it again only renames it.
                manager.createNotificationChannel(
                    NotificationChannel(CHANNEL, channelName, NotificationManager.IMPORTANCE_LOW),
                )
            }
            val open = context.packageManager.getLaunchIntentForPackage(context.packageName)?.let {
                PendingIntent.getActivity(context, 0, it, PendingIntent.FLAG_IMMUTABLE)
            }
            return NotificationCompat.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_reach_sessions)
                .setContentTitle("Reach")
                .setContentText(text)
                .setContentIntent(open)
                .setOngoing(true)
                .setShowWhen(false)
                .build()
        }
    }
}
