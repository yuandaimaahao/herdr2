package com.herdr2.network

import com.herdr2.proto.RpcError
import com.herdr2.proto.Wire
import com.herdr2.proto.WireFrame
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

class GatewayClientTest {
    private fun startServer(scripted: ScriptedGatewayServer): MockWebServer {
        val server = MockWebServer()
        server.enqueue(MockResponse().withWebSocketUpgrade(scripted))
        server.start()
        return server
    }

    private fun profile(baseUrl: String) = ServerProfile(
        id = "s1",
        name = "home",
        primaryUrl = baseUrl,
        deviceId = "dev_1",
        token = "tok_1",
    )

    @Test
    fun rpcWithoutConnectionFailsFast() = runBlocking {
        val client = GatewayClient()
        val result = client.call("hello")
        assertTrue(result.isFailure)
        assertEquals("Not connected", result.exceptionOrNull()!!.message)
        assertFalse(client.sendFrame(Wire.encode(0, Wire.DATA, byteArrayOf(1))))
        assertEquals(ConnectionStatus.Disconnected, client.snapshot.value.status)
    }

    @Test
    fun connectHandshakeRoutesRpcRequestsAndEventFrames() = runBlocking {
        val scripted = ScriptedGatewayServer()
        val server = startServer(scripted)
        val client = GatewayClient()
        try {
            client.connect(profile(server.url("/").toString()))
            withTimeout(20_000L) { client.snapshot.first { it.status == ConnectionStatus.Connected } }

            assertEquals(ConnectionStatus.Connected, client.snapshot.value.status)
            assertEquals("ubuntu-home", client.snapshot.value.coreName)
            assertEquals("0.9.1", client.snapshot.value.coreVersion)
            assertTrue(client.snapshot.value.activeRoute is TransportRoute.Remote)

            // hello and events.subscribe requests reached the core, in order.
            val hello = scripted.awaitRequest("hello")
            val helloText = hello.payload.toString(Charsets.UTF_8)
            assertTrue(helloText.contains("\"method\":\"hello\""))
            assertTrue(helloText.contains("\"framed\":true"))
            scripted.awaitRequest("events.subscribe")

            // Core pushes an NDJSON event line on the events channel; the client must credit it
            // and fold it into the snapshot.
            val line = """{"method":"event","params":{"seq":2,"type":"created","terminal":"t1",""" +
                """"data":{"address":"t1","state":"live","title":"dev shell"}}}""" + "\n"
            val lineBytes = line.toByteArray(Charsets.UTF_8)
            scripted.send(WireFrame(ScriptedGatewayServer.EVENTS_CHANNEL, Wire.DATA, lineBytes))
            val credit = scripted.awaitFrame(ScriptedGatewayServer.EVENTS_CHANNEL, Wire.CREDIT)
            assertEquals(
                lineBytes.size,
                ByteBuffer.wrap(credit.payload).order(ByteOrder.LITTLE_ENDIAN).int,
            )
            withTimeout(20_000L) { client.snapshot.first { it.terminals.isNotEmpty() } }
            assertEquals(
                "t1",
                client.snapshot.value.terminals.single()["address"]!!.jsonPrimitive.content,
            )

            // An explicit RPC round trip routed on channel 0.
            val pong = withTimeout(15_000L) { client.call("ping").getOrThrow() }
            assertEquals(true, pong.jsonObject["pong"]!!.jsonPrimitive.boolean)
            scripted.awaitRequest("ping") // the ping request itself

            client.disconnect()
            assertEquals(ConnectionStatus.Disconnected, client.snapshot.value.status)
        } finally {
            runCatching { client.disconnect() }
            runCatching { server.close() }
        }
    }

    @Test
    fun rpcCallSurfacesServerErrorResults() = runBlocking {
        val scripted = ScriptedGatewayServer()
        val server = startServer(scripted)
        val client = GatewayClient()
        try {
            client.connect(profile(server.url("/").toString()))
            withTimeout(20_000L) { client.snapshot.first { it.status == ConnectionStatus.Connected } }

            val result = withTimeout(15_000L) { client.call("definitely-unknown-method") }
            assertTrue(result.isFailure)
            val err = result.exceptionOrNull()!!
            assertTrue("expected RpcError but was $err", err is RpcError)
            assertTrue(err.message!!.contains("method not found"))
        } finally {
            runCatching { client.disconnect() }
            runCatching { server.close() }
        }
    }

    @Test
    fun rejectedTokenMarksUnauthorizedAndStopsReconnecting() = runBlocking {
        val server = MockWebServer()
        server.enqueue(MockResponse().setResponseCode(401))
        server.start()
        val client = GatewayClient()
        try {
            client.connect(profile(server.url("/").toString()))
            withTimeout(20_000L) { client.snapshot.first { it.status == ConnectionStatus.Unauthorized } }
            assertEquals("Token rejected (HTTP 401)", client.snapshot.value.lastError)
            assertEquals(ConnectionStatus.Unauthorized, client.snapshot.value.status)
        } finally {
            runCatching { client.disconnect() }
            runCatching { server.close() }
        }
    }
}
