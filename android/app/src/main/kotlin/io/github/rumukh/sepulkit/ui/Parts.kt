package io.github.rumukh.sepulkit.ui

import android.graphics.Paint
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.IconButton
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.layout.IntrinsicMeasurable
import androidx.compose.ui.layout.IntrinsicMeasureScope
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.LayoutIdParentData
import androidx.compose.ui.layout.Measurable
import androidx.compose.ui.layout.MeasurePolicy
import androidx.compose.ui.layout.MeasureResult
import androidx.compose.ui.layout.MeasureScope
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Content
import io.github.rumukh.sepulkit.Did
import io.github.rumukh.sepulkit.Form
import io.github.rumukh.sepulkit.Image
import io.github.rumukh.sepulkit.Node
import io.github.rumukh.sepulkit.Panel
import io.github.rumukh.sepulkit.Pictures
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Shape
import io.github.rumukh.sepulkit.Style
import io.github.rumukh.sepulkit.Tone
import io.github.rumukh.sepulkit.sourceIn
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/*
 * What extensions draw. They only say what everything is, so it looks as it does elsewhere in the app.
 */

/**
 * Where that is. Only in a [panel], the user can do something with it, and [pass] makes sure that it's
 * them. [view] shows a picture in full size.
 */
class Stage(
    val session: SessionKey,
    val pictures: Pictures,
    val panel: Panel? = null,
    val pass: (() -> Unit) -> Unit = {},
    val view: (Image) -> Unit,
) {
    fun does(what: Did) = pass { panel?.does(what) }
}

/** With something beside it, it should need little space. */
@Composable
fun NodeView(node: Node, stage: Stage, isBeside: Boolean = false) {
    when (node) {
        is Node.Column ->
            Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(space(GAPS[node.gap]))) {
                node.children.forEach { NodeView(it, stage) }
            }
        is Node.Row -> Beside(node, stage)
        is Node.Text -> Copied(stage) { RichText(node.text, style(node)) }
        is Node.Block -> Copied(stage) { BlockView(node.block, space(GAPS[node.gap])) }
        is Node.Code ->
            Copied(stage) {
                CodeBox(isFirst = true, isLast = true) { CodeText(node.text, space(INSIDE)) }
            }
        is Node.Diff ->
            Copied(stage) {
                val diff = remember(node) { Content.Diff(node.text, node.lines, true, true) }
                CodeBox(isFirst = true, isLast = true) { DiffText(diff, space(0.5f)) }
            }
        is Node.Picture -> PictureView(node.image, stage)
        is Node.Drawing -> DrawingView(node)
        is Node.Board -> BoardView(node, does = if (stage.panel == null) null else stage::does)
        is Node.Button -> ButtonView(node, stage)
        is Node.Checkbox -> CheckboxView(node, stage)
        is Node.Select -> SelectView(node, stage)
        is Node.Input -> InputView(node, stage, isBeside)
        is Node.Cells -> CellsView(node, stage)
        is Node.Entry -> {
            val choose = { stage.does(Did.Select(node.list, node.key)) }
            Box(
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .clickable(enabled = stage.panel != null, role = Role.Button, onClick = choose)
                    .heightIn(min = 44.dp)
                    .padding(horizontal = space(0.4f), vertical = space(0.2f)),
                Alignment.CenterStart,
            ) {
                NodeView(node.inside, stage)
            }
        }
        Node.Spacer -> Spacer(Modifier)
        Node.Missing -> Missing()
    }
}

/** Something that isn't there yet. */
@Composable
fun Missing() {
    Box(Modifier.fillMaxWidth().height(space(1.5f)), Alignment.CenterStart) {
        val bar = Modifier.fillMaxWidth(0.5f).height(space(0.5f)).clip(RoundedCornerShape(50))
        Spacer(bar.background(look.surface))
    }
}

/** In a conversation, everything can be copied already. */
@Composable
private fun Copied(stage: Stage, content: @Composable () -> Unit) {
    if (stage.panel == null) content() else SelectionContainer(content = content)
}

@Composable
private fun style(text: Node.Text) =
    when (text.style) {
        Style.Body -> look.line
        Style.Heading -> look.heading(3)
        Style.Small -> look.small
        Style.Code -> look.mono
    }.copy(color = look.tone(text.tone))

// Side by side

