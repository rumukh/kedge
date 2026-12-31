package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.rumukh.sepulkit.Conversation
import io.github.rumukh.sepulkit.Image
import io.github.rumukh.sepulkit.Pictures
import io.github.rumukh.sepulkit.sourceIn
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.coroutines.delay

/*
 * Images in a conversation. Where each of them goes is the same as in the desktop app, see
 * `gallery.rs`. It never depends on whether they're loaded, so nothing moves when they arrive.
 */

/** The space between two images. All of these are in multiples of the text's size. */
private const val GAP = 0.4f

/** How high an image is at most: the only one, one of two or three, and one of more. */
private const val ALONE = 22f
private const val FEW = 15f
private const val MANY = 11f

private const val WIDEST = 54f

/** Images get smaller to be beside each other, but not smaller than this share of their size. */
private const val SMALLER = 0.75f

/** Nobody could hit something that's smaller. */
private const val LEAST = 2.2f

/** An image whose size nobody knows gets a place with these proportions. */
private const val USUAL = 1.5f

/** The place of one that's gone for good. There's room for its name and the reason. */
private const val GONE_WIDTH = 24f
private const val GONE_HEIGHT = 3.4f

/** The place of an image that the agent has only looked at. */
private const val CELL_WIDTH = 8f
private const val CELL_HEIGHT = 5.4f
private const val NARROW_CELL = 5f

/** An image that's only there for so many milliseconds isn't worth the work. */
private const val SOON = 120L

/** After so many, somebody wants to know that it's still coming. */
private const val LATE = 700L

/** A place for an image, from the left and the top of all of them. */
data class Spot(val x: Float, val y: Float, val width: Float, val height: Float)

/** Finds the places for these [images]. [font] is the size of the text around them. */
fun places(images: List<Image>, room: Float, font: Float): List<Spot> {
    val width = min(room, WIDEST * font)
    val highest =
        when (images.size) {
            1 -> ALONE
            2,
            3 -> FEW
            else -> MANY
        } * font
    val gap = GAP * font
    val least = LEAST * font
    val wanted =
        images.map { image ->
            val usual =
                if (image.isMissing) listOf(min(GONE_WIDTH * font, width), GONE_HEIGHT * font)
                else listOf(highest * USUAL, highest)
            val (across, down) = image.size?.map(Int::toFloat) ?: usual
            val factor = minOf(width / across, highest / down, 1f)
            max(across * factor, least).coerceAtMost(width) to max(down * factor, least)
        }
    val spots = mutableListOf<Spot>()
    var start = 0
    var y = 0f
    while (start < wanted.size) {
        // How much smaller the images have to be, so that all of them up to this one fit.
        val factor = { end: Int ->
            val needed = wanted.subList(start, end).sumOf { it.first.toDouble() }.toFloat()
            min((width - gap * (end - start - 1)) / needed, 1f)
        }
        val ends = start + 2..wanted.size
        val end = ends.takeWhile { factor(it) >= SMALLER }.lastOrNull() ?: (start + 1)
        val smaller = factor(end)
        var x = 0f
        var line = 0f
        for ((across, down) in wanted.subList(start, end)) {
            spots += Spot(x, y, across * smaller, down * smaller)
            x += across * smaller + gap
            line = max(line, down * smaller)
        }
        y += line + gap
        start = end
    }
    return spots
}

/** How many images are in one line, and how wide each of them is. */
fun strip(room: Float, font: Float): Pair<Int, Float> {
    val gap = GAP * font
    val share = { columns: Int -> (room - gap * (columns - 1)) / columns }
    val narrow = min(CELL_WIDTH * font, max(share(3), NARROW_CELL * font))
    // There's always space for one image and for how many there are besides it.
    val cell = max(min(narrow, share(2)), 1f)
    return max(2, floor((room + gap) / (cell + gap) + 0.001f).toInt()) to cell
}


/** Images for the user. They're as large as there's space, up to a limit. */
@Composable
fun Album(
    images: List<Image>,
    conversation: Conversation,
    modifier: Modifier = Modifier,
    view: (Int) -> Unit,
) {
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val density = LocalDensity.current
        val room = constraints.maxWidth.toFloat()
        val font = with(density) { 16.sp.toPx() }
        val spots = remember(images, room, font) { places(images, room, font) }
        val height = spots.maxOfOrNull { it.y + it.height } ?: 0f
        Box(Modifier.fillMaxWidth().height(with(density) { height.toDp() })) {
            images.zip(spots).forEachIndexed { index, (image, spot) ->
                val space = IntSize(spot.width.roundToInt(), spot.height.roundToInt())
                val start = IntOffset(spot.x.roundToInt(), spot.y.roundToInt())
                val size = with(density) { Modifier.size(space.width.toDp(), space.height.toDp()) }
                ImageView(
                    Pictures.Wish(image.sourceIn(conversation.key), space),
                    image.name,
                    conversation.pictures,
                    Modifier.offset { start }.then(size),
                ) {
                    view(index)
                }
            }
        }
    }
}

