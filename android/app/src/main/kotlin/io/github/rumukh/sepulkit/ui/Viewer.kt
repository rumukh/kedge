package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import io.github.rumukh.sepulkit.Pictures
import io.github.rumukh.sepulkit.Viewed
import io.github.rumukh.sepulkit.share
import kotlin.math.max
import kotlin.math.min
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** So much larger is an image that somebody has tapped twice. */
private const val CLOSER = 2.5f

private const val CLOSEST = 10f

/** Images in full size, one after the other. */
@Composable
fun Viewer(viewed: Viewed, pictures: Pictures, close: () -> Unit) {
    val whole = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)
    Dialog(close, whole) {
        // What Android writes at the top has to be visible on black.
        val view = LocalView.current
        SideEffect {
            val window = (view.parent as? DialogWindowProvider)?.window ?: return@SideEffect
            val bars = WindowCompat.getInsetsController(window, view)
            bars.isAppearanceLightStatusBars = false
            bars.isAppearanceLightNavigationBars = false
        }
        ViewerContent(viewed, pictures, close)
    }
}

@Composable
fun ViewerContent(viewed: Viewed, pictures: Pictures, close: () -> Unit) {
    val pager = rememberPagerState(viewed.start) { viewed.images.size }
    var isBare by remember { mutableStateOf(false) }
    Box(Modifier.fillMaxSize().background(Color.Black)) {
        HorizontalPager(pager, Modifier.fillMaxSize(), pageSpacing = 24.dp) { page ->
            Large(viewed.images[page], pictures, pager.settledPage == page) { isBare = !isBare }
        }
        if (!isBare) {
            val count = viewed.images.size
            val place = if (count > 1) "${pager.currentPage + 1} of $count" else null
            Top(viewed.images[pager.currentPage], place, pictures, close)
        }
    }
}

@Composable
private fun Top(shown: Viewed.Shown, place: String?, pictures: Pictures, close: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val sides = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top)
    Row(
        Modifier.fillMaxWidth()
            .background(Color.Black.copy(alpha = 0.55f))
            .windowInsetsPadding(sides)
            .padding(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(close) { Picture(Icon.Cross, "Close", size = 24.dp, color = Color.White) }
        Column(Modifier.weight(1f).padding(horizontal = 4.dp)) {
            val style = look.line.copy(color = Color.White)
            Text(shown.name, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
            place?.let { Text(it, style = look.small.copy(color = Color.White.copy(alpha = 0.8f))) }
        }
        val send: () -> Unit = {
            scope.launch {
                try {
                    share(context, pictures.find(shown.source, null), shown.name)
                } catch (_: Pictures.Unshowable) {
                    // Then it isn't shown either, and says why.
                }
            }
        }
        IconButton(send) { Picture(Icon.Share, "Share", size = 24.dp, color = Color.White) }
    }
}

/** It's as large as the screen, and with two fingers or two taps, larger. */
@Composable
private fun Large(shown: Viewed.Shown, pictures: Pictures, isCurrent: Boolean, tap: () -> Unit) {
    var tries by remember { mutableIntStateOf(0) }
    BoxWithConstraints(Modifier.fillMaxSize(), Alignment.Center) {
        val screen = IntSize(constraints.maxWidth, constraints.maxHeight)
        val (picture, problem, isLate) = loaded(Pictures.Wish(shown.source, screen), pictures, tries)
        when {
            picture != null -> {
                val space = Size(screen.width.toFloat(), screen.height.toFloat())
                val (width, height) = picture.image.run { width.toFloat() to height.toFloat() }
                val fits = min(space.width / width, space.height / height)
                val size = Size(width * fits, height * fits)
                val zoom = remember(space, size) { Zoom(space, size) }
                LaunchedEffect(isCurrent) { if (!isCurrent) zoom.reset() }
                // All of it can be large, so it only comes if somebody looks closer. Until then, they see
                // the one for the screen.
                var isClose by remember { mutableStateOf(false) }
                LaunchedEffect(zoom) {
                    snapshotFlow { zoom.scale > 1f }.first { it }
                    isClose = true
                }
                val all =
                    if (isClose) loaded(Pictures.Wish(shown.source, Pictures.ALL), pictures, tries) else null
                val image = all?.picture?.image ?: picture.image
                val middle = Offset(space.width / 2, space.height / 2)
                val fingers = rememberTransformableState { at, factor, move, _ ->
                    zoom.change(factor, move, at - middle)
                }
                Box(
                    Modifier.fillMaxSize()
                        // With one finger, the user goes on to the next image, unless a part of this one
                        // isn't on the screen.
                        .transformable(fingers, canPan = { zoom.scale > 1f })
                        .pointerInput(zoom) {
                            detectTapGestures(
                                onTap = { tap() },
                                onDoubleTap = { zoom.toggle(it - middle) },
                            )
                        }
                        .graphicsLayer {
                            scaleX = zoom.scale
                            scaleY = zoom.scale
                            translationX = zoom.offset.x
                            translationY = zoom.offset.y
                        },
                    Alignment.Center,
                ) {
                    val isDark = picture.behind == Pictures.Behind.Light
                    val color = if (isDark) Color.White else Color.Transparent
                    val place =
                        with(LocalDensity.current) { Modifier.size(size.width.toDp(), size.height.toDp()) }
                    Image(image, shown.name, place.background(color))
                }
                if (all?.isLate == true) {
                    val corner = Modifier.align(Alignment.BottomCenter).padding(32.dp)
                    CircularProgressIndicator(corner.size(24.dp), Color.White, 2.dp)
                }
            }
            problem != null ->
                Column(Modifier.padding(32.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    val style = look.body.copy(color = Color.White, textAlign = TextAlign.Center)
                    Text(problem, style = style)
                    TextButton({ tries++ }) { Text("Try again", color = Color.White) }
                }
            isLate -> CircularProgressIndicator(color = Color.White)
        }
    }
}

/**
 * How close somebody looks, and at which part. All places are from the middle of the [space], and
 * [size] is what's shown at first.
 */
class Zoom(private val space: Size, private val size: Size) {
    var scale by mutableFloatStateOf(1f)
        private set

    var offset by mutableStateOf(Offset.Zero)
        private set

    /** What's between the fingers stays there. */
    fun change(factor: Float, move: Offset, at: Offset) {
        val old = scale
        scale = (scale * factor).coerceIn(1f, CLOSEST)
        val wanted = (offset - at) * (scale / old) + at + move
        // Nobody can push all of it out of the screen.
        val across = max(0f, (size.width * scale - space.width) / 2)
        val down = max(0f, (size.height * scale - space.height) / 2)
        offset = Offset(wanted.x.coerceIn(-across, across), wanted.y.coerceIn(-down, down))
    }

    fun toggle(at: Offset) = if (scale > 1f) reset() else change(CLOSER, Offset.Zero, at)

    fun reset() {
        scale = 1f
        offset = Offset.Zero
    }
}
