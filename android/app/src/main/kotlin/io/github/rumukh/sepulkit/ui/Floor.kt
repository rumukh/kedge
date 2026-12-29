package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * How high it is what the user needs at the bottom of the screen, such as the prompt. Messages are above
 * that. While one screen takes the place of another, both are there for a moment.
 */
class Floor {
    private val heights = mutableStateMapOf<Any, Dp>()

    val height: Dp
        get() = heights.values.maxOrNull() ?: 0.dp

    fun put(what: Any, height: Dp) {
        heights[what] = height
    }

    fun remove(what: Any) {
        heights.remove(what)
    }
}

val LocalFloor = staticCompositionLocalOf { Floor() }

/** Something at the bottom of the screen that no message may cover. */
@Composable
fun OnFloor(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    val floor = LocalFloor.current
    val density = LocalDensity.current
    val what = remember { Any() }
    DisposableEffect(floor) { onDispose { floor.remove(what) } }
    Box(modifier.onSizeChanged { floor.put(what, with(density) { it.height.toDp() }) }) { content() }
}
