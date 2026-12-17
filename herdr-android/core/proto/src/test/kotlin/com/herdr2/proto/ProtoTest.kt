package com.herdr2.proto

import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlinx.serialization.json.put
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ProtoTest {
    @Test
    fun wireFrameRoundTripsAndConcatenates() {
        val f1 = Wire.encode(0, Wire.DATA, """{"jsonrpc":"2.0","id":1}""".toByteArray())
        val f2 = Wire.encodeCredit(7, 4096)
        val f3 = Wire.encodeResize(3, 120, 40)
        val decoded = Wire.decodeAll(f1 + f2 + f3)

        assertEquals(3, decoded.size)
        assertEquals(0, decoded[0].channel)
        assertEquals(Wire.DATA, decoded[0].kind)
        assertEquals("""{"jsonrpc":"2.0","id":1}""", decoded[0].payload.toString(Charsets.UTF_8))

        assertEquals(7, decoded[1].channel)
        assertEquals(Wire.CREDIT, decoded[1].kind)
        assertArrayEquals(byteArrayOf(0x00, 0x10, 0x00, 0x00), decoded[1].payload)

        assertEquals(3, decoded[2].channel)
        assertEquals(Wire.RESIZE, decoded[2].kind)
        assertArrayEquals(byteArrayOf(120, 0, 40, 0), decoded[2].payload)
    }

    @Test
    fun eventLinesTracksTransitionsAndZeroUsageWatermark() {
        val snapshot = buildJsonObject {
            put("seq", 1)
            put("terminals", buildJsonArray {
                add(buildJsonObject {
                    put("address", "t1")
                    put("state", "live")
                    put("turn", 0)
                })
            })
            put("agents", buildJsonArray {
                add(buildJsonObject {
                    put("address", "a1")
                    put("state", "live")
                    put("turn", 1)
                    put("context_usage", buildJsonObject {
                        put("used", 1200)
                        put("size", 200000)
                    })
                })
            })
        }

        val lines = EventLines(snapshot)
        val chunk = """
            {"method":"event","params":{"seq":2,"type":"turn","terminal":"t1","data":{"turn":3}}}
            {"method":"event","params":{"seq":3,"type":"usage","agent":"a1","data":{"used":0,"size":200000}}}
            {"method":"event","params":{"seq":4,"type":"status","agent":"a1","data":{"status":{"state":"blocked"},"pending_permission":{"title":"Run cargo test"}}}}
        """.trimIndent() + "\n"

        val delta = lines.push(chunk.toByteArray())
        assertTrue(delta.terminals)
        assertEquals(4L, lines.seq)
        assertEquals(3L, lines.liveTerminals().single()["turn"]!!.jsonPrimitive.long)

        val a1 = lines.liveAgents().single()
        assertEquals(1200L, a1["context_usage"]!!.jsonObject["used"]!!.jsonPrimitive.long)
        assertEquals(
            "Run cargo test",
            a1["pending_permission"]!!.jsonObject["title"]!!.jsonPrimitive.content,
        )
    }

    @Test
    fun pairUriParsesGatewayQrPayload() {
        val parsed = PairUri.parse(
            "herdr2://pair?url=https%3A%2F%2Fh2.example.com&code=ABCD-EFGH&id=cid123&name=ubuntu-home"
        )
        assertNotNull(parsed)
        assertEquals("https://h2.example.com", parsed!!.url)
        assertEquals("ABCD-EFGH", parsed.code)
        assertEquals("cid123", parsed.coreId)
        assertEquals("ubuntu-home", parsed.coreName)

        assertNull(PairUri.parse("https://example.com/not-herdr"))
    }
}
