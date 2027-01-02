package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Content
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Doing
import io.github.rumukh.sepulkit.End
import io.github.rumukh.sepulkit.Forward
import io.github.rumukh.sepulkit.Image
import io.github.rumukh.sepulkit.Item
import io.github.rumukh.sepulkit.Link
import io.github.rumukh.sepulkit.Nested
import io.github.rumukh.sepulkit.Rich
import io.github.rumukh.sepulkit.Sign
import io.github.rumukh.sepulkit.Status
import io.github.rumukh.sepulkit.TableColumn
import io.github.rumukh.sepulkit.Tool
import kotlinx.coroutines.delay

/** The space above a row, as a part of the size of the text. */
internal val GAPS = floatArrayOf(0f, 0.1f, 0.4f, 0.8f, 1.3f, 2.2f)

/** The space between a frame and what's in it. */
internal const val INSIDE = 0.8f

/** How far each list is indented. */
private const val INDENT = 1.6f

private fun isBlock(content: Content) =
    content is Content.Text ||
        content is Content.Code ||
        content is Content.Table ||
        content is Content.Rule

/** The part at the top of a row where nothing is, as a part of the size of the text. */
fun emptyTop(item: Item): Float =
    GAPS[item.gap] + if (item.content is Content.Question) INSIDE else 0f

/** The same for the end of a question. */
fun emptyBottom(item: Item): Float = if (item.content is Content.Choice) INSIDE else 0f

/** [isTop] says that nothing is above it. */
@Composable
fun RowView(item: Item, conversation: Conversation, isTop: Boolean = false) {
    val content = item.content
    val gap = space(if (isTop) 1f else GAPS[item.gap])
    // These have their space inside, because lines beside them go through it.
    val top = if (isBlock(content)) 0.dp else gap
    if (item.drawn != null) return Drawn(item, item.drawn, gap) { ContentView(item, conversation, gap) }
    if (!item.isAsked) {
        val start = space(1.5f) * item.level
        Column(Modifier.fillMaxWidth().padding(start = start, top = top)) {
            ContentView(item, conversation, gap)
        }
        return
    }
    // The rows of a question are in one frame.
    val isFirst = content is Content.Question
    val isLast = content is Content.Choice
    val color = look.warning
    val inside = space(INSIDE)
    Column(Modifier.fillMaxWidth()) {
        if (isFirst) Spacer(Modifier.height(gap))
        Column(
            Modifier.fillMaxWidth()
                .boxed(isFirst, isLast, color.copy(alpha = 0.07f), color.copy(alpha = 0.6f))
                .padding(horizontal = inside)
                .padding(top = if (isFirst) inside else top, bottom = if (isLast) inside else 0.dp)
        ) {
            ContentView(item, conversation, gap)
        }
    }
}

/** What an extension has drawn is in one frame, so that everybody sees where it starts and ends. */
@Composable
private fun Drawn(item: Item, isLast: Boolean, gap: Dp, content: @Composable () -> Unit) {
    val isFirst = item.content is Content.Extension
    val above = if (isFirst) space(0.1f) else gap
    val below = if (isLast) space(0.7f) else 0.dp
    Box(
        Modifier.fillMaxWidth()
            .padding(top = if (isFirst) gap else 0.dp)
            .boxed(isFirst, isLast, Color.Transparent, look.border)
            .padding(start = space(INSIDE), top = above, end = space(INSIDE), bottom = below)
    ) {
        content()
    }
}

/** A part of a box that can go over several rows. */
private fun Modifier.boxed(isFirst: Boolean, isLast: Boolean, fill: Color, line: Color): Modifier =
    drawBehind {
        val radius = CornerRadius(8.dp.toPx())
        val width = 1.dp.toPx()
        // If it goes on, its corners are where nobody sees them.
        val top = if (isFirst) width / 2 else -radius.y * 2
        val bottom = size.height + if (isLast) -width / 2 else radius.y * 2
        val start = Offset(width / 2, top)
        val whole = Size(size.width - width, bottom - top)
        clipRect {
            drawRoundRect(fill, start, whole, radius)
            drawRoundRect(line, start, whole, radius, Stroke(width))
        }
    }

