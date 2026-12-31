package io.github.rumukh.sepulkit.ui

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.widget.Toast
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import io.github.rumukh.sepulkit.Link
import kotlinx.coroutines.launch

/**
 * Says where a link leads before it goes there. The words of an agent can say one thing, and their
 * link another one.
 */
@Composable
fun LinkDialog(link: Link, close: () -> Unit) {
    val clipboard = LocalClipboard.current
    val browser = LocalUriHandler.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val address = link.address
    val copy = {
        val text = address ?: link.label
        scope.launch { clipboard.setClipEntry(ClipEntry(ClipData.newPlainText(null, text))) }
        close()
    }
    val open = {
        try {
            browser.openUri(address.orEmpty())
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(context, "No app can open this.", Toast.LENGTH_LONG).show()
        } catch (_: IllegalArgumentException) {
            Toast.makeText(context, "No app can open this.", Toast.LENGTH_LONG).show()
        }
        close()
    }
    val title =
        when {
            address == null -> "A file on the computer"
            // Here, `localhost` would be the phone.
            link.isOnlyThere -> "This only works on the computer itself"
            else -> "Open this link?"
        }
    AlertDialog(
        close,
        title = { Text(title) },
        text = { Text(address ?: link.label, style = look.mono) },
        confirmButton = {
            if (address != null && !link.isOnlyThere) TextButton(open) { Text("Open") }
            else TextButton(close) { Text("Close") }
        },
        dismissButton = { TextButton({ copy() }) { Text("Copy") } },
    )
}
