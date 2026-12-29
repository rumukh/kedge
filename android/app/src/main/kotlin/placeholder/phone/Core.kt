package placeholder.phone

import android.content.Context
import android.os.Build
import android.provider.Settings
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString

/**
 * The way to the half of the app that's written in Rust, and back. There's one of it for as long as
 * the process lives.
 *
 * All the work happens on other threads. So neither a tap nor a picture on the screen ever waits for
 * anything in here.
 */
class Core(private val context: Context) {
    val phone = Phone(::order)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val orders = Channel<Order>(Channel.UNLIMITED)
    private val shows = Channel<ByteArray>(Channel.UNLIMITED)

    /** [hear] gets everything first, on another thread, and says whether the screen needs it, too. */
    fun start(hear: (Show) -> Boolean) {
        scope.launch {
            val problem =
                try {
                    open()
                } catch (error: Exception) {
                    Log.e(TAG, "couldn't start", error)
                    error.message ?: error.toString()
                }
            if (problem != null) {
                withContext(Dispatchers.Main) { phone.problem = problem }
                return@launch
            }
            for (order in orders) {
                Border.order(json.encodeToString(order).encodeToByteArray())
            }
        }
        scope.launch {
            for (first in shows) {
                // While the screen was busy, more may have come. It gets all of that at once.
                val news = mutableListOf<Show>()
                var next: ByteArray? = first
                while (next != null) {
                    read(next).takeIf(hear)?.let(news::add)
                    next = shows.tryReceive().getOrNull()
                }
                if (news.isNotEmpty()) withContext(Dispatchers.Main) { news.forEach(phone::take) }
            }
        }
    }

    private fun open(): String? {
        // None of it is ever in a backup: what's in there is only good for this phone.
        val folder = context.noBackupFilesDir
        val key = Vault(folder).open(Border::newKey)
        val settings = Start(folder.resolve("core").path, nameOfPhone(), BuildConfig.VERSION_NAME)
        val listener = Border.Listener { show -> shows.trySend(show) }
        return Border.start(json.encodeToString(settings).encodeToByteArray(), key, listener)
    }

    /** What the user has called this phone, or what its maker calls it. */
    private fun nameOfPhone(): String =
        Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
            ?: Build.MODEL

    private fun read(show: ByteArray): Show = json.decodeFromString(show.decodeToString())

    fun order(order: Order) {
        orders.trySend(order)
    }

    /** What Rust wants to know at the start. */
    @Serializable
    private data class Start(val folder: String, val name: String, val version: String)

    private companion object {
        const val TAG = "phone"
    }
}
