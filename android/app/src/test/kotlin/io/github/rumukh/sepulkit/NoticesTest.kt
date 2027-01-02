package io.github.rumukh.sepulkit

import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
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

    private fun all(): List<Notification> =
        context.getSystemService(NotificationManager::class.java).activeNotifications.map { it.notification }

    private fun isBundle(notification: Notification) = notification.flags and Notification.FLAG_GROUP_SUMMARY != 0

    private fun shown() = all().filterNot(::isBundle)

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
    fun `several of them are in a bundle that leads to the list`() {
        val both = listOf(notice("one", NoticeKind.Asks, "Run it?"), notice("two", NoticeKind.Done, "Done."))
        both.forEach(notices::show)
        val bundle = { all().single(::isBundle) }
        assertEquals(setOf(bundle().group), shown().map { it.group }.toSet())
        assertEquals(Notices.ALL, intent(bundle().contentIntent).action)
        // Nobody has seen them yet, only because of a tap.
        assertTrue(all().none { it.flags and Notification.FLAG_AUTO_CANCEL != 0 })
        // A locked phone may only show this. It's about the one that matters most.
        val words = { bundle().publicVersion.extras.getCharSequence(Notification.EXTRA_TITLE).toString() }
        assertEquals("An agent needs your answer", words())
        // Android ends the app, and starts it again.
        val after = Notices(context)
        after.remove(both[0].session)
        assertEquals("An agent is done", words())
        assertEquals(1, shown().size)
        after.remove(both[1].session)
        assertEquals(0, all().size)
    }

    @Test
    fun `without a kind that the user has switched off, there is no empty bundle`() {
        val off = NotificationChannel(NoticeKind.Done.channel, "Off", NotificationManager.IMPORTANCE_NONE)
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(off)
        notices.show(notice("one", NoticeKind.Done, "Done."))
        assertEquals(0, all().size)
        notices.show(notice("two", NoticeKind.Asks, "Run it?"))
        assertEquals(setOf(NoticeKind.Asks.channel), all().map { it.channelId }.toSet())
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
