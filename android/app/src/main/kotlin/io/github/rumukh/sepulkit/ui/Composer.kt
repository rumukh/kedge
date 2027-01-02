package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.content.MediaType
import androidx.compose.foundation.content.ReceiveContentListener
import androidx.compose.foundation.content.consume
import androidx.compose.foundation.content.contentReceiver
import androidx.compose.foundation.content.hasMediaType
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.About
import io.github.rumukh.sepulkit.AllowsAll
import io.github.rumukh.sepulkit.Attaching
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Note
import io.github.rumukh.sepulkit.Waiting
import io.github.rumukh.sepulkit.Way
import io.github.rumukh.sepulkit.When
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.drop

/** A draft is saved when nobody has typed for this long, in milliseconds. */
private const val PAUSE = 400L

/** Where the user writes, and what they've written that the agent doesn't have yet. */
@OptIn(FlowPreview::class)
@Composable
fun Composer(
    conversation: Conversation,
    about: About,
    attaching: Attaching,
    chooseModel: () -> Unit,
    chooseFolder: () -> Unit,
) {
    LaunchedEffect(conversation) {
        snapshotFlow { conversation.draft.text.toString() }
            .drop(1)
            .debounce(PAUSE)
            .collect { conversation.save() }
    }
    OnFloor {
        Column(Modifier.fillMaxWidth().background(look.background)) {
            HorizontalDivider(color = look.border)
            about.onlyWatched?.let {
                val padding = Modifier.padding(horizontal = 16.dp, vertical = 12.dp)
                return@Column Column(padding, Arrangement.spacedBy(12.dp)) {
                    AllAllowed(about, askAgain = null)
                    about.background?.let { InBackground(it, conversation, canStop = false) }
                    Text(it, style = look.small)
                }
            }
            Column(
                Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                Arrangement.spacedBy(6.dp),
            ) {
                // For a new session, they're above this, where there's more room.
                if (!about.isNew) {
                    about.notes.forEach { NoteView(it, conversation, chooseModel, chooseFolder) }
                }
                about.background?.let { InBackground(it, conversation, canStop = true) }
                about.waiting.forEach { WaitingPrompt(it) { conversation.takeBack(it) } }
                AllAllowed(about, conversation::askAgain)
                Field(conversation, about, attaching, chooseModel)
            }
        }
    }
}

/** What the user should know about a session, and what they can do about it. */
@Composable
fun NoteView(
    note: Note,
    conversation: Conversation,
    chooseModel: () -> Unit,
    chooseFolder: () -> Unit,
) {
    val gate = LocalGate.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        val color = if (note.isObstacle) look.warning else look.quiet
        Column(Modifier.weight(1f)) {
            Signed(if (note.isObstacle) Icon.Warning else Icon.Info, color) {
                Text(note.text, style = look.small)
            }
            FlowRow(Modifier.padding(start = 20.dp)) {
                when (note.way) {
                    Way.Trust -> {
                        // From then on, the agent runs commands without asking.
                        TextButton({ gate.pass { conversation.trust(true) } }) { Text("Trust this folder") }
                        val about = conversation.about
                        val asks = about?.allowsAll == AllowsAll.No && !about.isLocked
                        val no = if (asks) "Ask me every time" else "Don't trust it"
                        TextButton({ conversation.trust(false) }) { Text(no) }
                    }
                    Way.Model -> TextButton(chooseModel) { Text("Choose a model") }
                    Way.Folder -> TextButton(chooseFolder) { Text("Choose a folder") }
                    Way.Again -> TextButton(conversation::loadAgain) { Text("Try again") }
                    Way.None,
                    Way.Hide -> {}
                }
            }
        }
        if (note.way == Way.Hide) {
            IconButton({ conversation.hide(note) }) { Picture(Icon.Cross, "Hide this", size = 18.dp) }
        }
    }
}