/** What happens to something if there's more or less space beside others than it needs. */
enum class Share {
    Fixed,
    /** It can also have more lines. */
    Shrinks,
    Grows,
}

private fun share(node: Node): Share =
    when (node) {
        is Node.Column,
        is Node.Block,
        is Node.Code,
        is Node.Diff,
        is Node.Input,
        is Node.Board,
        Node.Spacer -> Share.Grows
        is Node.Button,
        is Node.Select -> Share.Fixed
        else -> Share.Shrinks
    }

/** Whether the things beside it start at its top, and aren't in the middle. */
private fun isLarge(node: Node): Boolean =
    when (node) {
        is Node.Column,
        is Node.Block,
        is Node.Code,
        is Node.Diff,
        is Node.Picture,
        is Node.Board,
        is Node.Drawing -> true
        is Node.Entry -> isLarge(node.inside)
        else -> false
    }

/** Several buttons can go on in the next line. A text would rather have more lines itself. */
private fun wraps(nodes: List<Node>) =
    nodes.all { it is Node.Button || it is Node.Select || it == Node.Spacer } ||
        nodes.all { it is Node.Checkbox }

/**
 * How wide things beside each other are, if all of them together have this much [room]. Whoever needs
 * less than an equal share of what's there gets that, and long texts have more lines instead.
 */
fun shares(wanted: List<Int>, kinds: List<Share>, room: Int): List<Int> {
    val rest = room - wanted.sum()
    if (rest >= 0) {
        val growing = kinds.count { it == Share.Grows }
        return wanted.zip(kinds) { width, kind ->
            if (kind == Share.Grows) width + rest / growing else width
        }
    }
    val shrinking = wanted.indices.filter { kinds[it] == Share.Shrinks }.sortedBy { wanted[it] }
    var left = max(room - wanted.indices.minus(shrinking.toSet()).sumOf { wanted[it] }, 0)
    val widths = wanted.map { min(it, room) }.toMutableList()
    shrinking.forEachIndexed { index, it ->
        widths[it] = min(wanted[it], left / (shrinking.size - index))
        left -= widths[it]
    }
    return widths
}

@Composable
private fun Beside(row: Node.Row, stage: Stage) {
    val gap = space(GAPS[row.gap])
    if (wraps(row.children)) {
        FlowRow(
            Modifier.fillMaxWidth(),
            Arrangement.spacedBy(gap),
            Arrangement.spacedBy(space(0.2f)),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            for (child in row.children) {
                if (child == Node.Spacer) Spacer(Modifier.weight(1f))
                else NodeView(child, stage, isBeside = true)
            }
        }
        return
    }
    val least = space(6f)
    val isTop = row.children.any(::isLarge)
    val policy = remember(gap, least, isTop) { SideBySide(gap, least, isTop) }
    val content = @Composable {
        for (child in row.children) {
            // The space that others leave is no less for a spacer than for a column.
            val id = if (child == Node.Spacer) Node.Spacer else share(child)
            Box(Modifier.layoutId(id)) { NodeView(child, stage, isBeside = true) }
        }
    }
    Layout(content, Modifier.fillMaxWidth(), policy)
}

/** [least] is for what grows. */
private class SideBySide(private val gap: Dp, private val least: Dp, private val isTop: Boolean) :
    MeasurePolicy {
    private fun id(it: IntrinsicMeasurable) = (it.parentData as? LayoutIdParentData)?.layoutId

    private fun kind(it: IntrinsicMeasurable) = id(it) as? Share ?: Share.Grows

    override fun MeasureScope.measure(
        measurables: List<Measurable>,
        constraints: Constraints,
    ): MeasureResult {
        val between = gap.roundToPx()
        val gaps = between * (measurables.size - 1).coerceAtLeast(0)
        val wanted = measurables.map { wanted(it) }
        val most = if (constraints.hasBoundedWidth) constraints.maxWidth else wanted.sum() + gaps
        val widths = shares(wanted, measurables.map(::kind), max(most - gaps, 0))
        val placed = measurables.zip(widths) { it, width -> it.measure(Constraints(maxWidth = width)) }
        val height = placed.maxOfOrNull { it.height } ?: 0
        return layout(most, height) {
            var x = 0
            for ((it, width) in placed.zip(widths)) {
                it.placeRelative(x, if (isTop) 0 else (height - it.height) / 2)
                x += width + between
            }
        }
    }

    private fun IntrinsicMeasureScope.wanted(it: IntrinsicMeasurable): Int =
        when {
            id(it) == Node.Spacer -> 0
            // Not everything that grows can say how wide it would like to be.
            kind(it) == Share.Grows -> least.roundToPx()
            else -> it.maxIntrinsicWidth(Constraints.Infinity)
        }

    override fun IntrinsicMeasureScope.maxIntrinsicWidth(
        measurables: List<IntrinsicMeasurable>,
        height: Int,
    ) = measurables.sumOf { wanted(it) + gap.roundToPx() }
}

