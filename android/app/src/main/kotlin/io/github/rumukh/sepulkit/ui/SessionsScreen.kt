package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Button
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.BuildConfig
import io.github.rumukh.sepulkit.Connection
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Section
import io.github.rumukh.sepulkit.Session
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.State
import io.github.rumukh.sepulkit.Wishes
import io.github.rumukh.sepulkit.isLater

/** So many sessions are in the list at first, besides those that need the user. */
private const val STEP = 60

/**
 * The sessions of all devices. Those that need the user come first. [chooseHow] is there until the user
 * has decided how they want to hear of those while the app is closed. [later] is a device that has a
 * later version of Sepulkit than this app.
 */
@Composable
fun SessionsScreen(
    phone: Phone,
    open: (SessionKey) -> Unit,
    showDevices: () -> Unit,
    pair: () -> Unit,
    showSettings: () -> Unit,
    chooseHow: (() -> Unit)?,
    later: Host?,
    skip: (String) -> Unit,
    start: () -> Unit,
) {
    val hosts = phone.hosts
    val sessions = phone.sessions
    val search = rememberTextFieldState()
    var most by rememberSaveable { mutableIntStateOf(STEP) }
    LaunchedEffect(phone) {
        snapshotFlow { Order.List(search.text.toString().trim(), most) }.collect(phone::order)
    }
    Column(Modifier.fillMaxSize().background(look.background)) {
        Bar("Sessions", hosts?.takeIf { it.isNotEmpty() }?.let(::whoIsThere).orEmpty(), back = null) {
            IconButton(showDevices) {
                Picture(Icon.Device, "Devices", size = 24.dp, color = look.text)
            }
            IconButton(showSettings) {
                Picture(Icon.Settings, "Settings", size = 24.dp, color = look.text)
            }
        }
        if (hosts == null || sessions == null) return@Column
        if (hosts.isEmpty()) return@Column Welcome(pair)
        val bottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
        Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = bottom + 96.dp)) {
            item("search") { SearchField(search, "Find a session") }
            if (chooseHow != null) item("how") { HowToHear(chooseHow) }
            if (later?.version != null) {
                item("later") { LaterVersion(later.name, later.version, showSettings) { skip(later.version) } }
            }
            val missing = setOf(Connection.Away, Connection.LockedOut)
            items(hosts.filter { it.connection in missing }, { "host ${it.id}" }) {
                Missing(it, showDevices)
            }
            val isSearching = search.text.isNotBlank()
            val now = System.currentTimeMillis()
            for ((section, all) in sessions.sessions.groupBy { it.section }) {
                // If somebody looks for something, how it fits matters more than what it does.
                if (!isSearching) item("head $section") { Head(section) }
                items(all, { "${it.key.host} ${it.key.session}" }) { SessionRow(it, now) { open(it.key) } }
            }
            if (sessions.sessions.isEmpty()) {
                val text =
                    when {
                        sessions.isComing -> "Loading…"
                        isSearching -> "Nothing found."
                        else -> "Your sessions will be here."
                    }
                item("empty") { Text(text, Modifier.padding(16.dp), style = look.small) }
            }
            if (sessions.more > 0) {
                item("more") {
                    TextButton({ most += STEP }, Modifier.padding(horizontal = 4.dp)) {
                        Text("${sessions.more} more")
                    }
                }
            }
        }
            if (hosts.any { it.canChange }) {
                FloatingActionButton(
                    start,
                    Modifier.align(Alignment.BottomEnd).padding(end = 16.dp, bottom = bottom + 16.dp),
                    containerColor = look.accent,
                    contentColor = look.onAccent,
                ) {
                    Picture(Icon.Add, "New session", size = 26.dp, color = look.onAccent)
                }
            }
        }
    }
}

@Composable
private fun Welcome(pair: () -> Unit) {
    Column(
        Modifier.fillMaxSize().padding(32.dp),
        Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        val text =
            "Here, you'll see what your agents do on your computers, and you can answer them from " +
                "anywhere."
        Text(text, style = look.body.copy(textAlign = TextAlign.Center))
        Button(pair, Modifier.heightIn(min = 48.dp)) { Text("Pair with a computer") }
    }
}

