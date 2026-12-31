package io.github.rumukh.sepulkit

import android.app.Application
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Looper
import android.provider.Settings
import androidx.core.content.edit
import androidx.test.core.app.ApplicationProvider
import com.sun.net.httpserver.HttpServer
import java.net.InetAddress
import java.net.InetSocketAddress
import java.security.MessageDigest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** How the app finds a later version of itself, with a computer that pretends to be GitHub. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class UpdatesTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()
    private val server = HttpServer.create(InetSocketAddress(InetAddress.getLoopbackAddress(), 0), 0)
    private val address = "http://127.0.0.1:${server.address.port}"
    private var updates = Updates(context, address, "0.5.0")
    private val latest = "/latest/download/latest.json"
    private val sums = "/download/v0.6.0/SHA256SUMS"
    private val apk = "/download/v0.6.0/sepulkit-android.apk"

    /** What the server says for each path. */
    private val answers = mutableMapOf<String, Pair<Int, ByteArray>>()
    private val requests = mutableListOf<String>()

    init {
        shadowOf(context.packageManager).setCanRequestPackageInstalls(true)
        server.createContext("/") { exchange ->
            val path = exchange.requestURI.path
            requests.add("${exchange.requestMethod} $path")
            // The API has reached its limit, but the files of a release still work.
            val (code, content) = answers[path] ?: (403 to ByteArray(0))
            // Otherwise, the next server could get the port and the connections of this one.
            exchange.responseHeaders.add("Connection", "close")
            if (exchange.requestMethod == "HEAD") {
                exchange.responseHeaders.add("Content-Length", content.size.toString())
                exchange.sendResponseHeaders(code, -1)
                exchange.close()
            } else {
                exchange.sendResponseHeaders(code, content.size.toLong().takeIf { it > 0 } ?: -1)
                exchange.responseBody.use { it.write(content) }
            }
        }
        server.start()
    }

    @After fun stop() = server.stop(0)

    private fun answer(path: String, text: String, code: Int = 200) {
        answers[path] = code to text.toByteArray()
    }

    private fun release(version: String) =
        answer(latest, """{ "number": "$version", "about": null, "archives": {} }""")

    private fun hashOf(content: ByteArray) =
        MessageDigest.getInstance("SHA-256").digest(content).joinToString("") { "%02x".format(it) }

    private fun app(content: ByteArray = ByteArray(1_000), hash: String = hashOf(content)) {
        release("0.6.0")
        answer(sums, "${"12".repeat(32)}  sepulkit-linux-x86_64.tar.gz\n$hash  sepulkit-android.apk\n")
        answers[apk] = 200 to content
    }

    /** Waits until nothing goes on any more. */
    private fun result(): Updates.State {
        val end = System.nanoTime() + 20_000_000_000
        while (System.nanoTime() < end) {
            shadowOf(Looper.getMainLooper()).idle()
            val state = updates.state
            val isBusy = state is Updates.State.Looking || state is Updates.State.Coming && state.share < 1f
            if (!isBusy) return state
            Thread.sleep(5)
        }
        error("it takes too long: ${updates.state}")
    }

    private fun look(): Updates.State {
        updates.look()
        return result()
    }

    private fun later(): Updates.State.Later {
        val state = look()
        return state as? Updates.State.Later ?: error("there's no later version, but $state")
    }

    @Test
    fun `a build that isn't a release yet comes before it`() {
        for ((version, than) in
            listOf(
                "0.5.1" to "0.5.0",
                "0.10.0" to "0.9.9",
                "1.0.0" to "0.99.99",
                "0.5.0" to "0.5.0-ci.43",
                "0.5.0-ci.43" to "0.5.0-ci.9",
                "0.5.1-ci.1" to "0.5.0",
            )) {
            assertTrue("$version > $than", isLater(version, than))
            assertFalse("$than > $version", isLater(than, version))
        }
        assertFalse(isLater("0.5.0", "0.5.0"))
        assertFalse(isLater("", "0.5.0") || isLater("new", "0.5.0") || isLater("0.6", "0.5.0"))
    }

    @Test
    fun `looking needs neither the GitHub API nor the app itself`() {
        val hash = "ab".repeat(32)
        app(hash = hash)
        val later = Release("0.6.0", "$address$apk", 1_000, hash, "$address/tag/v0.6.0")
        assertEquals(Updates.State.Later(later), look())
        assertEquals(listOf("GET $latest", "GET $sums", "HEAD $apk"), requests)
    }

    @Test
    fun `only a later version with an app counts`() {
        for (version in listOf("0.5.0", "0.4.9")) {
            release(version)
            assertEquals(Updates.State.Latest, look())
        }
        assertEquals(listOf("GET $latest", "GET $latest"), requests)
        release("0.6.0")
        answer(sums, "${"12".repeat(32)}  other-sepulkit-android.apk\n")
        assertEquals(Updates.State.Latest, look())
    }

    @Test
    fun `a failed check doesn't mean the app is up to date`() {
        answer(latest, "{}", code = 403)
        assertEquals(Updates.State.Failed("That didn't work: GitHub's answer is 403."), look())
        answer(latest, "<html>")
        assertTrue(look() is Updates.State.Failed)
        app(hash = "broken")
        assertTrue(look() is Updates.State.Failed)
        app(ByteArray(0))
        assertTrue(look() is Updates.State.Failed)
    }

    @Test
    fun `Android only gets what GitHub has said`() {
        val content = ByteArray(300_000) { (it % 251).toByte() }
        val installer = context.packageManager.packageInstaller
        for ((size, hash) in listOf(content.size to "00".repeat(32), content.size + 1 to hashOf(content))) {
            app(ByteArray(size), hash)
            val wanted = later().release
            answers[apk] = 200 to content
            updates.get(wanted)
            val problem = "That didn't work: Something got lost on the way."
            assertEquals(Updates.State.Failed(problem), waitFor<Updates.State.Failed>())
            assertTrue(installer.mySessions.isEmpty())
        }
        app(content)
        val wanted = later().release
        // When the user asks for it, there's a later one already.
        release("0.6.1")
        updates.get(wanted)
        val end = System.nanoTime() + 20_000_000_000
        while (installer.mySessions.isEmpty() && System.nanoTime() < end) {
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(5)
        }
        assertEquals(context.packageName, installer.mySessions.single().appPackageName)
        waitForAnswer()
    }

    /** This is how 0.6.1 has written it down, so nobody may change these words. */
    @Test
    fun `what the user has chosen in an earlier version still counts`() {
        context.getSharedPreferences("wishes", Context.MODE_PRIVATE).edit(commit = true) {
            putString("asks", "Always").putString("hears", "AtOnce")
            putString("skipped", "0.7.0").putBoolean("lostKey", true)
        }
        val wishes = Wishes(context)
        assertEquals(Asks.Always to Hears.AtOnce, wishes.asks to wishes.hears)
        assertEquals("0.7.0" to true, wishes.skipped to wishes.hasLostKey)
    }

    @Test
    fun `only a version for tests gives way to one with another key`() {
        app()
        for ((version, page) in listOf("0.6.0-ci.6" to "$address/tag/v0.6.0", "0.5.0" to null)) {
            updates = Updates(context, address, version)
            later()
            val state = refuse(PackageInstaller.STATUS_FAILURE_CONFLICT)
            assertEquals(page, state.page)
            assertEquals(page != null, "remove this app" in state.problem)
        }
    }

    /** Once that begins in somebody's country, no later version could tell them any more. */
    @Test
    fun `the user hears what to do if Google doesn't know the developer`() {
        app()
        for ((why, word) in listOf(0 to "Developer options", 1 to "no connection", 2 to "Developer options")) {
            later()
            val state = refuse(PackageInstaller.STATUS_FAILURE_ABORTED) {
                putExtra("android.content.pm.extra.DEVELOPER_VERIFICATION_FAILURE_REASON", why)
            }
            assertTrue(state.problem, word in state.problem)
        }
    }

    /** Android doesn't install it, and says why. */
    private fun refuse(status: Int, more: Intent.() -> Unit = {}): Updates.State.Failed {
        val answer = Intent("installed").setPackage(context.packageName)
        context.sendBroadcast(answer.putExtra(PackageInstaller.EXTRA_STATUS, status).apply(more))
        return waitFor<Updates.State.Failed>() as Updates.State.Failed
    }

    @Test
    fun `the user allows it first, and then it goes on by itself`() {
        shadowOf(context.packageManager).setCanRequestPackageInstalls(false)
        app()
        val later = later()
        updates.get(later.release)
        val place = shadowOf(context).nextStartedActivity
        assertEquals(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, place.action)
        assertEquals("package:${context.packageName}", place.dataString)
        // Without that, nothing happens.
        updates.comeBack()
        assertEquals(later, updates.state)

        updates.get(later.release)
        shadowOf(context.packageManager).setCanRequestPackageInstalls(true)
        updates.comeBack()
        assertTrue(updates.state is Updates.State.Coming)
        waitForAnswer()
    }

    /** This Android doesn't install anything. But what it says would otherwise go to the next test. */
    private fun waitForAnswer() {
        val answer = waitFor<Updates.State.Failed>()
        assertEquals(Updates.State.Failed("Android doesn't install it: it doesn't say why"), answer)
    }

    private inline fun <reified T : Updates.State> waitFor(): Updates.State {
        val end = System.nanoTime() + 20_000_000_000
        while (updates.state !is T && System.nanoTime() < end) {
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(5)
        }
        return updates.state
    }
}
