package io.github.rumukh.sepulkit.ui

import android.graphics.Paint
import android.graphics.Typeface
import android.text.StaticLayout
import android.text.TextPaint
import android.text.TextUtils
import android.view.accessibility.AccessibilityManager
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.rumukh.sepulkit.Cell
import io.github.rumukh.sepulkit.Did
import io.github.rumukh.sepulkit.Lines
import io.github.rumukh.sepulkit.Node
import io.github.rumukh.sepulkit.Tone
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/*
 * Boards of extensions, such as games, calendars and heatmaps. How large everything in them is follows
 * the same rules as in the desktop app, see `board/grid.rs` and `board/letters.rs`. All of a board is
 * one picture, so hundreds of cells need hardly more time than one.
 */

/** Cells aren't wider than this, as a multiple of the text's size. */
private const val LARGEST = 4.5f

/** The distance between two lines of a text, as a multiple of its size. */
private const val LINE = 1.2f

/** Smaller than this, as a multiple of the text's size, nobody can read it. Phones are held closer. */
private const val SMALLEST = 0.62f

/** With more cells than this, TalkBack only hears what the board is. */
private const val MOST_CELLS = 900

/** A cell, from the top and from the left. */
data class At(val row: Int, val column: Int)

/**
 * Where the cells of a board are, in pixels. [left] and [top] are the space for labels, and [thin] is
 * how thick a thin line is. All of it is whole, so that all cells are equal and all lines are sharp.
 */
class Grid(
    val board: Node.Board,
    width: Float,
    val left: Float,
    val top: Float,
    largest: Float,
    thin: Float,
) {
    val line = if (board.lines == Lines.Thin) whole(thin) else 0f
    val gap: Float

    /** The space between groups if there's no line to tell them apart. */
    private val extra: Float

    /** How wide and high a cell is, with its line or its gap. */
    val across: Float
    val down: Float

    init {
        val columns = board.columns
        val space = width - left - line
        val hasGaps = board.lines == Lines.Gaps
        val usual = min(space / columns, largest)
        gap = if (hasGaps) whole((usual * 0.09f).coerceIn(thin, thin * 4)) else 0f
        extra = if (hasGaps && board.groups != null) gap * 2 else 0f
        val breaks = board.groups?.let { (columns - 1) / it[1] } ?: 0
        across = whole(min((space + gap - extra * breaks) / columns, largest))
        down = whole(across * board.height)
    }

    private fun whole(length: Float) = floor(length + 0.01f).coerceAtLeast(1f)

    /** Where a column starts, with its line. */
    fun x(column: Int) =
        left + column * across + (board.groups?.let { column / it[1] } ?: 0) * extra

    fun y(row: Int) = top + row * down + (board.groups?.let { row / it[0] } ?: 0) * extra

    val right = x(board.columns - 1) + across - gap + line
    val bottom = y(board.rows - 1) + down - gap + line

    fun inside(row: Int, column: Int): Rect {
        val start = Offset(x(column) + line, y(row) + line)
        val around = line + gap
        return Rect(start, Size(max(across - around, 1f), max(down - around, 1f)))
    }

    /** The cell at a point. */
    fun at(point: Offset): At? {
        if (point.x < left || point.y < top || point.x >= right || point.y >= bottom) return null
        // Space between groups moves everything after it, so these can be too far.
        var column = ((point.x - left) / across).toInt().coerceAtMost(board.columns - 1)
        while (column > 0 && x(column) > point.x) column--
        var row = ((point.y - top) / down).toInt().coerceAtMost(board.rows - 1)
        while (row > 0 && y(row) > point.y) row--
        return At(row, column)
    }
}

/** Writes on boards, and knows how wide that is. [base] is the size of the text around them. */
private class Pen(val look: Look, val base: Float, val thin: Float) {
    private val paints = List(2) { bold ->
        TextPaint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply {
            typeface = if (bold == 1) Typeface.DEFAULT_BOLD else Typeface.DEFAULT
        }
    }

    /** How high capital letters are, as a multiple of their size. */
    private val cap: Float

