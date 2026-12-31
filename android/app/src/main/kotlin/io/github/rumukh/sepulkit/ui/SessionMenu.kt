package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Runs
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Word

/** A session that the user wants to do something with, wherever they've found it. */
data class Chosen(
    val key: SessionKey,
    val title: String,
    val place: String,
    /** The computer doesn't know it yet. */
    val isUnsent: Boolean,
    val isRead: Boolean,
    val isArchived: Boolean,
    /** Why nothing about it can be changed at the moment. */
    val refusal: String?,
)

private enum class Step {
    Menu,
    Rename,
    Delete,
}

/**
 * What can be done with a whole session. After some of it, nobody wants to look at it any more, and
 * then this calls [leave].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SessionMenu(chosen: Chosen, phone: Phone, leave: () -> Unit, close: () -> Unit) {
    val gate = LocalGate.current
    var step by remember(chosen.key) { mutableStateOf(Step.Menu) }
    when (step) {
        Step.Menu ->
            ModalBottomSheet(close, containerColor = look.background) {
                SessionActions(chosen, { step = Step.Rename }, { step = Step.Delete }) {
                    close()
                    phone.order(it)
                    if (it is Order.Archive && it.isArchived) {
                        val undo = { phone.order(it.copy(isArchived = false)) }
                        phone.say(Word("\"${chosen.title}\" is in the archive.", "Undo", undo))
                    }
                    val isAway = it is Order.Archive && it.isArchived || it is Order.MarkRead && !it.isRead
                    if (isAway) leave()
                }
            }
        Step.Rename ->
            RenameDialog(chosen.title, close) { phone.order(Order.Retitle(chosen.key, it)) }
        Step.Delete ->
            DeleteDialog(chosen, close) {
                gate.pass {
                    phone.delete(chosen.key, chosen.isUnsent)
                    leave()
                }
            }
    }
}

/** What can be done with several runs of an automation at once. [toggle] shows each of them, or hides them. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RunsMenu(chosen: Chosen, runs: Runs, phone: Phone, toggle: () -> Unit, close: () -> Unit) {
    val show = {
        close()
        toggle()
    }
    ModalBottomSheet(close, containerColor = look.background) {
        RunsActions(chosen, runs, show) {
            close()
            phone.order(it)
            if (it is Order.ArchiveAll && it.isArchived) {
                val undo = { phone.order(it.copy(isArchived = false)) }
                val rest = if (runs.goingOn > 0) ", except for what still goes on" else ""
                phone.say(Word("The runs of \"${chosen.title}\" are in the archive$rest.", "Undo", undo))
            }
        }
    }
}

@Composable
fun RunsActions(chosen: Chosen, runs: Runs, toggle: () -> Unit, order: (Order) -> Unit) {
    val host = chosen.key.host
    Column(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        Name(chosen)
        Action(Icon.Group, if (runs.isOpen) "Hide the others" else "Show all ${runs.all.size} runs", act = toggle)
        if (chosen.refusal != null) return@Column Text(chosen.refusal, IN_MENU, style = look.small)
        if (runs.new > 0) {
            Action(Icon.New, "Mark all as read") { order(Order.ReadAll(host, runs.all)) }
        }
        if (chosen.isArchived) {
            Action(Icon.Archive, "Take all back from the archive") {
                order(Order.ArchiveAll(host, runs.all, isArchived = false))
            }
        } else if (runs.goingOn < runs.all.size) {
            Action(Icon.Archive, "Archive all") { order(Order.ArchiveAll(host, runs.all, isArchived = true)) }
        }
    }
}

private val IN_MENU = Modifier.padding(horizontal = 20.dp, vertical = 6.dp)

@Composable
private fun Name(chosen: Chosen) {
    val style = look.line.copy(fontWeight = FontWeight.SemiBold)
    val place = IN_MENU.semantics { heading() }
    Text(chosen.title, place, style = style, maxLines = 2, overflow = TextOverflow.Ellipsis)
}

@Composable
fun SessionActions(chosen: Chosen, rename: () -> Unit, delete: () -> Unit, order: (Order) -> Unit) {
    Column(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        Name(chosen)
        if (chosen.refusal != null) return@Column Text(chosen.refusal, IN_MENU, style = look.small)
        if (!chosen.isUnsent) {
            Action(Icon.Edit, "Rename", act = rename)
            if (chosen.isRead) {
                Action(Icon.New, "Mark as new") { order(Order.MarkRead(chosen.key, isRead = false)) }
            } else {
                Action(Icon.New, "Mark as read") { order(Order.MarkRead(chosen.key, isRead = true)) }
            }
            if (chosen.isArchived) {
                Action(Icon.Archive, "Take back from the archive") {
                    order(Order.Archive(chosen.key, isArchived = false))
                }
            } else {
                Action(Icon.Archive, "Archive") { order(Order.Archive(chosen.key, isArchived = true)) }
            }
        }
        Action(Icon.Delete, "Delete…", look.danger, delete)
    }
}

@Composable
private fun Action(icon: Icon, name: String, color: Color = look.text, act: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClick = act)
            .heightIn(min = 52.dp)
            .padding(horizontal = 20.dp),
        Arrangement.spacedBy(16.dp),
        Alignment.CenterVertically,
    ) {
        Picture(icon, null, size = 22.dp, color = if (color == look.text) look.quiet else color)
        Text(name, style = look.line.copy(color = color))
    }
}

@Composable
private fun RenameDialog(old: String, close: () -> Unit, rename: (String) -> Unit) {
    val title = rememberTextFieldState(old)
    val finish = {
        val new = title.text.toString().trim()
        if (new.isNotEmpty() && new != old) rename(new)
        close()
    }
    AlertDialog(
        close,
        title = { Text("Rename this session") },
        text = {
            OutlinedTextField(
                title,
                Modifier.fillMaxWidth(),
                label = { Text("Title") },
                lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = 4),
            )
        },
        confirmButton = { TextButton(finish) { Text("Rename") } },
        dismissButton = { TextButton(close) { Text("Cancel") } },
    )
}

/** Asks first, because nobody can bring it back. */
@Composable
private fun DeleteDialog(chosen: Chosen, close: () -> Unit, delete: () -> Unit) {
    val text =
        if (chosen.isUnsent) "The agent hasn't got your prompt yet, and it will be gone."
        else
            "The conversation will be gone for good. Files that the agent has changed stay as they are."
    AlertDialog(
        close,
        title = { Text("Delete \"${chosen.title}\" on ${chosen.place}?") },
        text = { Text(text) },
        confirmButton = {
            TextButton({
                close()
                delete()
            }) {
                Text("Delete", color = look.danger)
            }
        },
        dismissButton = { TextButton(close) { Text("Cancel") } },
    )
}
