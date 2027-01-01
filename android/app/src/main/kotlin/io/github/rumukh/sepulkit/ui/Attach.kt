package io.github.rumukh.sepulkit.ui

import android.content.ActivityNotFoundException
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.OpenMultipleDocuments
import androidx.activity.result.contract.ActivityResultContracts.PickMultipleVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.TakePicture
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Attached
import io.github.rumukh.sepulkit.Attaching
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Pictures
import io.github.rumukh.sepulkit.Viewed
import io.github.rumukh.sepulkit.lend
import java.io.File

/** So many pictures can be chosen at once. */
private const val AT_ONCE = 10

private val SIZE = 72.dp

/** Adds pictures and other files to what the user is writing. */
@Composable
fun Attach(conversation: Conversation, attaching: Attaching) {
    val context = LocalContext.current
    var isOpen by remember { mutableStateOf(false) }
    val gallery =
        rememberLauncherForActivityResult(PickMultipleVisualMedia(AT_ONCE)) { chosen ->
            chosen.forEach { attaching.add(conversation, it) }
        }
    val files =
        rememberLauncherForActivityResult(OpenMultipleDocuments()) { chosen ->
            chosen.forEach { attaching.addFile(conversation, it) }
        }
    // Android can end this app while the camera is open.
    var photo by rememberSaveable { mutableStateOf<String?>(null) }
    val camera =
        rememberLauncherForActivityResult(TakePicture()) { isTaken ->
            val file = photo?.let(::File)
            photo = null
            if (isTaken) file?.let { attaching.add(conversation, it) } else file?.delete()
        }
    // It's another app that takes the picture. But because this one uses the camera for pairing,
    // Android wants the user's permission for this, too.
    val take = askForCamera { isAllowed ->
        if (!isAllowed) return@askForCamera attaching.fails("This app may not use the camera.")
        val file = Attaching.newFile(context)
        photo = file.path
        try {
            camera.launch(lend(context, file))
        } catch (_: ActivityNotFoundException) {
            attaching.fails("There's no app that takes pictures.")
        }
    }
    Box {
        IconButton({ isOpen = true }, Modifier.size(40.dp), conversation.hasDraft) {
            Picture(Icon.Add, "Add a picture or a file", size = 22.dp)
        }
        DropdownMenu(isOpen, { isOpen = false }) {
            DropdownMenuItem(
                { Text("Choose pictures", style = look.line) },
                {
                    isOpen = false
                    gallery.launch(PickVisualMediaRequest(PickVisualMedia.ImageOnly))
                },
                leadingIcon = { Picture(Icon.Photo, null, size = 22.dp) },
            )
            if (hasCamera()) {
                DropdownMenuItem(
                    { Text("Take a picture", style = look.line) },
                    {
                        isOpen = false
                        take()
                    },
                    leadingIcon = { Picture(Icon.Camera, null, size = 22.dp) },
                )
            }
            DropdownMenuItem(
                { Text("Choose files", style = look.line) },
                {
                    isOpen = false
                    files.launch(arrayOf("*/*"))
                },
                leadingIcon = { Picture(Icon.Read, null, size = 22.dp) },
            )
        }
    }
}

/** The pictures and files that go with what the user is writing. */
@Composable
fun AttachedFiles(conversation: Conversation) {
    val attached = conversation.attached
    if (attached.isEmpty() && conversation.coming.isEmpty()) return
    Row(
        Modifier.fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(start = 12.dp, end = 12.dp, top = 12.dp),
        Arrangement.spacedBy(8.dp),
    ) {
        val (pictures, files) = attached.partition { it.picture != null }
        val shown = pictures.mapIndexed { index, it ->
            Viewed.Shown(Pictures.Source.Here(it.picture.orEmpty()), it.name ?: "Picture ${index + 1}")
        }
        pictures.forEachIndexed { index, it ->
            AttachedPicture(it, shown[index], conversation) { conversation.viewed = Viewed(shown, index) }
        }
        files.forEach { AttachedFile(it, conversation) }
        for (file in conversation.coming) {
            Box(
                Modifier.size(SIZE).background(look.background, RoundedCornerShape(8.dp)),
                Alignment.Center,
            ) {
                CircularProgressIndicator(Modifier.size(20.dp), look.quiet, 2.dp)
                // It can be somewhere on the internet, and nobody can send the prompt without it.
                TakeAway("Don't wait for this file") { conversation.isNotComing(file) }
            }
        }
    }
}

@Composable
private fun AttachedPicture(
    attached: Attached,
    picture: Viewed.Shown,
    conversation: Conversation,
    view: () -> Unit,
) {
    val side = with(LocalDensity.current) { SIZE.roundToPx() }
    val wish = Pictures.Wish(picture.source, IntSize(side, side), fills = true)
    Box(Modifier.size(SIZE)) {
        ImageView(wish, picture.name, conversation.pictures, Modifier.fillMaxSize(), view = view)
        TakeAway("Don't send ${picture.name}") { conversation.detach(attached) }
    }
}

@Composable
private fun AttachedFile(file: Attached, conversation: Conversation) {
    val name = file.name ?: "File"
    Box(
        Modifier.height(SIZE)
            .widthIn(min = SIZE, max = SIZE * 2)
            .background(look.background, RoundedCornerShape(8.dp))
    ) {
        Column(Modifier.padding(start = 8.dp, top = 8.dp, end = 32.dp), Arrangement.spacedBy(4.dp)) {
            Picture(Icon.Read, null, size = 18.dp, color = look.quiet)
            Text(name, style = look.small, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
        TakeAway("Don't send $name") { conversation.detach(file) }
    }
}

/** The part that a finger can hit is larger than what's visible. */
@Composable
private fun BoxScope.TakeAway(label: String, takeAway: () -> Unit) {
    Box(
        Modifier.align(Alignment.TopEnd)
            .size(36.dp)
            .clickable(role = Role.Button, onClick = takeAway)
            .padding(start = 9.dp, end = 5.dp, top = 5.dp, bottom = 9.dp)
            .clip(CircleShape)
            .background(look.background.copy(alpha = 0.85f)),
        Alignment.Center,
    ) {
        Picture(Icon.Cross, label, size = 14.dp, color = look.text)
    }
}