    init {
        val bounds = android.graphics.Rect()
        paint(REFERENCE, false).getTextBounds("H", 0, 1, bounds)
        val measured = bounds.height() / REFERENCE
        cap = if (measured in 0.4f..1f) measured else 0.7f
    }

    fun paint(size: Float, isBold: Boolean, color: Color = look.text): TextPaint =
        paints[if (isBold) 1 else 0].apply {
            textSize = size
            this.color = color.toArgb()
        }

    /** As a multiple of its size. */
    fun width(text: String, isBold: Boolean = false) =
        paint(REFERENCE, isBold).measureText(text) / REFERENCE

    /** [share] is how much of the text is to the left of [x], and [y] is in the middle of its height. */
    fun DrawScope.write(
        text: String,
        x: Float,
        y: Float,
        share: Float,
        size: Float,
        color: Color,
        isBold: Boolean = false,
    ) = drawIntoCanvas {
        val paint = paint(size, isBold, color)
        val start = x - paint.measureText(text) * share
        it.nativeCanvas.drawText(text, start, y + size * cap / 2, paint)
    }

    private companion object {
        const val REFERENCE = 100f
    }
}

/** The space beside and above the cells of a board. */
private fun labelSpace(board: Node.Board, width: Float, pen: Pen): Pair<Float, Float> {
    val size = pen.base * 0.8f
    val widest = (board.rowLabels.maxOfOrNull { pen.width(it) } ?: 0f) * size
    val left = if (widest > 0) ceil(widest + size * 0.4f) else 0f
    val top = if (board.columnLabels.any { it.isNotEmpty() }) ceil(size * 1.5f) else 0f
    return min(left, floor(width * 0.4f)) to top
}

/**
 * What texts consist of. All that are alike have the same size, because different ones beside each
 * other would look bad.
 */
private enum class Letters {
    /** Such as the pieces of a game. */
    Signs,
    One,
    /** A number, or two letters. */
    Few,
    Words;

    companion object {
        fun of(text: String): Letters {
            if ('\n' in text) return Words
            val all = text.codePoints().toArray()
            return when {
                all.all { it > 127 && !Character.isLetterOrDigit(it) } -> Signs
                all.size == 1 -> One
                all.size == 2 || all.size <= 5 && all.none(Character::isAlphabetic) -> Few
                else -> Words
            }
        }
    }
}

/** What all cells of a kind have. */
private class Kind(
    val cell: Cell,
    val fill: Color?,
    val color: Color,
    val quiet: Color,
    val letters: Letters?,
    /** The space above its text. */
    val above: Float,
) {
    var size = 0f

    /** Its text, if that needs more than one line. */
    var lines: StaticLayout? = null
}

/** A board, ready to be drawn. */
private class Painted(private val grid: Grid, private val pen: Pen) {
    private val board = grid.board
    private val look = pen.look
    private val space = grid.inside(0, 0).size
    private val corner = (space.height * 0.29f).coerceIn(pen.thin * 6.5f, max(pen.base * 0.75f, pen.thin * 6.5f))
    private val notes = noteSize()
    private val kinds = board.kinds.map(::kind)

    init {
        // Letters and numbers beside each other are alike, too.
        val alike = { it: Kind -> if (it.letters == Letters.One) Letters.Few else it.letters }
        val sizes = kinds.filter { it.letters != null }.groupBy(alike)
        for ((letters, all) in sizes) {
            val size = all.minOf(::most)
            for (kind in all) {
                val oneLine = (space.height - kind.above) * 0.94f / LINE
                val isLong = letters == Letters.Words
                kind.size = if (isLong) min(max(size, pen.base * SMALLEST), oneLine) else size
                if (isLong) kind.lines = lines(kind)
            }
        }
    }

