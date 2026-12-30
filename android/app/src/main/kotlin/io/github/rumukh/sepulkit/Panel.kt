package io.github.rumukh.sepulkit

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.selectAll
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.math.max

/** What a screen knows about a panel of an extension, from when the user opens it until they leave. */
@Stable
class Panel(val key: PanelKey, val pictures: Pictures, private val send: (Order) -> Unit) {
    /** Null until Rust has said something about it. */
    var state: PanelState? by mutableStateOf(null)
        private set

    var rows: Pieces by mutableStateOf(Pieces(emptyList()))
        private set

    private val fields = HashMap<String, Writing>()

    /** The picture that the user looks at in full size. */
    var viewed: Viewed? by mutableStateOf(null)

    fun take(new: PanelState) {
        for ((id, field) in new.fields) writing(id).take(field)
        rows = Pieces(new.rows.orEmpty(), rows)
        state = new
    }

    /** Nothing of what the extension has drawn stays. */
    fun clear() {
        rows = Pieces(emptyList())
        state = null
        viewed = null
    }

    fun view(image: Image) {
        viewed = Viewed(image, key.session)
    }

    fun does(what: Did) = send(Order.InPanel(key, what))

    /** A field, and what's in it. */
    fun writing(id: String): Writing = fields.getOrPut(id) { Writing(id, ::does) }
}

/** A field in a panel, and what the user writes there. The extension may want something else in it. */
class Writing(private val id: String, private val does: (Did) -> Unit) {
    val text = TextFieldState()

    private var version = 0

    /** Of the last thing that the user has written. */
    private var number = 0

    /** What Rust knows. */
    private var told = ""

    fun take(field: Field) {
        val isNew = field.version != version
        version = field.version
        // Whoever has written more in the meantime keeps that. The extension hears about it, too.
        val hasMore = field.seen < number || text.text.toString() != told
        number = max(number, field.seen)
        if (!isNew || hasMore) return
        told = field.text
        if (text.text.toString() != field.text) text.setTextAndPlaceCursorAtEnd(field.text)
        if (field.isSelected) text.edit { selectAll() }
    }

    /** Tells the extension what's there now. */
    fun tell() {
        val now = text.text.toString()
        if (now != told) {
            told = now
            does(Did.Write(id, now, ++number))
        }
    }

    /** The user is done with it. */
    fun submit() {
        told = text.text.toString()
        does(Did.Submit(id, told, ++number))
    }
}

/**
 * The rows of a panel. There can be thousands that aren't there yet, and nobody has to count those one
 * by one.
 */
class Pieces(private val pieces: List<Piece>, old: Pieces? = null) {
    /** Where each piece starts. */
    private val starts = pieces.runningFold(0) { start, piece -> start + piece.size() }

    val size = starts.last()

    /** What was there before and is the same doesn't have to be drawn again. */
    private val items: Map<Int, Item>

    init {
        val all = pieces.filterIsInstance<Piece.Rows>().flatMap { it.rows }
        items = all.associateBy({ it.id }) { old?.items?.get(it.id)?.takeIf(it::equals) ?: it }
    }

    /** Null if it isn't there yet. */
    operator fun get(index: Int): Item? {
        val found = starts.binarySearch(index)
        // An empty piece starts where the next one does.
        var piece = if (found >= 0) found else -found - 2
        while (piece < pieces.lastIndex && starts[piece + 1] <= index) piece++
        val rows = pieces.getOrNull(piece) as? Piece.Rows ?: return null
        return rows.rows.getOrNull(index - starts[piece])?.let { items.getValue(it.id) }
    }

    private fun Piece.size() =
        when (this) {
            is Piece.Rows -> rows.size
            is Piece.Missing -> count
        }
}