/** A line at the left of something, over all of its height. */
private fun Modifier.lineBeside(color: Color): Modifier = drawBehind {
    drawRect(color, size = Size(3.dp.toPx(), size.height))
}

@Composable
private fun ContentView(item: Item, conversation: Conversation, gap: Dp) {
    when (val content = item.content) {
        is Content.Older -> Older(content) { conversation.tryAgain(item.id) }
        is Content.Prompt -> Prompt(content, item.id, conversation)
        is Content.Text ->
            BlockView(content, gap) {
                WithImages(content.images, listOf(content.text), item.id, conversation, it)
            }
        is Content.Table ->
            BlockView(content, gap, item.isAsked) {
                WithImages(content.images, content.rows.flatten(), item.id, conversation, it)
            }
        is Content.Code -> BlockView(content, gap, copy = { conversation.copy(item.id) })
        is Content.Rule -> BlockView(content, gap)
        is Content.Line -> Line(content) { conversation.toggle(item.id) }
        is Content.Caption -> RichText(content.text, look.small)
        is Content.Images -> {
            val view = { index: Int -> conversation.view(item.id, index) }
            if (content.isStrip) Strip(content.images, conversation, view)
            else Album(content.images, conversation, view = view)
        }
        is Content.Box -> {
            val color = if (content.isCommand) look.background else look.surface
            CodeBox(content.isFirst, content.isLast, color) {
                CodeText(content.text, space(INSIDE))
            }
        }
        is Content.Diff ->
            CodeBox(content.isFirst, content.isLast) {
                Box(Modifier.alpha(if (content.isUndone) UNDONE else 1f)) {
                    DiffText(content, space(0.5f))
                }
            }
        is Content.Undo -> {
            val edge = content.edge
            val gate = LocalGate.current
            val act = { answer: Boolean? ->
                val undo = { conversation.undo(item, answer) }
                if (answer == false) undo() else gate.pass(undo)
            }
            if (edge == null) Undo(content, act)
            else CodeBox(edge.isFirst, isLast = false, hasHead = true) { Undo(content, act) }
        }
        is Content.Fold ->
            CodeBox(isFirst = false, isLast = false) {
                val middle = Modifier.align(Alignment.CenterHorizontally)
                TextButton({ conversation.toggle(item.id) }, middle) { Text(content.text) }
            }
        is Content.Toggle ->
            TextButton({ conversation.toggle(item.id) }) {
                val icon = if (content.isOpen) Icon.Open else Icon.Closed
                Picture(icon, null, size = space(1f), color = look.accent)
                Spacer(Modifier.width(space(0.4f)))
                Text(content.text)
            }
        is Content.Remark -> Remark(content)
        is Content.Extension -> Extension(content) { conversation.toggle(item.id) }
        is Content.View -> {
            val stage =
                remember(conversation) {
                    Stage(conversation.key, conversation.pictures, view = conversation::view)
                }
            NodeView(content.root, stage)
        }
        is Content.Question -> Question(content)
        is Content.Choice -> Choice(content, item.id, conversation)
        is Content.Failure -> Failure(content, conversation)
        is Content.Footer -> Footer(content) { conversation.copy(item.id) }
        is Content.Working -> Working(content)
    }
}

/**
 * A part of a text in Markdown. With [copy], there's a button that copies all of some code. [around] adds
 * something to the text, in the same lists and quotes.
 */