/** The rows of a table are apart, but their cells are below each other. */
@Composable
private fun CellsView(row: Node.Cells, stage: Stage) {
    val padding = space(0.4f)
    val size = space(0.94f)
    val color = look.border.copy(alpha = if (row.isHead) 1f else 0.6f)
    val content = @Composable {
        for (cell in row.cells) {
            Box(Modifier.padding(horizontal = padding, vertical = space(0.25f))) {
                if (cell != null) NodeView(cell, stage, isBeside = true)
            }
        }
    }
    val line =
        Modifier.drawBehind {
            val end = Offset(this.size.width, this.size.height)
            drawLine(color, end.copy(x = 0f), end, 1.dp.toPx())
        }
    Layout(content, Modifier.fillMaxWidth().then(line)) { measurables, constraints ->
        val room = constraints.maxWidth
        val fitting = widths(row.columns, room.toDp(), size, padding * 2, mustFit = true)
        val widths = fitting.map { it.toPx().toInt() }.toMutableList()
        // The column with the longest text gets what's left.
        val longest = row.columns.indices.maxByOrNull { row.columns[it].most }
        if (longest != null) widths[longest] += max(room - widths.sum(), 0)
        val cells =
            measurables.mapIndexed { index, cell ->
                cell.measure(Constraints(maxWidth = widths.getOrElse(index) { 0 }))
            }
        val height = cells.maxOfOrNull { it.height } ?: 0
        layout(room, height) {
            var x = 0
            cells.forEachIndexed { index, cell ->
                val free = widths.getOrElse(index) { 0 } - cell.width
                val side = row.columns.getOrNull(index)?.side ?: 0
                cell.placeRelative(x + free * side / 2, (height - cell.height) / 2)
                x += widths.getOrElse(index) { 0 }
            }
        }
    }
}

// Pictures

/** As large as this if there's enough space, and otherwise smaller, with the same proportions. */
private fun Modifier.scaled(width: Dp, height: Dp): Modifier = layout { measurable, constraints ->
    val across = min(width.toPx(), constraints.maxWidth.toFloat()).coerceAtLeast(1f)
    val down = across * height.toPx() / width.toPx()
    val placed =
        measurable.measure(Constraints.fixed(across.roundToInt(), down.roundToInt().coerceAtLeast(1)))
    layout(placed.width, placed.height) { placed.place(0, 0) }
}

@Composable
private fun PictureView(image: Image, stage: Stage) {
    val (width, height) = image.size ?: return
    val most = LocalWindowInfo.current.containerSize.width.toFloat()
    val space =
        with(LocalDensity.current) {
            val factor = min(most / width.dp.toPx(), 1f)
            val across = (width.dp.toPx() * factor).roundToInt().coerceAtLeast(1)
            IntSize(across, (height.dp.toPx() * factor).roundToInt().coerceAtLeast(1))
        }
    ImageView(
        Pictures.Wish(image.sourceIn(stage.session), space),
        image.name,
        stage.pictures,
        Modifier.scaled(width.dp, height.dp),
        isFramed = false,
    ) {
        stage.view(image)
    }
}

@Composable
private fun DrawingView(drawing: Node.Drawing) {
    val look = look
    val paint = remember { Paint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG) }
    val isPicture =
        Modifier.semantics {
            contentDescription = drawing.label
            role = Role.Image
        }
    Spacer(
        isPicture
            .scaled(drawing.width.dp, drawing.height.dp)
            .graphicsLayer(clip = true)
            .drawBehind {
                val factor = size.width / drawing.width
                for (shape in drawing.shapes) draw(shape, factor, look, paint)
            }
    )
}

