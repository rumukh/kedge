package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.rumukh.sepulkit.Content
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Known
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Ready
import io.github.rumukh.sepulkit.Seen

/** The start of what the agent asks: what it wants to do, and where. */
@Composable
fun Question(question: Content.Question) {
    val look = look
    Signed(Icon.Warning, look.warning) {
        Column(verticalArrangement = Arrangement.spacedBy(space(0.3f))) {
            val title = buildAnnotatedString {
                append(question.title)
                question.device?.let {
                    append(" on ")
                    withStyle(SpanStyle(background = look.chip)) { append(it) }
                }
            }
            Text(title, style = look.body.copy(fontWeight = FontWeight.SemiBold))
            if (question.reason.text.isNotEmpty()) RichText(question.reason, look.body)
        }
    }
}

/**
 * The end of it, with the buttons. They only count when Rust says so: after everything in the
 * question was on the screen, and after they were at the same place for a moment.
 */
@Composable
fun Choice(choice: Content.Choice, id: Int, conversation: Conversation) {
    val look = look
    val ready = conversation.ready[id] ?: Ready.Unseen
    Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(space(0.3f))) {
        if (choice.isViewOnly) {
            Text("Somebody with full control has to answer this.", style = look.small)
        } else {
            val seen = (ready as? Ready.Now)?.takeIf { choice.answer == null }
            val isOpen = seen != null
            val gate = LocalGate.current
            // While somebody shows their finger, nobody sees whether the question changes.
            val approve: () -> Unit = {
                seen?.let { gate.pass { conversation.answer(id, it.ticket, true) } }
            }
            val deny: () -> Unit = { seen?.let { conversation.answer(id, it.ticket, false) } }
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(space(0.8f)),
                verticalArrangement = Arrangement.spacedBy(space(0.4f)),
            ) {
                val allow = choice.device?.let { "Allow on $it" } ?: "Allow"
                val height = Modifier.heightIn(min = 48.dp)
                if (choice.known == Known.All || choice.known == Known.Coming) {
                    Button(approve, height, isOpen) { Text(allow) }
                } else {
                    // It shouldn't be the first thing to do.
                    Outlined(approve, height, isOpen) { Text(allow) }
                }
                Outlined(deny, height, isOpen) { Text("Deny") }
            }
            val hint =
                when {
                    choice.answer == true -> "Allowing…"
                    choice.answer == false -> "Denying…"
                    choice.known == Known.Coming -> "What this is about is still loading."
                    ready == Ready.Unseen -> "Scroll through all of it first."
                    choice.known != Known.All -> "Nobody can say what exactly this would do."
                    else -> ""
                }
            // It may come and go, but the height stays the same.
            Text(hint, style = look.small)
        }
        if (choice.known == Known.Failed) {
            TextButton({ conversation.tryAgain(id) }) { Text("Load it again") }
        }
        choice.problem?.let {
            val style = look.small.copy(color = look.danger)
            Text("Your answer didn't get through: $it", style = style)
        }
    }
}

/** A button that's less important than another one. It can also be seen while it does nothing. */
@Composable
fun Outlined(
    act: () -> Unit,
    modifier: Modifier = Modifier,
    isEnabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    val color = if (isEnabled) look.accent else look.quiet
    val border = BorderStroke(1.dp, color.copy(alpha = 0.5f))
    OutlinedButton(act, modifier, isEnabled, border = border, content = content)
}

/**
 * Tells Rust what can be seen of a question, whenever that changes. [top] is where the list starts in
 * the window.
 */
@Composable
fun WatchQuestions(conversation: Conversation, top: () -> Float) {
    val density = LocalDensity.current
    val window = LocalWindowInfo.current
    val place = rememberUpdatedState(top)
    LaunchedEffect(conversation, density) {
        var last: Order.Watch? = null
        snapshotFlow { whatIsSeen(conversation, density, place.value(), window.isWindowFocused) }
            .collect { seen ->
                // One that's out of sight is still a question.
                val gone = last?.takeIf { it.question != seen?.question }
                if (gone != null) conversation.watch(gone.copy(buttons = null, rows = emptyList()))
                if (seen != null && seen != last) conversation.watch(seen)
                last = seen
            }
    }
}

private fun whatIsSeen(
    conversation: Conversation,
    density: Density,
    top: Float,
    isWatched: Boolean,
): Order.Watch? {
    val rows = conversation.rows
    val view = conversation.list.layoutInfo
    // After a change, the rows can be ahead of what's on the screen.
    val visible = view.visibleItemsInfo.filter { rows.getOrNull(it.index)?.id == it.key }
    val last = visible.lastOrNull { rows[it.index].isAsked } ?: return null
    val end = (last.index..rows.lastIndex).firstOrNull { rows[it].content is Content.Choice }
    val start = (last.index downTo 0).firstOrNull { rows[it].content is Content.Question }
    if (end == null || start == null) return null
    var buttons: List<Float>? = null
    val seen =
        visible
            .filter { it.index in start..end }
            .map {
                val row = rows[it.index]
                val from = (view.viewportStartOffset - it.offset).coerceIn(0, it.size)
                val to = (view.viewportEndOffset - it.offset).coerceIn(0, it.size)
                with(density) {
                    val space = (16.sp * emptyTop(row)).toPx()
                    val below = (16.sp * emptyBottom(row)).toPx()
                    if (it.index == end && from <= space && to >= it.size - below) {
                        buttons = listOf(0f, (top + it.offset).toDp().value)
                    }
                    Seen(
                        row = row.id,
                        height = it.size.toDp().value,
                        space = space.toDp().value,
                        start = from.toDp().value,
                        end = to.toDp().value,
                    )
                }
            }
    return Order.Watch(conversation.key, rows[end].id, buttons, seen, isWatched)
}