@Composable
fun BlockView(
    content: Content,
    gap: Dp,
    isAsked: Boolean = false,
    copy: (() -> Unit)? = null,
    around: @Composable (@Composable () -> Unit) -> Unit = { it() },
) {
    when (content) {
        is Content.Text -> {
            var style = if (content.heading > 0) look.heading(content.heading) else look.body
            if (content.isThought) {
                style = style.copy(color = look.quiet, fontSize = style.fontSize * 0.93f)
            }
            Nest(content.nest, gap) {
                around { RichText(content.text, style, Modifier.fillMaxWidth()) }
            }
        }
        is Content.Code ->
            Nest(content.nest, gap) {
                CodeBox(content.isFirst, content.isLast, hasHead = copy != null) {
                    if (content.isFirst) CodeHead(content.info, copy)
                    CodeText(content.text, space(INSIDE))
                }
            }
        is Content.Table -> Nest(content.nest, gap) { around { Table(content, isAsked) } }
        is Content.Rule ->
            Nest(content.nest, gap) { HorizontalDivider(Modifier.padding(vertical = space(0.4f))) }
        else -> {}
    }
}

/** Says what language code is in, and lets the user [copy] it. */
@Composable
private fun CodeHead(info: String, copy: (() -> Unit)?) {
    val padding = Modifier.padding(start = space(INSIDE))
    if (copy != null) {
        Row(padding.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            val fill = Modifier.weight(1f)
            Text(info, fill, style = look.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
            CopyButton("Copy this code", copy)
        }
    } else if (info.isNotEmpty()) {
        Text(info, padding.padding(end = space(INSIDE), bottom = 3.dp), style = look.small)
    }
}

/** For a moment, it shows that it has worked. Before Android 13, nothing else says that. */
@Composable
private fun CopyButton(label: String, copy: () -> Unit) {
    var isCopied by remember { mutableStateOf(false) }
    LaunchedEffect(isCopied) {
        if (isCopied) {
            delay(2_000)
            isCopied = false
        }
    }
    val act = {
        isCopied = true
        copy()
    }
    IconButton(act, Modifier.size(36.dp)) {
        if (isCopied) Picture(Icon.Check, "Copied", size = 17.dp, color = look.accent)
        else Picture(Icon.Copy, label, size = 17.dp)
    }
}

/** Says who has drawn what's below. It can be wrong, so there's a way to the code that it's made of. */
@Composable
private fun Extension(extension: Content.Extension, toggle: () -> Unit) {
    val name = extension.name
    val showsCode = extension.showsCode
    val text =
        when {
            showsCode == true -> "The extension $name can draw this"
            name.isEmpty() -> "From an extension"
            else -> "From the extension $name"
        }
    Row(Modifier.fillMaxWidth().heightIn(min = 36.dp), verticalAlignment = Alignment.CenterVertically) {
        Picture(Icon.Extension, null, size = space(1.1f))
        Spacer(Modifier.width(space(0.5f)))
        Text(text, Modifier.weight(1f), style = look.small)
        if (showsCode != null) {
            TextButton(toggle) { Text(if (showsCode) "Draw it" else "Show the code") }
        }
    }
}

/** How the transcript in Rust writes what stands for an image in a text. */
private const val IMAGE = "Image: "

/** A part of an answer, and the images that it names. If it has no [texts], it only stands for them. */
@Composable
private fun WithImages(
    images: List<Image>,
    texts: List<Rich>,
    row: Int,
    conversation: Conversation,
    content: @Composable () -> Unit,
) {
    if (images.isEmpty()) return content()
    val hasText = texts.any { it.text.isNotEmpty() }
    val view = { index: Int -> conversation.view(row, index) }
    val other = LocalLinks.current
    val open = remember(images, texts, other) { linksToImages(texts, images.size, view, other) }
    Column(Modifier.fillMaxWidth()) {
        if (hasText) CompositionLocalProvider(LocalLinks provides open, content)
        val gap = if (hasText) space(0.6f) else 0.dp
        Album(images, conversation, Modifier.padding(top = gap), view)
    }
}

/**
 * The words for an image lead to it, and not to its file. All other links in these [texts], where
 * [count] images are, go to [other].
 */
fun linksToImages(
    texts: List<Rich>,
    count: Int,
    view: (Int) -> Unit,
    other: (Link) -> Unit,
): (Link) -> Unit {
    val named = texts.flatMap { text -> text.links.filter { text.text.startsWith(IMAGE, it.start) } }
    return { link ->
        val index = named.indexOfFirst { it === link }
        val isImage = index >= 0 && named.size == count && link.address == null
        if (isImage) view(index) else other(link)
    }
}

@Composable
private fun Older(older: Content.Older, tryAgain: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(vertical = space(0.8f)),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        if (older.problem == null) {
            Text("Loading older turns…", style = look.small)
        } else {
            val text = "The older turns couldn't be loaded: ${older.problem}"
            Text(text, style = look.small, textAlign = TextAlign.Center)
            TextButton(tryAgain) { Text("Try again") }
        }
    }
}

