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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Alerts
import io.github.rumukh.sepulkit.Connection
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Pairing
import io.github.rumukh.sepulkit.Phone

/** The devices that this phone is paired with. */
@Composable
fun DevicesScreen(phone: Phone, back: () -> Unit, pair: () -> Unit) {
    var chosen by remember { mutableStateOf<String?>(null) }
    val hosts = phone.hosts.orEmpty()
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding()) {
        Bar("Devices", "", back) {
            IconButton(pair) {
                Picture(Icon.Add, "Pair with another computer", size = 24.dp, color = look.text)
            }
        }
        Column(Modifier.verticalScroll(rememberScrollState())) {
            for (host in hosts) {
                DeviceRow(host) { chosen = host.id }
            }
            if (hosts.isEmpty()) {
                val text = "This phone isn't paired with any computer yet."
                Text(text, Modifier.padding(16.dp), style = look.small)
            }
        }
    }
    hosts.find { it.id == chosen }?.let { DeviceDialog(it, phone::order) { chosen = null } }
}

private fun state(host: Host): String =
    when (host.connection) {
        Connection.There -> "Connected"
        Connection.Connecting -> "Connecting…"
        Connection.LockedOut -> "Doesn't let this phone in any more"
        Connection.Away -> {
            val seen = host.seen?.let { ". Last seen: ${time(it, System.currentTimeMillis())}" }
            "Isn't there${seen.orEmpty()}"
        }
    }

private fun rights(host: Host): String =
    if (host.canChange) "This phone can do everything there." else "This phone can only watch there."

@Composable
private fun DeviceRow(host: Host, choose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClick = choose)
            .heightIn(min = 64.dp)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        Arrangement.spacedBy(14.dp),
        Alignment.CenterVertically,
    ) {
        val isThere = host.connection == Connection.There
        Picture(Icon.Device, null, size = 24.dp, color = if (isThere) look.accent else look.quiet)
        Column(Modifier.weight(1f)) {
            Text(host.name, style = look.line.copy(fontWeight = FontWeight.SemiBold))
            Text("${state(host)}. ${rights(host)}", style = look.small)
        }
    }
}

@Composable
private fun DeviceDialog(host: Host, order: (Order) -> Unit, close: () -> Unit) {
    var isSure by remember { mutableStateOf(false) }
    val name = rememberTextFieldState(host.name)
    if (isSure) {
        return AlertDialog(
            close,
            title = { Text("Forget ${host.name}?") },
            text = {
                val text =
                    "Its sessions won't be here any more. To see them again, you'd have to pair " +
                        "this phone with it once more."
                Text(text)
            },
            confirmButton = {
                TextButton({
                    order(Order.Forget(host.id))
                    close()
                }) {
                    Text("Forget", color = look.danger)
                }
            },
            dismissButton = { TextButton(close) { Text("Cancel") } },
        )
    }
    val finish = {
        val new = name.text.toString().trim()
        if (new.isNotEmpty() && new != host.name) order(Order.Rename(host.id, new))
        close()
    }
    AlertDialog(
        finish,
        title = { Text(host.name) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                OutlinedTextField(
                    name,
                    label = { Text("Name") },
                    lineLimits = TextFieldLineLimits.SingleLine,
                )
                Text("${state(host)}. ${rights(host)}")
                host.problem?.let { Text(it, color = look.quiet) }
                if (host.alerts == Alerts.TooOld) {
                    val text =
                        "As long as this app is closed, this phone doesn't hear when an agent needs you " +
                            "there. For that, the computer needs Sepulkit $FIRST or later."
                    Text(text)
                }
                val more = listOfNotNull(host.address, host.version?.let { "version $it" })
                if (more.isNotEmpty()) Text(more.joinToString(" · "), style = look.small)
            }
        },
        confirmButton = { TextButton(finish) { Text("Done") } },
        dismissButton = { TextButton({ isSure = true }) { Text("Forget", color = look.danger) } },
    )
}

/** Makes this phone and a computer know each other. */
@Composable
fun PairScreen(phone: Phone, back: () -> Unit, done: () -> Unit) {
    val address = rememberTextFieldState()
    val code = rememberTextFieldState()
    val pairing = phone.pairing
    DisposableEffect(phone) { onDispose { phone.pairing = null } }
    LaunchedEffect(pairing) { if (pairing is Pairing.Done) done() }
    Column(
        Modifier.fillMaxSize().background(look.background).navigationBarsPadding().imePadding()
    ) {
        Bar("Pair with a computer", "", back)
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(16.dp),
            Arrangement.spacedBy(14.dp),
        ) {
            val how = buildAnnotatedString {
                append("On the computer, run ")
                withStyle(SpanStyle(fontFamily = FontFamily.Monospace)) { append("sepulkit pair") }
                append(", or choose Devices in its window. Then type what it shows.")
            }
            Text(how, style = look.body)
            val plain =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.None,
                    autoCorrectEnabled = false,
                    keyboardType = KeyboardType.Uri,
                )
            OutlinedTextField(
                address,
                Modifier.fillMaxWidth(),
                label = { Text("Address") },
                lineLimits = TextFieldLineLimits.SingleLine,
                keyboardOptions = plain,
            )
            OutlinedTextField(
                code,
                Modifier.fillMaxWidth(),
                label = { Text("Code") },
                lineLimits = TextFieldLineLimits.SingleLine,
                keyboardOptions =
                    plain.copy(
                        capitalization = KeyboardCapitalization.Characters,
                        keyboardType = KeyboardType.Password,
                    ),
            )
            (pairing as? Pairing.Failed)?.let {
                Text(it.problem, style = look.body.copy(color = look.danger))
            }
            val isTrying = pairing == Pairing.Trying
            val isReady = address.text.isNotBlank() && code.text.isNotBlank() && !isTrying
            val start = {
                phone.pairing = Pairing.Trying
                phone.order(Order.Pair(address.text.trim().toString(), code.text.trim().toString()))
            }
            Button(start, Modifier.heightIn(min = 48.dp), isReady) {
                Text(if (isTrying) "Pairing…" else "Pair")
            }
            val note =
                "Whoever has this phone can then do on the computer what you can do there, unless " +
                    "you choose there that it may only watch."
            Text(note, style = look.small)
        }
    }
}
