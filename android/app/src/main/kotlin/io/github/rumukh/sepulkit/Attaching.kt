package io.github.rumukh.sepulkit

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.graphics.Rect
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Size
import androidx.core.graphics.createBitmap
import androidx.core.net.toUri
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import java.util.UUID
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Adds pictures to what the user is writing. That goes on when they leave the conversation, so it
 * isn't a part of any screen.
 */
class Attaching(private val context: Context, private val phone: Phone) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    /** The user has chosen or pasted this one. */
    fun add(conversation: Conversation, picture: Uri) =
        add(conversation) { read(picture) to nameOf(picture) }

    /** The camera has put it into this file, and nobody else needs that. */
    fun add(conversation: Conversation, photo: File) =
        add(conversation) { photo.readBytes().also { photo.delete() } to null }

    /** Another app has this for the agent. */
    fun add(conversation: Conversation, shared: Shared) {
        add(conversation, shared.text)
        shared.pictures.forEach { add(conversation, it.toUri()) }
        for (address in shared.texts) {
            scope.launch {
                val text =
                    withContext(Dispatchers.IO) {
                        try {
                            readShared(context, address)
                        } catch (_: IOException) {
                            null
                        } catch (_: SecurityException) {
                            null
                        }
                    }
                if (text != null) add(conversation, text) else fails("This text can't be read.")
            }
        }
    }

    private fun add(conversation: Conversation, text: String) {
        if (text.length > LONGEST_TEXT) fails("This text is too long for a prompt.")
        else if (text.isNotEmpty()) conversation.add(text)
    }

    fun fails(problem: String) {
        phone.say(Word(problem))
    }

    private fun add(conversation: Conversation, read: () -> Pair<ByteArray, String?>) {
        val file = newFile(context)
        conversation.isComing(file.path)
        scope.launch {
            val orders =
                withContext(Dispatchers.IO) {
                    try {
                        val (content, name) = read()
                        val pieces = pieces(content)
                        pieces.mapIndexed { index, piece ->
                            val part = if (index == 0) file else newFile(context)
                            val (type, width, height) = prepare(piece, part)
                            val number = "${name ?: "Picture"}, part ${index + 1} of ${pieces.size}"
                            val title = if (pieces.size == 1) name else number
                            Order.Attach(conversation.key, part.path, title, type, width, height)
                        }
                    } catch (_: IOException) {
                        null
                    } catch (_: SecurityException) {
                        // Whoever it's from has taken it back.
                        null
                    }
                }
            if (orders != null) {
                orders.drop(1).forEach { conversation.isComing(it.file) }
                orders.forEach(phone::order)
                if (orders.size > 1) {
                    phone.say(Word("It's in ${orders.size} parts, because models can't read such a long picture."))
                }
            } else {
                conversation.isNotComing(file.path)
                fails("This picture can't be read.")
            }
        }
    }

    private fun read(picture: Uri): ByteArray {
        val content = ByteArrayOutputStream()
        val part = ByteArray(1 shl 16)
        val stream = context.contentResolver.openInputStream(picture) ?: throw IOException()
        stream.use {
            while (true) {
                val length = it.read(part)
                if (length < 0) break
                content.write(part, 0, length)
                if (content.size() > MOST_BYTES) throw IOException("it's too large")
            }
        }
        return content.toByteArray()
    }

    /** The gallery only has numbers for its pictures, and they say nothing to anybody. */
    private fun nameOf(picture: Uri): String? {
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME)
        val name =
            context.contentResolver.query(picture, columns, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
        return name?.takeIf { it.substringBeforeLast('.').any(Char::isLetter) && it.length < 100 }
    }

    companion object {
        private const val MOST_BYTES = 100 shl 20

        /** For a picture that's only on its way. If Android ends the app, nobody needs it any more. */
        fun newFile(context: Context): File =
            context.cacheDir.resolve("new").apply { mkdirs() }.resolve(UUID.randomUUID().toString())
    }
}

/** What a picture is that a model can see. */
data class Prepared(val type: String, val width: Int, val height: Int)

/** Copilot's models take up to 3 MB for one image, and some of them none that's longer than this. */
private const val LARGEST = 3 shl 20
private const val LONGEST_SIDE = 8_000

/** Models make larger images smaller before they look at them, so nothing gets lost with this. */
private const val USEFUL_SIDE = 2_048

/** How many times as high as wide a picture can be. The screens of phones are far below that. */
private const val LONGEST_SHAPE = 3

/** More of them would be too much for one prompt, so they're longer then. */
private const val MOST_PIECES = 12

/**
 * Before a model looks at a picture, it gets smaller until its longer side fits. After that, nobody could
 * read a long screenshot of a whole page. So it's cut into pieces. They overlap a bit, and so each line is
 * whole in one of them. Blocks.
 */
