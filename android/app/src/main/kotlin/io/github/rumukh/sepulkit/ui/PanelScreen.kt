@file:OptIn(ExperimentalLayoutApi::class)

package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldBuffer
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.CommandName
import io.github.rumukh.sepulkit.Connection
import io.github.rumukh.sepulkit.Content
import io.github.rumukh.sepulkit.Did
import io.github.rumukh.sepulkit.Item
import io.github.rumukh.sepulkit.Link
import io.github.rumukh.sepulkit.Panel
import io.github.rumukh.sepulkit.PanelKey
import io.github.rumukh.sepulkit.PanelName
import io.github.rumukh.sepulkit.PanelState
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Show
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.conflate

/** Which rows are on the screen is told this often at most, in milliseconds. */
private const val PAUSE = 100L

/** In this time, nobody can read a question, in milliseconds. */
private const val UNREAD = 500L

/** A panel of an extension, on a screen of its own. */
@Composable
fun PanelScreen(phone: Phone, key: PanelKey, back: () -> Unit) {
    val panel = remember(phone, key) { phone.panel(key) }
    DisposableEffect(panel) {
        phone.open(panel)
        onDispose { phone.close(panel) }
    }
    val gate = LocalGate.current
    val stage =
        remember(panel, gate) {
            Stage(key.session, phone.pictures, panel, { gate.pass(panel, it) }, panel::view)
        }
    val state = panel.state ?: PanelState()
    val names = phone.extensions[key.session.host]?.panels.orEmpty()
    val name = names.find { it.extension == key.extension && it.panel == key.panel }
    val host = phone.hosts?.find { it.id == key.session.host }
    val absence = host?.let(::absence)
    val isMissing = host?.connection == Connection.Away || host?.connection == Connection.LockedOut
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding().imePadding()) {
        val title = state.title.ifEmpty { name?.title ?: key.panel }
        Bar(title, absence ?: "From the extension ${key.extension}", back, isMissing) {
            if (state.hearsKeys) Keys { stage.does(Did.Key(it)) }
            if (name?.canRefresh == true) Refresh(state.isRefreshing) { panel.does(Did.Refresh) }
        }
        state.problem?.let {
            PanelNote(it, if (state.isOld) "What you see here is from before that." else null)
        }
        state.failed?.let { PanelNote(it) { panel.does(Did.HideProblem) } }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when {
                panel.rows.size > 0 -> PanelRows(panel, stage)
                state.rows != null -> Hint("There's nothing in here at the moment.")
                state.problem != null -> {}
                isMissing -> Hint("You'll see it here as soon as ${host.name} is back.")
                state.isLate -> Hint("Waiting for the extension…")
            }
        }
    }
    state.question?.let { question ->
        ExtensionAsks(key.extension, question.number, question.text) { isYes ->
            val answer = { panel.does(Did.Answer(question.number, isYes)) }
            if (isYes) gate.pass(panel, answer) else answer()
        }
    }
    panel.viewed?.let { Viewer(it, phone.pictures) { panel.viewed = null } }
}

/**
 * Nobody may take that for a question from Sepulkit. The next one can be in the same place as soon as the
 * last one has an answer. So nothing counts before somebody can have read it, or two quick taps would
 * answer both.
 */
@Composable
private fun ExtensionAsks(extension: String, number: Long, question: String, answer: (Boolean) -> Unit) {
    var counts by remember(number) { mutableStateOf(false) }
    LaunchedEffect(number) {
        delay(UNREAD)
        counts = true
    }
    val say = { isYes: Boolean -> if (counts) answer(isYes) }
    AlertDialog(
        { say(false) },
        title = { Text("The extension $extension asks") },
        text = {
            key(number) { Text(question, Modifier.verticalScroll(rememberScrollState())) }
        },
        confirmButton = { TextButton({ say(true) }) { Text("Yes, do it") } },
        dismissButton = { TextButton({ say(false) }) { Text("No") } },
    )
}

