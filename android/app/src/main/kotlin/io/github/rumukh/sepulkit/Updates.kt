package io.github.rumukh.sepulkit

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.net.UnknownHostException
import java.security.MessageDigest
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException

/** A later version of this app. [hash] is the SHA-256 of the signed APK. */
data class Release(
    val version: String,
    val address: String,
    val size: Long,
    val hash: String,
    val about: String,
)

/**
 * Later versions of this app. As in the desktop app, nobody asks GitHub for one unless the user wants
 * that. Android only takes one that has the same key as this one.
 */
@Stable
class Updates(
    private val context: Context,
    private val releases: String = BuildConfig.RELEASES,
    private val current: String = BuildConfig.VERSION_NAME,
) {
    sealed interface State {
        data object Unknown : State

        data object Looking : State

        /** There's no later one. */
        data object Latest : State

        data class Later(val release: Release) : State

        /** [share] of it is there. */
        data class Coming(val release: Release, val share: Float) : State

        /** Android wants to know from the user whether that's all right. */
        data class Asks(val release: Release, val question: Intent) : State

        /** [page] helps with it. */
        data class Failed(val problem: String, val page: String? = null) : State
    }

    var state: State by mutableStateOf(State.Unknown)
        private set

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var release: Release? = null

    /** The user wants this one, as soon as Android lets this app install it. */
    private var wanted: Release? = null

    private val answers =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) = hear(intent)
        }

    init {
        val filter = IntentFilter(ANSWER)
        ContextCompat.registerReceiver(context, answers, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
    }

    fun look() = work(State.Looking) {
        release = withContext(Dispatchers.IO) { later() }
        state = release?.let { State.Later(it) } ?: State.Latest
    }

    fun get(release: Release) {
        if (!context.packageManager.canRequestPackageInstalls()) {
            // Only the user can allow that, and only in the settings of Android.
            wanted = release
            val app = Uri.fromParts("package", context.packageName, null)
            val place = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, app)
            return context.startActivity(place.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        work(State.Coming(release, 0f)) {
            val file = withContext(Dispatchers.IO) { download(release) }
            withContext(Dispatchers.IO) { install(file) }
            file.delete()
        }
    }

    /** The user is here again, maybe from the settings of Android. */
    fun comeBack() {
        val release = wanted ?: return
        wanted = null
        if (context.packageManager.canRequestPackageInstalls()) get(release)
    }

    /** Whether this version was installed by the one before. */
    fun isOwnWork(): Boolean {
        val packages = context.packageManager
        val name = context.packageName
        val source =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                packages.getInstallSourceInfo(name).installingPackageName
            } else {
                @Suppress("DEPRECATION") packages.getInstallerPackageName(name)
            }
        return source == name
    }

    /** Android's own question. It's asked once by itself, and then whenever the user wants it. */
    fun ask(question: Intent) = context.startActivity(question)

    private fun work(first: State, act: suspend () -> Unit) {
        if (state is State.Looking || state is State.Coming) return
        state = first
        scope.launch {
            try {
                act()
            } catch (_: UnknownHostException) {
                state = State.Failed("There's no connection to GitHub.")
            } catch (error: IOException) {
                state = State.Failed("That didn't work: ${error.message ?: error}")
            }
        }
    }

    /**
     * Like `sepulkit update`, read the files of the release. With GitHub's API, everyone at the same
     * address shares a limit of 60 requests an hour, so even the first one can get a 403. Blocks.
     */
    private fun later(): Release? {
        val version =
            try {
                json.decodeFromString<Latest>(text("$releases/latest/download/latest.json")).number
            } catch (_: SerializationException) {
                throw IOException("GitHub has said something that this app doesn't understand.")
            }
        if (!isLater(version, current)) return null

        // Everything else belongs to this version, even if another comes out before the user says yes.
        val tag = Uri.encode("v$version")
        val files = "$releases/download/$tag"
        val sums = text("$files/SHA256SUMS")
        val suffix = "  $NAME"
        val line = sums.lineSequence().find { it.endsWith(suffix) } ?: return null
        val hash = line.removeSuffix(suffix)
        if (!hash.matches(Regex("[0-9a-f]{64}"))) throw IOException("The list of files on GitHub is damaged.")

        val address = "$files/$NAME"
        val size = request(address, "HEAD") { it.contentLengthLong }
        if (size <= 0) throw IOException("GitHub hasn't said how large the app is.")
        return Release(version, address, size, hash, "$releases/tag/$tag")
    }

    private fun text(address: String) = read(address) { it.readBytes().decodeToString() }

    private fun <T> read(address: String, take: (InputStream) -> T) =
        request(address, "GET") { it.inputStream.use(take) }

    private fun <T> request(address: String, method: String, take: (HttpURLConnection) -> T): T {
        val connection = URL(address).openConnection() as HttpURLConnection
        connection.connectTimeout = PATIENCE
        connection.readTimeout = PATIENCE
        connection.requestMethod = method
        connection.setRequestProperty("User-Agent", "sepulkit-android")
        try {
            val code = connection.responseCode
            if (code != HttpURLConnection.HTTP_OK) throw IOException("GitHub's answer is $code.")
            return take(connection)
        } finally {
            connection.disconnect()
        }
    }

    /** Blocks. */
    private fun download(release: Release): File {
        val file = context.cacheDir.resolve("update.apk")
        val hash = MessageDigest.getInstance("SHA-256")
        val part = ByteArray(1 shl 16)
        var done = 0L
        var told = 0f
        read(release.address) { from ->
            file.outputStream().use { to ->
                while (true) {
                    val length = from.read(part)
                    if (length < 0) break
                    to.write(part, 0, length)
                    hash.update(part, 0, length)
                    done += length
                    val share = (done.toFloat() / release.size).coerceIn(0f, 1f)
                    if (share - told > 0.01f) {
                        told = share
                        scope.launch { state = State.Coming(release, share) }
                    }
                }
            }
        }
        val found = hash.digest().joinToString("") { "%02x".format(it) }
        if (done != release.size || release.hash != found) {
            file.delete()
            throw IOException("Something got lost on the way.")
        }
        return file
    }

    /** Gives it to Android, which says in [hear] how it goes on. Blocks. */
    private fun install(file: File) {
        val installer = context.packageManager.packageInstaller
        val about = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        about.setAppPackageName(context.packageName)
        about.setSize(file.length())
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // From the second time on, Android doesn't have to ask.
            about.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        installer.openSession(installer.createSession(about)).use { session ->
            session.openWrite("app", 0, file.length()).use { to ->
                file.inputStream().use { it.copyTo(to) }
                session.fsync(to)
            }
            val answer = Intent(ANSWER).setPackage(context.packageName)
            val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
            session.commit(PendingIntent.getBroadcast(context, 0, answer, flags).intentSender)
        }
    }

    /** If it has worked, nobody hears that: Android ends this version first. */
    private fun hear(answer: Intent) {
        val release = release ?: return
        val failed = PackageInstaller.STATUS_FAILURE
        val unverified = answer.getIntExtra(WHY_UNVERIFIED, -1)
        if (unverified >= 0) {
            state = State.Failed(isUnverified(unverified))
            return
        }
        when (answer.getIntExtra(PackageInstaller.EXTRA_STATUS, failed)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                val question =
                    IntentCompat.getParcelableExtra(answer, Intent.EXTRA_INTENT, Intent::class.java)
                        ?: return
                question.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                state = State.Asks(release, question)
                ask(question)
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            // The user doesn't want it now.
            PackageInstaller.STATUS_FAILURE_ABORTED -> state = State.Later(release)
            PackageInstaller.STATUS_FAILURE_CONFLICT -> state = hasOtherKey(release)
            else -> {
                val why = answer.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
                state = State.Failed("Android doesn't install it: ${why ?: "it doesn't say why"}")
            }
        }
    }

    /** Google wants to know every developer. In 2027, that begins to count for an app like this one. */
    private fun isUnverified(why: Int) =
        if (why == PackageInstaller.DEVELOPER_VERIFICATION_FAILED_REASON_NETWORK_UNAVAILABLE) {
            "Android wants to ask Google about this app, and there's no connection for that."
        } else {
            "Android only installs apps whose developer is registered with Google. To allow others, go to " +
                "Android's settings, System, Developer options, \"Allow apps from unverified developers\". " +
                "That takes a day."
        }

    private fun hasOtherKey(release: Release) =
        if ("-ci." in current) {
            State.Failed(
                "This version was only for tests, so the real one can't replace it. Open its page, remove " +
                    "this app, and install the one from there. Then pair this phone again.",
                release.about,
            )
        } else {
            State.Failed(
                "Somebody else has signed version ${release.version}, so Android doesn't install it. " +
                    "Please don't do it by hand either, and tell us on GitHub."
            )
        }

    companion object {
        private const val ANSWER = "installed"

        /** Only an Android that asks Google says this. */
        private const val WHY_UNVERIFIED = "android.content.pm.extra.DEVELOPER_VERIFICATION_FAILURE_REASON"

        /** What the app is called among the files of a release. */
        private const val NAME = "sepulkit-android.apk"

        /** In milliseconds. */
        private const val PATIENCE = 20_000
    }
}

/** The part of `latest.json` that the app needs. */
@Serializable private class Latest(val number: String)

/** Whether this version comes after the other one. `0.5.0-ci.43` comes before `0.5.0`. */
fun isLater(version: String, than: String): Boolean {
    val (one, other) = numbersOf(version) to (numbersOf(than) ?: return false)
    if (one == null) return false
    val different = one.zip(other).find { (a, b) -> a != b } ?: return false
    return different.first > different.second
}

private fun numbersOf(version: String): List<Int>? {
    val parts = Regex("""(\d+)\.(\d+)\.(\d+)(-.*)?""").matchEntire(version)?.groupValues ?: return null
    val release = parts.subList(1, 4).map { it.toIntOrNull() ?: return null }
    val rest = parts[4]
    val build = if (rest.isEmpty()) Int.MAX_VALUE else rest.filter(Char::isDigit).toIntOrNull() ?: 0
    return release + build
}