@Composable
private fun WaitingPrompt(prompt: Waiting, takeBack: () -> Unit) {
    val shape = RoundedCornerShape(10.dp)
    Row(
        Modifier.fillMaxWidth().background(look.surface, shape).padding(start = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
            Text(prompt.line, style = look.line, maxLines = 2, overflow = TextOverflow.Ellipsis)
            val pictures =
                when (prompt.pictures) {
                    0 -> null
                    1 -> "1 picture"
                    else -> "${prompt.pictures} pictures"
                }
            Text(listOfNotNull(prompt.note, pictures).joinToString(" · "), style = look.small)
        }
        IconButton(takeBack) { Picture(Icon.Cross, "Don't send it", size = 18.dp) }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Field(
    conversation: Conversation,
    about: About,
    attaching: Attaching,
    chooseModel: () -> Unit,
) {
    val draft = conversation.draft
    val isWorking = about.turn != null
    // An automation is at work. Mostly, the user means something else, and the agent does that after it.
    val isRun = isWorking && about.usual == When.Later
    val isEmpty = conversation.isEmpty
    val canSend = !isEmpty && conversation.coming.isEmpty() && about.notes.none { it.isObstacle }
    val gate = LocalGate.current
    val touches = remember { MutableInteractionSource() }
    val isFocused by touches.collectIsFocusedAsState()
    val shape = RoundedCornerShape(22.dp)
    // From the clipboard, the keyboard, or another app beside this one.
    val receive =
        remember(conversation, attaching) {
            ReceiveContentListener { content ->
                if (!content.hasMediaType(MediaType.Image)) return@ReceiveContentListener content
                content.consume { item ->
                    item.uri?.let { attaching.add(conversation, it) } != null
                }
            }
        }
    Column(Modifier.fillMaxWidth().border(1.dp, look.border, shape).background(look.surface, shape)) {
        AttachedFiles(conversation)
        Row(Modifier.padding(4.dp), verticalAlignment = Alignment.Bottom) {
            Attach(conversation, attaching)
            BasicTextField(
                draft,
                Modifier.weight(1f)
                    .heightIn(min = 40.dp)
                    .contentReceiver(receive)
                    .padding(horizontal = 6.dp, vertical = 8.dp),
                enabled = conversation.hasDraft,
                textStyle = look.body,
                keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences),
                lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = 8),
                cursorBrush = SolidColor(look.accent),
                interactionSource = touches,
                decorator = { field ->
                    Box {
                        if (draft.text.isEmpty()) {
                            val text =
                                when {
                                    about.isAsking -> "Or write what it should do instead"
                                    isWorking -> "Tell the agent something"
                                    about.isNew && about.isChat -> "What do you want to know?"
                                    else -> "What should it do?"
                                }
                            Text(text, style = look.body.copy(color = look.quiet))
                        }
                        field()
                    }
                },
            )
            Spacer(Modifier.width(4.dp))
            if (isWorking && isEmpty) {
                // It isn't what the user mostly wants, so it doesn't look like that.
                val colors =
                    IconButtonDefaults.filledIconButtonColors(look.text, look.background)
                FilledIconButton(
                    conversation::stop,
                    Modifier.size(40.dp),
                    !about.isStopping,
                    CircleShape,
                    colors,
                ) {
                    val label = if (about.isStopping) "Stopping…" else "Stop"
                    Picture(Icon.Stop, label, size = 20.dp, color = look.background)
                }
            } else {
                val send = { gate.pass { conversation.sendDraft() } }
                FilledIconButton(send, Modifier.size(40.dp), canSend, CircleShape) {
                    val label =
                        when {
                            isRun -> "Send after this turn"
                            // No model can take it at once while it's thinking or writing.
                            isWorking -> "Send before the next step"
                            else -> "Send"
                        }
                    Picture(Icon.Up, label, size = 20.dp, color = look.onAccent)
                }
            }
        }
        // Whoever only reads doesn't need this, and the screen is small.
        if (isFocused || !isEmpty || about.isNew) {
            // With large text, each of them may need a line of its own.
            FlowRow(Modifier.fillMaxWidth().padding(horizontal = 4.dp), Arrangement.SpaceBetween) {
                TextButton(chooseModel, Modifier.weight(1f, fill = false)) {
                    val name = about.model ?: "Model"
                    Text(name, style = look.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Picture(Icon.Open, null, size = 16.dp)
                }
                if (isWorking && !isEmpty) {
                    val other = if (isRun) When.Now else When.Later
                    val send = { gate.pass { conversation.sendDraft(other) } }
                    TextButton(send, enabled = canSend) {
                        Text(if (isRun) "Stop the automation and send" else "Send after this turn")
                    }
                }
            }
        }
    }
}