/** What a command of an extension wants to know, and what it has said, wherever the user is. */
@Composable
fun CommandDialogs(phone: Phone) {
    val gate = LocalGate.current
    phone.asks.firstOrNull()?.let { asks ->
        ExtensionAsks(asks.extension, asks.number, asks.question) { isYes ->
            if (isYes) gate.pass { phone.answer(asks, isYes = true) } else phone.answer(asks, isYes = false)
        }
    }
    phone.said.firstOrNull()?.let { said ->
        val close: () -> Unit = { phone.said.remove(said) }
        AlertDialog(
            close,
            title = { Text("From the extension ${said.extension}") },
            text = {
                Selectable(Modifier.verticalScroll(rememberScrollState())) { Text(said.text) }
            },
            confirmButton = { TextButton(close) { Text("Close") } },
        )
    }
}

/** What's wrong, in the words of Sepulkit or in those of the extension. */
@Composable
private fun PanelNote(text: String, more: String? = null, close: (() -> Unit)? = null) {
    Column(Modifier.background(look.warning.copy(alpha = 0.09f))) {
        Row(Modifier.fillMaxWidth().padding(start = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(
                Modifier.weight(1f)
                    .heightIn(max = 160.dp)
                    .verticalScroll(rememberScrollState())
                    .padding(top = 8.dp, end = 12.dp, bottom = 8.dp)
            ) {
                Signed(Icon.Warning, look.warning) {
                    Column {
                        Text(text, style = look.small.copy(color = look.text))
                        if (more != null) Text(more, style = look.small)
                    }
                }
            }
            if (close != null) {
                IconButton(close) { Picture(Icon.Cross, "Hide this", size = 18.dp) }
            }
        }
        HorizontalDivider(color = look.border)
    }
}

@Composable
private fun Refresh(isRefreshing: Boolean, refresh: () -> Unit) {
    IconButton(refresh, enabled = !isRefreshing) {
        if (isRefreshing) CircularProgressIndicator(Modifier.size(20.dp), look.quiet, 2.dp)
        else Picture(Icon.Refresh, "Load what's new", size = 24.dp, color = look.text)
    }
}

@Composable
private fun PanelRows(panel: Panel, stage: Stage) {
    val list = rememberLazyListState()
    var link by remember { mutableStateOf<Link?>(null) }
    val open = remember { { it: Link -> link = it } }
    LaunchedEffect(panel) {
        var hasMoved = false
        snapshotFlow {
                if (list.isScrollInProgress) hasMoved = true
                val seen = list.layoutInfo.visibleItemsInfo
                if (seen.isEmpty()) null else seen.first().index to seen.last().index
            }
            .conflate()
            .collect { seen ->
                if (seen != null) {
                    panel.does(Did.See(seen.first, seen.second, hasMoved))
                    hasMoved = list.isScrollInProgress
                }
                delay(PAUSE)
            }
    }
    CompositionLocalProvider(LocalLinks provides open) {
        LazyColumn(
            Modifier.fillMaxSize(),
            list,
            PaddingValues(start = 16.dp, top = 12.dp, end = 16.dp, bottom = 24.dp),
        ) {
            val rows = panel.rows
            // Those that are missing have no ID yet.
            items(rows.size, { rows[it]?.id ?: (-1 - it) }, { rows[it]?.let(::kind) }) { index ->
                val item = rows[index]
                if (item == null) Missing() else PanelRow(item, stage, isTop = index == 0)
            }
        }
    }
    link?.let { LinkDialog(it) { link = null } }
}

/** Rows that are alike can take over each other's place. */
private fun kind(item: Item): Any =
    when (val content = item.content) {
        is Content.View -> content.root::class
        else -> content::class
    }

@Composable
private fun PanelRow(item: Item, stage: Stage, isTop: Boolean) {
    val gap = if (isTop) 0.dp else space(GAPS[item.gap])
    val content = item.content
    when (content) {
        is Content.Text,
        is Content.Code,
        is Content.Table,
        is Content.Rule -> BlockView(content, gap)
        else ->
            Box(Modifier.fillMaxWidth().padding(top = gap)) {
                when (content) {
                    is Content.View -> NodeView(content.root, stage)
                    is Content.Diff ->
                        CodeBox(content.isFirst, content.isLast) { DiffText(content, space(0.5f)) }
                    is Content.Box ->
                        CodeBox(content.isFirst, content.isLast) { CodeText(content.text, space(INSIDE)) }
                    is Content.Caption -> RichText(content.text, look.small)
                    else -> {}
                }
            }
    }
}

// Keys

/**
 * Some extensions want to know which keys the user presses, for example in a game. A phone only has
 * keys while there's a field that takes them. So there's one that nobody sees.
 */
@Composable
private fun Keys(press: (String) -> Unit) {
    val text = remember { TextFieldState(BLANK) }
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val isVisible = WindowInsets.isImeVisible
    val transformation = remember(press) { KeyReader(press) }
    LaunchedEffect(text) {
        // Each key makes it longer or shorter. There always has to be something to delete.
        snapshotFlow { text.text.length }
            .collect { if (it !in SHORTEST..LONGEST) text.setTextAndPlaceCursorAtEnd(BLANK) }
    }
    Box(contentAlignment = Alignment.Center) {
        BasicTextField(
            text,
            Modifier.size(1.dp).alpha(0f).focusRequester(focus).clearAndSetSemantics {},
            inputTransformation = transformation,
            // Such a keyboard changes no words, and mostly it has digits, too.
            keyboardOptions =
                KeyboardOptions(
                    autoCorrectEnabled = false,
                    keyboardType = KeyboardType.Password,
                    imeAction = ImeAction.Done,
                ),
            onKeyboardAction = { press("Enter") },
            lineLimits = TextFieldLineLimits.SingleLine,
        )
        val toggle: () -> Unit = {
            if (isVisible) {
                keyboard?.hide()
            } else {
                focus.requestFocus()
                keyboard?.show()
            }
        }
        IconButton(toggle) {
            val label = if (isVisible) "Hide the keyboard" else "Show the keyboard"
            Picture(Icon.Keys, label, size = 24.dp, color = if (isVisible) look.accent else look.text)
        }
    }
}

private const val SHORTEST = 100
private const val LONGEST = 2_000
private val BLANK = "\u00A0".repeat(500)

/** What's different in a text are keys that somebody has pressed. */
class KeyReader(private val press: (String) -> Unit) : InputTransformation {
    override fun TextFieldBuffer.transformInput() = read(originalText, asCharSequence())

    fun read(old: CharSequence, new: CharSequence) {
        val same = old.commonPrefixWith(new).length
        repeat(old.length - same) { press("Backspace") }
        val typed = new.substring(same).codePoints().toArray()
        typed.forEach { press(String(Character.toChars(it))) }
    }
}

// What there is

/** The panels of extensions, and the commands that somebody can write into a prompt. */
@Composable
fun Offers(offers: Show.Extensions, open: (PanelName) -> Unit, begin: (CommandName) -> Unit) {
    LazyColumn(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        if (offers.panels.isNotEmpty()) item { Head("Panels of extensions") }
        items(offers.panels) {
            Offer(Icon.Extension, it.title, "From the extension ${it.extension}") { open(it) }
        }
        if (offers.commands.isNotEmpty()) item { Head("Commands of extensions") }
        items(offers.commands) { Offer(Icon.Command, it.title, "/${it.name}") { begin(it) } }
    }
}

@Composable
private fun Head(text: String) {
    val place = Modifier.padding(horizontal = 20.dp, vertical = 6.dp).semantics { heading() }
    Text(text, place, style = look.line.copy(fontWeight = FontWeight.SemiBold))
}

@Composable
private fun Offer(icon: Icon, title: String, about: String, choose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(role = Role.Button, onClick = choose)
            .heightIn(min = 52.dp)
            .padding(horizontal = 20.dp, vertical = 6.dp),
        Arrangement.spacedBy(16.dp),
        Alignment.CenterVertically,
    ) {
        Picture(icon, null, size = 22.dp)
        Column {
            Text(title, style = look.line)
            Text(about, style = look.small)
        }
    }
}
