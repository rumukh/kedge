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

/**
 * Where [place] leads. A screen that fades out still takes taps for a moment. By then, it isn't the last
 * of the [places] any more, and only that one leads anywhere. Otherwise, two quick taps would go back
 * twice, and after the first screen, there's nothing left to show.
 */
class From(private val places: MutableList<NavKey>, private val place: Screen) {
    val isLast: Boolean
        get() = places.last() == place

    fun to(next: Screen) {
        if (isLast) places += next
    }

    fun back() {
        if (isLast && places.size > 1) places.removeAt(places.lastIndex)
    }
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
    val from = @Composable { place: Screen -> remember(place) { From(places, place) } }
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
                onBack = { if (places.size > 1) places.removeAt(places.lastIndex) },
                entryProvider =
                    entryProvider {
                        entry<Screen.Sessions> { place ->
                            val from = from(place)
                            val showDevices = { from.to(Screen.Devices) }
                            val showSettings = { from.to(Screen.Settings) }
                            SessionsScreen(
                                phone,
                                open = { from.to(Screen.Conversation(it)) },
                                showDevices = showDevices,
                                pair = { from.to(Screen.Pair) },
                                showSettings = showSettings,
                                start = { from.to(Screen.Folder(null)) },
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
                            )
                        }
                        entry<Screen.Panel> { place ->
                            PanelScreen(phone, place.panel, from(place)::back)
                        }
                        entry<Screen.Folder> { place ->
                            val from = from(place)
                            FolderScreen(phone, place.session, from::back) { session, folder ->
                                // If it's for another folder of this session, the user is back there already.
                                val isThere = (places.last() as? Screen.Conversation)?.session == session
                                if (from.isLast || isThere) {
                                    while (places.size > 1) places.removeAt(places.lastIndex)
                                    places += Screen.Conversation(session, folder)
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