    private fun kind(cell: Cell): Kind {
        val fill = cell.fill?.let { look.paint(it) }?.let { it.copy(it.alpha * cell.strength) }
        val below = fill?.compositeOver(look.background) ?: look.background
        val own = cell.color?.let { look.paint(it) }
        val letters = cell.text.takeIf { it.isNotEmpty() }?.let(Letters::of)
        val above =
            when {
                cell.corner.isEmpty() -> 0f
                // It can have more than one line, and the first one would touch the corner.
                letters == Letters.Words -> corner * 1.05f
                else -> corner * 0.55f
            }
        val color = own ?: readable(look.text, below, 7f)
        return Kind(cell, fill, color, own ?: readable(look.quiet, below, 3.5f), letters, above)
    }

    /** The largest size with which its text fits and looks good. */
    private fun most(kind: Kind): Float {
        val lines = kind.cell.text.split('\n')
        val height = space.height - kind.above
        // In small cells, letters need all the space that there is.
        val short = max(height * 0.62f, min(height * 0.9f, pen.thin * 9))
        val byHeight =
            when (kind.letters) {
                Letters.Signs -> min(height * 0.8f, pen.base * 4)
                Letters.One -> min(short, pen.base * 2.2f)
                Letters.Few -> min(short, pen.base * 1.45f)
                else -> min(height * 0.94f / (lines.size * LINE), pen.base * 1.2f)
            }
        val width = lines.maxOf { pen.width(it, kind.cell.isBold) }
        return min(byHeight, space.width * 0.88f / max(width, 0.01f))
    }

    private fun lines(kind: Kind): StaticLayout {
        val text = kind.cell.text
        // It's drawn later, and by then the pen writes something else.
        val paint = TextPaint(pen.paint(kind.size, kind.cell.isBold, kind.color))
        val most = ((space.height - kind.above) / (kind.size * LINE)).toInt().coerceAtLeast(1)
        val metrics = paint.fontMetrics
        val usual = metrics.descent - metrics.ascent
        val width = (space.width * 0.95f).toInt().coerceAtLeast(1)
        return StaticLayout.Builder.obtain(text, 0, text.length, paint, width)
            .setAlignment(android.text.Layout.Alignment.ALIGN_CENTER)
            .setIncludePad(false)
            .setLineSpacing(kind.size * LINE - usual, 1f)
            .setMaxLines(most)
            .setEllipsize(TextUtils.TruncateAt.END)
            .build()
    }

    /** How large notes are, so that all of them fit beside each other. */
    private fun noteSize(): Float {
        val longest = board.kinds.maxOfOrNull { kind -> kind.notes.maxOfOrNull { it.length } ?: 0 } ?: 0
        if (longest == 0) return 0f
        val byHeight = space.height / 3 * 0.86f
        val byWidth = space.width / 3 * 0.92f / pen.width("0".repeat(min(longest, 12)))
        return min(min(byHeight, byWidth), pen.base * 0.9f)
    }

    private fun kindAt(row: Int, column: Int) =
        board.cells.getOrNull(row * board.columns + column)?.let(kinds::getOrNull)

    private val radius =
        if (board.lines == Lines.Gaps) min(min(grid.across, grid.down) * 0.14f, pen.thin * 6) else 0f

    /** [pressed] is where a finger is. */
    fun DrawScope.draw(pressed: At?) {
        fills()
        lines()
        val round = CornerRadius(radius)
        if (pressed != null) {
            val cell = grid.inside(pressed.row, pressed.column)
            drawRoundRect(look.text.copy(alpha = 0.12f), cell.topLeft, cell.size, round)
        }
        val (row, column) = board.cursor ?: listOf(-1, -1)
        if (row in 0 until board.rows && column in 0 until board.columns) {
            val width = (min(space.width, space.height) / 8).coerceIn(pen.thin, pen.thin * 2)
            val cell = grid.inside(row, column)
            // Without the second one, nobody would see it on a cell with the same colour.
            ring(cell, width + pen.thin, look.background.copy(alpha = 0.55f), round)
            ring(cell, width, look.accent, round)
        }
        labels()
        for (row in 0 until board.rows) {
            for (column in 0 until board.columns) {
                val kind = kindAt(row, column) ?: continue
                inside(kind, grid.inside(row, column))
            }
        }
    }

    private fun DrawScope.ring(cell: Rect, width: Float, color: Color, round: CornerRadius) {
        val inner = cell.deflate(width / 2)
        drawRoundRect(color, inner.topLeft, inner.size, round, Stroke(width))
    }

