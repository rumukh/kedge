package placeholder.phone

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

/** What the user has chosen for this phone. */
@Stable
class Wishes(context: Context) {
    private val saved = context.getSharedPreferences("wishes", Context.MODE_PRIVATE)

    var asks: Asks by
        mutableStateOf(Asks.entries.find { it.name == saved.getString(ASKS, null) } ?: Asks.AfterAWhile)
        private set

    fun ask(asks: Asks) {
        this.asks = asks
        saved.edit { putString(ASKS, asks.name) }
    }

    private companion object {
        const val ASKS = "asks"
    }
}
