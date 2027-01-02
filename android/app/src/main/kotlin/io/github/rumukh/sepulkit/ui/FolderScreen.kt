package io.github.rumukh.sepulkit.ui

import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Connection
import io.github.rumukh.sepulkit.Folder
import io.github.rumukh.sepulkit.Folders
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.SessionKey

/** Whoever taps again after this means it. In milliseconds. */
private const val ONCE_MORE = 2_000L

/**
 * Begins something new in a folder, or a chat if that's empty, and [begun] gets it. Until then, nothing happens on
 * the screen, so some people tap once more. Only the first tap counts.
 */
@Composable
fun beginning(phone: Phone, begun: (SessionKey, String) -> Unit): (Order.WorkIn) -> Unit {
    var asked by remember { mutableStateOf<Long?>(null) }
    LaunchedEffect(phone.begun) {
        val new = phone.begun
        // Another screen may have asked for it, while one comes and the other one goes.
        if (new != null && asked != null) {
            phone.begun = null
            asked = null
            begun(new.session, new.folder)
        }
    }
    return { order ->
        val now = SystemClock.uptimeMillis()
        if (asked.let { it == null || now - it > ONCE_MORE }) {
            asked = now
            // One that came when the user wasn't here any more would lead away at once.
            phone.begun = null
            phone.order(order)
        }
    }
}

/**
 * Where a chat begins. What it's about has nothing to do with any computer, so it's one that's there at the moment,
 * if possible.
 */
fun forChats(phone: Phone): Host? {
    val hosts = phone.hosts.orEmpty().filter { it.canChange && it.hasChats }
    val last = lastUsed(phone)
    return hosts.maxByOrNull { (if (it.connection == Connection.There) 2 else 0) + (if (it.id == last) 1 else 0) }
}

/**
 * Asks where an agent should work: in a new session, or in [session] from now on. [begun] gets the new
 * one, and [back] is where the user goes with the other one.
 */
@Composable
fun FolderScreen(
    phone: Phone,
    session: SessionKey?,
    back: () -> Unit,
    begun: (SessionKey, String) -> Unit,
) {
    val hosts = phone.hosts.orEmpty().filter { it.canChange }
    var chosen by rememberSaveable { mutableStateOf(session?.host ?: lastUsed(phone)) }
    val host = hosts.find { it.id == chosen } ?: hosts.firstOrNull()
    val search = rememberTextFieldState()
    val show: (String?) -> Unit = { folder ->
        search.clearText()
        host?.let { phone.order(Order.LookInto(it.id, folder)) }
    }
    LaunchedEffect(host?.id) {
        phone.folders = null
        show(null)
    }
    val folders = phone.folders?.takeIf { it.host == host?.id }?.folders
    val inside = folders as? Folders.Inside
    BackHandler(inside != null) { show(null) }
    val begin = beginning(phone, begun)
    val work = { folder: String ->
        if (host != null) begin(Order.WorkIn(host.id, folder, session))
        // A new session says so when it's there. For the others, there's nothing to wait for.
        if (session != null) back()
    }
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding().imePadding()) {
        val title = if (session == null) "Where should the agent work?" else "Where should it work now?"
        Bar(title, if (hosts.size > 1 && session == null) "" else host?.name.orEmpty(), back)
        if (hosts.size > 1 && session == null) Devices(hosts, host) { chosen = it.id }
        SearchField(search, "Find a folder")
        val words = search.text.split(' ').filter(String::isNotBlank)
        val about = session?.let { phone.conversation(it).about }
        // If its own folder is gone, a chat can go on in a new one.
        val offersChat = host?.hasChats == true && (about?.isChat != true || about.lacksFolder)
        val fits = { folder: Folder -> words.all { folder.shown.contains(it, ignoreCase = true) } }
        LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            when (folders) {
                null -> {}
                is Folders.Recent -> {
                    if (offersChat && words.all { "no folder chat".contains(it, ignoreCase = true) }) {
                        item("none") { Choice(Icon.Chats, "No folder", ABOUT_CHATS) { work("") } }
                    }
                    items(folders.folders.filter(fits), { it.path }) { FolderRow(it) { work(it.path) } }
                    item("another") { Way(Icon.Search, "Another folder", "") { show("~") } }
                }
                is Folders.Inside -> {
                    folders.above?.let { above ->
                        item("above") { Way(Icon.Up, "Up", folders.folder.shown) { show(above) } }
                    }
                    val note =
                        when {
                            folders.isComing -> "Loading…"
                            folders.problem != null -> folders.problem
                            folders.folders.isEmpty() -> "There are no folders in here."
                            else -> null
                        }
                    if (note != null) {
                        item("note") { Text(note, Modifier.padding(16.dp), style = look.small) }
                    }
                    items(folders.folders.filter { fits(it.copy(shown = it.name)) }, { it.path }) {
                        Way(Icon.Folder, it.name, "") { show(it.path) }
                    }
                }
            }
        }
        if (inside != null) {
            HorizontalDivider(color = look.border)
            OnFloor {
                val padding = Modifier.padding(horizontal = 16.dp, vertical = 10.dp)
                Button(
                    { work(inside.folder.path) },
                    padding.fillMaxWidth().heightIn(min = 48.dp),
                    enabled = inside.canWork && !inside.isComing,
                ) {
                    val text = if (inside.canWork) "Work in ${inside.folder.shown}" else "Choose a folder"
                    Text(text, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                }
            }
        }
    }
}

private const val ABOUT_CHATS = "Only ask something. The agent gets an empty folder."

/** Most people go on with the computer that they've used last. */
private fun lastUsed(phone: Phone): String? =
    phone.sessions?.sessions?.maxByOrNull { it.started }?.key?.host

@Composable
private fun Devices(hosts: List<Host>, chosen: Host?, choose: (Host) -> Unit) {
    Row(
        Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
        Arrangement.spacedBy(8.dp),
    ) {
        for (host in hosts) {
            FilterChip(host == chosen, { choose(host) }, { Text(host.name) })
        }
    }
}

/** One that somebody has worked in before. */
@Composable
private fun FolderRow(folder: Folder, choose: () -> Unit) =
    Choice(Icon.Folder, folder.name, folder.shown, isPath = true, choose)

/** The end of a path says more than its start. */
@Composable
private fun Choice(icon: Icon, name: String, about: String, isPath: Boolean = false, choose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClick = choose)
            .heightIn(min = 56.dp)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        Arrangement.spacedBy(14.dp),
        Alignment.CenterVertically,
    ) {
        Picture(icon, null, size = 22.dp)
        Column(Modifier.weight(1f)) {
            Text(name, style = look.line, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (isPath) Text(about, style = look.small, maxLines = 1, overflow = TextOverflow.StartEllipsis)
            else Text(about, style = look.small)
        }
    }
}

/** Leads to other folders. */
@Composable
private fun Way(icon: Icon, name: String, note: String, go: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClick = go)
            .heightIn(min = 52.dp)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        Arrangement.spacedBy(14.dp),
        Alignment.CenterVertically,
    ) {
        Picture(icon, null, size = 22.dp)
        Text(name, Modifier.weight(1f, fill = note.isEmpty()), style = look.line)
        if (note.isNotEmpty()) {
            Text(note, Modifier.weight(3f), style = look.small, maxLines = 1, overflow = TextOverflow.StartEllipsis)
        } else {
            Picture(Icon.Closed, null)
        }
    }
}