    private fun DrawScope.fills() {
        for (row in 0 until board.rows) {
            var column = 0
            while (column < board.columns) {
                val fill = kindAt(row, column)?.fill
                val start = column++
                if (board.lines == Lines.Gaps) {
                    val cell = grid.inside(row, start)
                    val color = fill ?: look.text.copy(alpha = 0.06f)
                    drawRoundRect(color, cell.topLeft, cell.size, CornerRadius(radius))
                    continue
                }
                // Neighbours with the same colour are one rectangle, so nobody sees where they meet.
                while (column < board.columns && kindAt(row, column)?.fill == fill) column++
                if (fill != null) {
                    val width = grid.x(column - 1) + grid.across - grid.x(start)
                    drawRect(fill, Offset(grid.x(start), grid.y(row)), Size(width, grid.down))
                }
            }
        }
    }

    private fun DrawScope.lines() {
        val size = Size(grid.right - grid.left, grid.bottom - grid.top)
        val across = { y: Float, width: Float, color: Color ->
            drawRect(color, Offset(grid.left, y), Size(size.width, width))
        }
        val down = { x: Float, width: Float, color: Color ->
            drawRect(color, Offset(x, grid.top), Size(width, size.height))
        }
        if (grid.line > 0) {
            // It can be seen on every colour like that.
            val color = look.text.copy(alpha = 0.17f)
            for (row in 0..board.rows) across(grid.top + row * grid.down, grid.line, color)
            for (column in 0..board.columns) down(grid.left + column * grid.across, grid.line, color)
        }
        val (rows, columns) = board.groups?.takeIf { grid.gap == 0f } ?: return
        val strong = max(grid.line, 1f) * 2
        val color = look.text.copy(alpha = 0.6f).compositeOver(look.background)
        for (row in (0 until board.rows step rows) + board.rows) {
            // The last one is inside of the board, too.
            across(min(grid.top + row * grid.down, grid.bottom - strong), strong, color)
        }
        for (column in (0 until board.columns step columns) + board.columns) {
            down(min(grid.left + column * grid.across, grid.right - strong), strong, color)
        }
    }

    private fun DrawScope.inside(kind: Kind, area: Rect) =
        with(pen) {
            val cell = kind.cell
            val middle = area.top + (kind.above + area.height) / 2
            val lines = kind.lines
            if (lines != null) {
                val x = area.center.x - lines.width / 2f
                drawIntoCanvas { canvas ->
                    canvas.nativeCanvas.save()
                    canvas.nativeCanvas.translate(x, middle - lines.height / 2f)
                    lines.draw(canvas.nativeCanvas)
                    canvas.nativeCanvas.restore()
                }
            } else if (cell.text.isNotEmpty()) {
                write(cell.text, area.center.x, middle, 0.5f, kind.size, kind.color, cell.isBold)
            } else if (notes >= pen.thin * 4) {
                // Smaller than this, they'd be only dots.
                cell.notes.forEachIndexed { index, note ->
                    val third = { length: Float, at: Int -> length * (0.03f + 0.94f * (at + 0.5f) / 3) }
                    val x = area.left + third(area.width, index % 3)
                    val y = area.top + third(area.height, index / 3)
                    write(note, x, y, 0.5f, notes, kind.quiet, cell.isBold)
                }
            }
            if (cell.corner.isNotEmpty()) {
                val y = area.top + corner * 0.65f
                write(cell.corner, area.left + corner * 0.3f, y, 0f, corner, kind.quiet)
            }
        }

