package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.ui.At
import io.github.rumukh.sepulkit.ui.BoardView
import io.github.rumukh.sepulkit.ui.Grid
import io.github.rumukh.sepulkit.ui.KeyReader
import io.github.rumukh.sepulkit.ui.Share
import io.github.rumukh.sepulkit.ui.Theme
import io.github.rumukh.sepulkit.ui.readable
import io.github.rumukh.sepulkit.ui.shares
import io.github.rumukh.sepulkit.ui.spoken
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class)
class PanelTest {
    @get:Rule val compose = createComposeRule()

    private val done = mutableListOf<Did>()

    private fun writing() = Writing("name", done::add)

    private fun Writing.write(new: String) {
        text.setTextAndPlaceCursorAtEnd(new)
        tell()
    }

    @Test
    fun `whoever writes on keeps what they have written`() {
        val name = writing()
        name.take(Field("Ada", version = 1, seen = 0))
        assertEquals("Ada", name.text.text.toString())
        name.tell()
        assertEquals("nothing is new", emptyList<Did>(), done)

        name.write("Ada1")
        name.write("Ada12")
        assertEquals(Did.Write("name", "Ada12", 2), done.last())
        // The extension takes the digits away, but it doesn't know the last one yet.
        name.take(Field("Ada", version = 2, seen = 1))
        assertEquals("Ada12", name.text.text.toString())
        name.take(Field("Ada", version = 3, seen = 2))
        assertEquals("Ada", name.text.text.toString())

        // The same thing once more isn't news, whatever is there by now.
        name.write("Adam")
        name.take(Field("Ada", version = 3, seen = 3))
        assertEquals("Adam", name.text.text.toString())
    }

    @Test
    fun `the first thing that somebody writes counts, also after they were away`() {
        // Rust has kept the panel, and this is a new one.
        val name = writing()
        name.take(Field("Ada", version = 4, seen = 17))
        name.write("Adam")
        assertEquals(Did.Write("name", "Adam", 18), done.single())
    }

    @Test
    fun `after something was sent, the next one takes its place`() {
        val name = writing()
        name.text.setTextAndPlaceCursorAtEnd("milk")
        name.submit()
        assertEquals(Did.Submit("name", "milk", 1), done.single())
        name.take(Field("milk", version = 1, seen = 1, isSelected = true))
        assertEquals(TextRange(0, 4), name.text.selection)
    }

    private fun row(id: Int, text: String) =
        Item(id, gap = 0, content = Content.Caption(Rich(text)))

    @Test
    fun `rows are found between those that are missing`() {
        val first = listOf(row(1, "a"), row(2, "b"))
        val old = Pieces(listOf(Piece.Rows(first), Piece.Missing(1_000), Piece.Rows(listOf(row(3, "c")))))
        assertEquals(1_003, old.size)
        assertEquals("b", (old[1]?.content as Content.Caption).text.text)
        assertNull(old[2])
        assertNull(old[1_001])
        assertEquals(3, old[1_002]?.id)
        assertNull(old[1_003])
        assertEquals(0, Pieces(emptyList()).size)

        // What's the same as before isn't drawn again.
        val new = Pieces(listOf(Piece.Rows(listOf(row(1, "a"), row(2, "B")))), old)
        assertSame(old[0], new[0])
        assertEquals("B", (new[1]?.content as Content.Caption).text.text)
    }

    @Test
    fun `long texts get more lines, and short ones and buttons stay as they are`() {
        val kinds = listOf(Share.Shrinks, Share.Shrinks, Share.Grows, Share.Fixed)
        assertEquals(listOf(50, 60, 130, 60), shares(listOf(50, 60, 0, 60), kinds, 300))
        assertEquals(listOf(50, 190, 0, 60), shares(listOf(50, 900, 0, 60), kinds, 300))
        assertEquals(listOf(120, 120, 0, 60), shares(listOf(800, 900, 0, 60), kinds, 300))
        // There's no space for anything.
        assertEquals(listOf(0, 0, 0, 40), shares(listOf(50, 60, 0, 60), kinds, 40))
    }

    @Test
    fun `keys are what a text has more or less than before`() {
        val pressed = mutableListOf<String>()
        val reader = KeyReader(pressed::add)
        reader.read("   ", "   5")
        reader.read("   5", "   5т🎉")
        reader.read("   5", "   ")
        assertEquals(listOf("5", "т", "🎉", "Backspace"), pressed)
    }

    private fun board(rows: Int, columns: Int, lines: Lines = Lines.Thin, groups: List<Int>? = null) =
        Node.Board(
            "board", "A board", rows, columns, listOf(Cell(), Cell("5", title = "Five")),
            List(rows * columns) { it % 2 }, lines, groups, height = 1f, canTap = true, canHold = true,
        )

    @Test
    fun `each point belongs to the cell that is there`() {
        val boards =
            listOf(
                board(6, 30),
                board(6, 30, Lines.None),
                board(6, 30, Lines.Gaps),
                board(6, 30, Lines.Gaps, listOf(2, 5)),
            )
        for (board in boards) {
            val grid = Grid(board, 1_000f, 20f, 10f, largest = 100f, thin = 2f)
            assertTrue(grid.right <= 1_000 && grid.right > 1_000 - 30 - 8)
            for (at in listOf(At(0, 0), At(5, 29), At(2, 15), At(3, 4))) {
                val cell = grid.inside(at.row, at.column)
                assertEquals(at, grid.at(cell.topLeft))
                assertEquals(at, grid.at(cell.center))
                assertEquals(at, grid.at(cell.bottomRight - Offset(0.1f, 0.1f)))
            }
            assertNull(grid.at(Offset(5f, 50f)))
            assertNull(grid.at(Offset(500f, 5f)))
            assertNull(grid.at(Offset(grid.right, 50f)))
        }
    }

    @Test
    fun `a finger finds its cell`() {
        compose.setContent {
            Theme { BoardView(board(2, 4), Modifier.width(200.dp), done::add) }
        }
        val view = compose.onNodeWithContentDescription("A board")
        view.performTouchInput { click(Offset(width * 0.6f, height * 0.25f)) }
        view.performTouchInput { longClick(Offset(width * 0.9f, height * 0.75f)) }
        val expected =
            listOf(
                Did.Cell("board", 0, 2, isLong = false),
                Did.Cell("board", 1, 3, isLong = true),
            )
        assertEquals(expected, done)
    }

    @Test
    fun `whoever can't see a board hears what's in it`() {
        val board = board(2, 3)
        assertEquals("Row 1, column 1: empty", spoken(board, At(0, 0)))
        assertEquals("Row 2, column 1: 5, Five", spoken(board, At(1, 0)))
    }

    @Test
    fun `a text can be read on every colour`() {
        val dark = Color(0xff1f2327)
        assertEquals(dark, readable(dark, Color.White, 7f))
        assertEquals(Color.White, readable(dark, Color(0xff1b6985), 7f))
        assertEquals(Color.Black, readable(Color(0xffdcdfe3), Color(0xffffee88), 7f))
    }
}
