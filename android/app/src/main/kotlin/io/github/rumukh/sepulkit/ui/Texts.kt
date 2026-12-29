package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Content
import io.github.rumukh.sepulkit.Link
import io.github.rumukh.sepulkit.Rich

/** What happens if somebody taps a link. */
val LocalLinks = staticCompositionLocalOf<(Link) -> Unit> { {} }

fun Rich.show(look: Look, isCode: Boolean, open: (Link) -> Unit): AnnotatedString =
    buildAnnotatedString {
        append(text)
        for (index in styles.indices step 3) {
            val style = look.style(styles[index + 2], isCode)
            addStyle(style, styles[index], styles[index + 1])
        }
        val style = SpanStyle(look.link, textDecoration = TextDecoration.Underline)
        for (link in links) {
            val target = LinkAnnotation.Clickable(link.label, TextLinkStyles(style)) { open(link) }
            addLink(target, link.start, link.end)
        }
    }

@Composable
fun RichText(
    rich: Rich,
    style: TextStyle,
    modifier: Modifier = Modifier,
    mostLines: Int = Int.MAX_VALUE,
) {
    val look = look
    val open = LocalLinks.current
    val text = remember(rich, look, open) { rich.show(look, isCode = false, open) }
    Text(text, modifier, style = style, maxLines = mostLines, overflow = TextOverflow.Ellipsis)
}

/** Code or an output. Before each line that goes on from the one above it, there's a small sign. */
@Composable
fun CodeText(rich: Rich, padding: Dp) {
    val look = look
    val open = LocalLinks.current
    val text = remember(rich, look, open) { rich.show(look, isCode = true, open) }
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    Text(
        text,
        style = look.mono,
        onTextLayout = { layout = it },
        modifier =
            Modifier.fillMaxWidth()
                .drawBehind {
                    val lines = layout ?: return@drawBehind
                    val color = look.quiet.copy(alpha = 0.6f)
                    val left = padding.toPx() * 0.3f
                    val right = padding.toPx() * 0.75f
                    val width = 1.dp.toPx()
                    for (line in 1 until lines.lineCount) {
                        if (lines.layoutInput.text[lines.getLineStart(line) - 1] == '\n') continue
                        val top = lines.getLineTop(line)
                        val corner = Offset(left, (top + lines.getLineBottom(line)) / 2)
                        drawLine(color, Offset(left, top), corner, width, StrokeCap.Round)
                        drawLine(color, corner, corner.copy(x = right), width, StrokeCap.Round)
                    }
                }
                .padding(horizontal = padding),
    )
}

/**
 * What's different in a file. The signs and the colours are behind the text, so nobody copies them.
 */
@Composable
fun DiffText(diff: Content.Diff, padding: Dp) {
    val look = look
    val text =
        remember(diff, look) {
            buildAnnotatedString {
                append(diff.text.show(look, isCode = true) {})
                for (line in diff.lines) {
                    val (start, end) = line.changed ?: continue
                    val color = if (line.sign == '+') look.good else look.danger
                    addStyle(SpanStyle(background = color.copy(alpha = 0.22f)), start, end)
                }
            }
        }
    val measurer = rememberTextMeasurer()
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    val gutter = space(1f)
    Text(
        text,
        style = look.mono,
        onTextLayout = { layout = it },
        modifier =
            Modifier.fillMaxWidth()
                .semantics { contentDescription = spoken(diff) }
                .drawBehind {
                    val lines = layout ?: return@drawBehind
                    for (line in diff.lines) {
                        val top = lines.getLineTop(lines.getLineForOffset(line.start))
                        val bottom = lines.getLineBottom(lines.getLineForOffset(line.end))
                        val color =
                            when (line.sign) {
                                '+' -> look.good
                                '-' -> look.danger
                                else -> null
                            }
                        if (color != null) {
                            val place = Size(size.width, bottom - top)
                            drawRect(color.copy(alpha = 0.1f), Offset(0f, top), place)
                        }
                        if (line.goesOn || line.sign == ' ') continue
                        val sign = if (line.sign == '.') "⋯" else line.sign.toString()
                        val style = look.mono.copy(color = color ?: look.quiet)
                        drawText(measurer, sign, Offset(padding.toPx(), top), style)
                    }
                }
                .padding(start = padding + gutter, end = padding),
    )
}

/** The same in words, for whoever can't see the signs and the colours. */
fun spoken(diff: Content.Diff): String {
    var last = ' '
    val lines =
        diff.lines.map { line ->
            val text = diff.text.text.substring(line.start, line.end)
            val isSame = line.sign == last
            last = line.sign
            when {
                line.sign == '.' -> "Further down:"
                isSame -> text
                line.sign == '+' -> "Added: $text"
                line.sign == '-' -> "Removed: $text"
                else -> "Unchanged: $text"
            }
        }
    return lines.joinToString("\n")
}
