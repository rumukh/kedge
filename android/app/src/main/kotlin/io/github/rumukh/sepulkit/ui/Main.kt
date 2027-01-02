package io.github.rumukh.sepulkit.ui

import android.content.ClipData
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.NavDisplay
import io.github.rumukh.sepulkit.Attaching
import io.github.rumukh.sepulkit.Background
import io.github.rumukh.sepulkit.Hears
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Shared
import io.github.rumukh.sepulkit.Updates
import io.github.rumukh.sepulkit.Wishes
import io.github.rumukh.sepulkit.Word

/**
 * [wanted] is what the user wants to see now, wherever they are, or what they've [shared] from another
 * app. After that, [hasShown] is called.
 */
@Composable
fun Main(
    phone: Phone,
    wishes: Wishes,
    updates: Updates,
    background: Background,
    hasLock: () -> Boolean,
    tryAgain: () -> Unit,
    wanted: Screen?,
    shared: Shared?,
    hasShown: () -> Unit,
) {
    val first = remember { listOfNotNull(Screen.Sessions, wanted as? Screen.Conversation) }
    val stack = rememberNavBackStack(*first.toTypedArray())
    val places = remember(stack) { Places(stack) }
    val from = @Composable { place: Screen -> remember(place) { From(places, place) } }
    val hasStopped = { background.pulse.silence != null }
    val hear = { hears: Hears ->
        wishes.hear(hears)
        background.apply()
    }
    // This comes first: what somebody has tapped on is newer than all of it.
    LaunchedEffect(phone, places) {
        snapshotFlow { phone.forgotten.toList() }
            .collect { hosts ->
                hosts.forEach(places::leave)
                phone.forgotten.removeAll(hosts)
            }
    }
    var toTop by remember { mutableStateOf(false) }
    LaunchedEffect(wanted) {
        when (wanted) {
            null -> return@LaunchedEffect
            is Screen.Conversation -> places.jump(wanted.session)
            else -> {
                places.home()
                toTop = true
            }
        }
        hasShown()
    }
    LaunchedEffect(shared) {
        if (shared == null) return@LaunchedEffect
        places.jump(Screen.Share(shared))
        hasShown()
    }
    val last = places.last
    // Android doesn't say that somebody has touched the phone if they've only gone back.
    LaunchedEffect(last) { phone.order(Order.Touched) }
    var inList by remember { mutableStateOf(emptyList<SessionKey>()) }
    val rows = if (last == Screen.Sessions) inList else emptyList()
    LaunchedEffect(last, rows, wanted, shared) {
        // Until that's there, `MainActivity` has said what comes.
        if (wanted != null || shared != null) return@LaunchedEffect
        phone.order(Order.At(rows, (last as? Screen.Conversation)?.session))
    }
    val suggested = phone.suggested
    LaunchedEffect(suggested) {
        if (suggested == null) return@LaunchedEffect
        phone.suggested = null
        // It stays for a while, and by then, the user can be anywhere.
        val look = { places.show(Screen.Panel(suggested.panel)) }
        phone.say(Word("The agent has something for you: ${suggested.title}", "Look", look))
    }
    val context = LocalContext.current.applicationContext
    val give = { shared: Shared, session: SessionKey ->
        places.given(shared)
        if (shared.from != null) phone.moveDraft(shared.from, session)
        else Attaching(context, phone).add(phone.conversation(session), shared)
    }
    // If somebody holds the phone sideways, its buttons and the hole for its camera are at the sides.
    val sides = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)
    Box(Modifier.fillMaxSize().background(look.background).windowInsetsPadding(sides)) {
        val problem = phone.problem
        if (problem != null) {
            Hint("The app can't start. $problem", "Try again", tryAgain)
        } else {
            NavDisplay(
                stack,
                onBack = places::back,
                entryProvider =
                    entryProvider {
                        entry<Screen.Sessions> { place ->
                            val from = from(place)
                            val showDevices = { from.to(Screen.Devices) }
                            val showSettings = { from.to(Screen.Settings) }
                            SessionsScreen(
                                phone,
                                open = { from.to(Screen.Conversation(it)) },
                                openMention = { from.to(Screen.Conversation(it.session, chat = it.spot.chat)) },
                                showDevices = showDevices,
                                pair = { from.to(Screen.Pair) },
                                showSettings = showSettings,
                                start = { from.to(Screen.Folder(null)) },
                                begun = { session, folder -> from.to(Screen.Conversation(session, folder)) },
                                see = { inList = it },
                                toTop = toTop,
                                isAtTop = { toTop = false },
                            ) {
                                val chooseHow = { from.to(Screen.Hear) }
                                News(phone, wishes, background.pulse, chooseHow, showDevices, showSettings)
                            }
                        }
                        entry<Screen.Conversation> { place ->
                            val from = from(place)
                            ConversationScreen(
                                phone,
                                place.session,
                                place.folder,
                                from::back,
                                chooseFolder = { from.to(Screen.Folder(place.session)) },
                                showPanel = { from.to(Screen.Panel(it)) },
                                giveAway = { from.to(Screen.Share(it)) },
                                chat = place.chat,
                                showMain = { from.to(Screen.Conversation(place.session)) },
                            )
                        }
                        // What's shared can be long, and Android doesn't save much of it.
                        entry<Screen.Share>({ "share ${it.hashCode()}" }) { place ->
                            val from = from(place)
                            val start = { from.to(Screen.Folder(null, place.number)) }
                            ShareScreen(phone, place.shared, from::back, start) { session ->
                                if (!from.isLast) return@ShareScreen
                                from.done(Screen.Conversation(session))
                                give(place.shared, session)
                            }
                        }
                        entry<Screen.Panel> { place ->
                            PanelScreen(phone, place.panel, from(place)::back)
                        }
                        entry<Screen.Folder>({ "folder ${it.hashCode()}" }) { place ->
                            val from = from(place)
                            FolderScreen(phone, place.session, from::back) { session, folder ->
                                val next = Screen.Conversation(session, folder)
                                // If it's for another folder of this session, the user is back there already.
                                val isBack = (places.last as? Screen.Conversation)?.session == session
                                if (from.isLast) {
                                    val shared = places.sharedFor(place)
                                    from.done(next)
                                    if (shared != null) give(shared, session)
                                } else if (isBack) {
                                    places.jump(next)
                                }
                            }
                        }
                        entry<Screen.Devices> { place ->
                            val from = from(place)
                            DevicesScreen(phone, from::back) { from.to(Screen.Pair) }
                        }
                        entry<Screen.Pair> { place ->
                            val from = from(place)
                            PairScreen(phone, from::back, from::back)
                        }
                        entry<Screen.Hear> { place ->
                            val hosts = phone.hosts.orEmpty()
                            HearScreen(wishes.hears, hosts, hasStopped(), hear, from(place)::back)
                        }
                        entry<Screen.Settings> { place ->
                            val from = from(place)
                            val hosts = phone.hosts.orEmpty()
                            val showLicences = { from.to(Screen.Licences) }
                            SettingsScreen(
                                wishes, updates, hosts, hasStopped(), hasLock(), hear, showLicences, from::back,
                            )
                        }
                        entry<Screen.Licences> { place -> LicencesScreen(from(place)::back) }
                    },
            )
        }
        Words(phone, Modifier.align(Alignment.BottomCenter))
    }
    CommandDialogs(phone)
    Copying(phone)
}

/** In characters. Android can't pass on much more at once. */
private const val LONGEST_COPY = 300_000

/** Brings what the user has copied to where other apps find it. */
@Composable
private fun Copying(phone: Phone) {
    val clipboard = LocalClipboard.current
    val text = phone.copied
    LaunchedEffect(text) {
        if (text == null) return@LaunchedEffect
        if (text.length > LONGEST_COPY) phone.say(Word("This is too long to copy."))
        else clipboard.setClipEntry(ClipEntry(ClipData.newPlainText(null, text)))
        phone.copied = null
    }
}

/** Says what the user should hear, one thing after the other. */
@Composable
fun Words(phone: Phone, modifier: Modifier) {
    val shown = remember { SnackbarHostState() }
    val word = phone.words.firstOrNull()
    LaunchedEffect(word) {
        if (word != null) {
            val long = SnackbarDuration.Long
            val answer = shown.showSnackbar(word.text, word.label, withDismissAction = true, long)
            if (answer == SnackbarResult.ActionPerformed) word.act()
            phone.words.remove(word)
        }
    }
    val above = Modifier.padding(bottom = LocalFloor.current.height)
    SnackbarHost(shown, modifier.navigationBarsPadding().imePadding().then(above))
}