@Composable
private fun Prompt(prompt: Content.Prompt, row: Int, conversation: Conversation) {
    val top = if (prompt.isFirst) 14.dp else 0.dp
    val bottom = if (prompt.isLast) 14.dp else 0.dp
    val color = look.surface
    val padding = Modifier.padding(horizontal = space(0.9f))
    Column(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(top, top, bottom, bottom))
            .drawBehind { drawRect(color) }
            .padding(
                top = if (prompt.isFirst) space(0.6f) else 0.dp,
                bottom = if (prompt.isLast) space(0.6f) else 0.dp,
            )
    ) {
        val at = prompt.at?.let { time(it, System.currentTimeMillis()) }
        val head = listOfNotNull(prompt.author, at)
        if (prompt.isFirst && head.isNotEmpty()) {
            Text(head.joinToString(" · "), padding, style = look.small)
        }
        if (prompt.isCode) {
            CodeText(prompt.text, space(0.9f))
        } else if (prompt.text.text.isNotEmpty() || prompt.images.isEmpty()) {
            RichText(prompt.text, look.body, padding)
        }
        if (prompt.images.isNotEmpty()) {
            Album(prompt.images, conversation, padding.padding(vertical = space(0.4f))) {
                conversation.view(row, it)
            }
        }
        if (prompt.attachments.isNotEmpty()) {
            Text("Attached: ${prompt.attachments.joinToString()}", padding, style = look.small)
        }
        prompt.fold?.let { TextButton({ conversation.toggle(row) }) { Text(it) } }
    }
}

/**
 * Puts a block into its lists and quotes. The space above it is inside of what also contains the row
 * before it.
 */
@Composable
private fun Nest(nest: Nested, gap: Dp, depth: Int = 0, content: @Composable () -> Unit) {
    if (depth == nest.shared) {
        Column(Modifier.fillMaxWidth()) {
            Spacer(Modifier.height(gap))
            Level(nest, gap, depth, content)
        }
    } else {
        Level(nest, gap, depth, content)
    }
}

@Composable
private fun Level(nest: Nested, gap: Dp, depth: Int, content: @Composable () -> Unit) {
    when (nest.inside.getOrNull(depth)) {
        null -> content()
        'q' ->
            Box(Modifier.fillMaxWidth().lineBeside(look.border).padding(start = space(0.8f))) {
                Nest(nest, gap, depth + 1, content)
            }
        else ->
            Row(Modifier.fillMaxWidth()) {
                Row(
                    Modifier.width(space(INDENT)).padding(end = space(0.4f)),
                    Arrangement.End,
                    Alignment.CenterVertically,
                ) {
                    val isInnermost = nest.inside.indexOf('l', depth + 1) < 0
                    if (isInnermost) nest.markers.forEach { Marker(it) }
                }
                Box(Modifier.weight(1f)) { Nest(nest, gap, depth + 1, content) }
            }
    }
}

@Composable
private fun Marker(marker: String) {
    val line = Modifier.height(space(25f / 16f))
    when (marker) {
        "[x]" -> Picture(Icon.Done, "Done", line, space(1.1f), look.accent)
        "[ ]" -> Picture(Icon.Task, "Not done", line, space(1.1f))
        else -> Text(marker, style = look.body.copy(color = look.quiet), softWrap = false)
    }
}

/**
 * The box around code. Long code is in several rows, each with a part of the box. If it [has a
 * head][hasHead], that has enough space above it.
 */
