package placeholder.phone.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.NavDisplay
import kotlinx.serialization.Serializable
import placeholder.phone.Phone
import placeholder.phone.SessionKey
import placeholder.phone.Wishes

/** Where somebody can be in the app. Android remembers it, also if it ends the app. */
@Serializable
sealed interface Screen : NavKey {
    @Serializable data object Sessions : Screen

    @Serializable data class Conversation(val session: SessionKey) : Screen

    @Serializable data object Devices : Screen

    @Serializable data object Pair : Screen

    @Serializable data object Settings : Screen
}

@Composable
fun Main(phone: Phone, wishes: Wishes, hasLock: () -> Boolean) {
    val places = rememberNavBackStack(Screen.Sessions)
    val back: () -> Unit = { places.removeLastOrNull() }
    Box(Modifier.fillMaxSize().background(look.background)) {
        val problem = phone.problem
        if (problem != null) {
            Hint("The app can't start. $problem")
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
                                showDevices = { places.add(Screen.Devices) },
                                pair = { places.add(Screen.Pair) },
                                showSettings = { places.add(Screen.Settings) },
                            )
                        }
                        entry<Screen.Conversation> { ConversationScreen(phone, it.session, back) }
                        entry<Screen.Devices> {
                            DevicesScreen(phone, back) { places.add(Screen.Pair) }
                        }
                        entry<Screen.Pair> { PairScreen(phone, back, done = back) }
                        entry<Screen.Settings> { SettingsScreen(wishes, hasLock(), back) }
                    },
            )
        }
        Problems(phone, Modifier.align(Alignment.BottomCenter))
    }
}

/** Says what didn't work, one thing after the other. */
@Composable
private fun Problems(phone: Phone, modifier: Modifier) {
    val shown = remember { SnackbarHostState() }
    val problem = phone.problems.firstOrNull()
    LaunchedEffect(problem) {
        if (problem != null) {
            shown.showSnackbar(problem, withDismissAction = true, duration = SnackbarDuration.Long)
            phone.problems.remove(problem)
        }
    }
    SnackbarHost(shown, modifier.navigationBarsPadding().imePadding())
}
