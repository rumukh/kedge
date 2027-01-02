package io.github.rumukh.sepulkit

import android.app.ActivityManager
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes

/**
 * What the app does while nobody looks at it: it stays in touch with the computers, in the way that
 * the user has chosen, and says when somebody is needed.
 */
class Background(private val context: Context, private val core: Core, private val wishes: Wishes) {
    val notices = Notices(context)
    val pulse = Pulse(context.getSharedPreferences("pulse", Context.MODE_PRIVATE))
    private val awake = Awake(context)

    /** Whether the user counts on hearing from their agents while the app isn't open. */
    private val isAwaited: Boolean
        get() = wishes.hears == Hears.AtOnce || wishes.hears == Hears.NowAndThen

    /**
     * The app has just started or is open again, or the user has chosen or allowed something. If
     * Android didn't let the app work in the background, it does now.
     */
    fun apply() {
        core.order(Order.Listen(always = isAwaited))
        AlarmClock.set(context, isOn = isAwaited)
        Listening.set(context, isOn = wishes.hears == Hears.AtOnce)
    }

    private val main = Handler(Looper.getMainLooper())

    /** Whether somebody looks at the app. */
    private var isOpen = false

    fun open() {
        isOpen = true
        main.removeCallbacks(leaveRecentApps)
        beat()
        apply()
    }

    fun close() {
        isOpen = false
    }

    /** Among the recent apps, Android shows what was on the screen the last time, also if that's gone now. */
    private val leaveRecentApps = Runnable {
        val tasks = context.getSystemService(ActivityManager::class.java).appTasks
        tasks.forEach(ActivityManager.AppTask::finishAndRemoveTask)
    }

    /** Somebody may just be opening the app, and then there's a new picture of it anyway. */
    private fun leaveRecentAppsSoon() {
        main.post { if (!isOpen) main.postDelayed(leaveRecentApps, LONGEST_START) }
    }

    /** The phone has just started, and lets the app work from now on. */
    fun begin() {
        if (isAwaited) pulse.begin(Moment.now(context))
    }

    /** Somebody has the phone in their hand. It may have stopped the app before that. */
    fun wake() {
        if (!isAwaited) return
        val pause = beat()
        Log.i("phone", "somebody has the phone in their hand, after $pause")
        // If the phone has stopped the app, this is gone.
        AlarmClock.set(context, isOn = true)
        if (pause > OFTEN) core.order(Order.Check)
    }

    /**
     * It's time for a look, so the app finds out whether the computers can still reach it. [then] is
     * called when the phone can sleep again.
     */
    fun check(then: () -> Unit) {
        beat()
        apply()
        awake.check(then)
        core.order(Order.Check)
    }

    private fun beat(): Duration {
        if (isAwaited) return pulse.beat(Moment.now(context))
        pulse.stop()
        return Duration.INFINITE
    }

    /** The user has put a notification away. Without a session, it's the one that's always there. */
    fun putAway(session: SessionKey?) {
        if (session == null) return Listening.putAway()
        notices.forget(session)
        core.order(Order.PutAway(session))
    }

    /**
     * Returns whether somebody else has to know it, too. What Rust says comes in its order, and only
     * the last of it lets the phone sleep. So all of this has to happen here and now.
     */
    fun take(show: Show): Boolean {
        when (show) {
            is Show.Notice -> notices.show(show.notice)
            is Show.NoticeOver -> notices.remove(show.session)
            is Show.Awake -> awake.stay(show.isNeeded)
            Show.Checked -> awake.checked()
            is Show.Hosts -> {
                Listening.say(context, show.hosts)
                return true
            }
            is Show.Forgotten -> {
                leaveRecentAppsSoon()
                return true
            }
            else -> return true
        }
        return false
    }

    private companion object {
        /** Some people look at their phone all the time. */
        val OFTEN = 1.minutes

        /** After a tap on its icon, the app needs less than this until it's there. In milliseconds. */
        const val LONGEST_START = 5_000L
    }
}

/**
 * Keeps the phone awake for as long as something is on its way. That's never for longer than a
 * minute, so that a mistake can't empty the battery.
 */
private class Awake(context: Context) {
    private val power = context.getSystemService(PowerManager::class.java)
    private val whileBusy = lock("busy")
    private val whileChecking = lock("check")
    private var then: (() -> Unit)? = null

    private fun lock(name: String): PowerManager.WakeLock =
        power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "phone:$name").apply {
            setReferenceCounted(false)
        }

    fun stay(isNeeded: Boolean) {
        if (isNeeded) whileBusy.acquire(LONGEST) else whileBusy.release()
    }

    @Synchronized
    fun check(then: () -> Unit) {
        whileChecking.acquire(LONGEST)
        // The one before it has the same end.
        val before = this.then
        this.then = {
            before?.invoke()
            then()
        }
    }

    @Synchronized
    fun checked() {
        then?.invoke()
        then = null
        whileChecking.release()
    }

    private companion object {
        const val LONGEST = 60_000L
    }
}