@Composable
fun CodeBox(
    isFirst: Boolean,
    isLast: Boolean,
    color: Color = look.surface,
    hasHead: Boolean = false,
    content: @Composable ColumnScope.() -> Unit,
) {
    val space = space(0.5f)
    val above = if (isFirst && !hasHead) space else 0.dp
    Column(
        Modifier.fillMaxWidth()
            .boxed(isFirst, isLast, color, look.border)
            .padding(top = above, bottom = if (isLast) space else 0.dp),
        content = content,
    )
}

@Composable
private fun Table(table: Content.Table, isAsked: Boolean) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val padding = space(0.5f)
        val size = space(1f)
        val room = maxWidth
        val widths =
            remember(table, room, size) { widths(table.columns, room, size, padding * 2, isAsked) }
        val border = look.border
        Column(Modifier.horizontalScroll(rememberScrollState())) {
            table.rows.forEachIndexed { index, row ->
                val isHead = table.hasHead && index == 0
                val weight = if (isHead) FontWeight.SemiBold else null
                Row(
                    Modifier.drawBehind {
                        val end = Offset(this.size.width, this.size.height)
                        val color = border.copy(alpha = if (isHead) 1f else 0.6f)
                        drawLine(color, end.copy(x = 0f), end, 1.dp.toPx())
                    }
                ) {
                    row.forEachIndexed { column, text ->
                        val align =
                            when (table.columns.getOrNull(column)?.side) {
                                1 -> TextAlign.Center
                                2 -> TextAlign.End
                                else -> TextAlign.Start
                            }
                        val style = look.body.copy(fontWeight = weight, textAlign = align)
                        val width = Modifier.width(widths.getOrElse(column) { size * 4 })
                        val cell = width.padding(horizontal = padding, vertical = space(0.3f))
                        RichText(text, style, cell)
                    }
                }
            }
        }
    }
}

/**
 * How wide the columns of a table are. If there isn't enough room, those with much text get more of
 * it. If there isn't even enough for the longest words, the table is wider than the screen, unless
 * it [has to fit][mustFit].
 */
fun widths(
    columns: List<TableColumn>,
    room: Dp,
    size: Dp,
    padding: Dp,
    mustFit: Boolean = false,
): List<Dp> {
    // They're only estimates.
    val least = columns.map { (size * it.least * 1.08f + padding + 2.dp).value }
    val most = columns.map { (size * it.most * 1.08f + padding + 2.dp).value }
    val all = most.sum()
    val longest = least.sum()
    return when {
        all <= room.value -> most
        longest <= room.value -> {
            val share = (room.value - longest) / (all - longest)
            least.zip(most) { from, to -> from + (to - from) * share }
        }
        mustFit -> least.map { it * room.value / longest }
        else -> least.zip(most) { from, to -> maxOf(from, minOf(to, (size * 10).value)) }
    }.map { it.dp }
}

