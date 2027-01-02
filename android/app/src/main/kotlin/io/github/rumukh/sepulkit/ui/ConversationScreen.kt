package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SmallFloatingActionButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.rumukh.sepulkit.About
import io.github.rumukh.sepulkit.Attaching
import io.github.rumukh.sepulkit.Connection
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.Link
import io.github.rumukh.sepulkit.PanelKey
import io.github.rumukh.sepulkit.PanelName
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Shared
import io.github.rumukh.sepulkit.Word
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.launch

/** Where the user is in a conversation is told this often at most, in milliseconds. */
private const val PAUSE = 100L

/**
 * [folder] is only there for a new session. [chooseFolder] leads to where the user can change it. If the
 * session doesn't exist any more, [giveAway] finds another one for what they've written. With a [chat], it's
 * another one than the conversation with the agent, and [showMain] leads to that.
 */
@Composable
fun ConversationScreen(
    phone: Phone,
    session: SessionKey,
    folder: String?,
    back: () -> Unit,
    chooseFolder: () -> Unit,
    showPanel: (PanelKey) -> Unit,
    giveAway: (Shared) -> Unit,
    chat: String? = null,
    showMain: () -> Unit = {},
) {
    val conversation = phone.conversation(session)
    DisposableEffect(session, chat) {
        phone.open(session, folder, chat)
        onDispose { phone.close(session) }
    }
    var choosesModel by rememberSaveable { mutableStateOf(false) }
    val chooseModel = { choosesModel = true }
    var isChosen by remember { mutableStateOf(false) }
    val about = conversation.about ?: About()
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding().imePadding()) {
        val host = phone.hosts?.find { it.id == session.host }
        val isMissing = host?.connection == Connection.Away || host?.connection == Connection.LockedOut
        Bar(about.title, whereItIs(host, about, conversation.rows.isNotEmpty()), back, isMissing) {
            // The computer doesn't know a new session yet, so there's nothing for it.
            if (conversation.about != null && !about.isGone && !about.isNew && about.branch == null) {
                Extensions(phone, conversation, showPanel)
            }
            if (conversation.about != null && !about.isGone) {
                IconButton({ isChosen = true }) { Picture(Icon.More, "More", size = 24.dp, color = look.text) }
            }
        }
        phone.notSaved?.let { NotSaved(it) }
        host?.need?.let { NeedView(host, it, phone, Modifier.padding(top = 4.dp)) }
        val trouble = about.trouble
        if (trouble != null && !about.isGone && conversation.rows.isNotEmpty()) NotTheLatest(trouble)
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when {
                conversation.rows.isNotEmpty() -> Rows(conversation, about)
                about.isNew -> NewSession(conversation, about, chooseModel, chooseFolder)
                trouble != null -> Hint(trouble)
                about.isComing && isMissing -> Hint("You'll see it here as soon as ${host.name} is back.")
                about.isComing -> Hint("Loading…")
                conversation.about != null -> Hint("Nothing has been said here yet.")
            }
        }
        if (about.isGone) {
            Gone(conversation, about, giveAway)
        } else if (about.branch != null) {
            Branch(about.branch, showMain)
        } else if (conversation.about != null) {
            val context = LocalContext.current.applicationContext
            val attaching = remember(phone) { Attaching(context, phone) }
            Composer(conversation, about, attaching, chooseModel, chooseFolder)
        }
    }
    if (choosesModel) {
        val models = phone.models[session.host].orEmpty()
        ModelSheet(models, about, conversation::use) { choosesModel = false }
    }
    if (isChosen) SessionMenu(chosen(session, about), phone, back, move = chooseFolder) { isChosen = false }
    BeforeDialog(phone, back)
    conversation.viewed?.let { Viewer(it, phone.pictures) { conversation.viewed = null } }
}

/** The user can't write here, but there's a way to where they can. */
@Composable
private fun Branch(what: String, showMain: () -> Unit) {
    HorizontalDivider(color = look.border)
    OnFloor {
        Column(Modifier.padding(start = 16.dp, top = 10.dp, end = 8.dp)) {
            Text(what, style = look.small)
            TextButton(showMain, Modifier.align(Alignment.End)) { Text("Your conversation with the agent") }
        }
    }
}

/** Nobody can write in a session that doesn't exist any more, but what they've written isn't lost. */
@Composable
private fun Gone(conversation: Conversation, about: About, giveAway: (Shared) -> Unit) {
    val written = about.waiting.map { it.line } + conversation.draft.text.trim().toString()
    val text = written.filter(String::isNotEmpty).joinToString("\n")
    // The other half of the app has all of it. This only says what it is.
    val attached = conversation.attached
    val rest =
        Shared(
            text.take(500),
            attached.mapNotNull { it.picture },
            files = attached.filter { it.picture == null }.map { it.id },
            from = conversation.key,
        )
    val hasRest = text.isNotEmpty() || attached.isNotEmpty()
    // If nothing is there, the middle of the screen says why.
    val trouble = about.trouble.takeIf { conversation.rows.isNotEmpty() }
    val hint = "What you've written is still here:".takeIf { hasRest }
    if (trouble == null && hint == null) return
    HorizontalDivider(color = look.border)
    OnFloor {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 10.dp), Arrangement.spacedBy(4.dp)) {
            Text(listOfNotNull(trouble, hint).joinToString(" "), style = look.small)
            if (hasRest) {
                Text(described(rest), style = look.line, maxLines = 3, overflow = TextOverflow.Ellipsis)
                TextButton({ giveAway(rest) }, Modifier.align(Alignment.End)) {
                    Text("Take it to another session")
                }
            }
        }
    }
}

