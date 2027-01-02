package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import io.github.rumukh.sepulkit.ui.SessionsScreen
import io.github.rumukh.sepulkit.ui.ShareScreen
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
class SessionsTest {
    @get:Rule val compose = createComposeRule()

    private val orders = mutableListOf<Order>()
    private val opened = mutableListOf<SessionKey>()
    private val phone = phone(listOf(Show.List(runs(isOpen = false))), orders)
    private val row = phone.sessions!!.sessions.first()
    private val all = row.runs!!.all

    private fun show() = compose.setContent {
        Theme { SessionsScreen(phone, { opened += it }, {}, {}, {}, {}) }
    }

    @Test
    fun `the row of several runs leads to the one that matters, and shows each of them`() {
        show()
        compose.onNodeWithText("Nightly build").performClick()
        val openRuns = { orders.filterIsInstance<Order.List>().last().openRuns }
        compose.onNodeWithContentDescription("Show all 4 runs").performClick()
        compose.runOnIdle { assertEquals(listOf("nightly"), openRuns()) }
        // The list is still on its way, so this is what they see at first.
        compose.onNodeWithContentDescription("Show all 4 runs").performClick()
        compose.runOnIdle { assertEquals(emptyList<String>(), openRuns()) }
        compose.onNodeWithContentDescription("Show all 4 runs").performClick()
        // Two rows lead to the same session now.
        compose.runOnIdle { phone.take(Show.List(runs(isOpen = true))) }
        compose.onNodeWithText("All 412 tests pass.").performClick()
        assertEquals(listOf(row.key.session, all.first()), opened.map { it.session })
        compose.onNodeWithContentDescription("Hide the others").performClick()
        compose.runOnIdle { assertEquals(emptyList<String>(), openRuns()) }
    }

    @Test
    fun `all runs can be read or put away at once`() {
        show()
        for (choice in listOf("Mark all as read", "Archive all")) {
            compose.onNodeWithText("Nightly build").performTouchInput { longClick() }
            compose.onNodeWithText(choice).performClick()
            compose.waitForIdle()
        }
        phone.words.single().act()
        val host = row.key.host
        val expected =
            listOf(
                Order.ReadAll(host, all),
                Order.ArchiveAll(host, all, isArchived = true),
                Order.ArchiveAll(host, all, isArchived = false),
            )
        assertEquals(expected, orders.filter { it is Order.ReadAll || it is Order.ArchiveAll })
    }

    /** All of them have the same name, so what the phone says about them is the same, too. */
    @Test
    fun `only the last run comes back from the archive`() {
        phone.take(Show.List(runs(isOpen = true)))
        show()
        for (result in listOf("All 412 tests pass.", "There isn't enough space for the build. It needs 12 GB, and there are only 3 GB left.")) {
            compose.onAllNodesWithText(result).onLast().performTouchInput { longClick() }
            compose.onNodeWithText("Archive").performClick()
            compose.waitForIdle()
        }
        phone.words.single().act()
        val archived = orders.filterIsInstance<Order.Archive>().map { it.session.session to it.isArchived }
        assertEquals(listOf(all[0] to true, all[1] to true, all[1] to false), archived)
    }

    @Test
    fun `what was said leads to its place, and there can be more of it`() {
        phone.take(Show.List(found()))
        show()
        val last = { orders.filterIsInstance<Order.List>().last() }
        compose.onNode(hasSetTextAction()).performTextInput("cache")
        compose.runOnIdle { assertEquals("cache" to emptyList<String>(), last().run { search to full }) }
        compose.onNodeWithText("7 more").performScrollTo().performClick()
        compose.runOnIdle { assertEquals(listOf("answers"), last().full) }
        val mention = found().mentions[1].all.first()
        compose.onNodeWithText(mention.title).performScrollTo().performClick()
        val (place, other) = orders.filterIsInstance<Order.GoTo>().single()
        assertEquals(Triple(mention.session, mention.spot, mention.session), Triple(place, other, opened.single()))
        // These are other words, so it starts again. And without any, it's the usual list.
        compose.onNode(hasSetTextAction()).performScrollTo().performTextInput("s")
        compose.runOnIdle { assertEquals("caches" to emptyList<String>(), last().run { search to full }) }
        compose.onNodeWithContentDescription("Clear").performClick()
        compose.runOnIdle { assertEquals("", last().search) }
    }

    /** They're about to tap on one of the others. */
    @Test
    fun `nothing moves on the way to an agent when a run is over`() {
        val list = phone.sessions!!.sessions
        val now = System.currentTimeMillis()
        val run = row.copy(runs = null, state = State.Works, section = Section.Working, started = now)
        phone.take(Show.List(Sessions(listOf(run) + list.drop(1))))
        compose.setContent { Theme { ShareScreen(phone, Shared("Look at this"), {}, {}, {}) } }
        val place = { compose.onNodeWithText("Why the cache is slow").getBoundsInRoot() }
        val before = place()
        compose.runOnIdle { phone.take(Show.List(Sessions(list.drop(1)))) }
        assertEquals(before, place())
    }
}