package io.github.rumukh.sepulkit

import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.MotionEvent
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.Lifecycle
import io.github.rumukh.sepulkit.ui.LocalGate
import io.github.rumukh.sepulkit.ui.Main
import io.github.rumukh.sepulkit.ui.Screen
import io.github.rumukh.sepulkit.ui.Theme

class MainActivity : ComponentActivity() {
    /** The user has tapped on a notification, so they want to see this. */
    private var wanted: Screen? by mutableStateOf(null)

    /** They've shared this from another app. */
    private var shared: Shared? by mutableStateOf(null)

    private lateinit var lock: Lock

    /** When somebody has touched the screen for the last time, as far as Rust knows. */
    private var touched = 0L

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // Android gives an app its first intent again whenever it comes back from the past.
        val isOld = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        if (savedInstanceState == null && !isOld) take(intent)
        // Older versions of Android only say whether there's something, see `Lock`.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) window.setHideOverlayWindows(true)
        val app = application as App
        lock = Lock(this, app.wishes) { app.core.phone.say(Word(it)) }
        setContent {
            CompositionLocalProvider(LocalGate provides lock) {
                Theme {
                    Main(
                        app.core.phone,
                        app.wishes,
                        app.updates,
                        app.background,
                        lock::hasLock,
                        app.core::tryAgain,
                        wanted,
                        shared,
                    ) {
                        wanted = null
                        shared = null
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    private fun take(intent: Intent) {
        val session = sessionOf(intent)
        wanted =
            when {
                session != null -> Screen.Conversation(session)
                intent.action == Notices.ALL -> Screen.Sessions
                else -> null
            }
        shared = sharedIn(intent)
        // What's still on the screen from the last time is gone in a moment, so they don't see it.
        if (wanted != null || shared != null) order(Order.At(emptyList(), session))
    }

    private fun order(order: Order) = (application as App).core.order(order)

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        lock.isCovered = event.flags and COVERED != 0
        return super.dispatchTouchEvent(event)
    }

    override fun onResume() {
        super.onResume()
        // It can still have that from before.
        if (hasWindowFocus()) order(Order.Front(true))
    }

    /**
     * If another app ends while the phone is locked, Android can start and resume this one for a moment. But its
     * window only gets the focus if somebody sees it.
     */
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && lifecycle.currentState == Lifecycle.State.RESUMED) order(Order.Front(true))
    }

    /** This comes at once when they leave. Until [onStop], it can take seconds. */
    override fun onPause() {
        super.onPause()
        order(Order.Front(false))
    }

    override fun onStop() {
        super.onStop()
        lock.leave()
    }

    override fun onUserInteraction() {
        super.onUserInteraction()
        val now = SystemClock.uptimeMillis()
        if (now - touched > OFTEN) {
            touched = now
            order(Order.Touched)
        }
    }

    private companion object {
        const val COVERED =
            MotionEvent.FLAG_WINDOW_IS_OBSCURED or MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED

        const val OFTEN = 5_000L
    }
}
