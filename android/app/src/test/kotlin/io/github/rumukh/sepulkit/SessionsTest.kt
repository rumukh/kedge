package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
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

    /** The phone has to ring for everything else. */
    @Test
    fun `somebody has only seen what the rows on the screen say`() {
        val example = phone.sessions!!.sessions.last().copy(runs = null, below = null)
        fun row(name: String, state: State, section: Section) =
            example.copy(key = example.key.copy(session = name), state = state, section = section)
        val asks = row("asks", State.Asks, Section.NeedsYou)
        val works = row("works", State.Works, Section.Working)
        val quiet = List(40) { row("quiet $it", State.Quiet, Section.Rest) }
        // One of those below it is new, and the other one has a row of its own at the top.
        val above = row("above", State.Quiet, Section.Rest).copy(below = Below(listOf("new", "asks"), State.New))
        phone.take(Show.List(Sessions(listOf(asks, works) + quiet + above)))
        var seen = emptyList<SessionKey>()
        var toTop by mutableStateOf(false)
        compose.setContent {
            Theme {
                SessionsScreen(
                    phone,
                    {},
                    {},
                    {},
                    {},
                    {},
                    see = { seen = it },
                    toTop = toTop,
                    isAtTop = { toTop = false },
                )
            }
        }
        val check = { expected: String ->
            compose.mainClock.advanceTimeBy(1_000)
            compose.runOnIdle { assertEquals(listOf(expected), seen.map { it.session }) }
        }
        check("asks")
        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(45)
        check("new")
        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(0)
        compose.onNode(hasSetTextAction()).performTextInput("quiet")
        // They come from a notification.
        compose.runOnIdle { toTop = true }
        check("asks")
        assertEquals("", orders.filterIsInstance<Order.List>().last().search)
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

    /** Whoever looks for something may want to tidy up what comes. */
    @Test
    fun `where something was said, its session can be selected`() {
        phone.take(Show.List(found()))
        show()
        hold("Why the cache is slow")
        tapOn("Select")
        tapOn("Update the dependencies")
        compose.onNodeWithText("2 selected").assertExists()
        compose.onNodeWithContentDescription("Archive").performClick()
        val all = listOf(found().sessions.first { it.title == "Why the cache is slow" }.key, session("said-1"))
        compose.runOnIdle { assertEquals(Order.Ask(Fate.Archive, all), orders.last()) }
        assertEquals(emptyList<SessionKey>(), opened)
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

    private fun tapOn(text: String) {
        compose.onNodeWithText(text).performClick()
        compose.waitForIdle()
    }

    private fun scrollTo(text: String) {
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText(text))
    }

    private fun hold(text: String) {
        compose.onNodeWithText(text).performTouchInput { longClick() }
        compose.waitForIdle()
    }

    private fun session(id: String) = SessionKey(row.key.host, "ahp-session:/$id")

    @Test
    fun `what's below a session is one tap away`() {
        phone.take(Show.List(families(isOpen = false)))
        show()
        val open = { orders.filterIsInstance<Order.List>().last().open }
        // A finger that only comes near to it means the same.
        compose.onNodeWithContentDescription("Show the 7 sessions below it").performTouchInput {
            click(bottomCenter + Offset(0f, 8.dp.toPx()))
        }
        compose.runOnIdle { assertEquals(listOf(session("plan")), open()) }
        compose.runOnIdle { phone.take(Show.List(families(isOpen = true))) }
        // One that needs the user is in there and at the top.
        compose.onAllNodesWithText("Measure how it scrolls").assertCountEquals(2)
        compose.onAllNodesWithText("Measure how it scrolls").onFirst().performClick()
        compose.onNodeWithContentDescription("Hide the 7 sessions below it").performClick()
        compose.runOnIdle { assertEquals(emptyList<SessionKey>(), open()) }
        assertEquals(listOf(session("scrolls")), opened)
    }

    @Test
    fun `several sessions go after one question`() {
        phone.take(Show.List(families(isOpen = true)))
        show()
        hold("Words for the release notes")
        tapOn("Select")
        // A closed row stands for everything below it.
        scrollTo("Which models can hear a recording?")
        tapOn("Which models can hear a recording?")
        compose.onNodeWithText("14 selected").assertExists()
        scrollTo("Words for the release notes")
        tapOn("Words for the release notes")
        compose.onNodeWithText("13 selected").assertExists()
        assertEquals(emptyList<SessionKey>(), opened)
        compose.onNodeWithContentDescription("Delete").performClick()
        val all = listOf(session("hearing")) + (1..12).map { session("test-$it") }
        compose.runOnIdle { assertEquals(Order.Ask(Fate.Delete, all), orders.last()) }

        val question = beforeDeleting.copy(sessions = all)
        compose.runOnIdle { phone.take(Show.Before(question)) }
        tapOn("Cancel")
        compose.onNodeWithText("13 selected").assertExists()
        compose.runOnIdle { phone.take(Show.Before(question)) }
        tapOn("Only this one")
        assertEquals(Order.Decide(Fate.Delete, all.take(1)), orders.last { it !is Order.List })
        compose.onNodeWithText("Sessions").assertExists()
    }

    @Test
    fun `what the user can take back needs no question`() {
        phone.take(Show.List(families(isOpen = false)))
        show()
        hold("Drafts survive a crash")
        tapOn("Select")
        compose.onNodeWithContentDescription("Archive").performClick()
        val all = listOf(session("drafts"))
        val question = beforeDeleting.copy(fate = Fate.Archive, sessions = all, isHarmless = true)
        compose.runOnIdle { phone.take(Show.Before(question)) }
        compose.onNodeWithText("Sessions").assertExists()
        phone.words.single().act()
        val decided = orders.filterIsInstance<Order.Decide>()
        assertEquals(listOf(Order.Decide(Fate.Archive, all), Order.Decide(Fate.TakeBack, all)), decided)
        // Whatever is below it can go with it, so that's something else.
        hold("Plan the next version")
        compose.onNodeWithText("Archive what's below it").assertDoesNotExist()
        tapOn("Archive…")
        assertEquals(Order.Ask(Fate.Archive, listOf(session("plan"))), orders.last { it !is Order.List })
    }

    /** It's only in the list because of them, and the user wants both to go. */
    @Test
    fun `what's below an archived session can follow it`() {
        val all = families(isOpen = false).sessions
        phone.take(Show.List(Sessions(all.map { if (it.title == "Plan the next version") it.copy(isArchived = true) else it })))
        show()
        hold("Plan the next version")
        tapOn("Archive what's below it")
        assertEquals(Order.Ask(Fate.Archive, listOf(session("plan"))), orders.last { it !is Order.List })
    }
}
