package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.dragAndDrop
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.navigation3.runtime.NavKey
import io.github.rumukh.sepulkit.ui.CommandDialogs
import io.github.rumukh.sepulkit.ui.ConversationScreen
import io.github.rumukh.sepulkit.ui.FolderScreen
import io.github.rumukh.sepulkit.ui.From
import io.github.rumukh.sepulkit.ui.LocalGate
import io.github.rumukh.sepulkit.ui.Places
import io.github.rumukh.sepulkit.ui.Screen
import io.github.rumukh.sepulkit.ui.SessionsScreen
import io.github.rumukh.sepulkit.ui.Theme
import io.github.rumukh.sepulkit.ui.Words
import org.junit.Assert.assertTrue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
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

    /** It's about more than one question, so a finger that misses the other two mustn't hit it. */
    @Test
    fun `nobody allows everything by mistake`() {
        val orders = mutableListOf<Order>()
        val told = scene("question")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told, orders)
        val choice = phone.conversation(session).rows.first { it.content is Content.Choice }.id
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        val (allow, deny, all) =
            listOf("Allow on server", "Deny", "Allow all in this session").map(compose::onNodeWithText)
        val others = maxOf(allow.getBoundsInRoot().bottom, deny.getBoundsInRoot().bottom)
        assertTrue(all.getBoundsInRoot().top - others >= 24.dp)

        // Nobody has read it yet.
        all.assertIsNotEnabled()
        compose.runOnIdle { phone.take(Show.Ready(session, choice, Ready.Now(3))) }
        compose.mainClock.advanceTimeBy(1_000)
        all.performClick()
        val answers = orders.filterIsInstance<Order.Answer>()
        assertEquals(listOf(Order.Answer(session, choice, 3, Answer.AllowAll)), answers)
    }

    /** What they write next to an automation is mostly about something else. */
    @Test
    fun `an automation only stops if the user says so`() {
        val orders = mutableListOf<Order>()
        val told = scene("work")
        val (session, about) = told.first() as Show.Talk
        val phone = phone(told + Show.Talk(session, about.copy(usual = When.Later)), orders)
        val conversation = phone.conversation(session)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.runOnIdle { conversation.add("And this") }
        compose.onNodeWithContentDescription("Send after this turn").performClick()
        compose.runOnIdle { conversation.add("At once") }
        compose.onNodeWithText("Stop the automation and send").performClick()
        val sent = orders.filterIsInstance<Order.Send>()
        assertEquals(listOf(null, When.Now), sent.map { it.`when` })
    }

    /** The next run may come at night. So nobody should think that it asks them if it doesn't. */
    @Test
    fun `a yes to everything in a run says that it's for all runs`() {
        val told = scene("question").inRun(Scope.AllRuns)
        val (session, about) = told.first() as Show.Talk
        val phone = phone(told)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.onNodeWithText("Allow all in all runs of this automation").assertExists()
        compose.runOnIdle { phone.take(Show.Talk(session, about.copy(allowsAll = AllowsAll.Here))) }
        compose.onNodeWithText("Allow all, in all runs").performClick()
        compose.onNodeWithText("any run of this automation, now and later", substring = true).assertExists()
        compose.onNodeWithText("Ask me again in all runs").assertExists()
    }

    /**
     * With large text, not all of it fits on a small phone that lies on its side. Whoever sees yes and no
     * can still answer, and nobody can hit what they only see a part of. This is the longest button.
     */
    @Config(qualifiers = "w640dp-h360dp-land-420dpi")
    @Test
    fun `there's room for an answer on every screen`() {
        val orders = mutableListOf<Order>()
        val told = scene("question").inRun(Scope.AllRuns)
        val session = (told.first() as Show.Talk).session
        val phone = phone(told, orders)
        val conversation = phone.conversation(session)
        val (index, choice) = conversation.rows.withIndex().first { it.value.content is Content.Choice }
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) }
            }
        }
        // A long question goes to its start.
        compose.mainClock.advanceTimeBy(1_000)
        val ready = Show.Ready(session, choice.id, Ready.Now(3))
        compose.runOnIdle { phone.take(ready) }
        val list = conversation.list
        val scroll = { offset: Int ->
            compose.runOnIdle {
                conversation.follows = false
                list.requestScrollToItem(index, offset)
            }
            compose.waitForIdle()
        }
        scroll(0)
        val size = list.layoutInfo.visibleItemsInfo.first { it.key == choice.id }.size
        val all = compose.onNodeWithText("Allow all in all runs of this automation")
        val look = {
            for ((hidden, counts) in listOf(conversation.apart[choice.id]!! / 2 to false, 0 to true)) {
                scroll(size - hidden - list.layoutInfo.viewportEndOffset)
                // It has just moved to where a finger may be.
                all.assertIsNotEnabled()
                compose.mainClock.advanceTimeBy(1_000)
                assertNotNull("$hidden", orders.filterIsInstance<Order.Watch>().last().buttons)
                if (counts) all.assertIsEnabled() else all.assertIsNotEnabled()
            }
        }
        look()
        // Somebody comes back to it, and all rows come once more. On the screen, they're still the same.
        val rows = told.filterIsInstance<Show.Rows>().first()
        compose.runOnIdle {
            phone.take(rows.copy(place = Place(choice.id, 0f)))
            phone.take(ready)
        }
        compose.waitForIdle()
        look()
    }

    /** A sub-agent doesn't hear anybody, and the last words of the one shouldn't be below the other. */
    @Test
    fun `nobody writes to a sub-agent`() {
        val told = scene("reply")
        val (session, about) = told.first() as Show.Talk
        val orders = mutableListOf<Order>()
        val phone = phone(told, orders)
        val conversation = phone.open(session)
        assertTrue(conversation.rows.isNotEmpty())
        var isMain = false
        val showMain = { isMain = true }
        compose.setContent {
            Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}, chat = "1", showMain) }
        }
        compose.runOnIdle {
            assertEquals(0 to null, conversation.rows.size to conversation.about)
            assertEquals(Order.Open(session, null, "1"), orders.filterIsInstance<Order.Open>().last())
            phone.take(Show.Talk(session, about.copy(branch = "A sub-agent has done this: Look")))
        }
        compose.onNodeWithText("What should it do?").assertDoesNotExist()
        compose.onNodeWithText("Your conversation with the agent").performClick()
        assertTrue(isMain)
        // The notification of a session leads to the agent, also from there.
        val all = mutableListOf<NavKey>(Screen.Sessions, Screen.Conversation(session, chat = "1"))
        repeat(2) { Places(all).jump(session) }
        assertEquals(listOf(Screen.Sessions, Screen.Conversation(session)), all)
    }

    /** What's right before it helps them to understand it. */
    @Test
    fun `whoever has found something also sees what's around it`() {
        val told = scene("reply").foundIn(5, "index")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.waitForIdle()
        val view = phone.conversation(session).list.layoutInfo
        val row = view.visibleItemsInfo.first { it.key == 5 }
        val height = view.viewportSize.height
        assertTrue("${row.offset} of $height", row.offset in height / 5..height / 2)
    }

    /** What has come of a turn is usually the last line on the screen, and its list opens below that. */
    @Test
    fun `what somebody opens at the end of the screen is there`() {
        val told = scene("outcome")
        val session = (told.first() as Show.Talk).session
        val all = told.filterIsInstance<Show.Rows>().first()
        val rows = all.changes.single().rows
        val at = rows.indexOfLast { (it.content as? Content.Line)?.title?.text?.startsWith("4 files") == true }
        val inside = rows.drop(at + 1).takeWhile { it.level > rows[at].level }
        val closed = rows - inside.toSet()
        val phone = phone(listOf(told.first(), all.copy(changes = listOf(Change(0, 0, closed)))))
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.waitForIdle()
        val list = phone.conversation(session).list
        val below = {
            val row = list.layoutInfo.visibleItemsInfo.first { it.key == rows[at].id }
            list.layoutInfo.viewportEndOffset - row.offset - row.size
        }
        val before = below()
        compose.runOnIdle {
            phone.conversation(session).toggle(rows[at].id)
            val opened = Opened(rows[at].id, inside.last().id)
            phone.take(Show.Rows(session, false, listOf(Change(at + 1, 0, inside)), null, opened))
        }
        compose.waitForIdle()
        assertTrue("$before", before < list.layoutInfo.viewportEndOffset / 4)
        assertTrue("${below()}", below() >= list.layoutInfo.viewportEndOffset / 3)
    }

    /** What the host says about it also changes the line above, and that may get longer. */
    @Test
    fun `a button stays below the finger`() {
        val told = scene("taken-back")
        val session = (told.first() as Show.Talk).session
        val rows = told.filterIsInstance<Show.Rows>().first().changes.single().rows
        val phone = phone(told)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.waitForIdle()
        val list = phone.conversation(session).list
        val button = rows.first { (it.content as? Content.Undo)?.edge != null }.id
        val top = { list.layoutInfo.visibleItemsInfo.first { it.key == button }.offset }
        val at = rows.indexOfLast { (it.content as? Content.Line)?.title?.text?.startsWith("4 files") == true }
        val changeLine = { lines: Int ->
            val line = (rows[at].content as Content.Line).copy(note = "Another line. ".repeat(lines * 4))
            val change = Change(at, 1, listOf(rows[at].copy(content = line)))
            compose.runOnIdle { phone.take(Show.Rows(session, false, listOf(change), null)) }
            compose.waitForIdle()
        }
        val before = top()
        compose.onNodeWithContentDescription("Put back the change at line 43").performClick()
        for (lines in listOf(4, 5)) {
            changeLine(lines)
            assertEquals(before, top())
        }
        // Once they've gone somewhere else, it's like everywhere.
        compose.runOnIdle { phone.conversation(session).hasMoved = true }
        changeLine(6)
        assertTrue("${top()} after $before", top() > before)
    }

    /** The button may be at the lower edge of the screen. Nobody should have to look for the question then. */
    @Test
    fun `a question of the host becomes visible as a whole`() {
        val told = scene("taken-back")
        val session = (told.first() as Show.Talk).session
        val rows = told.filterIsInstance<Show.Rows>().first().changes.single().rows
        val phone = phone(told)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.waitForIdle()
        val list = phone.conversation(session).list
        val name = "Take back the change at line 97"
        val at = rows.indexOfFirst { (it.content as? Content.Undo)?.name == name }
        val end = list.layoutInfo.viewportEndOffset - list.layoutInfo.afterContentPadding
        val row = { list.layoutInfo.visibleItemsInfo.first { it.index == at }.let { it.offset..it.offset + it.size } }
        val height = { it: IntRange -> it.last - it.first }
        compose.runOnIdle { list.requestScrollToItem(at, height(row()) - end) }
        compose.waitForIdle()
        val before = row()
        assertEquals(end, before.last)
        compose.onNodeWithContentDescription(name).performClick()
        val question = rows.mapNotNull { it.content as? Content.Undo }.first { it.asks }
        val asked = rows[at].copy(content = question.copy(edge = (rows[at].content as Content.Undo).edge))
        compose.runOnIdle { phone.take(Show.Rows(session, false, listOf(Change(at, 1, listOf(asked))), null)) }
        compose.waitForIdle()
        val after = row()
        assertTrue("$before $after", height(after) > height(before) && after.first < before.first)
        assertTrue("$after of $end", after.last <= list.layoutInfo.viewportEndOffset)
    }

    /**
     * Each change has a button of its own. For people who can't see that, they say which one it is. They change something
     * on the computer, so the phone asks for a fingerprint first.
     */
    @Test
    fun `changes can be taken back`() {
        val orders = mutableListOf<Order>()
        val told = scene("taken-back")
        val session = (told.first() as Show.Talk).session
        val all = told.filterIsInstance<Show.Rows>().first()
        // Everything else would only be in the way.
        val offers = all.changes.single().rows.filter { it.content is Content.Undo }
        val phone = phone(listOf(told.first(), all.copy(changes = listOf(Change(0, 0, offers)), place = null)), orders)
        val fingers = mutableListOf<() -> Unit>()
        compose.setContent {
            CompositionLocalProvider(LocalGate provides Gate { _, act -> fingers += act }) {
                Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) }
            }
        }
        compose.waitForIdle()
        val (whole, first, other, asked) = offers.map { it.id }
        val wanted = { orders.filterIsInstance<Order.Undo>().map { it.row to it.answer } }
        for (name in listOf("Take back the other change", "Put back the change at line 43", "Take back the change at line 97")) {
            compose.onNodeWithContentDescription(name).performClick()
        }
        // The host has asked whether they want it all the same. So its button is gone, and nobody takes it by mistake.
        compose.onNodeWithContentDescription("Take back the change at line 7").assertDoesNotExist()
        for (answer in listOf("Take it back", "Cancel")) compose.onNodeWithText(answer).performClick()
        assertEquals(listOf<Pair<Int, Boolean?>>(asked to false), wanted())
        compose.runOnIdle { fingers.forEach { it() } }
        assertEquals(listOf(whole to null, first to null, other to null, asked to true), wanted().drop(1))

        // While the host is at it, a second tap doesn't count. And if somebody else was faster than the finger, the
        // button says something else.
        fingers.clear()
        // Sooner, it would be the second tap of two, and that selects a text.
        compose.mainClock.advanceTimeBy(1_000)
        compose.onNodeWithContentDescription("Take back the other change").performClick()
        val busy = offers[0].copy(content = (offers[0].content as Content.Undo).copy(isUnderWay = true))
        compose.runOnIdle { phone.take(Show.Rows(session, false, listOf(Change(0, 1, listOf(busy))), null)) }
        compose.onNodeWithContentDescription("Take back the other change").assertIsNotEnabled()
        compose.runOnIdle { fingers.single()() }
        assertEquals(5, wanted().size)
    }

    /**
     * Rust forgets what somebody has seen of a row as soon as that says something else. If it's as high as
     * before, nothing has moved, but it still has to hear that somebody sees it. Or no answer would count.
     */
    @Test
    fun `a question that says something else counts again`() {
        val orders = mutableListOf<Order>()
        val told = scene("question")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told, orders)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        compose.waitForIdle()
        val seen = { orders.filterIsInstance<Order.Watch>() }
        val before = seen()
        assertNotNull(before.last().buttons)
        val rows = phone.conversation(session).rows
        val at = rows.indexOfFirst { it.content is Content.Choice }
        val choice = rows[at].content as Content.Choice
        val other = rows[at].copy(content = choice.copy(device = "laptop"))
        compose.runOnIdle { phone.take(Show.Rows(session, false, listOf(Change(at, 1, listOf(other))), null)) }
        compose.onNodeWithText("Allow on laptop").assertExists()
        assertEquals(before + before.last(), seen())
        // Something above it isn't a part of it.
        compose.runOnIdle { phone.take(Show.Rows(session, false, listOf(Change(0, 1, listOf(rows[0]))), null)) }
        compose.waitForIdle()
        assertEquals(before.size + 1, seen().size)
    }

    /** Whoever can't change it has to know it as well. */
    @Test
    fun `everybody sees that nothing asks, and not everybody can change it`() {
        val orders = mutableListOf<Order>()
        val told = scene("reply")
        val (session, about) = told.first() as Show.Talk
        val phone = phone(told, orders)
        compose.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        val say = { allowsAll: AllowsAll, onlyWatched: String? ->
            val now = about.copy(allowsAll = allowsAll, onlyWatched = onlyWatched)
            compose.runOnIdle { phone.take(Show.Talk(session, now)) }
        }
        val sign = compose.onNodeWithText("Allow all")
        sign.assertDoesNotExist()
        say(AllowsAll.Here, null)
        sign.performClick()
        compose.onNodeWithText("Ask me again").performClick()
        assertEquals(1, orders.count { it == Order.AskAgain(session) })

        say(AllowsAll.Here, "You can only watch.")
        sign.assertExists().assertHasNoClickAction()
        say(AllowsAll.Everywhere, null)
        compose.onNodeWithText("in all sessions", substring = true).performClick()
        compose.onNodeWithText("all sessions on server", substring = true).assertExists()
        // Somebody has just done that there.
        say(AllowsAll.No, null)
        compose.onNodeWithText("Ask me in this session").assertDoesNotExist()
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

    /** Whoever only wants to ask something taps once in the list. The computer that's there gets it. */
    @Test
    fun `a chat begins without a folder`() {
        val orders = mutableListOf<Order>()
        val phone = phone(orders = orders)
        val begun = mutableListOf<Pair<SessionKey, String>>()
        val open = { session: SessionKey, folder: String -> begun += session to folder }
        compose.setContent { Theme { SessionsScreen(phone, {}, {}, {}, {}, {}, begun = open) } }
        repeat(2) { compose.onNodeWithContentDescription("New chat").performClick() }
        val order = orders.filterIsInstance<Order.WorkIn>().single()
        assertEquals("" to null, order.folder to order.session)
        val new = SessionKey(order.host, "ahp-session:/new")
        compose.runOnIdle { phone.take(Show.Begun(new, "")) }
        compose.waitForIdle()
        assertEquals(listOf(new to ""), begun)

        // An older one can't do that.
        val older = phone.hosts!!.map { it.copy(hasChats = false) }
        compose.runOnIdle { phone.take(Show.Hosts(older)) }
        compose.onNodeWithContentDescription("New chat").assertDoesNotExist()
        compose.onNodeWithContentDescription("New session").assertExists()
    }

    /** It's the first choice, and a search for a folder hides it. */
    @Test
    fun `who is asked for a folder can do without one`() {
        val orders = mutableListOf<Order>()
        val phone = phone(orders = orders)
        compose.setContent { Theme { FolderScreen(phone, null, {}) { _, _ -> } } }
        compose.runOnIdle { phone.take(recentFolders) }
        val chat = compose.onNodeWithText("No folder")
        compose.onNodeWithText("Find a folder").performTextInput("web")
        chat.assertDoesNotExist()
        compose.onNodeWithText("web").performTextReplacement("chat")
        compose.onNodeWithText("website").assertDoesNotExist()
        chat.performClick()
        assertEquals("", orders.filterIsInstance<Order.WorkIn>().single().folder)
    }

    /** One that works without a project already only needs that if its own folder is gone. */
    @Test
    fun `a chat without its folder can go on in a new one`() {
        val session = SessionKey("server", "ahp-session:/chat")
        val orders = mutableListOf<Order>()
        val phone = phone(orders = orders)
        phone.take(Show.Talk(session, About(isChat = true)))
        compose.setContent { Theme { FolderScreen(phone, session, {}) { _, _ -> } } }
        compose.runOnIdle { phone.take(recentFolders) }
        val chat = compose.onNodeWithText("No folder")
        compose.onNodeWithText("website").assertExists()
        chat.assertDoesNotExist()
        compose.runOnIdle { phone.take(Show.Talk(session, About(isChat = true, lacksFolder = true))) }
        chat.performClick()
        val order = orders.filterIsInstance<Order.WorkIn>().single()
        assertEquals("" to session, order.folder to order.session)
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
