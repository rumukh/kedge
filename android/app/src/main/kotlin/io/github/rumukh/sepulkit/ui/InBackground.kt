package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Command
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Strip

/**
 * What goes on next to the agent: servers, and jobs that take long. The user can look at what they
 * print, and stop each of them.
 */
@Composable
fun InBackground(strip: Strip, conversation: Conversation, canStop: Boolean) {
    var isOpen by rememberSaveable(conversation.key.session) { mutableStateOf(false) }
    val showsAll = isOpen || !strip.canFold
    // There can be many, and the conversation needs some room, too.
    val some = Modifier.heightIn(max = 280.dp).verticalScroll(rememberScrollState())
    Column(Modifier.fillMaxWidth().background(look.surface, RoundedCornerShape(10.dp)).then(some)) {
        strip.head?.let { head ->
            val fold = Modifier.clickable { isOpen = !isOpen }
            Row(
                Modifier.fillMaxWidth()
                    .then(if (strip.canFold) fold else Modifier)
                    .heightIn(min = 40.dp)
                    .padding(start = 12.dp),
                Arrangement.spacedBy(8.dp),
                Alignment.CenterVertically,
            ) {
                if (!strip.canFold) Picture(Icon.Warning, null, size = 16.dp, color = look.warning)
                Text(head, Modifier.weight(1f).padding(vertical = 6.dp), style = look.line)
                if (strip.canStopAll && showsAll && canStop) {
                    TextButton({ conversation.stopBackground(null) }) { Text("Stop all") }
                }
                if (strip.canFold) {
                    val label = if (isOpen) "Show less" else "Show all of them"
                    val icon = if (isOpen) Icon.Open else Icon.Closed
                    Picture(icon, label, Modifier.padding(end = 12.dp), size = 16.dp)
                }
            }
        }
        // An end is news.
        for (command in strip.commands.filter { showsAll || !it.isRunning }) {
            CommandLine(command, conversation, canStop)
        }
    }
}

@Composable
private fun CommandLine(command: Command, conversation: Conversation, canStop: Boolean) {
    val output = command.output
    val toggle = { conversation.showOutput(command.id.takeIf { output == null }) }
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClickLabel = if (output == null) "Show its output" else null, onClick = toggle)
            .heightIn(min = 48.dp)
            .padding(start = 12.dp),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        if (!command.isRunning) Picture(Icon.Warning, null, size = 16.dp, color = look.warning)
        Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
            Text(command.line, style = look.mono, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val since = command.since?.takeIf { command.isRunning }
            val about =
                listOfNotNull(
                    command.about.ifEmpty { null },
                    since?.let { "since ${time(it, System.currentTimeMillis())}" },
                )
            Text(about.joinToString(" · "), style = look.small)
        }
        if (!command.isRunning) {
            IconButton({ conversation.hideEnd(command) }) { Picture(Icon.Cross, "Hide this", size = 18.dp) }
        } else if (canStop) {
            TextButton({ conversation.stopBackground(command.id) }, enabled = !command.isStopping) {
                Text(if (command.isStopping) "Stopping…" else "Stop")
            }
        }
    }
    if (output != null) {
        val scroll = rememberScrollState()
        // The end is what's new. Whoever reads something further up stays there.
        LaunchedEffect(output) {
            if (!scroll.canScrollForward || scroll.value == 0) scroll.scrollTo(scroll.maxValue)
        }
        Text(
            output,
            Modifier.fillMaxWidth()
                .padding(start = 12.dp, end = 12.dp, bottom = 10.dp)
                .background(look.background, RoundedCornerShape(8.dp))
                .heightIn(max = 180.dp)
                .verticalScroll(scroll)
                .padding(8.dp),
            style = look.mono,
        )
    }
}