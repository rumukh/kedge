package io.github.rumukh.sepulkit

import android.content.Context
import android.os.PowerManager

/**
 * What the app does while nobody looks at it: it stays in touch with the computers, in the way that
 * the user has chosen, and says when somebody is needed.
 */
class Background(private val context: Context, private val core: Core, private val wishes: Wishes) {
    private val notices = Notices(context)
    private val awake = Awake(context)

    /**
     * The app has just started or is open again, or the user has chosen or allowed something. If
     * Android didn't let the app work in the background, it does now.
     */
    fun apply() {
        val hears = wishes.hears
        core.order(Order.Listen(always = hears == Hears.AtOnce || hears == Hears.NowAndThen))
        AlarmClock.set(context, hears)
        Listening.set(context, isOn = hears == Hears.AtOnce)
    }

    /**
     * The phone has woken up, so it finds out whether the computers can still reach it. [then] is
     * called when it can sleep again.
     */
    fun check(then: () -> Unit) {
        awake.check(then)
        core.order(Order.Check)
    }

    /** The user has put a notification away. Without a session, it's the one that's always there. */
    fun putAway(session: SessionKey?) =
        if (session == null) Listening.putAway() else core.order(Order.PutAway(session))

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
            else -> return true
        }
        return false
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
