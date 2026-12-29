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
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.conflate

/** Which rows are on the screen is told this often at most, in milliseconds. */
private const val PAUSE = 100L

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
    val names = phone.panels[key.session.host].orEmpty()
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
        AlertDialog(
            { panel.does(Did.Answer(isYes = false)) },
            // Nobody may take that for a question from Sepulkit.
            title = { Text("The extension ${key.extension} asks") },
            text = { Text(question, Modifier.verticalScroll(rememberScrollState())) },
            confirmButton = {
                TextButton({ stage.does(Did.Answer(isYes = true)) }) { Text("Yes, do it") }
            },
            dismissButton = {
                TextButton({ panel.does(Did.Answer(isYes = false)) }) { Text("No") }
            },
        )
    }
    panel.viewed?.let { Viewer(it, phone.pictures) { panel.viewed = null } }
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

// Which panels there are

@Composable
fun PanelNames(names: List<PanelName>, choose: (PanelName) -> Unit) {
    Column(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        val style = look.line.copy(fontWeight = FontWeight.SemiBold)
        val place = Modifier.padding(horizontal = 20.dp, vertical = 6.dp)
        Text("Panels of extensions", place.semantics { heading() }, style = style)
        LazyColumn {
            items(names) { name ->
                Row(
                    Modifier.fillMaxWidth()
                        .clickable(role = Role.Button) { choose(name) }
                        .heightIn(min = 52.dp)
                        .padding(horizontal = 20.dp, vertical = 6.dp),
                    Arrangement.spacedBy(16.dp),
                    Alignment.CenterVertically,
                ) {
                    Picture(Icon.Extension, null, size = 22.dp)
                    Column {
                        Text(name.title, style = look.line)
                        Text("From the extension ${name.extension}", style = look.small)
                    }
                }
            }
        }
    }
}
