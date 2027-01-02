package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import io.github.rumukh.sepulkit.Looks

/**
 * Colours and texts. They're the same as in the desktop app: greys with one colour, and colour only
 * where it means something.
 */
@Immutable
class Look(
    val background: Color,
    val text: Color,
    val quiet: Color,
    /** Behind code, outputs and what the user has written. */
    val surface: Color,
    val border: Color,
    val accent: Color,
    val onAccent: Color,
    val danger: Color,
    val warning: Color,
    val good: Color,
    val link: Color,
    private val code: Code,
) {
    @Immutable
    class Code(
        val quiet: Color,
        val keyword: Color,
        val string: Color,
        val number: Color,
        val function: Color,
        val type: Color,
        val attribute: Color,
    )

    /** Behind code in a sentence. */
    val chip = text.copy(alpha = 0.07f)

    val body = TextStyle(color = text, fontSize = 16.sp, lineHeight = 25.sp)
    val line = body.copy(fontSize = 15.sp, lineHeight = 21.sp)
    val small = body.copy(color = quiet, fontSize = 13.5.sp, lineHeight = 20.sp)
    val mono =
        body.copy(
            fontFamily = FontFamily.Monospace,
            fontSize = 13.sp,
            lineHeight = 20.sp,
            // It's better to break a long word than to leave half a line empty.
            lineBreak = LineBreak(LineBreak.Strategy.Simple, LineBreak.Strictness.Loose, LineBreak.WordBreak.Default),
        )

    fun heading(level: Int): TextStyle {
        val factor =
            when (level) {
                1 -> 1.4f
                2 -> 1.2f
                3 -> 1.08f
                else -> 1f
            }
        return body.copy(
            fontSize = body.fontSize * factor,
            lineHeight = body.fontSize * factor * 1.4f,
            fontWeight = FontWeight.SemiBold,
        )
    }

    /** What a part of a text looks like, see [Looks]. */
    fun style(number: Int, isCode: Boolean): SpanStyle {
        if (number == Looks.FOUND) return SpanStyle(background = warning.copy(alpha = 0.32f))
        fun has(bit: Int) = number and bit != 0
        val kind = kind(number shr 8)
        val color =
            when {
                has(Looks.LINK) -> link
                has(Looks.QUIET) -> quiet
                has(Looks.ADDED) || has(Looks.QUOTED) -> Color.Unspecified
                else -> kind.color
            }
        val isInline = has(Looks.CODE) && !isCode
        return kind.merge(
            SpanStyle(
                color = color,
                background = if (isInline) chip else Color.Unspecified,
                fontFamily = if (isInline) FontFamily.Monospace else null,
                fontSize = if (isInline) 0.88.em else 1.em,
                fontWeight = if (has(Looks.BOLD)) FontWeight.SemiBold else null,
                fontStyle = if (has(Looks.ITALIC)) FontStyle.Italic else null,
                textDecoration = if (has(Looks.STRUCK)) TextDecoration.LineThrough else null,
            )
        )
    }

    /** In the order of `KINDS` in `rows.rs`. */
    private fun kind(number: Int): SpanStyle =
        when (number) {
            1 -> SpanStyle(code.quiet, fontStyle = FontStyle.Italic)
            2, 11 -> SpanStyle(code.keyword)
            3, 17 -> SpanStyle(code.string)
            4, 5, 6 -> SpanStyle(code.number)
            7, 16 -> SpanStyle(code.function)
            8 -> SpanStyle(code.type)
            9, 10 -> SpanStyle(code.attribute)
            13 -> SpanStyle(code.function, fontWeight = FontWeight.SemiBold)
            14 -> SpanStyle(fontStyle = FontStyle.Italic)
            15 -> SpanStyle(fontWeight = FontWeight.SemiBold)
            18 -> SpanStyle(good)
            19 -> SpanStyle(danger)
            else -> SpanStyle()
        }

    companion object {
        val light =
            Look(
                background = Color(0xfffdfdfd),
                text = Color(0xff1f2327),
                quiet = Color(0xff62696f),
                surface = Color(0xfff1f2f4),
                border = Color(0xffe2e4e7),
                accent = Color(0xff1b6985),
                onAccent = Color(0xffffffff),
                danger = Color(0xffb43a2e),
                warning = Color(0xffa86400),
                good = Color(0xff2c7a4b),
                link = Color(0xff165d77),
                code =
                    Code(
                        quiet = Color(0xff70777e),
                        keyword = Color(0xff8a3b8f),
                        string = Color(0xff2f7244),
                        number = Color(0xff9a5a00),
                        function = Color(0xff1b5f9e),
                        type = Color(0xff0f6b74),
                        attribute = Color(0xff5f4bb0),
                    ),
            )

        val dark =
            Look(
                background = Color(0xff1c1e21),
                text = Color(0xffdcdfe3),
                quiet = Color(0xff989fa7),
                surface = Color(0xff27292d),
                border = Color(0xff303338),
                accent = Color(0xff6fb3ca),
                onAccent = Color(0xff10181c),
                danger = Color(0xffe07b6d),
                warning = Color(0xffdda54a),
                good = Color(0xff74ba8c),
                link = Color(0xff85c3d8),
                code =
                    Code(
                        quiet = Color(0xff858c94),
                        keyword = Color(0xffcf9fdc),
                        string = Color(0xff9ccb9f),
                        number = Color(0xffe0b072),
                        function = Color(0xff8bbdf0),
                        type = Color(0xff7fcbd2),
                        attribute = Color(0xffb3a6ee),
                    ),
            )
    }
}