/** Leads to what extensions have for this session. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Extensions(phone: Phone, conversation: Conversation, show: (PanelKey) -> Unit) {
    val session = conversation.key
    val offers = phone.extensions[session.host]
    var chooses by remember { mutableStateOf(false) }
    val open = { name: PanelName -> show(PanelKey(session, name.extension, name.panel)) }
    if (offers != null && (offers.panels.isNotEmpty() || offers.commands.isNotEmpty())) {
        val only = offers.panels.singleOrNull()?.takeIf { offers.commands.isEmpty() }
        IconButton({ if (only != null) open(only) else chooses = true }) {
            Picture(Icon.Extension, only?.title ?: "Extensions", size = 24.dp, color = look.text)
        }
    }
    if (chooses && offers != null) {
        ModalBottomSheet({ chooses = false }, containerColor = look.background) {
            Offers(
                offers,
                open = {
                    chooses = false
                    open(it)
                },
                begin = {
                    chooses = false
                    conversation.begin(it)
                },
            )
        }
    }
}

private fun chosen(session: SessionKey, about: About): Chosen {
    val refusal =
        when {
            about.isNew -> null
            !about.isThere -> "${about.place} isn't there, so nothing about this can be changed."
            else -> about.onlyWatched
        }
    // Whoever looks at it has seen it.
    val (title, place) = about.title to about.place
    return Chosen(session, title, place, about.isNew, isRead = true, about.isArchived, refusal, about.hasBelow)
}

/** Where a session is, or why what the user sees of it isn't the latest. */
private fun whereItIs(host: Host?, about: About, hasRows: Boolean): String {
    val absence = host?.let(::absence)
    if (absence == null) return listOfNotNull(about.project, about.place).joinToString(" · ")
    val seen = about.since?.takeIf { hasRows && host.connection != Connection.Connecting }
    val since = seen?.let { "This is from ${time(it, System.currentTimeMillis())}." }
    return listOfNotNull(absence, since).joinToString(" ")
}

/** What the user can decide before the first prompt. */
@Composable
private fun NewSession(
    conversation: Conversation,
    about: About,
    chooseModel: () -> Unit,
    chooseFolder: () -> Unit,
) {
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        Arrangement.spacedBy(14.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(14.dp), verticalAlignment = Alignment.CenterVertically) {
            Picture(if (about.isChat) Icon.Chats else Icon.Folder, null, size = 24.dp)
            Column(Modifier.weight(1f)) {
                Text(about.project ?: "No folder", style = look.line.copy(fontWeight = FontWeight.SemiBold))
                val where = listOfNotNull(about.folder, about.place).joinToString(" · ")
                Text(where, style = look.small)
            }
            // The first prompt is already on its way to this one.
            if (about.waiting.isEmpty()) TextButton(chooseFolder) { Text("Change") }
        }
        about.notes.forEach { NoteView(it, conversation, chooseModel, chooseFolder) }
    }
}

/** What's at the top of a screen. A warning has all the space that it needs. */
@Composable
fun Bar(
    title: String,
    note: String,
    back: (() -> Unit)?,
    isWarning: Boolean = false,
    /** It isn't about another screen, but about something that ends. */
    isOver: Boolean = false,
    actions: @Composable () -> Unit = {},
) {
    Column(Modifier.background(look.background).statusBarsPadding()) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(end = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (back != null) {
                val (icon, label) = if (isOver) Icon.Cross to "Close" else Icon.Back to "Back"
                IconButton(back) { Picture(icon, label, size = 24.dp, color = look.text) }
            }
            val start = if (back == null) 16.dp else 0.dp
            Column(Modifier.weight(1f).padding(start = start, top = 6.dp, bottom = 6.dp)) {
                val weight = FontWeight.SemiBold
                val style = look.body.copy(fontSize = 17.sp, lineHeight = 22.sp, fontWeight = weight)
                val isHead = Modifier.semantics { heading() }
                Text(title, isHead, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (note.isNotEmpty()) {
                    val color = if (isWarning) look.warning else look.quiet
                    val small = look.small.copy(lineHeight = 17.sp, color = color)
                    val most = if (isWarning) 3 else 1
                    Text(note, style = small, maxLines = most, overflow = TextOverflow.Ellipsis)
                }
            }
            actions()
        }
        HorizontalDivider(color = look.border)
    }
}

