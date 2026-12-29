package io.github.rumukh.sepulkit

import android.content.Intent
import android.os.Bundle
import android.os.SystemClock
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.github.rumukh.sepulkit.ui.LocalGate
import io.github.rumukh.sepulkit.ui.Main
import io.github.rumukh.sepulkit.ui.Theme

class MainActivity : ComponentActivity() {
    /** The user has tapped on a notification, so they want to see this. */
    private var wanted: SessionKey? by mutableStateOf(null)

    /** When somebody has touched the screen for the last time, as far as Rust knows. */
    private var touched = 0L

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // Android gives an app its first intent again whenever it comes back from the past.
        val isOld = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        if (savedInstanceState == null && !isOld) wanted = sessionOf(intent)
        val app = application as App
        val lock = Lock(this, app.wishes)
        setContent {
            CompositionLocalProvider(LocalGate provides lock) {
                Theme {
                    Main(
                        app.core.phone,
                        app.wishes,
                        app.updates,
                        app.background,
                        lock::hasLock,
                        wanted,
                    ) {
                        wanted = null
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        wanted = sessionOf(intent)
    }

    override fun onUserInteraction() {
        super.onUserInteraction()
        val now = SystemClock.uptimeMillis()
        if (now - touched > OFTEN) {
            touched = now
            (application as App).core.order(Order.Touched)
        }
    }

    private companion object {
        const val OFTEN = 5_000L
    }
}
