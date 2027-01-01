package io.github.rumukh.sepulkit

import android.app.Application
import android.content.Intent
import android.net.Uri
import androidx.core.net.toUri
import io.github.rumukh.sepulkit.ui.described
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment.getApplication
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class SharingTest {
    private fun send(type: String, text: String? = null, subject: String? = null, vararg files: String) =
        Intent(Intent.ACTION_SEND).setType(type).apply {
            putExtra(Intent.EXTRA_TEXT, text)
            putExtra(Intent.EXTRA_SUBJECT, subject)
            files.singleOrNull()?.let { putExtra(Intent.EXTRA_STREAM, it.toUri()) }
        }

    @Test
    fun `everything that another app shares gets to the agent`() {
        val page = send("text/plain", "https://example.com/cache", "Why caches are slow")
        val expected = Shared("Why caches are slow\nhttps://example.com/cache")
        assertEquals(expected, sharedIn(page))
        // Some apps say it twice.
        assertEquals(Shared("About caches"), sharedIn(send("text/plain", "About caches", "caches")))

        val picture = send("image/png", subject = "Screenshot (Dec 29)", files = arrayOf("content://photos/1"))
        assertEquals(Shared(pictures = listOf("content://photos/1")), sharedIn(picture))
        val several = arrayListOf<Uri>("content://photos/1".toUri(), "content://photos/2".toUri())
        val both = Intent(Intent.ACTION_SEND_MULTIPLE).setType("image/*").putExtra(Intent.EXTRA_STREAM, several)
        assertEquals("2 pictures", described(sharedIn(both)!!))
        val log = send("text/plain", files = arrayOf("content://files/log.txt"))
        assertEquals(Shared(texts = listOf("content://files/log.txt")), sharedIn(log))
        val memo = send("audio/mp4", "What did I say?", files = arrayOf("content://memos/7"))
        val recording = Shared("What did I say?", files = listOf("content://memos/7"))
        assertEquals(recording, sharedIn(memo))
        assertEquals("A file: What did I say?", described(recording))
    }

    @Test
    fun `nobody gets files of this app like that`() {
        val own = "file://${getApplication().noBackupFilesDir}/key"
        assertNull(sharedIn(send("image/png", files = arrayOf(own))))
        assertNull(sharedIn(send("text/plain")))
        assertNull(sharedIn(Intent(Intent.ACTION_MAIN)))
        // Every app can send something, and also nonsense.
        val nothing = Intent(Intent.ACTION_SEND_MULTIPLE).setType("image/*")
        nothing.putExtra(Intent.EXTRA_STREAM, arrayListOf<Uri?>(null, "content://photos/1".toUri()))
        assertEquals(Shared(pictures = listOf("content://photos/1")), sharedIn(nothing))
        assertNull(sharedIn(send("image/png").putExtra(Intent.EXTRA_STREAM, "content://photos/1")))
    }

    @Test
    fun `a text that's too long is no prompt`() {
        val resolver = shadowOf(getApplication().contentResolver)
        val register = { address: String, text: String ->
            resolver.registerInputStream(address.toUri(), text.byteInputStream())
        }
        register("content://files/short", "Ruck\nzuck\n")
        assertEquals("Ruck\nzuck", readShared(getApplication(), "content://files/short"))
        // Nobody reads a whole film only to say that it's too long.
        // It also counts as too long if there's only space where it's cut off.
        register("content://files/long", "x" + " ".repeat(LONGEST_TEXT * 2))
        val long = readShared(getApplication(), "content://files/long")
        assertEquals(LONGEST_TEXT + 1, long.length)
        val message = send("text/plain", "x".repeat(LONGEST_TEXT * 2))
        assertEquals(LONGEST_TEXT + 1, sharedIn(message)?.text?.length)

        val phone = phone(listOf(newSession))
        val talk = phone.conversation(newSession.session)
        val before = talk.draft.text.toString()
        Attaching(getApplication(), phone).add(talk, Shared(long))
        assertEquals(before, talk.draft.text.toString())
        assertEquals("This text is too long for a prompt.", phone.words.single().text)
    }

    @Test
    fun `it comes after what the user has written already`() {
        val talk = phone(listOf(newSession)).conversation(newSession.session)
        talk.draft.edit { replace(0, length, "Look at this: ") }
        talk.add("a link")
        assertEquals("Look at this:\n\na link", talk.draft.text.toString())

        // The other half of the app may not have said yet what was there the last time.
        val early = phone().conversation(newSession.session)
        early.add("one")
        early.add("two")
        early.start("half a thought")
        assertEquals("half a thought\n\none\n\ntwo", early.draft.text.toString())
    }
}
