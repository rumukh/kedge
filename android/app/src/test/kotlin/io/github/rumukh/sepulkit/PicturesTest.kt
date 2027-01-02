package io.github.rumukh.sepulkit

import android.app.Application
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import io.github.rumukh.sepulkit.ui.AboutAllAllowed
import io.github.rumukh.sepulkit.ui.BeforeDialog
import io.github.rumukh.sepulkit.ui.Chosen
import io.github.rumukh.sepulkit.ui.ConversationScreen
import io.github.rumukh.sepulkit.ui.DevicesScreen
import io.github.rumukh.sepulkit.ui.FolderScreen
import io.github.rumukh.sepulkit.ui.HearScreen
import io.github.rumukh.sepulkit.ui.Models
import io.github.rumukh.sepulkit.ui.News
import io.github.rumukh.sepulkit.ui.Offers
import io.github.rumukh.sepulkit.ui.PairScreen
import io.github.rumukh.sepulkit.ui.PanelScreen
import io.github.rumukh.sepulkit.ui.Scanner
import io.github.rumukh.sepulkit.ui.RunsActions
import io.github.rumukh.sepulkit.ui.SessionActions
import io.github.rumukh.sepulkit.ui.SessionsScreen
import io.github.rumukh.sepulkit.ui.SettingsScreen
import io.github.rumukh.sepulkit.ui.ShareScreen
import io.github.rumukh.sepulkit.ui.Theme
import io.github.rumukh.sepulkit.ui.ThisApp
import io.github.rumukh.sepulkit.ui.ViewerContent
import io.github.rumukh.sepulkit.ui.look
import java.io.File
import java.time.LocalDate
import java.time.ZoneId
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.minutes
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.ParameterizedRobolectricTestRunner.Parameters
import org.robolectric.RuntimeEnvironment.getApplication
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowBuild

