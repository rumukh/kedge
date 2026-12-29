package io.github.rumukh.sepulkit

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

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
