package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.About
import io.github.rumukh.sepulkit.AllowsAll
import io.github.rumukh.sepulkit.Scope

/**
 * Says that nothing here asks the user before it happens, if that's so. A tap says what that means, and
 * leads back. Whoever can't change it has no [askAgain], but has to see it, too.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AllAllowed(about: About, askAgain: (() -> Unit)?) {
    val name = name(about) ?: return
    var isOpen by remember(about.allowsAll) { mutableStateOf(false) }
    val open = Modifier.clickable(onClickLabel = "Change that", role = Role.Button) { isOpen = true }
    Row(
        Modifier.clip(RoundedCornerShape(10.dp))
            .then(if (askAgain != null) open.heightIn(min = 44.dp).padding(horizontal = 6.dp) else Modifier),
        Arrangement.spacedBy(6.dp),
        Alignment.CenterVertically,
    ) {
        Picture(Icon.Warning, null, size = space(1f), color = look.warning)
        Text(name, Modifier.weight(1f, fill = false), style = look.small.copy(color = look.warning))
        if (askAgain != null) Picture(Icon.Closed, null, size = space(1f), color = look.warning)
    }
    if (isOpen && askAgain != null) {
        val close = { isOpen = false }
        // Half of it wouldn't always have the button.
        val state = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))
        ModalBottomSheet(close, sheetState = state, containerColor = look.background) {
            AboutAllAllowed(about) {
                close()
                askAgain()
            }
        }
    }
}

private fun name(about: About): String? =
    when (about.allowsAll) {
        AllowsAll.No -> null
        AllowsAll.Here ->
            when (about.scope) {
                Scope.Session -> "Allow all"
                Scope.Run -> "Allow all, in this run"
                Scope.AllRuns -> "Allow all, in all runs"
            }
        AllowsAll.Everywhere -> "Allow all, in all sessions"
    }

/** What nobody is asked for any more. */
private fun describe(about: About): String {
    val always = "not even before something that can't be undone."
    if (about.allowsAll == AllowsAll.Everywhere) {
        return "That's on for all sessions on ${about.place}, so nothing in this one asks you any more, $always " +
            "To switch it off for all of them, use the settings in the window of Sepulkit, or run " +
            "“sepulkit allow-all off” on ${about.place}."
    }
    return when (about.scope) {
        Scope.Session -> "Nothing in this session asks you any more, $always"
        Scope.Run -> "Nothing in this run asks you any more, $always"
        Scope.AllRuns -> "Nothing asks you any more in any run of this automation, now and later, $always"
    }
}

/** What the way back is called. It's for as much as that. */
private fun wayBack(about: About): String {
    val isEverywhere = about.allowsAll == AllowsAll.Everywhere
    return when (about.scope) {
        Scope.Session -> if (isEverywhere) "Ask me in this session" else "Ask me again"
        Scope.Run -> if (isEverywhere) "Ask me in this run" else "Ask me again"
        Scope.AllRuns -> if (isEverywhere) "Ask me in all runs of this automation" else "Ask me again in all runs"
    }
}

@Composable
fun AboutAllAllowed(about: About, askAgain: () -> Unit) {
    Column(
        Modifier.verticalScroll(rememberScrollState())
            .navigationBarsPadding()
            .padding(start = 20.dp, end = 20.dp, bottom = 20.dp),
        Arrangement.spacedBy(12.dp),
    ) {
        val style = look.line.copy(fontWeight = FontWeight.SemiBold)
        Text(name(about).orEmpty(), Modifier.semantics { heading() }, style = style)
        Text(describe(about), style = look.line)
        // The computer doesn't know a new one yet, so nobody can say anything about it.
        if (about.isNew) return@Column
        val then =
            when (about.isTrusted) {
                true ->
                    "You trust this folder. So without this, the agent only asks before something that " +
                        "can't be undone."
                false ->
                    if (about.isLocked) {
                        "You don't trust this folder. So without this, the agent asks before it does more " +
                            "than it may there."
                    } else {
                        "Without this, the agent asks before every change and every command."
                    }
                null -> null
            }
        if (then != null) Text(then, style = look.small)
        Outlined(askAgain, Modifier.heightIn(min = 48.dp)) { Text(wayBack(about)) }
    }
}
