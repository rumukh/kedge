package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.LONGEST_TEXT
import io.github.rumukh.sepulkit.MOST_PICTURES
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import io.github.rumukh.sepulkit.Session
import io.github.rumukh.sepulkit.SessionKey
import io.github.rumukh.sepulkit.Shared

/** Whoever looks for an older one searches for it. */
private const val MOST = 40

/** Asks which agent gets this. [choose] gets its session, and [start] leads to a new one. */
@Composable
fun ShareScreen(
    phone: Phone,
    shared: Shared,
    back: () -> Unit,
    start: () -> Unit,
    choose: (SessionKey) -> Unit,
) {
    val search = rememberTextFieldState()
    LaunchedEffect(phone) {
        snapshotFlow {
                Order.List(search.text.toString().trim(), MOST, isArchive = false, openRuns = emptyList())
            }
            .collect(phone::order)
    }
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding().imePadding()) {
        Bar("Who is it for?", described(shared), back)
        val hosts = phone.hosts?.filter { it.canChange }?.map { it.id } ?: return@Column
        if (hosts.isEmpty()) {
            return@Column Hint("First pair this phone with a computer, with full control.")
        }
        if (shared.text.length > LONGEST_TEXT) {
            return@Column Hint("This text is too long to share it. You can copy it, and paste it into a prompt.")
        }
        SearchField(search, "Find a session")
        LazyColumn(Modifier.fillMaxSize()) {
            if (search.text.isBlank()) item("new") { New(start) }
            val all = phone.sessions?.sessions.orEmpty()
            val possible = all.filter { it.key.host in hosts && it.damage == null }
            val now = System.currentTimeMillis()
            // Those where an agent works change all the time, and nothing should move under a finger. A run
            // gets into another row when it's over, so they come last.
            val order = compareBy<Session> { it.isRun }.thenByDescending { it.started }
            items(possible.sortedWith(order), ::rowKey) {
                SessionRow(it, now, { choose(it.key) }, choose = null)
            }
        }
    }
}

@Composable
private fun New(choose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(role = Role.Button, onClick = choose)
            .heightIn(min = 60.dp)
            .padding(horizontal = 16.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Picture(Icon.Add, null, size = 18.dp, color = look.accent)
        val style = look.line.copy(color = look.accent, fontWeight = FontWeight.SemiBold)
        Text("New session", style = style)
    }
}

/** What it is, so that nobody sends the wrong thing. */
fun described(shared: Shared): String {
    val pictures =
        when (val count = shared.pictures.size) {
            0 -> null
            1 -> "A picture"
            in 2..MOST_PICTURES -> "$count pictures"
            else -> "More than $MOST_PICTURES pictures"
        }
    val file = if (shared.texts.isEmpty()) null else "A text"
    val text = shared.text.lineSequence().firstOrNull { it.isNotBlank() }?.trim()
    return listOfNotNull(pictures, file, text).joinToString(": ")
}
