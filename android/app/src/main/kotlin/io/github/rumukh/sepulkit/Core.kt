package io.github.rumukh.sepulkit

import android.content.Context
import android.os.Build
import android.provider.Settings
import android.util.Log
import java.io.File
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
    private val again = Channel<Unit>(Channel.CONFLATED)

    /**
     * [hear] gets everything first, on another thread, and says whether the screen needs it, too.
     * [hasLostKey] is called if the devices that know this phone don't know it any more.
     */
    fun start(hasLostKey: () -> Unit, hear: (Show) -> Boolean) {
        scope.launch {
            while (true) {
                val problem =
                    try {
                        open(hasLostKey)
                    } catch (error: Exception) {
                        Log.e(TAG, "couldn't start", error)
                        error.message ?: error.toString()
                    }
                withContext(Dispatchers.Main) { phone.problem = problem }
                if (problem == null) break
                again.receive()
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

    /** The user wants to try it once more after the app couldn't start. */
    fun tryAgain() {
        again.trySend(Unit)
    }

    private fun open(hasLostKey: () -> Unit): String? {
        // None of it is ever in a backup: what's in there is only good for this phone.
        val folder = context.noBackupFilesDir
        val vault = Vault(folder)
        val key = vault.open(Border::newKey)
        if (vault.hasLostKey) hasLostKey()
        for (old in listOf("new", "shared")) tidy(context.cacheDir.resolve(old))
        val settings =
            Start(
                folder.resolve("core").path,
                context.cacheDir.resolve("images").path,
                nameOfPhone(),
                BuildConfig.VERSION_NAME,
            )
        val listener = Border.Listener { show -> shows.trySend(show) }
        return Border.start(json.encodeToString(settings).encodeToByteArray(), key, listener)
    }

    /**
     * Pictures were in here on their way to somewhere else. The new ones may still be needed: while
     * somebody takes a photo, Android can end the app.
     */
    private fun tidy(folder: File) {
        val yesterday = System.currentTimeMillis() - DAY
        folder.listFiles().orEmpty().filter { it.lastModified() < yesterday }.forEach(File::delete)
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
    private data class Start(
        val folder: String,
        val pictures: String,
        val name: String,
        val version: String,
    )

    private companion object {
        const val TAG = "phone"

        /** In milliseconds. */
        const val DAY = 24L * 60 * 60 * 1_000
    }
}