/** Something that the agent did, in one line. A tap shows more of it. */
@Composable
private fun Line(line: Content.Line, toggle: () -> Unit) {
    val look = look
    val what = line.what
    val icon =
        when (what) {
            is Doing.Thought -> Icon.Thought
            is Doing.Group -> Icon.Group
            is Doing.Call -> toolIcon(what.tool)
        }
    val color =
        when (what) {
            is Doing.Thought -> if (what.isOver) look.quiet else look.accent
            is Doing.Group -> if (what.isLive) look.accent else look.quiet
            is Doing.Call -> statusColor(what.status, look)
        }
    val noteColor =
        when {
            what is Doing.Call && what.status == Status.Failed -> look.danger
            what is Doing.Group && what.hasProblem -> look.danger
            what is Doing.Call && what.status == Status.Unclear -> look.warning
            else -> look.quiet
        }
    val isOpen = line.isOpen
    val tap =
        if (isOpen == null) Modifier
        else {
            Modifier.clip(RoundedCornerShape(8.dp))
                .clickable(role = Role.Button, onClick = toggle)
                .semantics { stateDescription = if (isOpen) "Open" else "Closed" }
        }
    Row(
        tap.fillMaxWidth().heightIn(min = 36.dp).padding(vertical = 4.dp),
        Arrangement.spacedBy(space(0.5f)),
        Alignment.CenterVertically,
    ) {
        Picture(icon, null, size = space(1.05f), color = color)
        Column(Modifier.weight(1f)) {
            val style = if (what is Doing.Thought) look.line.copy(color = look.quiet) else look.line
            val title =
                remember(line, look) {
                    val text = line.title.show(look, isCode = false) {}
                    val code = line.code ?: return@remember text
                    buildAnnotatedString {
                        append(text)
                        addStyle(look.mono.toSpanStyle(), code, text.length)
                    }
                }
            val most = if (line.keepsWords) Int.MAX_VALUE else 2
            if (line.keepsEnd) {
                Text(title, style = style, maxLines = 1, overflow = TextOverflow.StartEllipsis)
            } else {
                val lines = if (line.code == null) most else 2
                Text(title, style = style, maxLines = lines, overflow = TextOverflow.Ellipsis)
            }
            if (line.note.isNotEmpty()) {
                val small = look.small.copy(color = noteColor)
                Text(line.note, style = small, maxLines = most, overflow = TextOverflow.Ellipsis)
            }
        }
        // Less than a tenth of a second is as good as no time at all.
        line.took?.takeIf { it >= 100 }?.let { Text(duration(it), style = look.small) }
        line.since?.let { Text(elapsed(it, clock()), style = look.small) }
        isOpen?.let {
            val chevron = if (it) Icon.Open else Icon.Closed
            Picture(chevron, null, size = space(1f), color = look.quiet.copy(alpha = 0.7f))
        }
    }
}

private fun toolIcon(tool: Tool) =
    when (tool) {
        Tool.Command -> Icon.Command
        Tool.Edit -> Icon.Edit
        Tool.Read -> Icon.Read
        Tool.Other -> Icon.Other
    }

private fun statusColor(status: Status, look: Look) =
    when (status) {
        Status.Active -> look.accent
        Status.Failed -> look.danger
        Status.Unclear,
        Status.Asks -> look.warning
        Status.Done,
        Status.Over -> look.quiet
    }

/** A sign, and what belongs to it. The sign is beside the first line. */
@Composable
fun Signed(icon: Icon, color: Color, content: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(space(0.5f))) {
        Picture(icon, null, Modifier.padding(top = space(0.15f)), space(1.1f), color)
        Box(Modifier.weight(1f)) { content() }
    }
}

/** How much is left to see of a change that somebody has taken back. */
private const val UNDONE = 0.45f