@Composable
fun SearchField(search: TextFieldState, hint: String) {
    val shape = RoundedCornerShape(22.dp)
    Row(
        Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
            .fillMaxWidth()
            .heightIn(min = 44.dp)
            .background(look.surface, shape)
            .padding(horizontal = 14.dp),
        Arrangement.spacedBy(10.dp),
        Alignment.CenterVertically,
    ) {
        Picture(Icon.Search, null, size = 18.dp)
        BasicTextField(
            search,
            Modifier.weight(1f).padding(vertical = 10.dp),
            textStyle = look.line,
            lineLimits = TextFieldLineLimits.SingleLine,
            cursorBrush = SolidColor(look.accent),
            decorator = { field ->
                Box {
                    if (search.text.isEmpty()) {
                        Text(hint, style = look.line.copy(color = look.quiet))
                    }
                    field()
                }
            },
        )
        if (search.text.isNotEmpty()) {
            IconButton({ search.edit { replace(0, length, "") } }, Modifier.size(36.dp)) {
                Picture(Icon.Cross, "Clear", size = 18.dp)
            }
        }
    }
}

/** Without an answer to this, the phone stays silent while the app is closed. */
@Composable
private fun HowToHear(choose: () -> Unit) {
    Row(
        Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
            .fillMaxWidth()
            .background(look.surface, RoundedCornerShape(12.dp))
            .clickable(onClick = choose)
            .padding(horizontal = 14.dp, vertical = 12.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Picture(Icon.Bell, null, size = 22.dp, color = look.accent)
        Column(Modifier.weight(1f)) {
            Text("Hear when an agent needs you", style = look.line)
            Text("Also while this app is closed", style = look.small)
        }
        Picture(Icon.Closed, null)
    }
}

/** The device with the latest version, if that's later than this app, unless the user knows it already. */
fun laterThanThis(hosts: List<Host>, wishes: Wishes): Host? {
    // What isn't a release yet has something behind its number, and nobody can get the app for that.
    val released = hosts.filter { host -> host.version?.all { it.isDigit() || it == '.' } == true }
    val best = released.reduceOrNull { a, b -> if (isLater(b.version!!, a.version!!)) b else a }
    return best?.takeIf { isLater(it.version!!, BuildConfig.VERSION_NAME) && it.version != wishes.skipped }
}

/** The app doesn't look for updates by itself, but it sees that a computer has got one. */
@Composable
private fun LaterVersion(place: String, version: String, look: () -> Unit, skip: () -> Unit) {
    val colors = LocalLook.current
    Row(
        Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
            .fillMaxWidth()
            .background(colors.surface, RoundedCornerShape(12.dp))
            .clickable(onClick = look)
            .padding(start = 14.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Picture(Icon.Up, null, size = 22.dp, color = colors.accent)
        Column(Modifier.weight(1f).padding(vertical = 12.dp)) {
            Text("This app is older than Sepulkit on $place", style = colors.line)
            Text("There, it's version $version. The settings can update the app.", style = colors.small)
        }
        IconButton(skip) { Picture(Icon.Cross, "Hide this", size = 18.dp) }
    }
}

/** Most connections only take a moment, so this has a place where it doesn't move the list. */
private fun whoIsThere(hosts: List<Host>): String {
    fun names(connection: Connection) =
        hosts.filter { it.connection == connection }.joinToString { it.name }
    val (coming, there) = names(Connection.Connecting) to names(Connection.There)
    return when {
        coming.isNotEmpty() -> "Connecting to $coming…"
        there.isNotEmpty() -> "Connected to $there"
        else -> "Not connected"
    }
}

/** Why what's known about a device is from before. `null` if it's there. */
fun absence(host: Host): String? =
    when (host.connection) {
        Connection.There -> null
        Connection.Connecting -> "Connecting to ${host.name}…"
        Connection.Away -> "${host.name} isn't there."
        Connection.LockedOut -> "${host.name} doesn't let this phone in any more."
    }

/** A device that isn't there. What's in the list about it is from before. */
@Composable
private fun Missing(host: Host, showDevices: () -> Unit) {
    val seen = host.seen?.takeIf { host.connection == Connection.Away }
    val last = seen?.let { "Last seen: ${time(it, System.currentTimeMillis())}" }
    val text = listOfNotNull(absence(host), last).joinToString(" ")
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClick = showDevices)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        Arrangement.spacedBy(10.dp),
        Alignment.CenterVertically,
    ) {
        Picture(Icon.Device, null, size = 18.dp)
        Text(text, style = look.small)
    }
}