    private fun DrawScope.labels() =
        with(pen) {
            val size = base * 0.8f
            val fitting = { label: String, space: Float ->
                val fits = TextUtils.ellipsize(label, paint(size, false), space, TextUtils.TruncateAt.END)
                fits.toString().takeIf { it == label || it.length > 2 }
            }
            val end = grid.left - size * 0.4f
            var free = Float.NEGATIVE_INFINITY
            board.rowLabels.forEachIndexed { row, label ->
                val middle = grid.y(row) + (grid.down - grid.gap + grid.line) / 2
                // In a low row, a label needs the space of its neighbours.
                if (label.isEmpty() || middle - size / 2 < free) return@forEachIndexed
                free = middle + size / 2
                fitting(label, end)?.let { write(it, end, middle, 1f, size, look.quiet) }
            }
            val all = board.columnLabels
            val isNarrow = all.all { width(it) * size <= grid.across }
            val middle = grid.top / 2 - size * 0.08f
            all.forEachIndexed { column, label ->
                if (label.isEmpty()) return@forEachIndexed
                val start = grid.x(column)
                if (isNarrow) {
                    val x = start + (grid.across - grid.gap + grid.line) / 2
                    return@forEachIndexed write(label, x, middle, 0.5f, size, look.quiet)
                }
                // A long one goes on where the next ones are empty.
                val next = (column + 1 until all.size).firstOrNull { all[it].isNotEmpty() }
                val stop = next?.let { grid.x(it) - size * 0.3f } ?: grid.right
                fitting(label, stop - start)?.let { write(it, start, middle, 0f, size, look.quiet) }
            }
        }
}

/** How well two colours can be told apart, from 1 to 21. */
private fun contrast(one: Color, other: Color): Float {
    val (first, second) = one.luminance() to other.luminance()
    return (max(first, second) + 0.05f) / (min(first, second) + 0.05f)
}

/**
 * The colour of a text, or black or white if that's easier to read. On a strong colour, white is,
 * although the numbers say something else.
 */
fun readable(color: Color, below: Color, enough: Float): Color {
    val own = contrast(color, below)
    val white = contrast(Color.White, below)
    return when {
        own >= enough -> color
        white >= 3.2f && white > own * 0.5f -> Color.White
        contrast(Color.Black, below) > own -> Color.Black
        else -> color
    }
}

fun Look.tone(tone: Tone): Color =
    when (tone) {
        Tone.Normal -> text
        Tone.Muted -> quiet
        Tone.Accent -> accent
        Tone.Good -> good
        Tone.Warning -> warning
        Tone.Bad -> danger
    }

/** A colour of an extension: the name of a tone, or such as `#ff8800ff`. */
fun Look.paint(name: String): Color {
    val number = name.removePrefix("#").takeIf { it != name }?.toLongOrNull(16)
    if (number == null) {
        return tone(Tone.entries.find { it.name.equals(name, ignoreCase = true) } ?: Tone.Normal)
    }
    val part = { shift: Int -> (number shr shift and 0xff).toInt() }
    return Color(part(24), part(16), part(8), part(0))
}

/** What somebody hears of a cell who can't see it. */
fun spoken(board: Node.Board, at: At): String {
    val cell = board.kinds.getOrNull(board.cells[at.row * board.columns + at.column]) ?: Cell()
    val notes = cell.notes.filter { it.isNotEmpty() }.joinToString(" ")
    val words = listOf(cell.corner, cell.text.replace('\n', ' '), notes, cell.title)
    val what = words.filter { it.isNotEmpty() }.joinToString().ifEmpty { "empty" }
    return "Row ${at.row + 1}, column ${at.column + 1}: $what"
}