val LocalLook = staticCompositionLocalOf { Look.light }

/** The look at this place. */
val look: Look
    @Composable get() = LocalLook.current

/** A distance that grows with the text. */
@Composable
fun space(factor: Float): Dp = with(LocalDensity.current) { (16.sp * factor).toDp() }

@Composable
fun Theme(isDark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val look = if (isDark) Look.dark else Look.light
    // What's said for a moment at the bottom of the screen stands out from everything else.
    val opposite = if (isDark) Look.light else Look.dark
    val soft = if (isDark) Color(0xff2c3a41) else Color(0xffe6eef2)
    val raised = if (isDark) Color(0xff25272b) else Color(0xffffffff)
    val empty = if (isDark) darkColorScheme() else lightColorScheme()
    val colors =
        empty.copy(
            primary = look.accent,
            onPrimary = look.onAccent,
            primaryContainer = soft,
            onPrimaryContainer = look.text,
            secondary = look.accent,
            onSecondary = look.onAccent,
            secondaryContainer = soft,
            onSecondaryContainer = look.text,
            tertiary = look.accent,
            onTertiary = look.onAccent,
            tertiaryContainer = soft,
            onTertiaryContainer = look.text,
            inverseSurface = opposite.background,
            inverseOnSurface = opposite.text,
            inversePrimary = opposite.accent,
            background = look.background,
            onBackground = look.text,
            surface = look.background,
            onSurface = look.text,
            surfaceVariant = look.surface,
            onSurfaceVariant = look.quiet,
            surfaceTint = Color.Transparent,
            surfaceContainerLowest = look.background,
            surfaceContainerLow = raised,
            surfaceContainer = raised,
            surfaceContainerHigh = raised,
            surfaceContainerHighest = look.surface,
            outline = if (isDark) Color(0xff42464c) else Color(0xffcfd3d7),
            outlineVariant = look.border,
            error = look.danger,
            onError = look.background,
        )
    val shapes =
        Shapes(
            extraSmall = RoundedCornerShape(6.dp),
            small = RoundedCornerShape(8.dp),
            medium = RoundedCornerShape(10.dp),
            large = RoundedCornerShape(14.dp),
            extraLarge = RoundedCornerShape(20.dp),
        )
    CompositionLocalProvider(LocalLook provides look) {
        MaterialTheme(colors, shapes = shapes, typography = typography, content = content)
    }
}

private val typography =
    Typography().run {
        copy(
            titleLarge = titleLarge.copy(fontSize = 20.sp, fontWeight = FontWeight.SemiBold),
            headlineSmall = headlineSmall.copy(fontSize = 20.sp, fontWeight = FontWeight.SemiBold),
        )
    }
