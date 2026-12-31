package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Asks
import io.github.rumukh.sepulkit.Gate
import io.github.rumukh.sepulkit.Hears
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.Updates
import io.github.rumukh.sepulkit.Wishes

/** What makes sure that it's the user before a computer does something. */
val LocalGate = staticCompositionLocalOf { Gate { _, act -> act() } }

@Composable
fun SettingsScreen(
    wishes: Wishes,
    updates: Updates,
    hosts: List<Host>,
    hasStopped: Boolean,
    hasLock: Boolean,
    hear: (Hears) -> Unit,
    showLicences: () -> Unit,
    back: () -> Unit,
) {
    val gate = LocalGate.current
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding()) {
        Bar("Settings", "", back)
        Column(Modifier.verticalScroll(rememberScrollState()).padding(vertical = 12.dp)) {
            Head("Hear from your agents when this app is closed")
            HearOptions(wishes.hears ?: Hears.WhileOpen, hosts, hasStopped, hear)
            Spacer(Modifier.height(20.dp))
            Head("Before a computer does something")
            if (hasLock) {
                Column(Modifier.selectableGroup()) {
                    Option("Ask for my fingerprint, unless the phone was unlocked in the last 5 minutes", wishes.asks == Asks.AfterAWhile) {
                        gate.pass { wishes.ask(Asks.AfterAWhile) }
                    }
                    Option("Always ask for my fingerprint", wishes.asks == Asks.Always) {
                        wishes.ask(Asks.Always)
                    }
                    Option("Never ask", wishes.asks == Asks.Never) {
                        gate.pass { wishes.ask(Asks.Never) }
                    }
                }
                Explain("If there's no fingerprint, it's the PIN or the pattern of the phone. Reading, denying and stopping always work without it.")
            } else {
                Explain("This phone has no screen lock, so there's nothing that it could ask for. Whoever finds it can do everything on your computers that you can.")
            }
            Spacer(Modifier.height(20.dp))
            Head("This app")
            ThisApp(updates, showLicences)
        }
    }
}

@Composable
private fun Head(text: String) {
    val padding = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
    val style = look.line.copy(fontWeight = FontWeight.SemiBold)
    Text(text, padding.semantics { heading() }, style = style)
}

@Composable
fun Option(text: String, isChosen: Boolean, about: String? = null, choose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .selectable(isChosen, role = Role.RadioButton, onClick = choose)
            .heightIn(min = 52.dp)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        Arrangement.spacedBy(14.dp),
        Alignment.CenterVertically,
    ) {
        RadioButton(isChosen, onClick = null)
        Column {
            Text(text, style = look.line)
            if (about != null) Text(about, style = look.small)
        }
    }
}

@Composable
private fun Explain(text: String) {
    Text(text, Modifier.padding(horizontal = 16.dp, vertical = 10.dp), style = look.small)
}
