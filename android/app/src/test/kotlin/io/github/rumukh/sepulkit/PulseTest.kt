package io.github.rumukh.sepulkit

import android.app.Application
import android.content.Context
import kotlin.time.Duration.Companion.minutes
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment.getApplication
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class PulseTest {
    private val saved = getApplication().getSharedPreferences("pulse", Context.MODE_PRIVATE)
    private val pulse = Pulse(saved)

    private fun at(minute: Int, boot: Int = 1, clock: Int = minute) =
        Moment(boot, minute.minutes.inWholeMilliseconds, clock.minutes.inWholeMilliseconds)

    private fun silence(from: Int, until: Int, times: Int) =
        Silence(from.minutes.inWholeMilliseconds, until.minutes.inWholeMilliseconds, times)

    @Test
    fun `a phone that stops the app is found out`() {
        for (minute in listOf(1, 11, 28)) pulse.beat(at(minute))
        assertEquals(null, pulse.silence)
        assertEquals(72.minutes, pulse.beat(at(100)))
        assertEquals(silence(28, 100, 1), pulse.silence)
        for (minute in listOf(110, 150)) pulse.beat(at(minute))
        assertEquals(silence(110, 150, 2), pulse.silence)
        // Android may have ended the app since then.
        assertEquals(silence(110, 150, 2), Pulse(saved).silence)
        pulse.putAway()
        assertEquals(null, pulse.silence)
        assertEquals(null, Pulse(saved).silence)
    }

    @Test
    fun `a phone that was off isn't to blame`() {
        pulse.beat(at(500))
        pulse.begin(at(2, boot = 2, clock = 900))
        pulse.beat(at(12, boot = 2, clock = 910))
        assertEquals(null, pulse.silence)
        // This time, it hasn't let the app start.
        pulse.beat(at(45, boot = 3, clock = 1_045))
        assertEquals(silence(1_000, 1_045, 1), pulse.silence)
    }

    @Test
    fun `somebody sets the clock`() {
        pulse.beat(at(1))
        pulse.beat(at(11, clock = 5_000))
        assertEquals(null, pulse.silence)
        pulse.beat(at(51, clock = 10))
        assertEquals(silence(-30, 10, 1), pulse.silence)
    }

    @Test
    fun `nobody waits for an app that should be silent`() {
        pulse.beat(at(1))
        pulse.stop()
        pulse.beat(at(500))
        assertEquals(null, pulse.silence)
    }
}
