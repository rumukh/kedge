package io.github.rumukh.sepulkit

import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class NoticesTest {
    private val context = RuntimeEnvironment.getApplication()
    private val notices = Notices(context)

    private fun shown(): List<Notification> =
        context.getSystemService(NotificationManager::class.java).activeNotifications.map { it.notification }

    private fun notice(name: String, kind: NoticeKind, text: String) =
        Notice(SessionKey("3k9q-example", "ahp-session:/$name"), kind, "Fix $name", "server", text, 0, true)

    private fun intent(pending: PendingIntent) = shadowOf(pending).savedIntent

    @Test
    fun `a locked phone does not say what an agent does`() {
        for (kind in NoticeKind.entries) {
            notices.show(notice("the login", kind, "Secret"))
            val words = shown().single().publicVersion.extras.toString()
            assertFalse(words, listOf("Secret", "login", "server").any { it in words })
            assertTrue(words, "An agent" in words)
        }
    }

    @Test
    fun `each notification leads to its session`() {
        notices.show(notice("one", NoticeKind.Asks, "Run it?"))
        notices.show(notice("two", NoticeKind.Done, "Done.\nMore"))
        val both = listOf("one", "two").map { SessionKey("3k9q-example", "ahp-session:/$it") }
        assertEquals(both.toSet(), shown().map { sessionOf(intent(it.contentIntent)) }.toSet())
        assertEquals(both.toSet(), shown().map { sessionOf(intent(it.deleteIntent)) }.toSet())
        // The agent has gone on, so there's another one in its place.
        notices.show(notice("one", NoticeKind.Done, "Done."))
        assertEquals(2, shown().size)
        notices.remove(both[1])
        assertEquals("done", shown().single().channelId)
    }

    @Test
    fun `the service says who can reach the phone`() {
        fun say(vararg hosts: Pair<String, Alerts>): String =
            Listening.describe(
                hosts.map { (name, alerts) ->
                    Host("id", name, null, true, Connection.Away, null, null, false, null, alerts)
                }
            )
        val (on, away) = Alerts.On to Alerts.Away
        assertEquals("Connected to a", say("a" to on))
        assertEquals("Connected to a, b and c", say("a" to on, "b" to on, "c" to on))
        assertEquals("Connected to b, but not to a", say("a" to away, "b" to on))
        assertEquals("Looking for your computers", say("a" to away, "b" to Alerts.Looking))
        assertEquals("No computer can be reached", say("a" to away, "b" to Alerts.TooOld))
    }
}
