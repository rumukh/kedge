package io.github.rumukh.sepulkit.ui

import android.content.ActivityNotFoundException
import android.content.ClipData
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.rumukh.sepulkit.Host
import io.github.rumukh.sepulkit.HostWay
import io.github.rumukh.sepulkit.Need
import io.github.rumukh.sepulkit.Order
import io.github.rumukh.sepulkit.Phone
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** After so long, somebody may want to try it again, in milliseconds. */
private const val PATIENCE = 5_000L

/** What a computer needs before agents can work there, or what it's busy with. */
@Composable
fun NeedView(host: Host, need: Need, phone: Phone, modifier: Modifier = Modifier) {
    val gate = LocalGate.current
    // It takes a moment until the computer has done it, and then it needs something else or nothing.
    var isBusy by remember(need) { mutableStateOf(false) }
    if (isBusy) {
        LaunchedEffect(need) {
            delay(PATIENCE)
            isBusy = false
        }
    }
    val settle = { way: HostWay ->
        isBusy = true
        phone.order(Order.Settle(host.id, way))
    }
    val color = if (need.isUrgent) look.warning else look.quiet
    val icon = if (need.ways.any { it.way !is HostWay.Decide }) Icon.Person else Icon.Clock
    Column(
        modifier
            .padding(horizontal = 12.dp, vertical = 4.dp)
            .fillMaxWidth()
            .background(look.surface, RoundedCornerShape(12.dp))
            .padding(start = 14.dp, end = 14.dp, top = 12.dp, bottom = if (need.ways.isEmpty()) 12.dp else 4.dp)
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Picture(icon, null, size = 22.dp, color = color)
            Column(Modifier.weight(1f)) {
                Text(need.title, style = look.line)
                Text(need.text, style = look.small)
            }
        }
        need.code?.let { Code(it) }
        if (need.ways.isEmpty()) return@Column
        FlowRow(Modifier.fillMaxWidth(), Arrangement.End, itemVerticalAlignment = Alignment.CenterVertically) {
            for ((label, way) in need.ways) {
                // Whoever has found the phone can still leave everything as it is.
                val isHarmless = way is HostWay.SignOut || way is HostWay.Decide && !way.stops
                val act = { if (isHarmless) settle(way) else gate.pass { settle(way) } }
                TextButton(act, enabled = !isBusy) { Text(label) }
            }
            val (code, page) = need.code to need.page
            if (code != null && page != null) OpenPage(code, page)
        }
    }
}

private val HostWay.Decide.stops
    get() = decision == HostWay.Decision.Interrupt

/** Somebody may want to type it on another device. */
@Composable
private fun Code(code: String) {
    SelectionContainer(Modifier.padding(start = 34.dp, top = 10.dp)) {
        val style = look.mono.copy(fontSize = 22.sp, lineHeight = 28.sp)
        val shape = RoundedCornerShape(8.dp)
        Text(code, Modifier.border(1.dp, look.border, shape).padding(horizontal = 12.dp, vertical = 6.dp), style = style)
    }
}

@Composable
private fun OpenPage(code: String, page: Need.Page) {
    val clipboard = LocalClipboard.current
    val browser = LocalUriHandler.current
    val scope = rememberCoroutineScope()
    val open = {
        scope.launch {
            clipboard.setClipEntry(ClipEntry(ClipData.newPlainText(null, code)))
            try {
                browser.openUri(page.address)
            } catch (_: ActivityNotFoundException) {
                // The address is there to read, so they can use another device.
            } catch (_: IllegalArgumentException) {
            }
        }
        Unit
    }
    Button(open, Modifier.padding(vertical = 4.dp).heightIn(min = 44.dp)) {
        Text("Copy and open ${page.name}")
    }
}
