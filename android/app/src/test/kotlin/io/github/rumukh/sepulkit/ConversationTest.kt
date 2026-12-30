package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.dragAndDrop
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.performTouchInput
import androidx.navigation3.runtime.NavKey
import io.github.rumukh.sepulkit.ui.CommandDialogs
import io.github.rumukh.sepulkit.ui.ConversationScreen
import io.github.rumukh.sepulkit.ui.FolderScreen
import io.github.rumukh.sepulkit.ui.From
import io.github.rumukh.sepulkit.ui.Places
import io.github.rumukh.sepulkit.ui.Screen
import io.github.rumukh.sepulkit.ui.SessionsScreen
import io.github.rumukh.sepulkit.ui.Theme
import io.github.rumukh.sepulkit.ui.Words
import org.junit.Assert.assertTrue
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class, qualifiers = "w411dp-h891dp-420dpi")
class ConversationTest {
    @get:Rule val compose = createComposeRule()

    /** Somebody selects a few paragraphs, and then turns the phone or comes back from another screen. */
    @Test
    fun `the app is still there after something was selected`() {
        val told = scene("reply")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told)
        val screen = StateRestorationTester(compose)
        screen.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        // With a finger, there would be a magnifier, and that doesn't work without a phone.
        compose.onRoot().performMouseInput {
            dragAndDrop(Offset(width * 0.3f, height * 0.12f), Offset(width * 0.5f, height * 0.5f))
        }
        screen.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("What helps").assertExists()
    }

    @Test
    fun `a message doesn't cover the prompt`() {
        val told = scene("reply")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told)
        compose.setContent {
            Theme {
                Box {
                    ConversationScreen(phone, session, null, {}, {}, {}, {})
                    Words(phone, Modifier.align(Alignment.BottomCenter))
                }
            }
        }
        phone.say(Word("This picture can't be read."))
        compose.mainClock.advanceTimeBy(1_000)
        val message = compose.onNodeWithText("This picture can't be read.").getBoundsInRoot()
        val prompt = compose.onNodeWithText("What should it do?").getBoundsInRoot()
        assertTrue("$message $prompt", message.bottom < prompt.top)
    }

    /** Two quick taps on an arrow have ended the app: the screen was still there for the second one. */
    @Test
    fun `a screen only leads somewhere while it's on top`() {
        val all = mutableListOf<NavKey>(Screen.Sessions)
        val places = Places(all)
        val (list, settings) = From(places, Screen.Sessions) to From(places, Screen.Settings)
        list.back()
        repeat(2) { list.to(Screen.Settings) }
        assertEquals(listOf(Screen.Sessions, Screen.Settings), all)
        repeat(2) { settings.back() }
        settings.to(Screen.Licences)
        settings.done(Screen.Licences)
        assertEquals(listOf<NavKey>(Screen.Sessions), all)
    }

    @Test
    fun `whatever was shared waits until a session gets it`() {
        val all = mutableListOf<NavKey>(Screen.Sessions, Screen.Devices)
        val places = Places(all)
        val (link, picture) = Screen.Share(Shared("a link")) to Screen.Share(Shared("a picture"))
        places.jump(link)
        val folder = Screen.Folder(null, link.number)
        // They can still change their mind about a new session.
        From(places, link).to(folder)
        assertEquals(link.shared, places.sharedFor(folder))
        From(places, folder).back()
        assertEquals(listOf(Screen.Sessions, link), all)
        From(places, link).to(folder)
        places.jump(link)
        assertEquals(listOf(Screen.Sessions, link), all)
        From(places, link).to(folder)
        // Before they choose a folder, something else needs them, and then they share one more thing.
        val (one, other) = SessionKey("server", "ahp-session:/1") to SessionKey("server", "ahp-session:/2")
        places.jump(one)
        repeat(2) { places.jump(picture) }
        assertEquals(listOf(Screen.Sessions, link, folder, picture), all)
        From(places, picture).done(Screen.Conversation(other))
        places.given(picture.shared)
        assertEquals(listOf(Screen.Sessions, link, folder, Screen.Conversation(other)), all)
        places.back()
        From(places, folder).done(Screen.Conversation(one, "/srv/website"))
        places.given(link.shared)
        // Its notification leads to where they are already.
        places.jump(one)
        assertEquals(listOf(Screen.Sessions, Screen.Conversation(one, "/srv/website")), all)
    }

    /** Android ends an app that it has to remember too much of, and then nothing is left at all. */
    @Test
    fun `only so many long texts wait`() {
        val all = mutableListOf<NavKey>(Screen.Sessions)
        val places = Places(all)
        val texts = listOf("a", "b", "c").map { Screen.Share(Shared(it.repeat(LONGEST_TEXT * 2 / 3))) }
        texts.forEach(places::jump)
        assertEquals(listOf(Screen.Sessions, texts[1], texts[2]), all)
    }

    @Test
    fun `nothing about a forgotten computer stays on the screen`() {
        val (gone, there) = SessionKey("gone", "ahp-session:/1") to SessionKey("there", "ahp-session:/1")
        val (panel, conversation) = PanelKey(gone, "kit", "main") to Screen.Conversation(there)
        val all =
            mutableListOf<NavKey>(
                Screen.Sessions,
                conversation,
                Screen.Conversation(gone),
                Screen.Folder(gone),
                Screen.Panel(panel),
                Screen.Settings,
            )
        val places = Places(all)
        places.leave("gone")
        assertEquals(listOf(Screen.Sessions, conversation, Screen.Settings), all)

        // Whoever has it open writes on, and the rest is gone.
        val orders = mutableListOf<Order>()
        val phone = phone(scene("reply"), orders)
        val session = (scene("reply").first() as Show.Talk).session
        val screen = phone.open(session)
        phone.take(Show.Draft(session, ""))
        screen.add("Half a thought")
        for (host in listOf(session.host, "another one")) {
            phone.take(Show.Said(host, "todo", "Milk\n".repeat(20)))
            phone.take(Show.Asks(host, 1, "todo", "Delete all?"))
        }
        phone.take(Show.Forgotten(session.host))
        assertEquals(0 to null, screen.rows.size to screen.about)
        assertEquals(listOf("another one"), phone.said.map { it.host })
        assertEquals(listOf("another one"), phone.asks.map { it.host })
        assertTrue(Order.Write(session, "Half a thought") in orders)
        assertEquals(listOf(session.host), phone.forgotten)
        phone.close(session)
    }

    /** While somebody reads that only their prompt will be gone, its computer comes back. */
    @Test
    fun `nothing gets deleted that the user hasn't heard of`() {
        val orders = mutableListOf<Order>()
        val phone = phone(orders = orders)
        val unsent = phone.sessions!!.sessions.first { it.section == Section.Unsent }
        val key = unsent.key
        phone.open(key)
        phone.take(Show.Draft(key, unsent.title))
        phone.close(key)
        compose.setContent { Theme { SessionsScreen(phone, {}, {}, {}, {}, {}) } }
        compose.onNodeWithText(unsent.title).performTouchInput { longClick() }
        compose.onNodeWithText("Delete…").performClick()
        compose.onNodeWithText("your prompt", substring = true).assertExists()
        val session = unsent.copy(title = "A long conversation", section = Section.Rest, state = State.Quiet)
        compose.runOnIdle { phone.take(Show.List(Sessions(listOf(session)))) }
        compose.onNodeWithText("Delete").performClick()
        assertEquals(listOf(Order.Delete(key, isUnsent = true)), orders.filterIsInstance<Order.Delete>())
        // Whoever goes there now doesn't find it any more.
        phone.open(key)
        phone.take(Show.Draft(key, ""))
        assertEquals("", phone.conversation(key).draft.text.toString())
    }

    /** The second of two quick taps is where the next question is by then, and nobody has read that. */
    @Test
    fun `nobody says yes to a question that they haven't read`() {
        val orders = mutableListOf<Order>()
        val phone = phone(orders = orders)
        listOf("Delete one?", "Delete all?").forEachIndexed { number, question ->
            phone.take(Show.Asks("server", number.toLong(), "kit", question))
        }
        compose.mainClock.autoAdvance = false
        compose.setContent { Theme { CommandDialogs(phone) } }
        compose.mainClock.advanceTimeBy(1_000)
        repeat(2) {
            compose.onNodeWithText("Yes, do it").performClick()
            compose.mainClock.advanceTimeBy(100)
        }
        compose.onNodeWithText("Delete all?").assertExists()
        val answers = { orders.filterIsInstance<Order.Confirm>().map { it.number } }
        assertEquals(listOf(0L), answers())
        compose.mainClock.advanceTimeBy(1_000)
        compose.onNodeWithText("Yes, do it").performClick()
        assertEquals(listOf(0L, 1L), answers())
    }

    /** Nobody sees that the first tap has counted, because the computer has to answer first. */
    @Test
    fun `a new session begins once, and not because of an old answer`() {
        val orders = mutableListOf<Order>()
        val phone = phone(orders = orders)
        val old = Show.Begun(SessionKey("server", "ahp-session:/old"), "/srv/old")
        val new = Show.Begun(SessionKey("server", "ahp-session:/new"), "/srv/new")
        val begun = mutableListOf<SessionKey>()
        phone.take(old)
        compose.setContent { Theme { FolderScreen(phone, null, {}) { session, _ -> begun += session } } }
        compose.runOnIdle { phone.take(recentFolders) }
        repeat(2) { compose.onNodeWithText("website").performClick() }
        compose.runOnIdle { phone.take(new) }
        compose.waitForIdle()
        assertEquals(1, orders.count { it is Order.WorkIn })
        assertEquals(listOf(new.session), begun)
    }

    /** One screen comes, and the other one fades out for a moment. It's the last to say something. */
    @Test
    fun `a conversation is open for as long as any screen shows it`() {
        val session = (scene("reply").first() as Show.Talk).session
        val orders = mutableListOf<Order>()
        val phone = Phone(orders::add)
        phone.open(session, "/srv/website")
        phone.open(session)
        phone.close(session)
        assertEquals(emptyList<Order>(), orders.filterIsInstance<Order.Close>())
        phone.close(session)
        assertEquals(listOf(Order.Close(session)), orders.filterIsInstance<Order.Close>())
    }
}