/** What's taken back of a file or of a single change, and the button for that. */
@Composable
private fun Undo(undo: Content.Undo, act: (Boolean?) -> Unit) {
    val isInBox = undo.edge != null
    val look = look
    // In a box, it's above the code, and the sign is where it has its own ones.
    val start = if (isInBox) space(0.5f) else 0.dp
    val hasGap = undo.edge?.hasGap == true
    // If it was at the lower edge of the screen, there's no room there for what the host says.
    val view = remember { BringIntoViewRequester() }
    var known by remember { mutableStateOf(undo.problem) }
    LaunchedEffect(undo.problem) {
        if (undo.problem != null && undo.problem != known) view.bringIntoView()
        known = undo.problem
    }
    Column(Modifier.fillMaxWidth().bringIntoViewRequester(view)) {
        if (hasGap || undo.done != null || !undo.asks) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 36.dp).padding(start = start),
                Arrangement.spacedBy(space(0.5f)),
                Alignment.CenterVertically,
            ) {
                if (hasGap) Text("⋯", style = look.mono.copy(color = look.quiet))
                val fill = Modifier.weight(1f)
                if (undo.done != null) RichText(undo.done, look.small, fill)
                else if (isInBox) Spacer(fill)
                if (undo.button != null && !undo.asks) {
                    val name = undo.name ?: undo.button
                    val described = Modifier.semantics { contentDescription = name }
                    TextButton({ act(null) }, described, enabled = !undo.isUnderWay) {
                        Text(undo.button)
                    }
                }
            }
        }
        val problem = undo.problem ?: return@Column
        Box(Modifier.padding(start = start, top = space(0.3f), end = start, bottom = space(0.5f))) {
            Signed(Icon.Warning, look.warning) {
                Column {
                    RichText(problem, look.small)
                    // Their words begin where the text does.
                    if (undo.asks) {
                        val padding = ButtonDefaults.TextButtonContentPadding
                        Row(Modifier.offset(-padding.calculateStartPadding(LocalLayoutDirection.current))) {
                            TextButton({ act(true) }) { Text("Take it back") }
                            TextButton({ act(false) }) { Text("Cancel") }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Remark(remark: Content.Remark) {
    val look = look
    when (remark.sign) {
        Sign.Info -> Signed(Icon.Info, look.quiet) { RichText(remark.text, look.small) }
        Sign.Warning -> Signed(Icon.Warning, look.warning) { RichText(remark.text, look.small) }
        Sign.Want -> Signed(Icon.Other, look.text) { RichText(remark.text, look.body) }
        Sign.Change -> Signed(Icon.Edit, look.text) { RichText(remark.text, look.body) }
        Sign.Quote ->
            Box(Modifier.padding(start = space(1.5f))) {
                val line = Modifier.lineBeside(look.quiet.copy(alpha = 0.4f))
                RichText(remark.text, look.small, line.padding(start = space(0.6f)))
            }
    }
}

@Composable
private fun Failure(failure: Content.Failure, conversation: Conversation) {
    val look = look
    if (failure.way == Forward.Over) {
        val style = look.body.copy(color = look.quiet)
        return Signed(Icon.Cross, look.quiet) { RichText(failure.text, style) }
    }
    val color = look.danger
    Box(
        Modifier.fillMaxWidth()
            .boxed(true, true, color.copy(alpha = 0.06f), color.copy(alpha = 0.5f))
            .padding(space(0.7f))
    ) {
        Signed(Icon.Cross, color) {
            Column {
                RichText(failure.text, look.body)
                if (failure.way == Forward.Resume || failure.way == Forward.SignIn) {
                    val gate = LocalGate.current
                    Outlined(
                        { gate.pass { conversation.resume(failure.turn) } },
                        Modifier.padding(top = space(0.4f)),
                        isEnabled = !failure.isResuming,
                    ) {
                        Text(if (failure.isResuming) "Going on…" else "Try again")
                    }
                }
                failure.problem?.let {
                    Text("That didn't work: $it", style = look.small.copy(color = color))
                }
            }
        }
    }
}

@Composable
private fun Footer(footer: Content.Footer, copy: () -> Unit) {
    val end =
        when (footer.end) {
            End.Done,
            End.Unfinished -> null
            End.Stopped -> "Stopped"
            End.Failed -> "Failed"
            End.Steered -> "Goes on with the next message"
        }
    Row(verticalAlignment = Alignment.CenterVertically) {
        val text = (listOfNotNull(end) + footer.parts).joinToString(" · ")
        Text(text, Modifier.weight(1f, fill = false), style = look.small)
        CopyButton("Copy this answer", copy)
    }
}

@Composable
private fun Working(working: Content.Working) {
    val look = look
    val text =
        when {
            working.asks && working.isViewOnly -> "Waiting for an answer"
            working.asks -> "Waiting for your answer"
            working.isStopping -> "Stopping…"
            else -> working.activity ?: "Working"
        }
    val color = if (working.asks) look.warning else look.accent
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            val dot = Modifier.drawBehind { drawCircle(color, 4.dp.toPx()) }
            Spacer(dot.width(space(1.05f)).height(space(1f)))
            Spacer(Modifier.width(space(0.5f)))
            Text(text, Modifier.weight(1f, fill = false), style = look.small)
            if (working.since != null && !working.asks) {
                Spacer(Modifier.width(space(0.5f)))
                Text(elapsed(working.since, clock()), style = look.small)
            }
        }
        working.problem?.let {
            Text("It couldn't be stopped: $it", style = look.small.copy(color = look.danger))
        }
    }
}