/** Only in a panel, something can happen after a tap: then [does] isn't null. */
@Composable
fun BoardView(board: Node.Board, modifier: Modifier = Modifier, does: ((Did) -> Unit)? = null) {
    if (board.rows == 0 || board.columns == 0) return
    val look = look
    val density = LocalDensity.current
    val pen =
        remember(look, density) { with(density) { Pen(look, 16.sp.toPx(), 1.dp.toPx()) } }
    val gridFor =
        remember(board, pen) {
            { width: Float ->
                val (left, top) = labelSpace(board, width, pen)
                Grid(board, width, left, top, pen.base * LARGEST, pen.thin)
            }
        }
    // It depends on the width, so only the layout knows it.
    var grid by remember(gridFor) { mutableStateOf<Grid?>(null) }
    var pressed by remember { mutableStateOf<At?>(null) }
    var touched by remember(board.id) { mutableStateOf<At?>(null) }
    val haptics = LocalHapticFeedback.current
    val now by rememberUpdatedState(board to does)
    val touch = { at: At, isLong: Boolean ->
        val (it, act) = now
        touched = at
        if (act != null && if (isLong) it.canHold else it.canTap) {
            act(Did.Cell(it.id, at.row, at.column, isLong))
        }
    }
    val hasTitles = remember(board) { board.kinds.any { it.title.isNotEmpty() } }
    val isTouchable = hasTitles || does != null && (board.canTap || board.canHold)
    val gestures =
        Modifier.pointerInput(gridFor, board.canHold) {
            detectTapGestures(
                onPress = {
                    pressed = grid?.at(it)
                    tryAwaitRelease()
                    pressed = null
                },
                onLongPress =
                    if (!board.canHold) null
                    else {
                        { point ->
                            grid?.at(point)?.let {
                                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                touch(it, true)
                            }
                        }
                    },
                onTap = { point -> grid?.at(point)?.let { touch(it, false) } },
            )
        }
    Column(modifier) {
        val sized =
            Modifier.layout { measurable, constraints ->
                val largest = pen.base * LARGEST * (board.columns + 1)
                val width = if (constraints.hasBoundedWidth) constraints.maxWidth.toFloat() else largest
                val fitting = gridFor(width)
                grid = fitting
                val size = Constraints.fixed(ceil(fitting.right).toInt(), ceil(fitting.bottom).toInt())
                val placed = measurable.measure(size)
                layout(placed.width, placed.height) { placed.place(0, 0) }
            }
        Box(sized.semantics { contentDescription = board.label }) {
            Spacer(
                Modifier.matchParentSize()
                    .then(if (isTouchable) gestures else Modifier)
                    // While the view moves, nothing in here has to be drawn again.
                    .graphicsLayer()
                    .drawWithCache {
                        val painted = grid?.let { Painted(it, pen) }
                        onDrawBehind { painted?.run { draw(pressed) } }
                    }
            )
            val isExplored = isExplored() && does != null && board.cells.size <= MOST_CELLS
            grid?.takeIf { isExplored }?.let { Explored(it, touch) }
        }
        // Whoever has no mouse taps on a cell to know more about it.
        if (hasTitles) {
            val title = touched?.let { at ->
                val index = at.row * board.columns + at.column
                board.cells.getOrNull(index)?.let(board.kinds::getOrNull)?.title
            }
            Text(title.orEmpty(), style = look.small, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** The cells one by one, for TalkBack. */
@Composable
private fun Explored(grid: Grid, touch: (At, Boolean) -> Unit) {
    val board = grid.board
    val all = (0 until board.rows).flatMap { row -> (0 until board.columns).map { At(row, it) } }
    val content = @Composable {
        for (at in all) {
            val cell =
                Modifier.semantics {
                    contentDescription = spoken(board, at)
                    if (board.canTap) {
                        onClick {
                            touch(at, false)
                            true
                        }
                    }
                    if (board.canHold) {
                        onLongClick {
                            touch(at, true)
                            true
                        }
                    }
                }
            Spacer(cell)
        }
    }
    Layout(content) { measurables, constraints ->
        val places = all.map { grid.inside(it.row, it.column) }
        val cells =
            measurables.zip(places) { cell, place ->
                cell.measure(Constraints.fixed(place.width.toInt(), place.height.toInt()))
            }
        layout(constraints.maxWidth, constraints.maxHeight) {
            for ((cell, place) in cells.zip(places)) {
                cell.place(place.left.roundToInt(), place.top.roundToInt())
            }
        }
    }
}

/** Whether somebody finds out with their fingers what's on the screen, as with TalkBack. */
@Composable
private fun isExplored(): Boolean {
    val manager = LocalContext.current.getSystemService(AccessibilityManager::class.java)
    var isOn by remember { mutableStateOf(manager.isTouchExplorationEnabled) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { isOn = it }
        manager.addTouchExplorationStateChangeListener(listener)
        onDispose { manager.removeTouchExplorationStateChangeListener(listener) }
    }
    return isOn
}
