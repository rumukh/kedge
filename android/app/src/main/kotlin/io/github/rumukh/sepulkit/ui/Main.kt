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
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.NavDisplay
import io.github.rumukh.sepulkit.Attaching
import io.github.rumukh.sepulkit.Background
import io.github.rumukh.sepulkit.Hears
import io.github.rumukh.sepulkit.PanelKey
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Shared
import io.github.rumukh.sepulkit.Updates
import io.github.rumukh.sepulkit.Wishes
import io.github.rumukh.sepulkit.Word
import io.github.rumukh.sepulkit.json
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString

/** Where somebody can be in the app. Android remembers it, also if it ends the app. */
@Serializable
sealed interface Screen : NavKey {
    @Serializable data object Sessions : Screen

    /** If it's new and there's nothing in it, only [folder] says what it is. */
    @Serializable
    data class Conversation(val session: SessionKey, val folder: String? = null) : Screen

    /** Another app has this for an agent. */
    @Serializable data class Share(val shared: Shared) : Screen

    @Serializable data class Panel(val panel: PanelKey) : Screen

    /** Where a new session should work, or this one from now on. */
    @Serializable data class Folder(val session: SessionKey?) : Screen

    @Serializable data object Devices : Screen

    @Serializable data object Pair : Screen

    @Serializable data object Hear : Screen

    @Serializable data object Settings : Screen

    @Serializable data object Licences : Screen
}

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
    wanted: SessionKey?,
    shared: Shared?,
    hasShown: () -> Unit,
) {
    val first = remember { listOfNotNull(Screen.Sessions, wanted?.let { Screen.Conversation(it) }) }
    val places = rememberNavBackStack(*first.toTypedArray())
    val back: () -> Unit = { places.removeLastOrNull() }
    val chooseHow: () -> Unit = { places.add(Screen.Hear) }
    val showSettings: () -> Unit = { places.add(Screen.Settings) }
    val showDevices: () -> Unit = { places.add(Screen.Devices) }
    val hasStopped = { background.pulse.silence != null }
    val hear = { hears: Hears ->
        wishes.hear(hears)
        background.apply()
    }
    LaunchedEffect(wanted) {
        val place = Screen.Conversation(wanted ?: return@LaunchedEffect)
        if (places.lastOrNull() != place) {
            // From there, it goes back to the list.
            while (places.size > 1) places.removeAt(places.lastIndex)
            places += place
        }
        hasShown()
    }
    // It's for the conversation that's opened next, and maybe the user still has to say where that is.
    var carried by rememberSaveable(stateSaver = Carried) { mutableStateOf<Shared?>(null) }
    LaunchedEffect(shared) {
        if (shared == null) return@LaunchedEffect
        while (places.size > 1) places.removeAt(places.lastIndex)
        places += Screen.Share(shared)
        hasShown()
    }
    // If somebody holds the phone sideways, its buttons and the hole for its camera are at the sides.
    val sides = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)
    Box(Modifier.fillMaxSize().background(look.background).windowInsetsPadding(sides)) {
        val problem = phone.problem
        if (problem != null) {
            Hint("The app can't start. $problem", "Try again", tryAgain)
        } else {
            NavDisplay(
                places,
                onBack = back,
                entryProvider =
                    entryProvider {
                        entry<Screen.Sessions> {
                            // Whoever has gone back here doesn't want it any more.
                            LaunchedEffect(Unit) { carried = null }
                            SessionsScreen(
                                phone,
                                open = { places.add(Screen.Conversation(it)) },
                                showDevices = showDevices,
                                pair = { places.add(Screen.Pair) },
                                showSettings = showSettings,
                                start = { places.add(Screen.Folder(null)) },
                            ) {
                                News(phone, wishes, background.pulse, chooseHow, showDevices, showSettings)
                            }
                        }
                        entry<Screen.Conversation> { place ->
                            ConversationScreen(
                                phone,
                                place.session,
                                place.folder,
                                back,
                                chooseFolder = { places.add(Screen.Folder(place.session)) },
                                showPanel = { places.add(Screen.Panel(it)) },
                                giveAway = { places.add(Screen.Share(it)) },
                            )
                            val context = LocalContext.current.applicationContext
                            LaunchedEffect(carried) {
                                val new = carried ?: return@LaunchedEffect
                                carried = null
                                if (new.from != null) phone.moveDraft(new.from, place.session)
                                else Attaching(context, phone).add(phone.conversation(place.session), new)
                            }
                        }
                        entry<Screen.Share> { place ->
                            ShareScreen(phone, place.shared, back) { session ->
                                carried = place.shared
                                while (places.size > 1) places.removeAt(places.lastIndex)
                                places += session?.let { Screen.Conversation(it) } ?: Screen.Folder(null)
                            }
                        }
                        entry<Screen.Panel> { place -> PanelScreen(phone, place.panel, back) }
                        entry<Screen.Folder> { place ->
                            FolderScreen(phone, place.session, back) { session, folder ->
                                while (places.size > 1) places.removeAt(places.lastIndex)
                                places += Screen.Conversation(session, folder)
                            }
                        }
                        entry<Screen.Devices> {
                            DevicesScreen(phone, back) { places.add(Screen.Pair) }
                        }
                        entry<Screen.Pair> {
                            PairScreen(phone, back, back)
                        }
                        entry<Screen.Hear> {
                            HearScreen(wishes.hears, phone.hosts.orEmpty(), hasStopped(), hear, back)
                        }
                        entry<Screen.Settings> {
                            val hosts = phone.hosts.orEmpty()
                            val showLicences: () -> Unit = { places.add(Screen.Licences) }
                            SettingsScreen(
                                wishes, updates, hosts, hasStopped(), hasLock(), hear, showLicences, back,
                            )
                        }
                        entry<Screen.Licences> { LicencesScreen(back) }
                    },
            )
        }
        Words(phone, Modifier.align(Alignment.BottomCenter))
    }
    CommandDialogs(phone)
    Copying(phone)
}

/** Android can end the app while the user chooses. */
private val Carried =
    Saver<Shared?, String>({ it?.let { json.encodeToString(it) } }, { json.decodeFromString(it) })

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
