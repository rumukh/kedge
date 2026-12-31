package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Alerts
import io.github.rumukh.sepulkit.BuildConfig
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Pulse
import io.github.rumukh.sepulkit.Silence
import io.github.rumukh.sepulkit.Wishes
import io.github.rumukh.sepulkit.isLater

/** What the user should know about the app itself, above the sessions. Mostly, that's nothing. */
@Composable
fun News(
    phone: Phone,
    wishes: Wishes,
    pulse: Pulse,
    chooseHow: () -> Unit,
    showDevices: () -> Unit,
    showSettings: () -> Unit,
) {
    val hosts = phone.hosts.orEmpty()
    Column {
        phone.notSaved?.let { NotSaved(it) }
        if (wishes.hasLostKey) {
            Card(
                Icon.Warning,
                "Your computers don't know this phone any more",
                "Android has lost the key that they know it by. Pair it with each of them again.",
                showDevices,
                { wishes.noteLostKey(false) },
                look.warning,
            )
        }
        pulse.silence?.let { Silent(it, chooseHow, pulse::putAway) }
        // Without an answer to this, the phone stays silent while the app is closed.
        if (wishes.hears == null && hosts.any { it.alerts == Alerts.On }) {
            Card(
                Icon.Bell,
                "Hear when an agent needs you",
                "Also while this app is closed",
                chooseHow,
            )
        }
        laterThanThis(hosts, wishes)?.let { host ->
            LaterVersion(host.name, host.version!!, showSettings) { wishes.skip(host.version) }
        }
    }
}

/** Android can end the app at any time, and then all of that would be gone. */
@Composable
fun NotSaved(problem: String) =
    Card(
        Icon.Warning,
        "The app can't save what you write",
        "$problem As long as that's so, it only stays while the app is open.",
        act = null,
        color = look.danger,
    )

/** A session can't be opened, but the phone has kept what was in it before. */
@Composable
fun NotTheLatest(problem: String) =
    Card(
        Icon.Warning,
        "This is from the last time",
        problem,
        act = null,
        color = look.warning,
    )

@Composable
fun Silent(silence: Silence, chooseHow: () -> Unit, hide: () -> Unit) {
    val now = System.currentTimeMillis()
    val before =
        when (val more = silence.times - 1) {
            0 -> ""
            1 -> ", and once before that"
            else -> ", and $more times before that"
        }
    Card(
        Icon.Warning,
        "This phone has stopped Sepulkit",
        "You couldn't hear from your agents from ${time(silence.from, now)} to " +
            "${time(silence.until, now)}$before. See what you can do about it.",
        chooseHow,
        hide,
        look.warning,
    )
}

/** The app doesn't look for updates by itself, but it sees that a computer has got one. */
@Composable
fun LaterVersion(place: String, version: String, showSettings: () -> Unit, skip: () -> Unit) =
    Card(
        Icon.Up,
        "This app is older than Sepulkit on $place",
        "There, it's version $version. The settings can update the app.",
        showSettings,
        skip,
    )

/** The device with the latest version, if that's later than this app, unless the user knows it already. */
private fun laterThanThis(hosts: List<Host>, wishes: Wishes): Host? {
    // What isn't a release yet has something behind its number, and nobody can get the app for that.
    val released = hosts.filter { host -> host.version?.all { it.isDigit() || it == '.' } == true }
    val best = released.reduceOrNull { a, b -> if (isLater(b.version!!, a.version!!)) b else a }
    return best?.takeIf { isLater(it.version!!, BuildConfig.VERSION_NAME) && it.version != wishes.skipped }
}

/**
 * [act] leads to where the user can do something about it. Without [hide], it stays until they have.
 */
@Composable
private fun Card(
    icon: Icon,
    title: String,
    text: String,
    act: (() -> Unit)?,
    hide: (() -> Unit)? = null,
    color: Color = look.accent,
) {
    Row(
        Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
            .fillMaxWidth()
            .background(look.surface, RoundedCornerShape(12.dp))
            .then(if (act == null) Modifier else Modifier.clickable(onClick = act))
            .padding(start = 14.dp, end = if (hide == null) 14.dp else 0.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Picture(icon, null, size = 22.dp, color = color)
        Column(Modifier.weight(1f).padding(vertical = 12.dp)) {
            Text(title, style = look.line)
            Text(text, style = look.small)
        }
        when {
            hide != null -> IconButton(hide) { Picture(Icon.Cross, "Hide this", size = 18.dp) }
            act != null -> Picture(Icon.Closed, null)
        }
    }
}
