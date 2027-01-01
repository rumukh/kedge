package io.github.rumukh.sepulkit

import android.content.ClipData
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import androidx.core.content.IntentCompat
import androidx.core.net.toUri
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable

/** Another app may use this file, for as long as the user wants something from it. */
fun lend(context: Context, file: File): Uri =
    FileProvider.getUriForFile(context, "${context.packageName}.files", file)

/** Lets the user choose what to do with a picture: send it to somebody, or keep it. */
suspend fun share(context: Context, picture: String, name: String) {
    val (copy, type) =
        withContext(Dispatchers.IO) {
            try {
                copyToShare(context, File(picture), name)
            } catch (_: IOException) {
                throw Pictures.Unshowable("There's no space for it on this phone.")
            }
        }
    val address = lend(context, copy)
    val send =
        Intent(Intent.ACTION_SEND)
            .setType(type)
            .putExtra(Intent.EXTRA_STREAM, address)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    // Without this one, the user doesn't see what they're about to send.
    send.clipData = ClipData.newRawUri(null, address)
    context.startActivity(Intent.createChooser(send, null))
}

/** What's in the cache has no name that anybody would like to read. Blocks. */
private fun copyToShare(context: Context, picture: File, name: String): Pair<File, String> {
    val header = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(picture.path, header)
    val type = header.outMimeType ?: "image/png"
    val ending = MimeTypeMap.getSingleton().getExtensionFromMimeType(type) ?: "png"
    val folder = context.cacheDir.resolve("shared").apply { mkdirs() }
    val copy = folder.resolve("${nameToShare(name)}.$ending")
    return picture.copyTo(copy, overwrite = true) to type
}

/** `Image 1: shots/before.png` becomes `before`. */
fun nameToShare(name: String): String {
    val file = name.substringAfterLast('/').substringAfterLast('\\').substringAfterLast(": ")
    val plain = file.substringBeforeLast('.').filter { it.isLetterOrDigit() || it in " -_" }
    return plain.trim().take(60).trim().ifEmpty { "image" }
}

/**
 * What another app has for an agent. The addresses are those of the other app. If it was written [for a
 * session][from] that doesn't exist any more, all of it is there.
 */
@Serializable
data class Shared(
    val text: String = "",
    val pictures: List<String> = emptyList(),
    val texts: List<String> = emptyList(),
    val files: List<String> = emptyList(),
    val from: SessionKey? = null,
)

/** Nobody wants more pictures or files than this for one prompt. */
const val MOST_PICTURES = 20

/**
 * In characters. A longer text would be a file, and an agent can read those itself. Android also has to
 * remember it while the user chooses who gets it, and that's all that it takes.
 */
const val LONGEST_TEXT = 100_000

/** What's in there for an agent, if it's from another app at all. */
fun sharedIn(intent: Intent): Shared? =
    try {
        find(intent)
    } catch (_: RuntimeException) {
        // Every app can send something, and there may be things in it that this one doesn't know.
        null
    }

private fun find(intent: Intent): Shared? {
    val address = Intent.EXTRA_STREAM
    val addresses =
        when (intent.action) {
            Intent.ACTION_SEND ->
                listOfNotNull(IntentCompat.getParcelableExtra(intent, address, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE ->
                IntentCompat.getParcelableArrayListExtra<Uri?>(intent, address, Uri::class.java).orEmpty()
            else -> return null
        }
    // Anything else could be a file of this app.
    val given = addresses.filterNotNull().filter { it.scheme == ContentResolver.SCHEME_CONTENT }.map(Uri::toString)
    val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString().orEmpty().trim()
    // A browser says there what the page is called. With a file, it's only the name of that.
    val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)?.trim().orEmpty()
    val isNews = given.isEmpty() && !text.contains(subject)
    // With one character more, everybody can see that it's too long.
    val words = (if (isNews) "$subject\n$text".trim() else text).take(LONGEST_TEXT + 1)
    val some = given.take(MOST_PICTURES + 1)
    val shared =
        when (intent.type?.substringBefore('/')) {
            "text" -> Shared(words, texts = given.take(1))
            "image" -> Shared(words, pictures = some)
            else -> Shared(words, files = some)
        }
    return shared.takeIf { it != Shared() }
}

/** Reads a text that another app has shared as a file, but not much more than anybody can use. Blocks. */
@Throws(IOException::class)
fun readShared(context: Context, address: String): String {
    val stream = context.contentResolver.openInputStream(address.toUri()) ?: throw IOException()
    val text = CharArray(LONGEST_TEXT + 1)
    var length = 0
    stream.reader().use {
        while (length < text.size) {
            val more = it.read(text, length, text.size - length)
            if (more < 0) break
            length += more
        }
    }
    val all = String(text, 0, length)
    // Whoever gets this has to see that it's too long, so all of it counts then.
    return if (length > LONGEST_TEXT) all else all.trim()
}
