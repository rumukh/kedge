package io.github.rumukh.sepulkit

import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.sin
import kotlin.random.Random
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Reads the same code that a computer would show. `examples.rs` writes it. */
class CodeReaderTest {
    private val examples =
        javaClass.getResourceAsStream("/messages.json")!!.use {
            Json.parseToJsonElement(it.readBytes().decodeToString()) as JsonObject
        }

    private val squares = examples.getValue("squares").jsonArray.map { it.jsonPrimitive.content }

    private val invitation =
        examples.getValue("orders").jsonArray.firstNotNullOf { it.jsonObject["invitation"] }
            .jsonPrimitive
            .content

    /**
     * What a camera sees of it. Each square has [side] pixels, somebody holds the phone at an angle,
     * the light comes from one side, and there's noise.
     */
    private fun photo(side: Double, degrees: Int): ByteArray {
        val random = Random(1)
        val (down, across) = Math.toRadians(degrees.toDouble()).let { sin(it) to cos(it) }
        val middle = squares.size / 2.0
        return ByteArray(LENGTH * HEIGHT) { at ->
            val (x, y) = at % LENGTH - WIDTH / 2.0 to at / LENGTH - HEIGHT / 2.0
            val column = floor((x * across + y * down) / side + middle).toInt()
            val row = floor((y * across - x * down) / side + middle).toInt()
            val isScreen = listOf(column, row).all { it in -4..squares.size + 3 }
            val light =
                when {
                    squares.getOrNull(row)?.getOrNull(column) == '#' -> 60
                    isScreen -> 170
                    else -> 30
                }
            (light + at % LENGTH * 40 / WIDTH + random.nextInt(-12, 13)).toByte()
        }
    }

    @Test
    fun `a code on a screen is read`() {
        val reader = CodeReader()
        for (side in listOf(4.0, 9.5, 20.0)) {
            for (degrees in listOf(0, 7, 45, 90, 188)) {
                val read = reader.read(photo(side, degrees), LENGTH, WIDTH, HEIGHT)
                assertEquals("$side pixels, $degrees degrees", invitation, read)
            }
        }
        assertNull(reader.read(ByteArray(LENGTH * HEIGHT) { 90 }, LENGTH, WIDTH, HEIGHT))
        assertTrue(CodeReader.isInvitation(invitation))
        assertFalse(CodeReader.isInvitation("https://example.com"))
    }

    private companion object {
        const val WIDTH = 1_280
        const val HEIGHT = 960

        /** Cameras like it if a row ends at a round number. */
        const val LENGTH = 1_344
    }
}
