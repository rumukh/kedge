package io.github.rumukh.sepulkit.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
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
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Connection
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.InBackground
import io.github.rumukh.sepulkit.InRuns
import io.github.rumukh.sepulkit.Mention
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Runs
import io.github.rumukh.sepulkit.Section
import io.github.rumukh.sepulkit.Session
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.State

/** So many sessions are in the list at first, besides those that need the user. */
private const val STEP = 60

/** In [Order.List.full], the sessions that have what the user looks for in their title. */
private const val TITLES = "titles"

/** The sessions of all devices. Those that need the user come first. */
@Composable
fun SessionsScreen(
    phone: Phone,
    open: (SessionKey) -> Unit,
    showDevices: () -> Unit,
    pair: () -> Unit,
    showSettings: () -> Unit,
    start: () -> Unit,
    openMention: (Mention) -> Unit = { open(it.session) },
    search: TextFieldState = rememberTextFieldState(),
    news: @Composable () -> Unit = {},
) {
    val hosts = phone.hosts
    val sessions = phone.sessions
    var most by rememberSaveable { mutableIntStateOf(STEP) }
    var chosen by remember { mutableStateOf<Session?>(null) }
    var isArchive by rememberSaveable { mutableStateOf(false) }
    var openRuns by rememberSaveable { mutableStateOf(emptyList<String>()) }
    // Of these parts, they want to see everything. With other words, it starts again.
    var full by rememberSaveable { mutableStateOf("" to emptyList<String>()) }
    val leaveArchive = { isArchive = false }
    BackHandler(isArchive, leaveArchive)
    BackHandler(search.text.isNotEmpty(), search::clearText)
    val words = { search.text.toString().trim() }
    val fullParts = { full.second.takeIf { full.first == words() }.orEmpty() }
    val showAll = { part: String -> full = words() to fullParts() + part }
    // The list may still be on its way. So a second tap goes by the first one, and not by what's shown.
    val toggle = { runs: Runs -> openRuns = if (runs.key in openRuns) openRuns - runs.key else openRuns + runs.key }
    LaunchedEffect(phone) {
        snapshotFlow { Order.List(words(), most, isArchive, openRuns, hasMentions = true, fullParts()) }
            .collect(phone::order)
    }
    // Each of them stays where it was.
    val (usual, archive) = rememberLazyListState() to rememberLazyListState()
    // Whoever goes through what was found needs the room.
    val keyboard = LocalSoftwareKeyboardController.current
    LaunchedEffect(usual, archive) {
        snapshotFlow { usual.isScrollInProgress || archive.isScrollInProgress }
            .collect { isScrolling -> if (isScrolling) keyboard?.hide() }
    }
    Column(Modifier.fillMaxSize().background(look.background)) {
        val connected = hosts?.takeIf { it.isNotEmpty() }?.let(::whoIsThere).orEmpty()
        Bar(if (isArchive) "Archive" else "Sessions", connected, leaveArchive.takeIf { isArchive }) {
            if (isArchive) return@Bar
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
        val isSearching = search.text.isNotBlank()
        Box(Modifier.fillMaxSize().imePadding()) {
            val space = PaddingValues(bottom = bottom + 96.dp)
            LazyColumn(Modifier.fillMaxSize(), if (isArchive) archive else usual, space) {
                item("search") { SearchField(search, "Find a session or what was said") }
                if (!isArchive) {
                    item("news") { news() }
                    items(hosts.filter { it.need != null }, { "need ${it.id}" }) {
                        NeedView(it, it.need!!, phone)
                    }
                }
                val missing = setOf(Connection.Away, Connection.LockedOut)
                items(hosts.filter { it.connection in missing }, { "host ${it.id}" }) {
                    Missing(it, showDevices)
                }
                val now = System.currentTimeMillis()
                for ((section, all) in sessions.sessions.groupBy { it.section }) {
                    // If somebody looks for something, how it fits matters more than what it does.
                    if (!isSearching && !isArchive) item("head $section") { Head(name(section)) }
                    items(all, ::rowKey) {
                        SessionRow(it, now, { open(it.key) }, { chosen = it }, toggle)
                    }
                }
                val isEmpty = sessions.sessions.isEmpty() && sessions.mentions.isEmpty()
                if (isEmpty && !(isSearching && sessions.isLooking)) {
                    val text =
                        when {
                            sessions.isComing -> "Loading…"
                            isSearching -> "Nothing found."
                            isArchive -> "There's nothing in the archive."
                            else -> "Your sessions will be here."
                        }
                    item("empty") { Text(text, Modifier.padding(16.dp), style = look.small) }
                }
                if (sessions.more > 0) {
                    item("more") {
                        val isShort = isSearching && TITLES !in fullParts()
                        More(sessions.more) { if (isShort) showAll(TITLES) else most += STEP }
                    }
                }
                for (part in sessions.mentions) {
                    item("head ${part.title}") { Head(part.title) }
                    items(part.all, { "said ${it.session.host} ${it.session.session}" }) {
                        MentionRow(it, now) {
                            phone.order(Order.GoTo(it.session, it.spot))
                            openMention(it)
                        }
                    }
                    if (part.more > 0) item("more ${part.title}") { More(part.more) { showAll(part.key) } }
                }
                items(sessions.gaps, { "gap $it" }) {
                    Text(it, Modifier.padding(horizontal = 16.dp, vertical = 8.dp), style = look.small)
                }
                // A search finds those anyway.
                if (sessions.archived > 0 && !isArchive && !isSearching) {
                    item("archive") {
                        TextButton({ isArchive = true }, Modifier.padding(horizontal = 4.dp)) {
                            Text("Archive (${sessions.archived})")
                        }
                    }
                }
            }
            if (!isArchive && !isSearching && hosts.any { it.canChange }) {
                OnFloor(Modifier.align(Alignment.BottomEnd).padding(bottom = bottom)) {
                    FloatingActionButton(
                        start,
                        Modifier.padding(end = 16.dp, bottom = 16.dp),
                        containerColor = look.accent,
                        contentColor = look.onAccent,
                    ) {
                        Picture(Icon.Add, "New session", size = 26.dp, color = look.onAccent)
                    }
                }
            }
        }
    }
    chosen?.let { session ->
        val it = chosen(session, hosts?.find { it.id == session.key.host })
        val close = { chosen = null }
        when (val runs = session.runs) {
            null -> SessionMenu(it, phone, leave = {}, close)
            else -> RunsMenu(it, runs, phone, { toggle(runs) }, close)
        }
    }
}

/** The one that several runs lead to can also have a row of its own. */
fun rowKey(session: Session): String =
    session.runs?.let { "runs ${it.key}" } ?: "${session.key.host} ${session.key.session}"

private fun chosen(session: Session, host: Host?): Chosen {
    val refusal =
        when {
            session.section == Section.Unsent -> null
            !session.isThere -> "${session.place} isn't there, so nothing about this can be changed."
            host?.canChange != true -> "This phone can only watch there."
            else -> null
        }
    val isUnsent = session.section == Section.Unsent
    val (key, title, place) = Triple(session.key, session.title, session.place)
    return Chosen(key, title, place, isUnsent, session.isRead, session.isArchived, refusal)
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
    val last = seen?.let { "Last seen: ${time(it, System.currentTimeMillis())}." }
    // It can be that the phone is lost, and that it can't hear that.
    val rest = "After such a long time, this phone doesn't keep its sessions. They come back with it."
    val text = listOfNotNull(absence(host), last, rest.takeIf { last != null && host.isForgotten }).joinToString(" ")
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

private fun name(section: Section) =
    when (section) {
        Section.Unsent -> "Not sent yet"
        Section.NeedsYou -> "Needs you"
        Section.Working -> "Working"
        Section.New -> "New"
        Section.Rest -> "Earlier"
    }

@Composable
private fun Head(name: String) {
    val padding = Modifier.padding(start = 16.dp, end = 16.dp, top = 18.dp, bottom = 4.dp)
    val style = look.small.copy(fontWeight = FontWeight.SemiBold)
    Text(name, padding.semantics { heading() }, style = style)
}

@Composable
private fun More(count: Int, show: () -> Unit) {
    TextButton(show, Modifier.padding(horizontal = 4.dp)) { Text("$count more") }
}

/** What somebody has said, and the session that it's in. A tap leads to that place. */
@Composable
private fun MentionRow(mention: Mention, now: Long, open: () -> Unit) {
    val look = look
    val text =
        remember(mention.text, look) {
            buildAnnotatedString {
                append(mention.text.text)
                val styles = mention.text.styles
                val word = SpanStyle(look.text, fontWeight = FontWeight.SemiBold)
                for (index in styles.indices step 3) addStyle(word, styles[index], styles[index + 1])
            }
        }
    Column(
        Modifier.fillMaxWidth()
            .clickable(onClick = open)
            // The titles are below those of the sessions.
            .padding(start = 46.dp, top = 9.dp, end = 16.dp, bottom = 9.dp)
    ) {
        Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp)) {
            val style = look.line.copy(color = if (mention.isThere) look.text else look.quiet)
            val fill = Modifier.weight(1f)
            Text(mention.title, fill, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(age(mention.at, now), style = look.small)
        }
        Where(mention.project, mention.place, mention.isArchived)
        Text(text, style = look.small.copy(color = if (mention.isOwn) look.text else look.quiet))
    }
}

/** Where a session is, with the [news] about it in front. */
@Composable
private fun Where(project: String?, place: String, isArchived: Boolean, news: String? = null) {
    // Only a search finds such a one.
    val archived = "in the archive".takeIf { isArchived }
    val text = listOfNotNull(news, project, place, archived).joinToString(" · ")
    Text(text, style = look.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/**
 * If somebody holds it, or taps on one that can't be opened, they [choose] what to do with it. [toggle] shows
 * each of several runs, or hides them again.
 */
@Composable
fun SessionRow(
    session: Session,
    now: Long,
    open: () -> Unit,
    choose: (() -> Unit)?,
    toggle: ((Runs) -> Unit)? = null,
) {
    val look = look
    val isSingle = session.inRuns != null
    val isNew = if (isSingle) !session.isRead else session.state == State.New || session.section == Section.NeedsYou
    val isNews = session.isThere && isNew
    val isQuiet = !session.isThere || session.state == State.Damaged
    val isOver = session.state != State.Asks && session.state != State.Works
    // Until somebody knows what has come of a run, its time says which one it is.
    val result = if (session.isRun && isOver) session.result ?: time(session.started, now) else null
    val title = if (session.inRuns == InRuns.Result && result != null) result else session.title
    Row(
        Modifier.fillMaxWidth()
            .combinedClickable(
                onLongClick = choose,
                onLongClickLabel = "More",
                // Nobody can read this one, but it can still be deleted.
                onClick = if (session.damage == null || choose == null) open else choose,
            )
            .heightIn(min = if (isSingle) 48.dp else 60.dp)
            .padding(start = if (isSingle) 46.dp else 16.dp, end = 16.dp)
            .padding(vertical = 9.dp),
        Arrangement.spacedBy(12.dp),
    ) {
        Mark(session)
        Column(Modifier.weight(1f)) {
            Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp)) {
                val weight = if (isNews) FontWeight.SemiBold else FontWeight.Normal
                val color = if (isQuiet) look.quiet else look.text
                val style = look.line.copy(fontWeight = weight, color = color)
                val fill = Modifier.weight(1f)
                Text(title, fill, style = style, maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (session.isThere) RunsHere(session.background)
                if (session.section != Section.Unsent) Text(age(session.changed, now), style = look.small)
            }
            if (!isSingle) {
                val new = session.runs?.new?.takeIf { it > 0 }?.let { "$it new" }
                Where(session.project, session.place, session.isArchived, new)
            }
            val more =
                when {
                    session.state == State.Damaged -> session.damage
                    session.state == State.Waits && session.unsent > 0 -> "Waits for the connection"
                    session.unsent == 1 -> "A prompt waits for the connection"
                    session.unsent > 1 -> "${session.unsent} prompts wait for the connection"
                    session.state == State.Works -> session.activity
                    else -> result.takeIf { it != title }
                }
            if (more != null) {
                Text(more, style = look.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        if (session.runs != null && toggle != null) {
            HowMany(session.runs, Modifier.align(Alignment.CenterVertically)) { toggle(session.runs) }
        }
    }
}

/** So many runs share this row. It looks like several notifications of an app, and does the same. */
@Composable
private fun HowMany(runs: Runs, modifier: Modifier, toggle: () -> Unit) {
    val name = if (runs.isOpen) "Hide the others" else "Show all ${runs.all.size} runs"
    val button = modifier.clip(CircleShape).clickable(role = Role.Button, onClick = toggle)
    Box(button.semantics { contentDescription = name }.sizeIn(48.dp, 48.dp), Alignment.Center) {
        Row(
            Modifier.clearAndSetSemantics {}
                .background(look.surface, CircleShape)
                .padding(start = 10.dp, end = 6.dp, top = 2.dp, bottom = 2.dp),
            Arrangement.spacedBy(2.dp),
            Alignment.CenterVertically,
        ) {
            Text("${runs.all.size}", style = look.small)
            Picture(Icon.Open, null, Modifier.rotate(if (runs.isOpen) 180f else 0f), 16.dp)
        }
    }
}

/** Something goes on next to the agent, or has ended without a reason. */
@Composable
private fun RunsHere(background: InBackground) {
    val place = Modifier.padding(top = 3.dp)
    when (background) {
        InBackground.Nothing -> {}
        InBackground.Runs -> Picture(Icon.Start, "Something runs in the background", place, 14.dp)
        InBackground.HasEnded ->
            Picture(Icon.Warning, "Something in the background has ended", place, 14.dp, look.warning)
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
