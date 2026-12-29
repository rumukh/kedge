package io.github.rumukh.sepulkit

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds

/**
 * Wakes the phone up now and then, so that it finds out whether the computers can still reach it.
 * Networks forget silent connections, and they don't tell anyone.
 */
object AlarmClock {
    /**
     * Android can wait up to three quarters of that longer, so that several apps wake up together.
     * While the phone lies somewhere, it's never less than nine minutes.
     */
    private val PAUSE = 10.minutes

    fun set(context: Context, isOn: Boolean) {
        val alarms = context.getSystemService(AlarmManager::class.java)
        val intent = Intent(context, WakeUp::class.java).setAction(WakeUp.CHECK)
        val wakeUp = PendingIntent.getBroadcast(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
        if (!isOn) return alarms.cancel(wakeUp)
        val next = SystemClock.elapsedRealtime() + PAUSE.inWholeMilliseconds
        alarms.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, next, wakeUp)
    }
}

/**
 * Android calls this when it's time for a look, when the phone has started, and when the app has a new
 * version. Each time, it may have to start the app first, and that already does most of it.
 */
class WakeUp : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext as App
        if (intent.action == PUT_AWAY) return app.background.putAway(sessionOf(intent))
        if (intent.action == Intent.ACTION_MY_PACKAGE_REPLACED && app.updates.isOwnWork()) {
            app.background.notices.showUpdate(BuildConfig.VERSION_NAME)
        }
        if (intent.action == Intent.ACTION_BOOT_COMPLETED) app.background.begin()
        // Until it's over, Android doesn't stop the app.
        val isOver = goAsync()
        val main = Handler(Looper.getMainLooper())
        var isDone = false
        val end = {
            if (!isDone) isOver.finish()
            isDone = true
        }
        main.postDelayed(end, LONGEST.inWholeMilliseconds)
        // After a start of the phone and after an update, Android only lets the app listen from here
        // on. What it has tried when it started, a moment ago, was too early.
        app.background.check { main.post(end) }
    }

    companion object {
        const val CHECK = "check"
        const val PUT_AWAY = "putAway"

        /** Android complains if it takes longer than a minute. */
        private val LONGEST = 40.seconds
    }
}
