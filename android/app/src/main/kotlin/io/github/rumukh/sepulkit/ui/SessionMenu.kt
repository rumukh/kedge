package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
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
import io.github.rumukh.sepulkit.Before
import io.github.rumukh.sepulkit.Fate
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Runs
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.State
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
    /** Its agent has started others. */
    val hasBelow: Boolean = false,
    /** It's in the archive, and only in the list because of those. */
    val isAbove: Boolean = false,
    /** What the row stands for, if that's closed and something in there is new. */
    val news: List<String> = emptyList(),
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
fun SessionMenu(
    chosen: Chosen,
    phone: Phone,
    leave: () -> Unit,
    /** Begins to select several, with this one. */
    select: (() -> Unit)? = null,
    /** Leads to where the user chooses another folder for it. */
    move: (() -> Unit)? = null,
    close: () -> Unit,
) {
    val gate = LocalGate.current
    var step by remember(chosen.key) { mutableStateOf(Step.Menu) }
    val ask = { fate: Fate ->
        if (fate == Fate.Delete && chosen.isUnsent) {
            step = Step.Delete
        } else {
            close()
            phone.ask(fate, listOf(chosen.key))
        }
    }
    val first = { then: (() -> Unit)? -> then?.let { { close(); it() } } }
    when (step) {
        Step.Menu ->
            ModalBottomSheet(close, containerColor = look.background) {
                SessionActions(chosen, { step = Step.Rename }, ask, first(select), first(move)) {
                    close()
                    phone.order(it)
                    if (it is Order.Archive && it.isArchived) {
                        val undo = { phone.order(it.copy(isArchived = false)) }
                        phone.say(Word("“${chosen.title}” is in the archive.", "Undo", undo))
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
fun RunsMenu(
    chosen: Chosen,
    runs: Runs,
    phone: Phone,
    toggle: () -> Unit,
    select: () -> Unit,
    close: () -> Unit,
) {
    val first = { then: () -> Unit -> { close(); then() } }
    val ask = { fate: Fate ->
        close()
        phone.ask(fate, (runs.all + runs.below).map { SessionKey(chosen.key.host, it) })
    }
    ModalBottomSheet(close, containerColor = look.background) {
        RunsActions(chosen, runs, first(toggle), ask, first(select)) {
            close()
            phone.order(it)
            if (it is Order.ArchiveAll && it.isArchived) {
                val undo = { phone.order(it.copy(isArchived = false)) }
                val rest = if (runs.goingOn > 0) ", except for what still goes on" else ""
                phone.say(Word("The runs of “${chosen.title}” are in the archive$rest.", "Undo", undo))
            }
        }
    }
}

@Composable
fun RunsActions(
    chosen: Chosen,
    runs: Runs,
    toggle: () -> Unit,
    ask: (Fate) -> Unit,
    select: () -> Unit,
    order: (Order) -> Unit,
) {
    val host = chosen.key.host
    val all = runs.all + runs.below
    Column(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        Name(chosen)
        Action(if (runs.areLeftOver) Icon.Below else Icon.Group, showing(runs), act = toggle)
        if (chosen.refusal != null) return@Column Text(chosen.refusal, IN_MENU, style = look.small)
        if (runs.new > 0) {
            Action(Icon.New, "Mark all as read") { order(Order.ReadAll(host, all)) }
        }
        if (runs.areLeftOver) {
            if (chosen.isArchived) Action(Icon.Archive, "Take all back from the archive…") { ask(Fate.TakeBack) }
            else Action(Icon.Archive, "Archive all…") { ask(Fate.Archive) }
        } else if (chosen.isArchived) {
            Action(Icon.Archive, "Take all back from the archive") {
                order(Order.ArchiveAll(host, all, isArchived = false))
            }
        } else if (runs.goingOn < all.size) {
            Action(Icon.Archive, "Archive all") { order(Order.ArchiveAll(host, all, isArchived = true)) }
        }
        Action(Icon.Check, "Select", act = select)
        Action(Icon.Delete, "Delete all…", look.danger) { ask(Fate.Delete) }
    }
}

/** What a tap on the number in such a row does. */
fun showing(runs: Runs): String =
    when {
        runs.areLeftOver && runs.isOpen -> "Hide them"
        runs.areLeftOver -> "Show all ${runs.all.size} sessions"
        runs.isOpen -> "Hide the others"
        else -> "Show all ${runs.all.size} runs"
    }

private val IN_MENU = Modifier.padding(horizontal = 20.dp, vertical = 6.dp)

@Composable
private fun Name(chosen: Chosen) {
    val style = look.line.copy(fontWeight = FontWeight.SemiBold)
    val place = IN_MENU.semantics { heading() }
    Text(chosen.title, place, style = style, maxLines = 2, overflow = TextOverflow.Ellipsis)
}

/** [select] begins to select several, which is only possible in the list. [move] is only in the conversation. */
@Composable
fun SessionActions(
    chosen: Chosen,
    rename: () -> Unit,
    ask: (Fate) -> Unit,
    select: (() -> Unit)?,
    move: (() -> Unit)?,
    order: (Order) -> Unit,
) {
    Column(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        Name(chosen)
        if (chosen.refusal != null) return@Column Text(chosen.refusal, IN_MENU, style = look.small)
        if (!chosen.isUnsent) {
            Action(Icon.Edit, "Rename", act = rename)
            if (chosen.news.isNotEmpty()) {
                Action(Icon.New, "Mark all as read") { order(Order.ReadAll(chosen.key.host, chosen.news)) }
            } else if (chosen.isRead) {
                Action(Icon.New, "Mark as new") { order(Order.MarkRead(chosen.key, isRead = false)) }
            } else {
                Action(Icon.New, "Mark as read") { order(Order.MarkRead(chosen.key, isRead = true)) }
            }
            // The question is about those below it.
            val archive = if (chosen.isArchived) "Take back from the archive" else "Archive"
            if (chosen.hasBelow) {
                val fate = if (chosen.isArchived) Fate.TakeBack else Fate.Archive
                Action(Icon.Archive, "$archive…") { ask(fate) }
                if (chosen.isAbove) Action(Icon.Archive, "Archive what's below it") { ask(Fate.Archive) }
            } else {
                Action(Icon.Archive, archive) { order(Order.Archive(chosen.key, !chosen.isArchived)) }
            }
            if (select != null) Action(Icon.Check, "Select", act = select)
            if (move != null) Action(Icon.Folder, "Work in another folder", act = move)
        }
        Action(Icon.Delete, "Delete…", look.danger) { ask(Fate.Delete) }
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

/** Asks before something happens to the sessions that the user has chosen, and calls [done] after that. */
@Composable
fun BeforeDialog(phone: Phone, done: () -> Unit) {
    val gate = LocalGate.current
    val before = phone.before ?: return
    val decide = { onlyFirst: Boolean ->
        phone.before = null
        val act = {
            phone.decide(before, onlyFirst)
            done()
        }
        if (before.fate == Fate.Delete) gate.pass(act) else act()
    }
    if (before.isHarmless) return LaunchedEffect(before) { decide(false) }
    BeforeDialog(before, decide) { phone.before = null }
}

/** [decide] gets to know whether it's only about the first one. */
@Composable
fun BeforeDialog(before: Before, decide: (Boolean) -> Unit, close: () -> Unit) {
    AlertDialog(
        close,
        title = { Text(before.title) },
        text = {
            LazyColumn {
                item { Text(before.text, Modifier.padding(bottom = 8.dp)) }
                items(before.all) { About(it) }
            }
        },
        confirmButton = {
            TextButton({ decide(false) }) {
                Text(before.yes, color = if (before.fate == Fate.Delete) look.danger else look.accent)
            }
        },
        dismissButton = {
            TextButton(close) { Text("Cancel") }
            if (before.canSpare) TextButton({ decide(true) }) { Text("Only this one") }
        },
    )
}

/** One of the sessions that it's about, and what still goes on there. */
@Composable
private fun About(one: Before.One) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 32.dp)
            .padding(start = indent(one.level)),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        Mark(one.state, isThere = true)
        val title = Modifier.weight(1f)
        Text(one.title, title, style = look.small.copy(color = look.text), maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (one.note != null) {
            val color = if (one.state == State.Asks) look.warning else look.quiet
            Text(one.note, style = look.small.copy(color = color))
        }
    }
}

/** Asks first, because nobody can bring it back. It's only about one that's not on the computer yet. */
@Composable
private fun DeleteDialog(chosen: Chosen, close: () -> Unit, delete: () -> Unit) {
    AlertDialog(
        close,
        title = { Text("Delete “${chosen.title}” on ${chosen.place}?") },
        text = { Text("The agent hasn't got your prompt yet, and it will be gone.") },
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
