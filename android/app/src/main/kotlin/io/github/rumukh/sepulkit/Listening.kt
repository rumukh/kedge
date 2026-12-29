package io.github.rumukh.sepulkit

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat

/**
 * Keeps the app alive while it isn't open. It does nothing, and only that it's there counts: Android
 * leaves an app alone as long as the user can see that it's working, so there has to be a
 * notification.
 */
class Listening : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            val type = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            ServiceCompat.startForeground(this, ID, notification(this, text), type)
            isRunning = true
        } catch (error: IllegalStateException) {
            // Android has started it again, but doesn't let it work. The alarm clock is still there.
            Log.w("phone", "can't go on listening: ${error.message}")
            stopSelf()
            return START_NOT_STICKY
        }
        return START_STICKY
    }

    override fun onDestroy() {
        isRunning = false
    }

    companion object {
        private const val ID = 1

        @Volatile private var text = "Looking for your computers"
        @Volatile private var isRunning = false

        /** The user doesn't want to see its notification. It works without that, too. */
        @Volatile private var isPutAway = false

        fun putAway() {
            isPutAway = true
        }

        fun set(context: Context, isOn: Boolean) {
            val service = Intent(context, Listening::class.java)
            if (!isOn) {
                isPutAway = false
                context.stopService(service)
                return
            }
            // If the user has just allowed notifications, this one isn't there yet.
            if (isRunning && (isPutAway || isShown(context))) return
            try {
                context.startForegroundService(service)
            } catch (error: IllegalStateException) {
                // Nobody looks at the app, and Android only allows it to those that may always run.
                Log.w("phone", "can't listen: ${error.message}")
            }
        }

        /** Says in the notification which computers can reach the phone. */
        fun say(context: Context, hosts: List<Host>) {
            val new = describe(hosts)
            if (new == text) return
            text = new
            // It may not be there yet: Android can take ten seconds until it shows the first one.
            if (isRunning && !isPutAway) update(context, new)
        }

        private fun isShown(context: Context): Boolean {
            val shown = NotificationManagerCompat.from(context).activeNotifications
            return shown.any { it.id == ID && it.tag == null }
        }

        @SuppressLint("MissingPermission") // `areNotificationsEnabled` is the same question.
        private fun update(context: Context, text: String) {
            val notices = NotificationManagerCompat.from(context)
            if (notices.areNotificationsEnabled()) notices.notify(ID, notification(context, text))
        }

        fun describe(hosts: List<Host>): String {
            val (there, missing) = hosts.partition { it.alerts == Alerts.On }
            return when {
                hosts.isEmpty() -> "No computer is paired with this phone"
                missing.isEmpty() -> "Connected to ${names(there)}"
                there.isNotEmpty() -> "Connected to ${names(there)}, but not to ${names(missing)}"
                missing.any { it.alerts == Alerts.Looking } -> "Looking for your computers"
                missing.any { it.alerts == Alerts.Away } -> "No computer can be reached"
                else -> "Open the app to see why it doesn't work"
            }
        }

        private fun names(hosts: List<Host>): String {
            val names = hosts.map { it.name }
            val start = names.dropLast(1).joinToString(", ")
            return listOf(start, names.last()).filter(String::isNotEmpty).joinToString(" and ")
        }

        private fun notification(context: Context, text: String) =
            NotificationCompat.Builder(context, Notices.CONNECTION)
                .setSmallIcon(R.drawable.notice)
                .setContentTitle("Listening for your agents")
                .setContentText(text)
                .setOngoing(true)
                .setSilent(true)
                .setShowWhen(false)
                .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_DEFERRED)
                .setContentIntent(
                    PendingIntent.getActivity(
                        context,
                        0,
                        Intent(context, MainActivity::class.java),
                        PendingIntent.FLAG_IMMUTABLE,
                    )
                )
                .setDeleteIntent(
                    PendingIntent.getBroadcast(
                        context,
                        0,
                        Intent(context, WakeUp::class.java).setAction(WakeUp.PUT_AWAY),
                        PendingIntent.FLAG_IMMUTABLE,
                    )
                )
                .build()
    }
}