/**
 * Draws all screens into the folder that `SEPULKIT_PICTURES` names, so that somebody can look at them
 * without a phone. Without that, it only makes sure that they can be drawn, also if Android has started
 * the app again in between.
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "w411dp-h891dp-420dpi", application = Application::class)
class PicturesTest(private val name: String, private val screen: Screen) {
    /** The user does something [then]. */
    class Screen(
        val phone: () -> Phone,
        val then: (ComposeContentTestRule) -> Unit = {},
        val show: @Composable (Phone) -> Unit,
    )

    @get:Rule val compose = createComposeRule()

    @Test fun light() = draw("light", isDark = false)

    @Test fun dark() = draw("dark", isDark = true)

    @Test fun `with large text`() = draw("large", isDark = false, textSize = 1.8f)

    private fun draw(look: String, isDark: Boolean, textSize: Float = 1f) {
        val phone = screen.phone()
        val features = shadowOf(getApplication().packageManager)
        features.setSystemFeature(PackageManager.FEATURE_CAMERA_ANY, true)
        val start = StateRestorationTester(compose)
        start.setContent {
            val density = Density(LocalDensity.current.density, textSize)
            CompositionLocalProvider(LocalDensity provides density) {
                Theme(isDark) { screen.show(phone) }
            }
        }
        compose.waitForIdle()
        // A long question goes to its start.
        compose.mainClock.advanceTimeBy(1_000)
        compose.waitForIdle()
        screen.then(compose)
        compose.waitForIdle()
        val dialogs = compose.onAllNodes(isDialog())
        val hasDialog = dialogs.fetchSemanticsNodes().isNotEmpty()
        val shown = if (hasDialog) dialogs.onFirst() else compose.onRoot()
        val picture = shown.captureToImage().asAndroidBitmap()
        start.emulateSavedInstanceStateRestore()
        val folder = File(System.getenv("SEPULKIT_PICTURES") ?: return).apply { mkdirs() }
        folder.resolve("$name-$look.png").outputStream().use {
            picture.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
    }

    companion object {
        private fun lookAtAnotherCompany(compose: ComposeContentTestRule) {
            compose.onNodeWithText("DeepSeek V4 · OpenRouter").performClick()
            val costs =
                "This conversation would go to OpenRouter, which reads all of it first. " +
                    "A million tokens cost $0.28 in and $0.42 out."
            compose.onNodeWithText(costs).assertExists()
        }

        /** The user is about to send two of them, and a third one isn't ready yet. */
        private fun phoneWithPictures(): Phone {
            val pictures =
                listOf(
                    Attached("1", "before.png", drawing("before", 900, 1_600)),
                    Attached("2", null, drawing("after", 1_600, 900)),
                    Attached("3", "Meeting about the new cache, part 1.m4a", null),
                )
            val session = newSession.session
            val phone = phone(listOf(newSession, Show.Attached(session, pictures, null)))
            phone.conversation(session).isComing("4")
            return phone
        }

        /** The connection got lost in the middle of a conversation, and a prompt is still here. */
        private fun phoneWithoutConnection(told: List<Show>): Phone {
            val (session, about) = told.first() as Show.Talk
            val prompt = Waiting("1", "And what does this say?", 1, "Waits for the connection")
            val seen = System.currentTimeMillis() - 7 * 60_000
            val phone = phone(told + Show.Talk(session, about.copy(waiting = listOf(prompt), since = seen)))
            val hosts = phone.hosts!!.map { it.copy(connection = Connection.Away, seen = seen) }
            return phone.apply { take(Show.Hosts(hosts)) }
        }

        /** The user has told the agent something while it was at work, and is about to do it once more. */
        private fun phoneWithWaitingPrompts(usual: When = When.Now): Phone {
            val told = scene("work")
            val (session, about) = told.first() as Show.Talk
            val first =
                Waiting("1", "Leave the old format alone, others still read it", 0, "Waits for the model")
            val then = Waiting("2", "Then update the changelog", 0, "After this turn")
            // Nothing comes before the next step of an automation by itself.
            val waiting = if (usual == When.Now) listOf(first, then) else listOf(then)
            val draft = Show.Draft(session, "And add a test for a damaged index")
            val with = about.copy(waiting = waiting, usual = usual)
            return phone(told + Show.Talk(session, with) + draft)
        }

        /** One computer has locked the phone out, and the other one wasn't there for weeks. */
        private fun phoneWithNothingLeft(): Phone {
            val phone = phone()
            val (server, laptop) = phone.hosts!!
            val locked = server.copy(connection = Connection.LockedOut, alerts = Alerts.LockedOut)
            val seen = System.currentTimeMillis() - 20.days.inWholeMilliseconds
            phone.take(Show.Hosts(listOf(locked, laptop.copy(seen = seen, isForgotten = true))))
            return phone.apply { take(Show.List(Sessions())) }
        }

        /** Somebody has deleted the session at the computer while the user was writing. */
        private fun phoneWithDeletedSession(told: List<Show>): Phone {
            val (session, about) = told.first() as Show.Talk
            val trouble = "This session doesn't exist any more."
            val gone = Show.Talk(session, about.copy(trouble = trouble, isGone = true))
            return phone(told + gone + Show.Draft(session, "And what does the index have to do with it?"))
        }

        /** What one agent has done for another one, and nobody can write to it. */
        private fun phoneWithBranch(told: List<Show>): Phone {
            val (session, about) = told.first() as Show.Talk
            val branch = "A sub-agent has done this: Find out why the first request is slow"
            val phone = phone()
            phone.conversation(session).changeTo("1")
            return phone.apply { (told + Show.Talk(session, about.copy(branch = branch))).forEach(::take) }
        }

        private fun phoneWithBackground(isStopped: Boolean): Phone {
            val told = scene("reply")
            val (session, about) = told.first() as Show.Talk
            val with = about.copy(background = background(isStopped))
            return phone(told + Show.Talk(session, with))
        }

        /** Nothing asks in this conversation. */
        private fun phoneWithoutQuestions(
            allowsAll: AllowsAll,
            onlyWatched: String? = null,
            scope: Scope = Scope.Session,
        ): Phone {
            val told = scene("reply")
            val (session, about) = told.first() as Show.Talk
            val with = about.copy(allowsAll = allowsAll, scope = scope, onlyWatched = onlyWatched)
            return phone(told + Show.Talk(session, with))
        }

        /** Nor does anything in all others, so the question about the folder has other words. */
        private fun newSessionWithoutQuestions(): Show.Talk {
            val text =
                "Do you trust what's in \"website\" on server? If you do, the agent follows its instructions. " +
                    "If you don't, it doesn't. It never asks you before it does something, because you allow " +
                    "all in all sessions."
            val notes = listOf(Note(text, isObstacle = true, Way.Trust))
            return newSession.copy(talk = newSession.talk.copy(allowsAll = AllowsAll.Everywhere, notes = notes))
        }

        /** Two of them, one after the other. */
        private fun selectSome(compose: ComposeContentTestRule) {
            val row = { title: String ->
                compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText(title))
                compose.onNodeWithText(title)
            }
            row("Words for the release notes").performTouchInput { longClick() }
            compose.onNodeWithText("Select").performClick()
            row("Look at it with large letters").performClick()
            row("Which models can hear a recording?").performClick()
        }

        /** The computers of [phone] need this. */
        private fun withNeed(phone: Phone, need: Need): Phone {
            val hosts = phone.hosts!!.map { it.copy(need = need.takeIf { _ -> it.canChange }) }
            return phone.apply { take(Show.Hosts(hosts)) }
        }

        private val code =
            Need(
                "Enter this code to sign in on server",
                "Do it at https://github.com/login/device, on this device or any other one.",
                isUrgent = true,
                "ABCD-1234",
                Need.Page("https://github.com/login/device", "GitHub"),
                listOf(Need.WayOut("Cancel", HostWay.SignOut)),
            )

        private fun change(): Need {
            val way = { label: String, decision: HostWay.Decision ->
                Need.WayOut(label, HostWay.Decide("1", decision))
            }
            return Need(
                "Sepulkit on server wants to change to another version of itself",
                "Still running: cargo test. Agents start nothing new before that, and go on after it.",
                isUrgent = true,
                code = null,
                page = null,
                listOf(
                    way("Not now", HostWay.Decision.CallOff),
                    way("Stop them and change", HostWay.Decision.Interrupt),
                    way("Keep waiting", HostWay.Decision.Wait),
                ),
            )
        }

        /** Everything at once that the app can say about itself. */
        private fun phoneWithNews(): Phone {
            val phone = phone(listOf(Show.NotSaved("There's no space left on the disk.")))
            val hosts = phone.hosts!!.map { it.copy(version = "99.0.0", alerts = Alerts.On) }
            return phone.apply { take(Show.Hosts(hosts)) }
        }

        /** The phone was locked twice today, and has stopped the app each time. */
        private fun stoppedTwice(context: Context): Pulse {
            val pulse = Pulse(context.getSharedPreferences("pulse", Context.MODE_PRIVATE))
            val noon = LocalDate.now().atTime(12, 0).atZone(ZoneId.systemDefault()).toInstant().toEpochMilli()
            for (minute in listOf(1, 45, 55, 100)) {
                val passed = minute.minutes.inWholeMilliseconds
                pulse.beat(Moment(1, passed, noon + passed))
            }
            return pulse
        }

        private fun viewed(): Viewed {
            val shown = { name: String ->
                Viewed.Shown(Pictures.Source.Here(drawing(name, 900, 1_600)), name)
            }
            return Viewed(listOf(shown("shots/before.png"), shown("shots/after.png")), 1)
        }

        /** The screen asks for the folders by itself, and this is the answer. */
        @Composable
        private fun FolderScreen(phone: Phone, answer: Show) {
            FolderScreen(phone, session = null, back = {}) { _, _ -> }
            LaunchedEffect(phone) { phone.take(answer) }
        }

        @JvmStatic
        @Parameters(name = "{0}")
        fun screens(): List<Array<Any>> {
            val scenes =
                listOf(
                    "reply",
                    "work",
                    "edits",
                    "outcome",
                    "taken-back",
                    "outcomes",
                    "question",
                    "long-question",
                    "failure",
                    "images",
                    "drawn",
                ).map { name ->
                    val told = scene(name)
                    val session = (told.first() as Show.Talk).session
                    val rows = told.filterIsInstance<Show.Rows>().flatMap { it.changes }.flatMap { it.rows }
                    val choice = rows.find { it.content is Content.Choice }?.id
                    // The user has read the short one, and the long one has just come.
                    val isRead = choice != null && name == "question"
                    val shows =
                        if (isRead) told + Show.Ready(session, choice, Ready.Now(1)) else told
                    val screen =
                        Screen({ phone(shows) }) { ConversationScreen(it, session, null, {}, {}, {}, {}) }
                    arrayOf<Any>(name, screen)
                }
            val panels =
                listOf("panel-todo", "panel-sudoku", "panel-time", "panel-form").map { name ->
                    val told = scene(name).filterIsInstance<Show.Panel>()
                    val key = told.single().panel
                    val names = listOf(PanelName(key.extension, key.panel, "Panel", canRefresh = true))
                    val known = Show.Extensions(key.session.host, names, emptyList())
                    val screen = Screen({ phone(told + known) }) { PanelScreen(it, key) {} }
                    arrayOf<Any>(name, screen)
                }
            val others =
                listOf(
                    "sessions" to Screen({ phone() }) { SessionsScreen(it, {}, {}, {}, {}, {}) },
                    "found" to
                        Screen({ phone(listOf(Show.List(found()))) }) { phone ->
                            val search = rememberTextFieldState("cache")
                            SessionsScreen(phone, {}, {}, {}, {}, {}, search = search)
                        },
                    "welcome" to
                        Screen({ phone().apply { take(Show.Hosts(emptyList())) } }) {
                            SessionsScreen(it, {}, {}, {}, {}, {})
                        },
                    "nothing-left" to
                        Screen(::phoneWithNothingLeft) { SessionsScreen(it, {}, {}, {}, {}, {}) },
                    "found-there" to
                        Screen({ phone(scene("reply").foundIn(5, "index")) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "sub-agent" to
                        Screen({ phoneWithBranch(scene("reply")) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {}, chat = "1")
                        },
                    "devices" to Screen({ phone() }) { DevicesScreen(it, {}, {}) },
                    "folders" to Screen({ phone() }) { FolderScreen(it, recentFolders) },
                    "folder" to Screen({ phone() }) { FolderScreen(it, oneFolder) },
                    "new" to
                        Screen({ phone(listOf(newSession)) }) {
                            ConversationScreen(it, newSession.session, null, {}, {}, {}, {})
                        },
                    "new-chat" to
                        Screen({ phone(listOf(newChat)) }) {
                            ConversationScreen(it, newChat.session, null, {}, {}, {}, {})
                        },
                    "attached" to
                        Screen(::phoneWithPictures) {
                            ConversationScreen(it, newSession.session, null, {}, {}, {}, {})
                        },
                    "away" to
                        Screen({ phoneWithoutConnection(scene("reply")) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "waiting" to
                        Screen({ phoneWithWaitingPrompts() }) {
                            val session = (scene("work").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "beside-a-run" to
                        Screen({ phoneWithWaitingPrompts(When.Later) }) {
                            val session = (scene("work").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "deleted" to
                        Screen({ phoneWithDeletedSession(scene("reply")) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "background" to
                        Screen({ phoneWithBackground(isStopped = false) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "stopped" to
                        Screen({ phoneWithBackground(isStopped = true) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "all-allowed" to
                        Screen({ phoneWithoutQuestions(AllowsAll.Here) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "all-allowed-watched" to
                        Screen({
                            val text = "From here, you can only watch the sessions on server."
                            phoneWithoutQuestions(AllowsAll.Everywhere, text)
                        }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "question-in-runs" to
                        Screen({
                            val told = scene("question").inRun(Scope.AllRuns)
                            val rows = told.filterIsInstance<Show.Rows>().flatMap { it.changes }.flatMap { it.rows }
                            val choice = rows.first { it.content is Content.Choice }.id
                            phone(told + Show.Ready((told.first() as Show.Talk).session, choice, Ready.Now(1)))
                        }) {
                            val session = (scene("question").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "all-allowed-in-runs" to
                        Screen({ phoneWithoutQuestions(AllowsAll.Here, scope = Scope.AllRuns) }) {
                            val session = (scene("reply").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "about-all-allowed-in-runs" to
                        Screen({ phone() }) {
                            val run = About(place = "server", allowsAll = AllowsAll.Here, scope = Scope.Run)
                            val runs = run.copy(scope = Scope.AllRuns, isTrusted = true)
                            Column(Modifier.background(look.background)) {
                                AboutAllAllowed(runs) {}
                                AboutAllAllowed(runs.copy(allowsAll = AllowsAll.Everywhere)) {}
                                AboutAllAllowed(run) {}
                            }
                        },
                    "all-allowed-new" to
                        Screen({ phone(listOf(newSessionWithoutQuestions())) }) {
                            ConversationScreen(it, newSession.session, null, {}, {}, {}, {})
                        },
                    "about-all-allowed" to
                        Screen({ phone() }) {
                            val here = About(place = "server", allowsAll = AllowsAll.Here, isTrusted = false)
                            val everywhere = here.copy(allowsAll = AllowsAll.Everywhere, isTrusted = true)
                            Column(Modifier.background(look.background)) {
                                AboutAllAllowed(here) {}
                                AboutAllAllowed(everywhere) {}
                                AboutAllAllowed(everywhere.copy(isNew = true)) {}
                            }
                        },
                    "viewer" to Screen({ phone() }) { ViewerContent(viewed(), it.pictures) {} },
                    "models" to Screen({ phone() }) { Models(models, newSession.talk) {} },
                    "models-of-companies" to
                        Screen({ phone() }, ::lookAtAnotherCompany) { Models(modelsOfCompanies, aboutCompanies) {} },
                    "pair" to Screen({ phone() }) { PairScreen(it, {}, {}) },
                    "scanner" to Screen({ phone() }) { Scanner({}, {}) },
                    "news" to
                        Screen(::phoneWithNews) { phone ->
                            val wishes = Wishes(LocalContext.current).apply { noteLostKey(true) }
                            SessionsScreen(phone, {}, {}, {}, {}, {}) {
                                News(phone, wishes, stoppedTwice(LocalContext.current), {}, {}, {})
                            }
                        },
                    "menu" to
                        Screen({ phone() }) {
                            val key = SessionKey("server", "1")
                            val title = "Make the cache faster, and add a test for a damaged index"
                            val chosen = Chosen(key, title, "server", false, false, false, null)
                            Column(Modifier.background(look.background)) {
                                SessionActions(chosen, {}, {}, null, {}) {}
                                val away = "laptop isn't there, so nothing about this can be changed."
                                SessionActions(chosen.copy(refusal = away), {}, {}, {}, null) {}
                                val above = chosen.copy(hasBelow = true, news = listOf("1"))
                                SessionActions(above, {}, {}, {}, null) {}
                            }
                        },
                    "runs" to
                        Screen({ phone(listOf(Show.List(runs(isOpen = true)))) }) {
                            SessionsScreen(it, {}, {}, {}, {}, {})
                        },
                    "families" to
                        Screen({ phone(listOf(Show.List(families(isOpen = false)))) }) {
                            SessionsScreen(it, {}, {}, {}, {}, {})
                        },
                    "families-open" to
                        Screen({ phone(listOf(Show.List(families(isOpen = true)))) }) {
                            SessionsScreen(it, {}, {}, {}, {}, {})
                        },
                    "families-select" to
                        Screen({ phone(listOf(Show.List(families(isOpen = true)))) }, ::selectSome) {
                            SessionsScreen(it, {}, {}, {}, {}, {})
                        },
                    "families-delete" to
                        Screen({ phone(listOf(Show.Before(beforeDeleting))) }) { BeforeDialog(it) {} },
                    "runs-menu" to
                        Screen({ phone() }) {
                            val chosen = Chosen(SessionKey("server", "1"), "Nightly build", "server", false, false, false, null)
                            val runs = Runs("nightly", List(24) { "$it" }, new = 23, goingOn = 1, isOpen = false)
                            Column(Modifier.background(look.background)) {
                                RunsActions(chosen, runs, {}, {}, {}) {}
                                val read = runs.copy(new = 0, isOpen = true)
                                RunsActions(chosen.copy(isArchived = true), read, {}, {}, {}) {}
                                val away = "server isn't there, so nothing about this can be changed."
                                RunsActions(chosen.copy(refusal = away), runs, {}, {}, {}) {}
                            }
                        },
                    "left-over-menu" to
                        Screen({ phone() }) {
                            val name = "Left over from deleted sessions"
                            val chosen = Chosen(SessionKey("server", "1"), name, "server", false, false, false, null)
                            val runs = Runs("left", List(3) { "$it" }, 1, 0, isOpen = false, areLeftOver = true)
                            Column(Modifier.background(look.background)) {
                                RunsActions(chosen, runs, {}, {}, {}) {}
                                val read = runs.copy(new = 0, isOpen = true)
                                RunsActions(chosen.copy(isArchived = true), read, {}, {}, {}) {}
                            }
                        },
                    "share" to
                        Screen({ phone() }) {
                            val text = "https://example.com/why-caches-are-slow"
                            ShareScreen(it, Shared("Why caches are slow\n$text", listOf("a", "b")), {}, {}, {})
                        },
                    "extensions" to
                        Screen({ phone() }) {
                            val panels =
                                listOf(PanelName("todo", "todos", "Todo"), PanelName("dots", "picture", "Dots"))
                            val commands = listOf(CommandName("todo.add", "Add a todo"), CommandName("todo.clear", "Remove what's done"))
                            Column(Modifier.background(look.background)) {
                                Offers(Show.Extensions("server", panels, commands), {}, {})
                            }
                        },
                    "sign-in" to
                        Screen({ withNeed(phone(), code) }) { SessionsScreen(it, {}, {}, {}, {}, {}) },
                    "change" to
                        Screen({ withNeed(phone(scene("work")), change()) }) {
                            val session = (scene("work").first() as Show.Talk).session
                            ConversationScreen(it, session, null, {}, {}, {}, {})
                        },
                    "hear" to
                        Screen({ phone() }) { HearScreen(Hears.AtOnce, it.hosts!!, false, {}, {}) },
                    "hear-vivo" to
                        Screen({ phone() }) {
                            ShadowBuild.setManufacturer("vivo")
                            HearScreen(Hears.NowAndThen, it.hosts!!, true, {}, {})
                        },
                    "settings" to
                        Screen({ phone() }) {
                            val context = LocalContext.current
                            SettingsScreen(Wishes(context), Updates(context), it.hosts!!, false, true, {}, {}, {})
                        },
                    "this-app" to
                        Screen({ phone() }) {
                            Column(Modifier.background(look.background)) {
                                ThisApp(Updates(LocalContext.current)) {}
                            }
                        },
                )
            return scenes + panels + others.map { (name, screen) -> arrayOf(name, screen) }
        }
    }
}