@Composable
private fun Head(section: Section) {
    val name =
        when (section) {
            Section.Unsent -> "Not sent yet"
            Section.NeedsYou -> "Needs you"
            Section.Working -> "Working"
            Section.New -> "New"
            Section.Rest -> "Earlier"
        }
    val padding = Modifier.padding(start = 16.dp, end = 16.dp, top = 18.dp, bottom = 4.dp)
    val style = look.small.copy(fontWeight = FontWeight.SemiBold)
    Text(name, padding.semantics { heading() }, style = style)
}

@Composable
private fun SessionRow(session: Session, now: Long, open: () -> Unit) {
    val look = look
    val isNews = session.isThere && (session.state == State.New || session.section == Section.NeedsYou)
    val isQuiet = !session.isThere || session.state == State.Damaged
    Row(
        Modifier.fillMaxWidth()
            .clickable(enabled = session.damage == null, onClick = open)
            .heightIn(min = 60.dp)
            .padding(horizontal = 16.dp, vertical = 9.dp),
        Arrangement.spacedBy(12.dp),
    ) {
        Mark(session)
        Column(Modifier.weight(1f)) {
            Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp)) {
                val weight = if (isNews) FontWeight.SemiBold else FontWeight.Normal
                val color = if (isQuiet) look.quiet else look.text
                val style = look.line.copy(fontWeight = weight, color = color)
                val fill = Modifier.weight(1f)
                Text(session.title, fill, style = style, maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (session.section != Section.Unsent) Text(age(session.changed, now), style = look.small)
            }
            val place = listOfNotNull(session.project, session.place).joinToString(" · ")
            Text(place, style = look.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val more =
                when {
                    session.state == State.Damaged -> session.damage
                    session.state == State.Waits && session.unsent > 0 -> "Waits for the connection"
                    session.unsent == 1 -> "A prompt waits for the connection"
                    session.unsent > 1 -> "${session.unsent} prompts wait for the connection"
                    session.state == State.Works -> session.activity
                    else -> null
                }
            if (more != null) {
                Text(more, style = look.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

/** What a session does, in a colour. What it means is also said by its place in the list. */
@Composable
private fun Mark(session: Session) {
    val look = look
    val label =
        when (session.state) {
            State.Draft -> "Draft"
            State.Waits -> "Waiting"
            State.Asks -> "Needs your answer"
            State.Works -> "Working"
            State.Failed -> "Failed"
            State.New -> "New"
            State.Quiet -> null
            State.Damaged -> "Damaged"
        }
    val color =
        when (session.state) {
            State.Asks -> look.warning
            State.Works -> look.accent
            State.Failed,
            State.Damaged -> look.danger
            State.New -> look.accent
            State.Draft,
            State.Waits -> look.quiet
            State.Quiet -> Color.Transparent
        }.let { if (session.isThere) it else it.copy(alpha = it.alpha * 0.4f) }
    val icon =
        when (session.state) {
            State.Draft -> Icon.Edit
            State.Waits -> Icon.Clock
            State.Asks,
            State.Damaged -> Icon.Warning
            State.Failed -> Icon.Cross
            else -> null
        }
    val place = Modifier.padding(top = 1.dp).size(18.dp)
    if (icon != null) return Picture(icon, label, place, color = color)
    val named = if (label == null) place else place.semantics { contentDescription = label }
    Spacer(
        named.drawBehind {
            // A ring for what isn't over, and a dot for what's new.
            when (session.state) {
                State.Works -> drawCircle(color, 5.dp.toPx(), style = Stroke(2.dp.toPx()))
                State.New -> drawCircle(color, 4.5.dp.toPx())
                else -> {}
            }
        }
    )
}
