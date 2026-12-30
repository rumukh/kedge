package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.dragAndDrop
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performMouseInput
import androidx.navigation3.runtime.NavKey
import io.github.rumukh.sepulkit.ui.ConversationScreen
import io.github.rumukh.sepulkit.ui.FolderScreen
import io.github.rumukh.sepulkit.ui.From
import io.github.rumukh.sepulkit.ui.Screen
import io.github.rumukh.sepulkit.ui.Theme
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
        screen.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}) } }
        // With a finger, there would be a magnifier, and that doesn't work without a phone.
        compose.onRoot().performMouseInput {
            dragAndDrop(Offset(width * 0.3f, height * 0.12f), Offset(width * 0.5f, height * 0.5f))
        }
        screen.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("What helps").assertExists()
    }

    /** Two quick taps on an arrow have ended the app: the screen was still there for the second one. */
    @Test
    fun `a screen only leads somewhere while it's on top`() {
        val places = mutableListOf<NavKey>(Screen.Sessions)
        val (list, settings) = From(places, Screen.Sessions) to From(places, Screen.Settings)
        list.back()
        repeat(2) { list.to(Screen.Settings) }
        assertEquals(listOf(Screen.Sessions, Screen.Settings), places)
        repeat(2) { settings.back() }
        settings.to(Screen.Licences)
        assertEquals(listOf<NavKey>(Screen.Sessions), places)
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
