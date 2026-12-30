package io.github.rumukh.sepulkit.ui

import androidx.navigation3.runtime.NavKey
import io.github.rumukh.sepulkit.PanelKey
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Shared
import kotlinx.serialization.Serializable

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

    /** Where a new session should work, or this one from now on. A new one gets what was [shared]. */
    @Serializable
    data class Folder(val session: SessionKey?, val shared: Shared? = null) : Screen

    @Serializable data object Devices : Screen

    @Serializable data object Pair : Screen

    @Serializable data object Hear : Screen

    @Serializable data object Settings : Screen

    @Serializable data object Licences : Screen
}

/**
 * Where the user is, and before that, where they come back to. The first one is always the list of
 * sessions. What another app has shared stays in between until a session gets it, whatever the user looks
 * at in the meantime.
 */
class Places(private val all: MutableList<NavKey>) {
    val last: NavKey
        get() = all.last()

    fun back() {
        if (all.size > 1) all.removeAt(all.lastIndex)
    }

    fun add(next: Screen) {
        all += next
    }

    /** The user wants to see this now, and then go back to where they are. */
    fun show(next: Screen) {
        if (last != next) all += next
    }

    /** A session has got this, so it doesn't wait any more. */
    fun given(shared: Shared) {
        all.removeAll { it is Screen.Share && it.shared == shared || it is Screen.Folder && it.shared == shared }
    }

    /** Nothing from this device stays on the screen. */
    fun leave(host: String) {
        all.removeAll { place ->
            val session =
                when (place) {
                    is Screen.Conversation -> place.session
                    is Screen.Panel -> place.panel.session
                    is Screen.Folder -> place.session
                    else -> null
                }
            session?.host == host
        }
    }

    /** The user wants to see this now, wherever they are. From there, it goes back to the list. */
    fun jump(next: Screen) {
        all.retainAll { it == Screen.Sessions || isWaiting(it) && it != next }
        all += next
    }

    fun jump(session: SessionKey) {
        // If the session was started here, its place also has a folder.
        if ((last as? Screen.Conversation)?.session != session) jump(Screen.Conversation(session))
    }

    private fun isWaiting(place: NavKey) =
        place is Screen.Share || place is Screen.Folder && place.shared != null
}

/**
 * Where [place] leads. A screen that fades out still takes taps for a moment. By then, it isn't the last
 * of the [places] any more, and only that one leads anywhere. Otherwise, two quick taps would go back
 * twice, and after the first screen, there's nothing left to show.
 */
class From(private val places: Places, private val place: Screen) {
    val isLast: Boolean
        get() = places.last == place

    fun to(next: Screen) {
        if (isLast) places.add(next)
    }

    fun back() {
        if (isLast) places.back()
    }

    /** The user is done here, and this comes after it. */
    fun done(next: Screen) {
        if (isLast) {
            places.back()
            places.jump(next)
        }
    }
}