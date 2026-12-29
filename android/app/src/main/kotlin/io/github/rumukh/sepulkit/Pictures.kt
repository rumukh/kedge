package io.github.rumukh.sepulkit

import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.ImageDecoder
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.unit.IntSize
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The images that somebody looks at. Rust gets their files, and this makes pictures for the screen of
 * them that aren't larger than they're shown. It belongs to the main thread, and only the work is
 * done by the [worker].
 */
class Pictures(
    private val send: (Order) -> Unit,
    private val worker: CoroutineDispatcher = Dispatchers.Default.limitedParallelism(2),
) {
    /** Where an image is. */
    sealed interface Source {
        /** It's in a conversation, so the device has it. [size] is only there if somebody knows it. */
        data class There(val session: SessionKey, val id: String, val size: IntSize?) : Source

        /** The user is about to send it. */
        data class Here(val file: String) : Source
    }

    /** How an image is shown: as large as there's [space]. If it [fills] that, its edges are cut off. */
    data class Wish(val source: Source, val space: IntSize, val fills: Boolean = false)

    /** [behind] is what it needs behind it to be visible, if parts of it are transparent. */
    class Picture(val image: ImageBitmap, val behind: Behind?)

    enum class Behind {
        Light,
        Dark,
    }

    /** An image can't be shown, for this reason. */
    class Unshowable(message: String) : Exception(message)

    private val ready =
        object : LruCache<Wish, Picture>(MOST_MEMORY) {
            override fun sizeOf(wish: Wish, picture: Picture) =
                picture.image.width * picture.image.height * BYTES_PER_PIXEL
        }

    /** A file with an image. Its longer side has [most] pixels, or all that there are. */
    private data class Version(val id: String, val most: Int?)

    private val files = HashMap<Version, String>()

    /** What Rust is asked for, and who waits for it. */
    private val asked = HashMap<Version, CompletableDeferred<Loaded>>()

    /** If somebody has looked at it lately, it's there at once. */
    fun known(wish: Wish): Picture? = ready[wish]

    /** Throws [Unshowable]. */
    suspend fun load(wish: Wish): Picture {
        ready[wish]?.let {
            return it
        }
        val most = most(wish)
        val picture =
            try {
                decode(wish, find(wish.source, most))
            } catch (_: FileNotFoundException) {
                // Android deletes some of them when it needs the space.
                (wish.source as? Source.There)?.let { files.remove(Version(it.id, most)) }
                try {
                    decode(wish, find(wish.source, most))
                } catch (_: FileNotFoundException) {
                    throw Unshowable("There's no space for it on this phone.")
                }
            }
        ready.put(wish, picture)
        return picture
    }

    /**
     * The file of an image. It may be gone at any time. Its longer side has at least [most] pixels, or
     * all that there are.
     */
    suspend fun find(source: Source, most: Int?): String =
        when (source) {
            is Source.Here -> source.file
            is Source.There -> files[Version(source.id, most)] ?: ask(source, most)
        }

    private suspend fun ask(source: Source.There, most: Int?): String {
        val version = Version(source.id, most)
        val answer =
            asked[version]
                ?: CompletableDeferred<Loaded>().also {
                    asked[version] = it
                    send(Order.LoadImage(source.session, source.id, most))
                }
        return when (val loaded = answer.await()) {
            is Loaded.There -> loaded.file
            is Loaded.Failed -> throw Unshowable(loaded.problem)
        }
    }

    fun take(show: Show.Image) {
        val version = Version(show.image, show.most)
        (show.picture as? Loaded.There)?.let { files[version] = it.file }
        asked.remove(version)?.complete(show.picture)
    }

    /** Nobody looks at the app. The files are still there. */
    fun forget() = ready.evictAll()

    private suspend fun decode(wish: Wish, file: String): Picture =
        withContext(worker) {
            try {
                show(File(file), wish.space, wish.fills)
            } catch (error: FileNotFoundException) {
                throw error
            } catch (_: IOException) {
                throw Unshowable("This picture is damaged, or of an unknown kind.")
            }
        }

    companion object {
        private const val BYTES_PER_PIXEL = 4
        private const val MOST_MEMORY = 64 shl 20

        /** Nothing real is larger, and a small file can claim to be huge. */
        private const val MOST_PIXELS = 200_000_000L

        /** More than that is slow to draw, and Android refuses a hundred megabytes. */
        private const val MOST_SHOWN = 16_000_000f
        private const val LONGEST_SIDE = 8_192f

        /** With this space, all of an image is there. */
        val ALL = IntSize(Int.MAX_VALUE, Int.MAX_VALUE)

        /** Most images are at most so many times as long as they're wide. */
        private const val USUAL = 3

        /** The same as in `pictures.rs`. */
        private val SIZES = listOf(256, 512, 1_024, 2_048)

        /** How many pixels the longer side of an image needs. `null` if it's all of them. */
        fun most(wish: Wish): Int? {
            val (across, down) = wish.space.run { width to height }
            val size = (wish.source as? Source.There)?.size
            val needed =
                when {
                    size != null ->
                        fit(size.width, size.height, wish.space, wish.fills).run { max(width, height) }
                    wish.space == ALL -> return null
                    // Its edges are cut off, but nobody knows how much of it that is.
                    wish.fills -> max(across, down) * USUAL
                    else -> max(across, down)
                }
            return SIZES.firstOrNull { it >= needed }
        }

        private fun show(file: File, space: IntSize, fills: Boolean): Picture {
            // Nobody can take it away in the middle.
            val source = ImageDecoder.createSource(ByteBuffer.wrap(file.readBytes()))
            val shown =
                ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                    val (width, height) = info.size.run { width to height }
                    if (width.toLong() * height > MOST_PIXELS) {
                        throw Unshowable("This picture is too large to show it here.")
                    }
                    val size = fit(width, height, space, fills)
                    decoder.setTargetSize(size.width, size.height)
                }
            val behind = if (shown.hasAlpha()) behind(source) else null
            return Picture(shown.asImageBitmap(), behind)
        }

        /** It's never larger than it is. */
        fun fit(width: Int, height: Int, space: IntSize, fills: Boolean): IntSize {
            val across = space.width.toFloat() / width
            val down = space.height.toFloat() / height
            val wanted = if (fills) max(across, down) else min(across, down)
            val drawn = sqrt(MOST_SHOWN / width / height)
            val factor = min(min(wanted, 1f), min(drawn, LONGEST_SIDE / max(width, height)))
            val pixels = { side: Int -> (side * factor).roundToInt().coerceAtLeast(1) }
            return IntSize(pixels(width), pixels(height))
        }

        /** Black writing on nothing can't be read in the dark, and white writing not in the light. */
        private fun behind(source: ImageDecoder.Source): Behind? {
            val small =
                ImageDecoder.decodeBitmap(source) { decoder, _, _ ->
                    decoder.setTargetSize(SAMPLE, SAMPLE)
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                }
            return behind(small)
        }

        /** The same rule as in the desktop app, see `pixels.rs`. */
        fun behind(small: Bitmap): Behind? {
            val pixels = IntArray(small.width * small.height)
            small.getPixels(pixels, 0, small.width, 0, 0, small.width, small.height)
            var visible = 0L
            var light = 0L
            for (pixel in pixels) {
                visible += Color.alpha(pixel)
                val shade = 2 * Color.red(pixel) + 7 * Color.green(pixel) + Color.blue(pixel)
                light += Color.alpha(pixel) * shade / 10L
            }
            // The round corners of a window aren't more than this.
            if (pixels.count { Color.alpha(it) < 128 } * FEW < pixels.size) return null
            return when (light / max(1L, visible)) {
                in 0L..DARK -> Behind.Light
                in LIGHT..255L -> Behind.Dark
                else -> null
            }
        }

        private const val SAMPLE = 48
        private const val FEW = 50
        private const val DARK = 90L
        private const val LIGHT = 165L
    }
}

/** Where to get this image, if it's in the conversation of this session. */
fun Image.sourceIn(session: SessionKey) =
    Pictures.Source.There(session, id, size?.let { (width, height) -> IntSize(width, height) })