fun pieces(content: ByteArray): List<ByteArray> {
    val header = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(content, 0, content.size, header)
    val sides = listOf(header.outWidth, header.outHeight)
    if (sides.max() <= sides.min() * LONGEST_SHAPE) return listOf(content)
    // Only this one knows whether it has to be turned.
    var size = Size(0, 0)
    decode(content) { decoder, whole ->
        size = whole
        decoder.setTargetSampleSize(16)
    }
    val (width, height) = size.width to size.height
    if (height <= width * LONGEST_SHAPE) return listOf(content)
    val overlap = width / 8
    val length = max(width * 2, height / MOST_PIECES + overlap + 1)
    val last = height - length
    val tops = (0 until last step length - overlap).toList() + last
    val isPhoto = header.outMimeType == "image/jpeg"
    val format = if (isPhoto) Bitmap.CompressFormat.JPEG else Bitmap.CompressFormat.PNG
    return tops.map { top ->
        val piece = decode(content) { decoder, _ -> decoder.crop = Rect(0, top, width, top + length) }
        compress(piece, format, 95)
    }
}

/**
 * Writes a picture into this [file] so that a model can see it. What cameras and programs have noted
 * down in there stays on the phone, such as where a photo was taken. Blocks.
 */
fun prepare(content: ByteArray, file: File): Prepared {
    val header = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(content, 0, content.size, header)
    val (type, width, height) = Prepared(header.outMimeType ?: "", header.outWidth, header.outHeight)
    val original =
        when (type) {
            "image/png" -> withoutNotes(content)
            "image/gif" -> content
            "image/webp" -> content.takeUnless { hasNotes(it) }
            else -> null
        }
    if (original != null && original.size <= LARGEST && max(width, height) <= LONGEST_SIDE) {
        // Nobody could do anything with a damaged one.
        decode(original, 64)
        file.writeBytes(original)
        return Prepared(type, width, height)
    }
    val picture = decode(content, USEFUL_SIDE)
    if (original != null) {
        // It's rather a drawing than a photo, so it should stay sharp.
        val small = compress(picture, Bitmap.CompressFormat.PNG, 100)
        if (small.size <= LARGEST) {
            file.writeBytes(small)
            return Prepared("image/png", picture.width, picture.height)
        }
    }
    val photo = onWhite(picture)
    val qualities = sequenceOf(88, 75, 50)
    val small = qualities.map { compress(photo, Bitmap.CompressFormat.JPEG, it) }
    file.writeBytes(small.firstOrNull { it.size <= LARGEST } ?: throw IOException("it's too large"))
    return Prepared("image/jpeg", photo.width, photo.height)
}

private fun decode(content: ByteArray, longest: Int): Bitmap =
    decode(content) { decoder, whole ->
        val factor = longest.toFloat() / max(whole.width, whole.height)
        if (factor < 1) {
            val pixels = { side: Int -> (side * factor).roundToInt().coerceAtLeast(1) }
            decoder.setTargetSize(pixels(whole.width), pixels(whole.height))
        }
    }

/** The right way round, and with colours that everybody knows. [change] gets its whole size. */
private fun decode(content: ByteArray, change: (ImageDecoder, Size) -> Unit): Bitmap =
    ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(content))) { decoder, info, _ ->
        change(decoder, info.size)
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
    }

/** There's no transparency in a photo. */
private fun onWhite(picture: Bitmap): Bitmap {
    if (!picture.hasAlpha()) return picture
    val result = createBitmap(picture.width, picture.height)
    Canvas(result).run {
        drawColor(Color.WHITE)
        drawBitmap(picture, 0f, 0f, null)
    }
    return result
}

private fun compress(picture: Bitmap, format: Bitmap.CompressFormat, quality: Int): ByteArray =
    ByteArrayOutputStream().also { picture.compress(format, quality, it) }.toByteArray()

/** The parts of a PNG that nobody needs to see it. */
private val NOTES = setOf("eXIf", "iTXt", "tEXt", "zTXt", "tIME")

private fun withoutNotes(png: ByteArray): ByteArray {
    val result = ByteArrayOutputStream(png.size)
    val start = 8
    result.write(png, 0, start)
    var at = start
    while (at + 12 <= png.size) {
        val length = ByteBuffer.wrap(png, at, 4).int
        // The length, the kind, and a check sum come with it.
        if (length !in 0..png.size - at - 12) throw IOException("it's damaged")
        val kind = String(png, at + 4, 4, Charsets.ISO_8859_1)
        if (kind !in NOTES) result.write(png, at, length + 12)
        at += length + 12
    }
    return result.toByteArray()
}

private fun hasNotes(webp: ByteArray): Boolean {
    val text = String(webp, Charsets.ISO_8859_1)
    return "EXIF" in text || "XMP " in text
}
