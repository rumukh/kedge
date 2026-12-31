package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Pairing
import io.github.rumukh.sepulkit.Phone

/** Makes this phone and a computer know each other. */
@Composable
fun PairScreen(phone: Phone, back: () -> Unit, done: () -> Unit) {
    val address = rememberTextFieldState()
    val code = rememberTextFieldState()
    var scans by rememberSaveable { mutableStateOf(false) }
    var mayNotScan by rememberSaveable { mutableStateOf(false) }
    val pairing = phone.pairing
    DisposableEffect(phone) { onDispose { phone.pairing = null } }
    LaunchedEffect(pairing) { if (pairing is Pairing.Done) done() }
    val pair = { order: Order ->
        phone.pairing = Pairing.Trying
        phone.order(order)
    }
    val scan = askForCamera { isAllowed ->
        scans = isAllowed
        mayNotScan = !isAllowed
    }
    if (scans) {
        val found = { text: String ->
            scans = false
            pair(Order.PairWith(text))
        }
        return Scanner(found) { scans = false }
    }
    val hasCamera = hasCamera()
    val isTrying = pairing == Pairing.Trying
    Column(
        Modifier.fillMaxSize().background(look.background).navigationBarsPadding().imePadding()
    ) {
        Bar("Pair with a computer", "", back)
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(16.dp),
            Arrangement.spacedBy(14.dp),
        ) {
            val shows =
                if (hasCamera) "It shows a code that this phone can read." else "Then type what it shows."
            val how = "On the computer, run `sepulkit pair`, or choose Devices in its window. $shows"
            Text(withCode(how), style = look.body)
            if (hasCamera) {
                Button(scan, Modifier.heightIn(min = 48.dp), !isTrying) {
                    Picture(Icon.Camera, null, size = 20.dp, color = look.onAccent)
                    Spacer(Modifier.width(10.dp))
                    Text("Scan the code")
                }
                val instead =
                    if (mayNotScan) "This app may not use the camera. You can type what the computer shows:"
                    else "Or type what the computer shows:"
                Text(instead, Modifier.padding(top = 10.dp), style = look.small)
            }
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
                // It's only good for a few minutes. As a password, some phones would show a keyboard of
                // their own for it, and others the letters of another language.
                keyboardOptions =
                    plain.copy(
                        capitalization = KeyboardCapitalization.Characters,
                        keyboardType = KeyboardType.Ascii,
                    ),
            )
            (pairing as? Pairing.Failed)?.let {
                Text(withCode(it.problem), style = look.body.copy(color = look.danger))
            }
            val isReady = address.text.isNotBlank() && code.text.isNotBlank() && !isTrying
            val start = {
                pair(Order.Pair(address.text.trim().toString(), code.text.trim().toString()))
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
