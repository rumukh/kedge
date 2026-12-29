package io.github.rumukh.sepulkit

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.SharedPreferences
import android.os.SystemClock
import android.provider.Settings
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes

/**
 * A point in time. The clock can be changed, so only [sinceBoot] says how long something took. It
 * starts again when the phone does, and [boot] says how often that was.
 */
data class Moment(val boot: Int, val sinceBoot: Long, val clock: Long) {
    companion object {
        fun now(context: Context): Moment {
            val boot = Settings.Global.getInt(context.contentResolver, Settings.Global.BOOT_COUNT, 0)
            return Moment(boot, SystemClock.elapsedRealtime(), System.currentTimeMillis())
        }
    }
}

/** A while in which the phone didn't let the app work. It's the last one of so many [times]. */
data class Silence(val from: Long, val until: Long, val times: Int)

/**
 * Finds out whether the phone lets the app work while it isn't open. Some makers stop every app as
 * soon as the phone is locked, even one that's connected and says so in a notification. Nobody tells
 * the app, and its alarm clock is gone after that. But then there's a gap between the moments in
 * which it could do something.
 */
@Stable
class Pulse(private val saved: SharedPreferences) {
    /** What the user should know, until they've put it away. */
    var silence: Silence? by mutableStateOf(read())
        private set

    /** The phone has just started, so it's nobody's fault that the app didn't work before. */
    fun begin(now: Moment) = saved.edit { putInt(BOOT, now.boot).putLong(SINCE_BOOT, now.sinceBoot) }

    /** The app can do something at this moment. Returns how long ago the last one was. */
    fun beat(now: Moment): Duration {
        val last = if (saved.contains(BOOT)) saved.getInt(BOOT, 0) else null
        // If the phone has started again, the app should have, too.
        val start = if (last == now.boot) saved.getLong(SINCE_BOOT, 0) else 0
        val pause = (now.sinceBoot - start).milliseconds
        begin(now)
        if (last == null) return Duration.INFINITE
        if (pause >= LONGEST) {
            val from = now.clock - pause.inWholeMilliseconds
            keep(Silence(from, now.clock, (silence?.times ?: 0) + 1))
        }
        return pause
    }

    /** Nobody expects anything from the app while it isn't open. */
    fun stop() {
        saved.edit { remove(BOOT).remove(SINCE_BOOT) }
        if (silence != null) keep(null)
    }

    fun putAway() = keep(null)

    private fun keep(silence: Silence?) {
        this.silence = silence
        saved.edit {
            if (silence == null) remove(FROM).remove(UNTIL).remove(TIMES)
            else putLong(FROM, silence.from).putLong(UNTIL, silence.until).putInt(TIMES, silence.times)
        }
    }

    private fun read(): Silence? {
        if (!saved.contains(TIMES)) return null
        return Silence(saved.getLong(FROM, 0), saved.getLong(UNTIL, 0), saved.getInt(TIMES, 0))
    }

    private companion object {
        const val BOOT = "boot"
        const val SINCE_BOOT = "sinceBoot"
        const val FROM = "from"
        const val UNTIL = "until"
        const val TIMES = "times"

        /** The alarm clock rings after ten minutes, or up to seven and a half later. */
        val LONGEST = 30.minutes
    }
}

/**
 * Calls [then] when somebody takes the phone into their hand. If it has stopped the app before that,
 * it's the first moment in which the app can do something about it.
 */
class InHand(private val then: () -> Unit) : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = then()

    fun watch(context: Context) {
        val moments = IntentFilter(Intent.ACTION_SCREEN_ON).apply { addAction(Intent.ACTION_USER_PRESENT) }
        ContextCompat.registerReceiver(context, this, moments, ContextCompat.RECEIVER_NOT_EXPORTED)
    }
}