/** A sentence in the middle of an empty screen, and maybe what the user can do about it. */
@Composable
fun Hint(text: String, label: String? = null, act: () -> Unit = {}) {
    Column(
        Modifier.fillMaxSize().padding(32.dp),
        Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        val style = look.body.copy(color = look.quiet, textAlign = TextAlign.Center)
        Text(text, Modifier.widthIn(max = 360.dp), style = style)
        if (label != null) Outlined(act, Modifier.heightIn(min = 48.dp)) { Text(label) }
    }
}

@Composable
private fun Rows(conversation: Conversation, about: About) {
    val list = conversation.list
    var top by remember { mutableFloatStateOf(0f) }
    var link by remember { mutableStateOf<Link?>(null) }
    val open = remember { { it: Link -> link = it } }
    Follow(conversation)
    WatchQuestions(conversation) { top }
    Box(Modifier.fillMaxSize().onGloballyPositioned { top = it.positionInWindow().y }) {
        CompositionLocalProvider(LocalLinks provides open) {
            Selectable {
                val rows = conversation.rows
                LazyColumn(
                    Modifier.fillMaxSize()
                        // Nobody has to see how it gets to its place.
                        .graphicsLayer { alpha = if (conversation.place == null) 1f else 0f },
                    list,
                    PaddingValues(start = 16.dp, end = 16.dp, bottom = 16.dp),
                ) {
                    items(rows.size, { rows[it].id }, { rows[it].content::class }) { index ->
                        RowView(rows[index], conversation, isTop = index == 0)
                    }
                }
            }
        }
        Column(Modifier.align(Alignment.BottomEnd).padding(12.dp), horizontalAlignment = Alignment.End) {
            Jumps(conversation, about)
        }
    }
    link?.let { LinkDialog(it) { link = null } }
}

/** Leads to what's not on the screen: a question that waits, or the end. */
@Composable
private fun Jumps(conversation: Conversation, about: About) {
    val list = conversation.list
    val scope = rememberCoroutineScope()
    val question by remember(conversation) { derivedStateOf { conversation.openQuestion() } }
    val isOutOfSight by
        remember(conversation) {
            derivedStateOf {
                val shown = list.layoutInfo.visibleItemsInfo.map { it.index }
                val rows = question
                rows != null && shown.isNotEmpty() && shown.none { it in rows }
            }
        }
    val jump = question?.takeIf { isOutOfSight && about.isAsking }
    if (jump != null) {
        ExtendedFloatingActionButton(
            { scope.launch { list.animateScrollToItem(jump.first) } },
            containerColor = look.warning,
            contentColor = look.background,
        ) {
            Text("The agent needs your answer")
        }
    } else if (!conversation.follows && list.canScrollForward) {
        val go = {
            conversation.follows = true
            conversation.hasMoved = true
            conversation.goToEnd()
        }
        SmallFloatingActionButton(go) { Picture(Icon.Down, "To the end", color = look.text) }
    }
}

/** Keeps the view where it should be, and tells Rust where that is. */
@Composable
private fun Follow(conversation: Conversation) {
    val list = conversation.list
    LaunchedEffect(conversation, conversation.place) {
        val place = conversation.place ?: return@LaunchedEffect
        val index = conversation.rows.indexOfFirst { it.id == place.row }
        if (index >= 0) {
            list.scrollToItem(index)
            // Only now, it's known how high that row is.
            val row = list.layoutInfo.visibleItemsInfo.find { it.index == index }
            val above = if (place.isFound) list.layoutInfo.viewportSize.height / 4 else 0
            if (row != null) list.scrollToItem(index, (row.size * place.share).roundToInt() - above)
        }
        conversation.place = null
    }
    LaunchedEffect(conversation) {
        snapshotFlow { Triple(list.isScrollInProgress, list.canScrollForward, list.layoutInfo.viewportSize) }
            .collect { (moves, hasMore) ->
                when {
                    !hasMore -> conversation.follows = true
                    moves -> conversation.follows = false
                    conversation.follows -> conversation.goToEnd()
                }
            }
    }
    LaunchedEffect(conversation) {
        snapshotFlow {
                if (list.isScrollInProgress) conversation.hasMoved = true
                if (conversation.place == null) conversation.whereIsIt() else null
            }
            .conflate()
            .collect { place ->
                if (place != null) {
                    conversation.see(place.copy(isMoved = conversation.hasMoved))
                    conversation.hasMoved = list.isScrollInProgress
                }
                delay(PAUSE)
            }
    }
    // A long question starts at its start. Its end would only show buttons that don't count yet.
    val question by remember(conversation) { derivedStateOf { conversation.openQuestion()?.first } }
    LaunchedEffect(conversation, question) {
        val first = question ?: return@LaunchedEffect
        if (!conversation.follows || conversation.place != null) return@LaunchedEffect
        conversation.goToEnd()
        // One picture later, everything is where it belongs.
        delay(50)
        if ((list.layoutInfo.visibleItemsInfo.firstOrNull()?.index ?: 0) > first) {
            conversation.follows = false
            list.scrollToItem(first)
        }
    }
}
