package io.github.rumukh.sepulkit

import io.github.rumukh.sepulkit.ui.spoken
import org.junit.Assert.assertEquals
import org.junit.Test

class WordsTest {
    /** Whoever can't see the signs has to know what's gone, before they allow it. */
    @Test
    fun `a diff can be read aloud`() {
        val lines = listOf(' ' to "fn main() {", '-' to "a();", '-' to "b();", '+' to "c();", ' ' to "}")
        val after = listOf('.' to "", ' ' to "fn d() {}")
        var length = 0
        val shown =
            (lines + after).map { (sign, text) ->
                DiffLine(sign, start = length, end = length + text.length).also { length = it.end + 1 }
            }
        val text = Rich((lines + after).joinToString("\n") { it.second })
        val diff = Content.Diff(text, shown, isFirst = true, isLast = true)
        val expected =
            "fn main() {\nRemoved: a();\nb();\nAdded: c();\nUnchanged: }\nFurther down:\nUnchanged: fn d() {}"
        assertEquals(expected, spoken(diff))
    }
}
