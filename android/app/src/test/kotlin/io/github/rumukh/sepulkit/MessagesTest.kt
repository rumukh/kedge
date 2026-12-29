package io.github.rumukh.sepulkit

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonArray
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The other half of `examples.rs`: both have to understand all examples and to write them in the same
 * way.
 */
@OptIn(ExperimentalSerializationApi::class)
class MessagesTest {
    private val strict = Json(json) { ignoreUnknownKeys = false }

    private val examples =
        javaClass.getResourceAsStream("/messages.json")!!.use {
            Json.parseToJsonElement(it.readBytes().decodeToString()) as JsonObject
        }

    @Test
    fun `both halves say the same`() {
        for (example in examples.getValue("orders").jsonArray) {
            val order = strict.decodeFromJsonElement<Order>(example)
            assertEquals(plain(example), plain(strict.encodeToJsonElement(order)))
        }
        for (example in examples.getValue("shows").jsonArray) {
            val show = strict.decodeFromJsonElement<Show>(example)
            assertEquals(plain(example), plain(strict.encodeToJsonElement(show)))
        }
    }

    /** One half leaves out what the other one writes as nothing, and both read that. */
    private fun plain(element: JsonElement): JsonElement? =
        when (element) {
            is JsonObject ->
                JsonObject(
                    element.mapNotNull { (key, value) -> plain(value)?.let { key to it } }.toMap()
                )
            is JsonArray -> element.takeIf { it.isNotEmpty() }?.let { all -> JsonArray(all.mapNotNull(::plain)) }
            JsonNull -> null
            is JsonPrimitive -> {
                val number = element.doubleOrNull.takeIf { !element.isString }
                when {
                    element.content in listOf("false", "") || number == 0.0 -> null
                    number != null -> JsonPrimitive(number)
                    else -> element
                }
            }
        }
}