/**
 * Images that the agent has only looked at, in one line. There can be a hundred of them, so the newest
 * ones are shown, and the others are counted.
 */
@Composable
fun Strip(images: List<Image>, conversation: Conversation, view: (Int) -> Unit) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val density = LocalDensity.current
        val font = with(density) { 16.sp.toPx() }
        val (columns, cell) = strip(constraints.maxWidth.toFloat(), font)
        val space = IntSize(cell.roundToInt(), (CELL_HEIGHT * font).roundToInt())
        val size = with(density) { Modifier.size(space.width.toDp(), space.height.toDp()) }
        val place = { column: Int ->
            val start = IntOffset((column * (cell + GAP * font)).roundToInt(), 0)
            Modifier.offset { start }.then(size)
        }
        val hidden = if (images.size > columns) images.size + 1 - columns else 0
        if (hidden > 0) {
            val label = "$hidden more images"
            Box(
                place(0)
                    .clip(RoundedCornerShape(8.dp))
                    .background(look.surface)
                    .clickable(onClickLabel = SHOW, role = Role.Button) { view(hidden - 1) }
                    .semantics { contentDescription = label },
                Alignment.Center,
            ) {
                val style = look.body.copy(color = look.quiet, fontWeight = FontWeight.SemiBold)
                Text("+$hidden", style = style)
            }
        }
        val first = if (hidden > 0) 1 else 0
        for (index in hidden until images.size) {
            val image = images[index]
            ImageView(
                Pictures.Wish(image.sourceIn(conversation.key), space, fills = true),
                image.name,
                conversation.pictures,
                place(first + index - hidden),
            ) {
                view(index)
            }
        }
    }
}

private const val SHOW = "Show it large"

/** One image. Its place has its size already before it's loaded. */
@Composable
fun ImageView(
    wish: Pictures.Wish,
    name: String,
    pictures: Pictures,
    modifier: Modifier = Modifier,
    isFramed: Boolean = true,
    view: () -> Unit,
) {
    var tries by remember(wish.source) { mutableIntStateOf(0) }
    val (picture, problem, isLate) = loaded(wish, pictures, tries)
    val shape = RoundedCornerShape(8.dp)
    val color =
        when (picture?.behind) {
            Pictures.Behind.Light -> Color.White
            Pictures.Behind.Dark -> Color(0xff1c1e21)
            null -> look.surface
        }
    // What couldn't be loaded can't be seen large either.
    val tap: () -> Unit = { if (problem == null) view() else tries++ }
    val label = if (problem == null) SHOW else "Try again"
    val frame =
        if (isFramed) Modifier.clip(shape).background(color).border(1.dp, look.border, shape)
        else Modifier
    Box(
        modifier
            .then(frame)
            .clickable(onClickLabel = label, role = Role.Image, onClick = tap)
            .semantics { contentDescription = listOfNotNull(name, problem).joinToString(". ") },
        Alignment.Center,
    ) {
        when {
            picture != null ->
                androidx.compose.foundation.Image(
                    picture.image,
                    null,
                    Modifier.fillMaxSize(),
                    contentScale = if (wish.fills) ContentScale.Crop else ContentScale.Fit,
                )
            problem != null ->
                Column(Modifier.padding(6.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    val style = look.small.copy(textAlign = TextAlign.Center, lineHeight = 17.sp)
                    val strong = style.copy(fontWeight = FontWeight.SemiBold)
                    Text(name, style = strong, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(problem, style = style, overflow = TextOverflow.Ellipsis)
                }
            isLate -> CircularProgressIndicator(Modifier.size(20.dp), look.quiet, 2.dp)
        }
    }
}

/** A picture, or why it isn't there, and whether that takes long. */
data class Loading(
    val picture: Pictures.Picture?,
    val problem: String? = null,
    val isLate: Boolean = false,
)

/** With another number of [tries], it's loaded again. */
@Composable
fun loaded(wish: Pictures.Wish, pictures: Pictures, tries: Int): Loading {
    var loading by remember(wish, tries) { mutableStateOf(Loading(pictures.known(wish))) }
    LaunchedEffect(wish, tries) {
        if (loading.picture != null) return@LaunchedEffect
        delay(SOON)
        loading =
            try {
                Loading(pictures.load(wish))
            } catch (problem: Pictures.Unshowable) {
                Loading(null, problem.message)
            }
    }
    LaunchedEffect(wish, tries) {
        delay(LATE)
        if (loading == Loading(null)) loading = Loading(null, isLate = true)
    }
    return loading
}
