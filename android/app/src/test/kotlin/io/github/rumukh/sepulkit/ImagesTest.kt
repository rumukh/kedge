package io.github.rumukh.sepulkit

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.IntSize
import io.github.rumukh.sepulkit.ui.Zoom
import io.github.rumukh.sepulkit.ui.places
import io.github.rumukh.sepulkit.ui.strip
import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Where images are in a conversation, and how large. */
class ImagesTest {
    private val font = 16f

    @Test
    fun `an image is as large as there's space, but not larger than it is`() {
        val one = { width: Int, height: Int ->
            val spot = places(listOf(listOf(width, height)), 400f, font).single()
            spot.width to spot.height
        }
        assertEquals(400f to 300f, one(1_600, 1_200))
        assertEquals(176f to 352f, one(1_000, 2_000))
        assertEquals(200f to 100f, one(200, 100))
        // Something so small still has to be hit by a finger.
        assertEquals(35.2f to 35.2f, one(1, 1))
    }

    @Test
    fun `screenshots of a phone are beside each other`() {
        val spots = places(List(2) { listOf(1_080, 2_400) }, 380f, font)
        assertEquals(spots[0].y, spots[1].y)
        assertEquals(240f, spots[0].height)
        assertEquals(spots[0].width + 6.4f, spots[1].x, 0.01f)
    }

    @Test
    fun `nothing is outside of the screen or on top of something else`() {
        val random = Random(7)
        repeat(300) {
            val room = random.nextInt(150, 1_200).toFloat()
            val sizes =
                List(random.nextInt(1, 12)) {
                    if (random.nextInt(4) == 0) null
                    else listOf(random.nextInt(1, 4_000), random.nextInt(1, 4_000))
                }
            val spots = places(sizes, room, font)
            assertEquals(sizes.size, spots.size)
            for ((index, spot) in spots.withIndex()) {
                assertTrue(spot.x >= 0 && spot.x + spot.width <= room + 0.1f)
                for (other in spots.drop(index + 1)) {
                    val isBeside = spot.x + spot.width <= other.x + 0.1f && spot.y == other.y
                    assertTrue(isBeside || spot.y + spot.height <= other.y + 0.1f)
                }
            }
        }
    }

    @Test
    fun `a line always has space for an image and a number`() {
        for (room in 40..1_500) {
            val (columns, width) = strip(room.toFloat(), font)
            assertTrue(columns >= 2)
            assertTrue(columns * width + (columns - 1) * 6.4f <= room + 0.1f)
        }
        assertEquals(3, strip(380f, font).first)
    }

    @Test
    fun `a picture for the screen has no more pixels than anybody can see`() {
        val fit = { width: Int, height: Int, fills: Boolean ->
            Pictures.fit(width, height, IntSize(400, 300), fills)
        }
        assertEquals(IntSize(400, 200), fit(2_000, 1_000, false))
        assertEquals(IntSize(600, 300), fit(2_000, 1_000, true))
        assertEquals(IntSize(20, 10), fit(20, 10, true))
        val all = IntSize(Int.MAX_VALUE, Int.MAX_VALUE)
        assertEquals(IntSize(3_000, 2_000), Pictures.fit(3_000, 2_000, all, false))
        assertEquals(IntSize(4_000, 4_000), Pictures.fit(8_000, 8_000, all, false))
        assertEquals(IntSize(82, 8_192), Pictures.fit(100, 10_000, all, false))
    }

    @Test
    fun `only as many pixels are loaded as anybody can see`() {
        val session = SessionKey("", "")
        val most = { size: IntSize?, space: IntSize, fills: Boolean ->
            Pictures.most(Pictures.Wish(Pictures.Source.There(session, "", size), space, fills))
        }
        val screenshot = IntSize(2_560, 1_440)
        assertEquals(1_024, most(screenshot, IntSize(1_000, 900), false))
        assertEquals(2_048, most(screenshot, IntSize(1_080, 2_400), false))
        // As a small one with its edges cut off, it's 341 pixels wide.
        assertEquals(512, most(screenshot, IntSize(192, 192), true))
        assertEquals(256, most(IntSize(40, 30), IntSize(1_000, 900), false))
        assertEquals(null, most(screenshot, Pictures.ALL, false))
        // This one has no more than that anyway.
        assertEquals(1_024, most(IntSize(900, 600), Pictures.ALL, false))
        assertEquals(1_024, most(null, IntSize(1_000, 900), false))
        assertEquals(1_024, most(null, IntSize(192, 192), true))
        assertEquals(null, most(null, Pictures.ALL, false))
    }

    @Test
    fun `what's between the fingers stays there`() {
        val zoom = Zoom(Size(400f, 800f), Size(400f, 800f))
        zoom.change(2f, Offset.Zero, Offset(100f, 200f))
        assertEquals(2f, zoom.scale)
        assertEquals(Offset(-100f, -200f), zoom.offset)
        // At its edge, it stops.
        zoom.change(1f, Offset(1_000f, -3_000f), Offset.Zero)
        assertEquals(Offset(200f, -400f), zoom.offset)
        zoom.change(0.1f, Offset.Zero, Offset.Zero)
        assertEquals(1f to 0f, zoom.scale to zoom.offset.getDistance())
    }
}
