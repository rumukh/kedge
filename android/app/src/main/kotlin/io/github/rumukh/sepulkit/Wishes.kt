package io.github.rumukh.sepulkit

import android.content.Context
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.edit

/** When the phone makes sure that it's really the user. */
enum class Asks {
    /** Before everything that a computer should do. */
    Always,
    /** Only if nobody has unlocked the phone in the last minutes. */
    AfterAWhile,
    Never,
}

/** How the user hears from their agents while the app isn't open. */
enum class Hears {
    /** The phone stays connected. */
    AtOnce,
    /** It has a look about every 15 minutes. */
    NowAndThen,
    /** Not at all. */
    WhileOpen,
}

/** What the user has chosen for this phone. */
@Stable
class Wishes(context: Context) {
    private val saved = context.getSharedPreferences("wishes", Context.MODE_PRIVATE)

    var asks: Asks by mutableStateOf(read<Asks>(ASKS) ?: Asks.AfterAWhile)
        private set

    /** Null as long as nobody has asked the user. */
    var hears: Hears? by mutableStateOf(read<Hears>(HEARS))
        private set

    fun ask(asks: Asks) {
        this.asks = asks
        saved.edit { putString(ASKS, asks.name) }
    }

    fun hear(hears: Hears) {
        this.hears = hears
        saved.edit { putString(HEARS, hears.name) }
    }

    private inline fun <reified T : Enum<T>> read(name: String): T? =
        enumValues<T>().find { it.name == saved.getString(name, null) }

    private companion object {
        const val ASKS = "asks"
        const val HEARS = "hears"
    }
}
