package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.NavDisplay

import io.github.rumukh.sepulkit.Background
import io.github.rumukh.sepulkit.Hears
import io.github.rumukh.sepulkit.PanelKey
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Updates
import io.github.rumukh.sepulkit.Wishes
import kotlinx.serialization.Serializable

/** Where somebody can be in the app. Android remembers it, also if it ends the app. */
@Serializable
sealed interface Screen : NavKey {
    @Serializable data object Sessions : Screen

    /** If it's new and there's nothing in it, only [folder] says what it is. */
    @Serializable
    data class Conversation(val session: SessionKey, val folder: String? = null) : Screen

    @Serializable data class Panel(val panel: PanelKey) : Screen

    /** Where a new session should work, or this one from now on. */
    @Serializable data class Folder(val session: SessionKey?) : Screen

    @Serializable data object Devices : Screen

    @Serializable data object Pair : Screen

    @Serializable data object Hear : Screen

    @Serializable data object Settings : Screen

    @Serializable data object Licences : Screen
}

/** [wanted] is what the user wants to see now, wherever they are. After that, [hasShown] is called. */
@Composable
fun Main(
    phone: Phone,
    wishes: Wishes,
    updates: Updates,
    background: Background,
    hasLock: () -> Boolean,
    tryAgain: () -> Unit,
    wanted: SessionKey?,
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
        if (wanted == null) return@LaunchedEffect
        // If the session was started here, this place also has its folder.
        if ((places.lastOrNull() as? Screen.Conversation)?.session != wanted) {
            // From there, it goes back to the list.
            while (places.size > 1) places.removeAt(places.lastIndex)
            places += Screen.Conversation(wanted)
        }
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
                            )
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
}


/** Says what the user should hear, one thing after the other. */
@Composable
private fun Words(phone: Phone, modifier: Modifier) {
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
    SnackbarHost(shown, modifier.navigationBarsPadding().imePadding())
}
