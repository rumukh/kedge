package io.github.rumukh.sepulkit.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.withStyle
import java.time.Instant
import java.time.ZoneId
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.delay

/** What's between two backticks is something to type, and it looks like that. */
fun withCode(text: String): AnnotatedString = buildAnnotatedString {
    text.split('`').forEachIndexed { index, part ->
        if (index % 2 == 0) append(part)
        else withStyle(SpanStyle(fontFamily = FontFamily.Monospace)) { append(part) }
    }
}

/** How long something took. The desktop app says it in the same way. */
fun duration(millis: Long): String {
    val time = millis.coerceAtLeast(0)
    val seconds = time / 1_000
    return when {
        seconds < 10 -> {
            val tenths = time / 100 % 10
            if (tenths == 0L) "$seconds s" else "$seconds.$tenths s"
        }
        seconds < 60 -> "$seconds s"
        seconds < 3_600 -> {
            val rest = seconds % 60
            if (rest == 0L) "${seconds / 60} min" else "${seconds / 60} min $rest s"
        }
        else -> "${seconds / 3_600} h ${seconds / 60 % 60} min"
    }
}

/** How long something has been going on. */
fun elapsed(since: Long, now: Long): String = duration((now - since).coerceAtLeast(0) / 1_000 * 1_000)

private fun ZonedDateTime.say(format: String) =
    format(DateTimeFormatter.ofPattern(format, Locale.ENGLISH))

private fun at(millis: Long, zone: ZoneId) = Instant.ofEpochMilli(millis).atZone(zone)

/** When something was, as short as it can be said today. */
fun time(millis: Long, now: Long, zone: ZoneId = ZoneId.systemDefault()): String {
    val (it, today) = at(millis, zone) to at(now, zone)
    return when {
        it.toLocalDate() == today.toLocalDate() -> it.say("HH:mm")
        it.year == today.year -> it.say("d MMM, HH:mm")
        else -> it.say("d MMM yyyy, HH:mm")
    }
}

/** How long ago something was, for a list where there's little room. */
fun age(millis: Long, now: Long, zone: ZoneId = ZoneId.systemDefault()): String {
    val seconds = (now - millis) / 1_000
    val it = at(millis, zone)
    return when {
        seconds < 60 -> "now"
        seconds < 3_600 -> "${seconds / 60} min"
        seconds < 86_400 -> "${seconds / 3_600} h"
        seconds < 604_800 -> it.say("EEE")
        it.year == at(now, zone).year -> it.say("d MMM")
        else -> it.say("MMM yyyy")
    }
}

/** The time, again after each of these pauses. Only what's on the screen asks for it. */
@Composable
fun clock(pause: Long = 1_000): Long {
    val now by
        produceState(System.currentTimeMillis(), pause) {
            while (true) {
                value = System.currentTimeMillis()
                delay(pause - value % pause)
            }
        }
    return now
}
