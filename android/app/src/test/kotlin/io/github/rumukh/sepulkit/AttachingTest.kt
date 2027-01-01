package io.github.rumukh.sepulkit

import android.app.Application
import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.net.Uri
import android.os.Looper
import androidx.core.net.toUri
import androidx.test.core.app.ApplicationProvider
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.nio.ByteBuffer
import java.util.concurrent.CountDownLatch
import java.util.zip.CRC32
import kotlin.random.Random
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowContentResolver

/** What becomes of the user's pictures before a model gets them. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class)
class AttachingTest {
    private val file = File.createTempFile("prepared", null).apply { deleteOnExit() }

    private fun picture(width: Int, height: Int, color: (Int, Int) -> Int): Bitmap {
        val pixels = IntArray(width * height) { color(it % width, it / width) }
        return Bitmap.createBitmap(pixels, width, height, Bitmap.Config.ARGB_8888)
    }

    private fun Bitmap.write(format: Bitmap.CompressFormat): ByteArray =
        ByteArrayOutputStream().also { compress(format, 95, it) }.toByteArray()

    private fun prepared(): Bitmap = BitmapFactory.decodeFile(file.path)

    private fun ByteArray.has(words: String) = words in String(this, Charsets.ISO_8859_1)

    @Test
    fun `a photo is the right way round and doesn't say where it was taken`() {
        // Its left half is red. The camera was turned, so that's the top.
        val photo = picture(3_000, 1_500) { x, _ -> if (x < 1_500) Color.RED else Color.BLUE }
        val content = withPlace(photo.write(Bitmap.CompressFormat.JPEG))
        assertTrue(content.has("50 5 14 25"))

        assertEquals(Prepared("image/jpeg", 1_024, 2_048), prepare(content, file))
        val picture = prepared()
        assertEquals(1_024 to 2_048, picture.width to picture.height)
        val (top, bottom) = picture.getPixel(500, 100) to picture.getPixel(500, 1_900)
        assertTrue(Color.red(top) > 200 && Color.blue(top) < 60)
        assertTrue(Color.blue(bottom) > 200 && Color.red(bottom) < 60)
        val written = file.readBytes()
        assertFalse(written.has("Exif") || written.has("50 5 14 25"))
    }

    @Test
    fun `a screenshot stays as it is, except for the notes in it`() {
        val shot = picture(1_080, 2_400) { x, y -> if ((x / 40 + y / 40) % 2 == 0) Color.WHITE else Color.GRAY }
        val plain = shot.write(Bitmap.CompressFormat.PNG)
        // The first part is always the header, and nothing comes before that.
        val start = 8 + 25
        val note = part("tEXt", "Comment\u0000Made in Prague".toByteArray())
        val noted = plain.copyOf(start) + note + plain.copyOfRange(start, plain.size)

        assertEquals(Prepared("image/png", 1_080, 2_400), prepare(noted, file))
        assertArrayEquals(plain, file.readBytes())
    }

    @Test
    fun `what's too large gets smaller`() {
        val random = Random(1)
        val noise = picture(2_400, 1_200) { _, _ -> random.nextInt() or (0xff shl 24) }
        val content = noise.write(Bitmap.CompressFormat.PNG)
        assertTrue(content.size > 3 shl 20)
        val (_, width, height) = prepare(content, file)
        assertEquals(2_048 to 1_024, width to height)
        assertTrue(file.length() <= 3 shl 20)
        val picture = prepared()
        assertEquals(width to height, picture.width to picture.height)

        val long = picture(100, 9_000) { _, y -> if (y % 100 < 50) Color.WHITE else Color.BLACK }
        val short = prepare(long.write(Bitmap.CompressFormat.PNG), file)
        assertEquals(Prepared("image/png", 23, 2_048), short)
    }

    @Test
    fun `a long screenshot gets cut, and no line gets lost`() {
        val color = { y: Int -> Color.rgb(y / 256, y % 256, 90) }
        for ((height, count) in listOf(300 to 1, 301 to 2, 900 to 5, 5_000 to 12)) {
            val long = picture(100, height) { _, y -> color(y) }
            val content = long.write(Bitmap.CompressFormat.PNG)
            val pieces = pieces(content)
            assertEquals("$height", count, pieces.size)
            if (count == 1) {
                assertSame(content, pieces.single()())
                continue
            }
            // Which rows of the whole one are in each of them.
            val rows =
                pieces.map { cut ->
                    val piece = cut()
                    val picture = BitmapFactory.decodeByteArray(piece, 0, piece.size)
                    assertEquals(100, picture.width)
                    val seen = (0 until picture.height).map { picture.getPixel(50, it) }
                    seen.map { Color.red(it) * 256 + Color.green(it) }
                }
            for (row in rows) assertEquals((row.first()..row.last()).toList(), row)
            assertEquals(0 to height - 1, rows.first().first() to rows.last().last())
            for ((before, after) in rows.zipWithNext()) {
                assertTrue("$height: ${before.last()}, ${after.first()}", before.last() - after.first() >= 11)
            }
        }
    }

    @Test
    fun `a panorama stays in one piece, however the phone was held`() {
        // Only a camera says that a picture is turned, and there's nothing to read in a photo.
        for ((width, height) in listOf(900 to 200, 200 to 900)) {
            val photo = picture(width, height) { _, _ -> Color.RED }.write(Bitmap.CompressFormat.JPEG)
            val turned = withPlace(photo)
            assertSame(turned, pieces(turned).single()())
        }
    }

    @Test
    fun `nobody sends what can't be seen`() {
        val whole = picture(300, 300) { x, y -> Color.rgb(x % 256, y % 256, 0) }
        val png = whole.write(Bitmap.CompressFormat.PNG)
        val damaged =
            listOf(ByteArray(0), "Hello".toByteArray(), png.copyOf(20), png.copyOf(8) + ByteArray(40) { -1 })
        for (content in damaged) {
            assertThrows(IOException::class.java) { prepare(content, file) }
        }
    }

    @Test
    fun `several pictures come at once, and one of them can't be read`() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val content = picture(30, 20) { _, _ -> Color.RED }.write(Bitmap.CompressFormat.PNG)
        val orders = mutableListOf<Order>()
        val phone = Phone(orders::add)
        val conversation = phone.conversation(SessionKey("server", "ahp-session:/a"))
        val isSeen = CountDownLatch(1)
        for (number in 1..5) {
            val picture = "content://photos/$number".toUri()
            shadowOf(context.contentResolver).registerInputStreamSupplier(picture) {
                isSeen.await()
                // Another app can throw whatever it likes.
                if (number == 3) throw IllegalStateException() else content.inputStream()
            }
            Attaching(context, phone).add(conversation, picture)
        }
        assertEquals(5, conversation.coming.size)
        isSeen.countDown()
        val end = System.nanoTime() + 20_000_000_000
        while ((orders.size < 4 || phone.words.isEmpty()) && System.nanoTime() < end) {
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(5)
        }
        assertEquals(listOf("This picture can't be read."), phone.words.map(Word::text))
        val pictures = orders.map { it as Order.Attach }
        assertEquals(List(4) { 30 to 20 }, pictures.map { it.width to it.height })
        assertTrue(pictures.all { File(it.file).length() > 0 })
    }

    @Test
    fun `a file comes as it is, and a picture gets ready for a model`() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val sound = Random(2).nextBytes(200_000)
        val picture = picture(30, 20) { _, _ -> Color.RED }.write(Bitmap.CompressFormat.PNG)
        val drawing = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>".toByteArray()
        val files =
            mapOf(
                "voice" to Triple("audio/mp4", "Voice 001.m4a", sound.inputStream()),
                "nameless" to Triple("application/pdf", null, sound.inputStream()),
                "shot" to Triple("image/png", "shot.png", picture.inputStream()),
                "drawing" to Triple("image/svg+xml", "drawing.svg", drawing.inputStream()),
                "film" to Triple("video/mp4", "film.mp4", Endless()),
            )
        ShadowContentResolver.registerProviderInternal("files", Files(files))
        val orders = mutableListOf<Order>()
        val phone = Phone(orders::add)
        val conversation = phone.conversation(SessionKey("server", "ahp-session:/a"))
        val attaching = Attaching(context, phone)
        for ((count, name) in (files.keys + "gone").withIndex()) {
            val address = "content://files/$name".toUri()
            files[name]?.let { (_, _, content) ->
                shadowOf(context.contentResolver).registerInputStream(address, content)
            }
            attaching.addFile(conversation, address)
            val end = System.nanoTime() + 20_000_000_000
            while (orders.size + phone.words.size <= count && System.nanoTime() < end) {
                shadowOf(Looper.getMainLooper()).idle()
                Thread.sleep(5)
            }
        }
        val problems = listOf("This file is too large. The limit is 100 MB.", "This file can't be read.")
        assertEquals(problems, phone.words.map(Word::text))
        val shot = orders.removeAt(2) as Order.Attach
        assertEquals("shot.png" to "image/png", shot.name to shot.mediaType)
        val (voice, nameless, drawn) = orders.map { it as Order.AttachFile }
        assertEquals("Voice 001.m4a" to "file.pdf", voice.name to nameless.name)
        assertArrayEquals(sound, File(voice.file).readBytes())
        assertEquals("drawing.svg", drawn.name)
        assertArrayEquals(drawing, File(drawn.file).readBytes())
    }

    private class Endless : InputStream() {
        override fun read() = 0

        override fun read(part: ByteArray, start: Int, length: Int) = length
    }

    /** Another app, with files of these types and names. */
    private class Files(private val all: Map<String, Triple<String, String?, InputStream>>) : ContentProvider() {
        override fun onCreate() = true

        override fun getType(address: Uri) = all[address.lastPathSegment]?.first

        override fun query(
            address: Uri,
            columns: Array<String>?,
            selection: String?,
            arguments: Array<String>?,
            order: String?,
        ): Cursor? {
            val (_, name, _) = all[address.lastPathSegment] ?: return null
            return MatrixCursor(columns).apply { name?.let { addRow(arrayOf(it)) } }
        }

        override fun insert(address: Uri, values: ContentValues?) = null

        override fun update(address: Uri, values: ContentValues?, where: String?, arguments: Array<String>?) = 0

        override fun delete(address: Uri, where: String?, arguments: Array<String>?) = 0
    }

    @Test
    fun `a shared picture has a name that people can read`() {
        assertEquals("before", nameToShare("Image 1: shots/before.png"))
        assertEquals("Run the tests 2 of 3", nameToShare("Run the tests (2 of 3)"))
        assertEquals("passwd", nameToShare("..\\../etc/passwd"))
        assertEquals("image", nameToShare("???"))
    }

    /** A part of a PNG. */
    private fun part(kind: String, content: ByteArray): ByteArray {
        val named = kind.toByteArray() + content
        val sum = CRC32().apply { update(named) }.value.toInt()
        return ByteBuffer.allocate(content.size + 12).putInt(content.size).put(named).putInt(sum).array()
    }

    /** As a camera writes it: the photo has to be turned, and it was taken there. */
    private fun withPlace(jpeg: ByteArray): ByteArray {
        val place = "50 5 14 25\u0000".toByteArray()
        val start = 8 + 2 + 2 * 12 + 4
        val notes =
            ByteBuffer.allocate(start + place.size)
                .put("MM".toByteArray())
                .putShort(42)
                .putInt(8)
                .putShort(2)
                // The orientation: the left edge is the top.
                .putShort(0x0112).putShort(3).putInt(1).putShort(6).putShort(0)
                // Some words about it.
                .putShort(0x010e).putShort(2).putInt(place.size).putInt(start)
                .putInt(0)
                .put(place)
                .array()
        val whole = "Exif\u0000\u0000".toByteArray() + notes
        val length = ByteBuffer.allocate(2).putShort((whole.size + 2).toShort()).array()
        val mark = byteArrayOf(0xff.toByte(), 0xe1.toByte())
        return jpeg.copyOf(2) + mark + length + whole + jpeg.copyOfRange(2, jpeg.size)
    }
}