/** [factor] is how many pixels are one of the drawing's. */
private fun DrawScope.draw(shape: Shape, factor: Float, look: Look, paint: Paint) {
    val fill = shape.fill?.let(look::paint)
    val stroke = shape.stroke?.let(look::paint).takeIf { shape.strokeWidth > 0 }
    val line = Stroke(shape.strokeWidth * factor, cap = StrokeCap.Round, join = StrokeJoin.Round)
    val ways = listOfNotNull(fill?.let { it to Fill }, stroke?.let { it to line })
    when (val form = shape.form) {
        is Form.Rectangle -> {
            val start = Offset(form.x, form.y) * factor
            val size = Size(form.width, form.height) * factor
            val radius = CornerRadius(form.radius * factor)
            for ((color, way) in ways) drawRoundRect(color, start, size, radius, way)
        }
        is Form.Circle -> {
            val middle = Offset(form.x, form.y) * factor
            for ((color, way) in ways) drawCircle(color, form.radius * factor, middle, style = way)
        }
        is Form.Line -> {
            val path = Path()
            for (index in 0 until form.points.size - 1 step 2) {
                val (x, y) = form.points[index] * factor to form.points[index + 1] * factor
                if (index == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            if (form.isClosed) path.close()
            for ((color, way) in ways) drawPath(path, color, style = way)
        }
        is Form.Text -> {
            paint.color = (fill ?: stroke ?: look.text).toArgb()
            paint.textSize = (form.size * factor).coerceAtLeast(1f)
            val x = form.x * factor - paint.measureText(form.text) * form.side / 2
            drawIntoCanvas { it.nativeCanvas.drawText(form.text, x, form.y * factor, paint) }
        }
    }
}

// Controls

@Composable
private fun ButtonView(button: Node.Button, stage: Stage) {
    val act = { stage.does(Did.Tap(button.id)) }
    val isEnabled = !button.isDisabled && !button.isBusy
    val padding = PaddingValues(horizontal = 14.dp, vertical = 6.dp)
    val content = @Composable {
        Box(contentAlignment = Alignment.Center) {
            val faded = Modifier.alpha(if (button.isBusy) 0.35f else 1f)
            Text(button.label, faded, textAlign = TextAlign.Center)
            // It's as wide as before, so nothing moves below a finger.
            if (button.isBusy) CircularProgressIndicator(Modifier.size(16.dp), look.quiet, 2.dp)
        }
    }
    val busy = if (button.isBusy) Modifier.semantics { stateDescription = "Working" } else Modifier
    when (button.tone) {
        Tone.Accent -> Button(act, busy, isEnabled, contentPadding = padding) { content() }
        Tone.Muted -> {
            val colors = ButtonDefaults.textButtonColors(contentColor = look.quiet)
            TextButton(act, busy, isEnabled, colors = colors, contentPadding = padding) { content() }
        }
        else -> {
            val color = if (button.tone == Tone.Normal) look.text else look.tone(button.tone)
            val border =
                if (button.tone == Tone.Normal) look.quiet.copy(alpha = 0.4f) else color.copy(alpha = 0.6f)
            OutlinedButton(
                act,
                busy,
                isEnabled,
                colors = ButtonDefaults.outlinedButtonColors(contentColor = color),
                border = BorderStroke(1.dp, border),
                contentPadding = padding,
            ) {
                content()
            }
        }
    }
}

@Composable
private fun CheckboxView(checkbox: Node.Checkbox, stage: Stage) {
    Row(
        Modifier.clip(RoundedCornerShape(8.dp))
            .toggleable(checkbox.isChecked, !checkbox.isDisabled, Role.Checkbox) {
                stage.does(Did.Check(checkbox.id, it))
            }
            .heightIn(min = 44.dp)
            .padding(end = 6.dp),
        Arrangement.spacedBy(10.dp),
        Alignment.CenterVertically,
    ) {
        Checkbox(checkbox.isChecked, null, Modifier.padding(4.dp), !checkbox.isDisabled)
        val color = if (checkbox.isDisabled) look.quiet else look.text
        if (checkbox.label.isNotEmpty()) Text(checkbox.label, style = look.line.copy(color = color))
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SelectView(select: Node.Select, stage: Stage) {
    var isOpen by remember(select.id) { mutableStateOf(false) }
    val chosen = select.choices.find { it.value == select.value }?.label ?: select.value
    OutlinedButton(
        { isOpen = true },
        enabled = !select.isDisabled,
        colors = ButtonDefaults.outlinedButtonColors(contentColor = look.text),
        border = BorderStroke(1.dp, look.quiet.copy(alpha = 0.4f)),
        contentPadding = PaddingValues(start = 14.dp, end = 8.dp, top = 6.dp, bottom = 6.dp),
    ) {
        val text = listOf(select.label, chosen).filter { it.isNotEmpty() }.joinToString(": ")
        Text(text, Modifier.weight(1f, fill = false), maxLines = 2, overflow = TextOverflow.Ellipsis)
        Picture(Icon.Open, null, Modifier.padding(start = 4.dp), 18.dp)
    }
    if (isOpen) {
        ModalBottomSheet({ isOpen = false }, containerColor = look.background) {
            Choices(select) {
                isOpen = false
                if (it != select.value) stage.does(Did.Choose(select.id, it))
            }
        }
    }
}

@Composable
fun Choices(select: Node.Select, choose: (String) -> Unit) {
    Column(Modifier.navigationBarsPadding().padding(bottom = 8.dp)) {
        if (select.label.isNotEmpty()) {
            val place = Modifier.padding(horizontal = 20.dp, vertical = 6.dp).semantics { heading() }
            Text(select.label, place, style = look.line.copy(fontWeight = FontWeight.SemiBold))
        }
        LazyColumn {
            items(select.choices) { choice ->
                val isChosen = choice.value == select.value
                val act = { choose(choice.value) }
                Row(
                    Modifier.fillMaxWidth()
                        .selectable(isChosen, role = Role.RadioButton, onClick = act)
                        .heightIn(min = 48.dp)
                        .padding(horizontal = 20.dp, vertical = 4.dp),
                    Arrangement.spacedBy(14.dp),
                    Alignment.CenterVertically,
                ) {
                    RadioButton(isChosen, onClick = null)
                    Text(choice.label, style = look.line)
                }
            }
        }
    }
}

@Composable
private fun InputView(input: Node.Input, stage: Stage, isBeside: Boolean) {
    val writing = stage.panel?.writing(input.id) ?: return
    LaunchedEffect(writing) {
        snapshotFlow { writing.text.text.toString() }.collect { writing.tell() }
    }
    val touches = remember { MutableInteractionSource() }
    val isFocused by touches.collectIsFocusedAsState()
    val shape = RoundedCornerShape(10.dp)
    val color = if (isFocused) look.accent else look.quiet.copy(alpha = 0.4f)
    val submit = { stage.pass(writing::submit) }
    // If there's no room for the label, it stands in the field.
    val hint = input.placeholder ?: input.label.takeIf { isBeside }.orEmpty()
    Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(2.dp)) {
        if (!isBeside && input.label.isNotEmpty()) {
            // The field says it, too.
            Text(input.label, Modifier.clearAndSetSemantics {}, style = look.small)
        }
        Row(
            Modifier.fillMaxWidth()
                .border(1.dp, color, shape)
                .background(if (input.isDisabled) look.background else look.surface, shape),
            verticalAlignment = Alignment.Bottom,
        ) {
            BasicTextField(
                writing.text,
                Modifier.weight(1f)
                    .heightIn(min = 44.dp)
                    .padding(horizontal = 12.dp, vertical = 9.dp)
                    .semantics { contentDescription = input.label },
                enabled = !input.isDisabled,
                textStyle = look.body.copy(color = if (input.isDisabled) look.quiet else look.text),
                keyboardOptions =
                    KeyboardOptions(imeAction = if (input.hasLines) ImeAction.Default else ImeAction.Send),
                onKeyboardAction = { submit() },
                lineLimits =
                    if (input.hasLines) TextFieldLineLimits.MultiLine(3, 12)
                    else TextFieldLineLimits.SingleLine,
                cursorBrush = SolidColor(look.accent),
                interactionSource = touches,
                decorator = { field ->
                    Box {
                        if (writing.text.text.isEmpty()) {
                            Text(hint, style = look.body.copy(color = look.quiet), maxLines = 2)
                        }
                        field()
                    }
                },
            )
            // There, the keyboard's own key makes a new line.
            if (input.hasLines && isFocused) {
                IconButton(submit) { Picture(Icon.Up, "Done", size = 20.dp, color = look.accent) }
            }
        }
    }
}
