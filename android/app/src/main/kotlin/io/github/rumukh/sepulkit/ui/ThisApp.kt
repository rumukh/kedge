package io.github.rumukh.sepulkit.ui

import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.rumukh.sepulkit.BuildConfig
import io.github.rumukh.sepulkit.Updates
import io.github.rumukh.sepulkit.Updates.State
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Which version this is, whether there's a later one, and whose work is in it. */
@Composable
fun ThisApp(updates: Updates, showLicences: () -> Unit) {
    val context = LocalContext.current
    val browser = LocalUriHandler.current
    LifecycleResumeEffect(updates) {
        updates.comeBack()
        onPauseOrDispose {}
    }
    val state = updates.state
    val text =
        when (state) {
            State.Unknown -> "This is version ${BuildConfig.VERSION_NAME}."
            State.Looking -> "Looking for a later version…"
            State.Latest -> "This is version ${BuildConfig.VERSION_NAME}, and there's no later one."
            is State.Later -> {
                val size = Formatter.formatShortFileSize(context, state.release.size)
                "Version ${state.release.version} is out. It's $size."
            }
            is State.Coming ->
                if (state.share < 1f) "Getting version ${state.release.version}…"
                else "Installing version ${state.release.version}. The app closes for that."
            is State.Asks -> "Android wants to know whether you want version ${state.release.version}."
            is State.Failed -> state.problem
        }
    Column(Modifier.fillMaxWidth()) {
        Text(text, Modifier.padding(horizontal = 16.dp, vertical = 6.dp), style = look.line)
        if (state is State.Coming) {
            LinearProgressIndicator(
                { state.share },
                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
            )
        }
        FlowRow(Modifier.padding(horizontal = 4.dp)) {
            when (state) {
                State.Unknown,
                State.Latest -> TextButton(updates::look) { Text("Look for a later one") }
                is State.Later -> {
                    TextButton({ updates.get(state.release) }) { Text("Update") }
                    TextButton({ browser.openUri(state.release.about) }) { Text("What's new?") }
                }
                is State.Asks -> TextButton({ updates.ask(state.question) }) { Text("Go on") }
                is State.Failed -> {
                    val page = state.page
                    if (page == null) TextButton(updates::look) { Text("Try again") }
                    else TextButton({ browser.openUri(page) }) { Text("Open its page") }
                }
                State.Looking,
                is State.Coming -> {}
            }
            TextButton(showLicences) { Text("Licences") }
        }
    }
}

/** What other people have made for this app, and under which conditions. */
@Composable
fun LicencesScreen(back: () -> Unit) {
    val context = LocalContext.current
    val parts by
        produceState(emptyList<String>()) {
            value =
                withContext(Dispatchers.IO) {
                    val text = context.assets.open("licences.txt").use { it.readBytes().decodeToString() }
                    text.split("\n\n").map(String::trim).filter(String::isNotEmpty)
                }
        }
    Column(Modifier.fillMaxSize().background(look.background)) {
        Bar("Licences", "", back)
        Selectable {
            val bottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
            val space = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = bottom + 16.dp)
            LazyColumn(Modifier.fillMaxSize(), contentPadding = space) {
                items(parts.size) { index ->
                    Text(parts[index], Modifier.padding(bottom = 10.dp), style = look.small)
                }
            }
        }
    }
}
