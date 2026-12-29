package io.github.rumukh.sepulkit.ui

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.app.NotificationManagerCompat
import androidx.core.net.toUri
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.rumukh.sepulkit.Alerts
import io.github.rumukh.sepulkit.Hears
import io.github.rumukh.sepulkit.Host

/** Asks a new user how they want to hear from their agents. */
@Composable
fun HearScreen(
    hears: Hears?,
    hosts: List<Host>,
    hasStopped: Boolean,
    choose: (Hears) -> Unit,
    back: () -> Unit,
) {
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding()) {
        Bar("When this app is closed", "", back)
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
            val question =
                "Sometimes an agent needs your answer before it can go on. How should this phone " +
                    "tell you?"
            Text(question, Modifier.padding(16.dp), style = look.body)
            HearOptions(hears, hosts, hasStopped, choose)
        }
        Button(back, Modifier.padding(16.dp).fillMaxWidth().heightIn(min = 48.dp), hears != null) {
            Text("Done")
        }
    }
}

/**
 * How the user hears from their agents while the app is closed, and what's in the way of that. Whoever
 * chooses something is asked for what Android needs for it. [hasStopped] says that the phone hasn't let
 * the app work, whatever the user has chosen.
 */
@Composable
fun HearOptions(hears: Hears?, hosts: List<Host>, hasStopped: Boolean, choose: (Hears) -> Unit) {
    val context = LocalContext.current
    val allowed = remember { Allowed(context.applicationContext) }
    // They may have changed it in the settings of Android.
    LifecycleResumeEffect(allowed) {
        allowed.look()
        onPauseOrDispose {}
    }
    val settings = rememberLauncherForActivityResult(StartActivityForResult()) { allowed.look() }
    val open = { intent: Intent ->
        try {
            settings.launch(intent)
        } catch (_: ActivityNotFoundException) {
            // Every phone has this one.
            settings.launch(allowed.settings())
        }
    }
    var next by remember { mutableStateOf<Hears?>(null) }
    val notifications =
        rememberLauncherForActivityResult(RequestPermission()) {
            allowed.look()
            // Android has kept something back until now.
            next?.let(choose)
            if (needsToRun(next) && !allowed.canRun) open(allowed.askToRun())
        }
    val take = { chosen: Hears ->
        choose(chosen)
        next = chosen
        when {
            chosen == Hears.WhileOpen -> {}
            !allowed.canShow && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU ->
                notifications.launch(Manifest.permission.POST_NOTIFICATIONS)
            needsToRun(chosen) && !allowed.canRun -> open(allowed.askToRun())
        }
    }
    Column(Modifier.selectableGroup()) {
        for (option in Hears.entries) {
            Option(name(option), option == hears, about(option)) { take(option) }
        }
    }
    for (host in hosts.filter { it.alerts == Alerts.TooOld }) {
        Obstacle("Sepulkit on ${host.name} is too old for that. It needs version $FIRST or later.")
    }
    if (hears == null || hears == Hears.WhileOpen) return
    if (!allowed.canShow) {
        Obstacle("Android doesn't show notifications of this app.", "Allow them") {
            open(allowed.notifications())
        }
    }
    if (needsToRun(hears) && !allowed.canRun) {
        val why =
            if (isStrict) "This phone stops this app while it's locked, and then nothing reaches you. "
            else "To save battery, Android may end this app. Then you'd hear later. "
        val how = if (isVivo) "On the page that opens, choose \"Allow background power usage\"." else ""
        Obstacle((why + how).trim(), "Let it run") { open(allowed.askToRun()) }
    } else if (isStrict || hasStopped) {
        val text =
            "This phone ends apps in the background on its own. If you hear too late, allow this app " +
                "in its settings to start by itself, and don't swipe it away in the list of open apps."
        Obstacle(text, "Settings of this app") { open(allowed.settings()) }
    }
}

/** Before this version, a computer can't say that an agent needs somebody while the app is closed. */
const val FIRST = "0.6.0"

private fun name(hears: Hears): String =
    when (hears) {
        Hears.AtOnce -> "At once"
        Hears.NowAndThen -> "Within a quarter of an hour"
        Hears.WhileOpen -> "Not at all"
    }

private fun about(hears: Hears): String =
    when (hears) {
        Hears.AtOnce ->
            "The phone stays connected to your computers. For that, Android shows a small " +
                "notification all the time."
        Hears.NowAndThen -> "The phone has a look now and then."
        Hears.WhileOpen -> "You only hear from your agents while this app is open."
    }

/** Something that keeps the user from hearing of their agents, and what they can do about it. */
@Composable
private fun Obstacle(text: String, label: String? = null, act: () -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth().padding(start = 18.dp, end = 16.dp, top = 12.dp),
        Arrangement.spacedBy(14.dp),
        Alignment.Top,
    ) {
        Picture(Icon.Warning, null, color = look.warning)
        Column {
            Text(text, style = look.small)
            if (label != null) {
                TextButton(act, contentPadding = PaddingValues(end = 12.dp)) { Text(label) }
            }
        }
    }
}

/** These makers stop or end apps in cases in which Android would let them work. */
private val STRICT =
    setOf("vivo", "iqoo", "oppo", "realme", "oneplus", "xiaomi", "redmi", "poco", "huawei", "honor", "meizu")

private val isStrict
    get() = Build.MANUFACTURER.lowercase() in STRICT

/** Instead of Android's question, these phones have a page with three answers. */
private val isVivo
    get() = Build.MANUFACTURER.lowercase() in setOf("vivo", "iqoo")

/** Whether that only works if the app may use the battery as it likes. */
private fun needsToRun(hears: Hears?) =
    hears == Hears.AtOnce || hears == Hears.NowAndThen && isStrict

/** What Android lets this app do while nobody looks at it. */
@Stable
private class Allowed(private val context: Context) {
    var canShow by mutableStateOf(true)
        private set

    var canRun by mutableStateOf(true)
        private set

    fun look() {
        canShow = NotificationManagerCompat.from(context).areNotificationsEnabled()
        val power = context.getSystemService(PowerManager::class.java)
        canRun = power.isIgnoringBatteryOptimizations(context.packageName)
    }

    fun notifications(): Intent =
        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)

    fun settings(): Intent =
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, "package:${context.packageName}".toUri())

    // Google's shop only wants this from some kinds of apps. This one isn't there, and it's nothing
    // else than a messenger: the user waits for what it says.
    @SuppressLint("BatteryLife")
    fun askToRun(): Intent =
        Intent(
            Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
            "package:${context.packageName}".toUri(),
        )
}
