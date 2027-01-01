package io.github.rumukh.sepulkit

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.graphics.Rect
import android.net.Uri
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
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
 * Adds pictures and other files to what the user is writing. That goes on when they leave the
 * conversation, so it isn't a part of any screen.
 */
class Attaching(private val context: Context, private val phone: Phone) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    /** The user has chosen or pasted this one. */
    fun add(conversation: Conversation, picture: Uri) =
        addPicture(conversation) { file ->
            copy(picture, file)
            nameOf(picture)
        }

    /** The camera has put it into this file, and nobody else needs that. */
    fun add(conversation: Conversation, photo: File) =
        addPicture(conversation) { file ->
            if (!photo.renameTo(file)) throw IOException("it's gone")
            null
        }

    /** The same for a file of any kind. If it's a picture, it gets ready for a model. */
    fun addFile(conversation: Conversation, address: Uri) =
        add(conversation, "This file can't be read.") { file ->
            val (type, name) =
                withContext(Dispatchers.IO) {
                    copy(address, file)
                    context.contentResolver.getType(address).orEmpty() to nameOf(address)
                }
            if (type.startsWith("image/")) {
                val pictures =
                    withContext(oneByOne) {
                        val content = file.readBytes()
                        try {
                            orders(conversation, file, content, name)
                        } catch (_: IOException) {
                            // Android can't draw everything, such as an SVG, but an agent can read it.
                            file.writeBytes(content)
                            null
                        }
                    }
                if (pictures != null) return@add pictures
            }
            val ending = MimeTypeMap.getSingleton().getExtensionFromMimeType(type)
            val title = name ?: listOfNotNull("file", ending).joinToString(".")
            listOf(file to Order.AttachFile(conversation.key, file.path, title))
        }

    /** Another app has this for the agent. */
    fun add(conversation: Conversation, shared: Shared) {
        add(conversation, shared.text)
        shared.pictures.take(MOST_PICTURES).forEach { add(conversation, it.toUri()) }
        shared.files.take(MOST_PICTURES).forEach { addFile(conversation, it.toUri()) }
        for ((all, what) in listOf(shared.pictures to "pictures", shared.files to "files")) {
            if (all.size > MOST_PICTURES) {
                fails("That's too much for one prompt, so only the first $MOST_PICTURES $what are here.")
            }
        }
        for (address in shared.texts) {
            scope.launch {
                val text =
                    withContext(Dispatchers.IO) {
                        try {
                            readShared(context, address)
                        } catch (_: IOException) {
                            null
                        } catch (_: RuntimeException) {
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

    /** [fetch] puts the picture into a file, and says what it's called. */
    private fun addPicture(conversation: Conversation, fetch: (File) -> String?) =
        add(conversation, "This picture can't be read.") { file ->
            val name = withContext(Dispatchers.IO) { fetch(file) }
            withContext(oneByOne) { orders(conversation, file, file.readBytes(), name) }
        }

    /** [prepare] puts something into the file, and says which orders make a part of the prompt of it. */
    private fun add(
        conversation: Conversation,
        problem: String,
        prepare: suspend (File) -> List<Pair<File, Order>>,
    ) {
        val file = newFile(context)
        conversation.isComing(file.path)
        scope.launch {
            var why = problem
            val orders =
                try {
                    prepare(file)
                } catch (_: TooLarge) {
                    why = "This file is too large. The limit is $MOST_MEGABYTES MB."
                    null
                } catch (_: IOException) {
                    null
                } catch (_: RuntimeException) {
                    // Whoever it's from can throw anything, for example because they've taken it back.
                    null
                } catch (_: OutOfMemoryError) {
                    null
                }
            if (file.path !in conversation.coming) {
                // The user didn't want to wait for it any longer.
                val files = orders.orEmpty().map { (part, _) -> part } + file
                withContext(Dispatchers.IO) { files.forEach(File::delete) }
            } else if (orders != null) {
                orders.drop(1).forEach { (part, _) -> conversation.isComing(part.path) }
                orders.forEach { (_, order) -> phone.order(order) }
                if (orders.size > 1) {
                    phone.say(Word("It's in ${orders.size} parts, because models can't read such a long picture."))
                }
            } else {
                withContext(Dispatchers.IO) { file.delete() }
                conversation.isNotComing(file.path)
                fails(why)
            }
        }
    }

    /** Makes this [content] of a [file] ready for a model, in there. A long picture becomes several. Blocks. */
    private fun orders(
        conversation: Conversation,
        file: File,
        content: ByteArray,
        called: String?,
    ): List<Pair<File, Order>> {
        // The gallery only has numbers for its pictures, and they say nothing to anybody.
        val name = called?.takeIf { it.substringBeforeLast('.').any(Char::isLetter) && it.length < 100 }
        val pieces = pieces(content)
        return pieces.mapIndexed { index, piece ->
            val part = if (index == 0) file else newFile(context)
            val (type, width, height) = prepare(piece(), part)
            val number = "${name ?: "Picture"}, part ${index + 1} of ${pieces.size}"
            val title = if (pieces.size == 1) name else number
            part to Order.Attach(conversation.key, part.path, title, type, width, height)
        }
    }

    private fun copy(address: Uri, file: File) {
        val part = ByteArray(1 shl 16)
        var size = 0L
        val stream = context.contentResolver.openInputStream(address) ?: throw IOException()
        stream.use { from ->
            file.outputStream().use { to ->
                while (true) {
                    val length = from.read(part)
                    if (length < 0) break
                    to.write(part, 0, length)
                    size += length
                    if (size > MOST_MEGABYTES shl 20) throw TooLarge()
                }
            }
        }
    }

    private class TooLarge : IOException()

    private fun nameOf(address: Uri): String? {
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME)
        return context.contentResolver.query(address, columns, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        }
    }

    companion object {
        private const val MOST_MEGABYTES = 100

        /**
         * A photo needs a lot of memory until it's small. If somebody chooses ten of them, the app
         * couldn't have all of them in there at once.
         */
        private val oneByOne = Dispatchers.IO.limitedParallelism(1)

        /** For something that's only on its way. If Android ends the app, nobody needs it any more. */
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
 * whole in one of them. Each is only made when somebody asks for it, because all of them together can need
 * a lot of memory. Blocks.
 */
fun pieces(content: ByteArray): List<() -> ByteArray> {
    val all = listOf({ content })
    val header = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(content, 0, content.size, header)
    val (width, height) = header.outWidth to header.outHeight
    if (width <= 0 || height <= width * LONGEST_SHAPE || isTurned(content)) return all
    val whole =
        try {
            @Suppress("DEPRECATION") BitmapRegionDecoder.newInstance(content, 0, content.size, false)
        } catch (_: IOException) {
            // It's of a kind that Android can't cut.
            return all
        }
    val overlap = width / 8
    val length = max(width * 2, height / MOST_PIECES + overlap + 1)
    val last = height - length
    val tops = (0 until last step length - overlap).toList() + last
    val isPhoto = header.outMimeType == "image/jpeg"
    val format = if (isPhoto) Bitmap.CompressFormat.JPEG else Bitmap.CompressFormat.PNG
    val colors = BitmapFactory.Options()
    colors.inPreferredColorSpace = ColorSpace.get(ColorSpace.Named.SRGB)
    return tops.map { top ->
        {
            val piece = whole.decodeRegion(Rect(0, top, width, top + length), colors)
            compress(piece ?: throw IOException("it's damaged"), format, 95)
        }
    }
}

/** Whether it was taken with a camera that was on its side. There's nothing to read in a photo. */
@SuppressLint("ExifInterface") // The other one is for an Android that's too old for this app.
private fun isTurned(content: ByteArray): Boolean {
    val notes = android.media.ExifInterface(content.inputStream())
    val usual = android.media.ExifInterface.ORIENTATION_NORMAL
    return notes.getAttributeInt(android.media.ExifInterface.TAG_ORIENTATION, usual) > usual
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

/** The right way round, and with colours that everybody knows. */
private fun decode(content: ByteArray, longest: Int): Bitmap =
    ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(content))) { decoder, info, _ ->
        val factor = longest.toFloat() / max(info.size.width, info.size.height)
        if (factor < 1) {
            val pixels = { side: Int -> (side * factor).roundToInt().coerceAtLeast(1) }
            decoder.setTargetSize(pixels(info.size.width), pixels(info.size.height))
        }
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
