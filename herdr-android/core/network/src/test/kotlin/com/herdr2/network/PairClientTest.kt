package com.herdr2.network

import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket

class PairClientTest {
    @Test
    fun checkHealthParsesOkProtocolAndLatency() = runBlocking {
        val server = MockWebServer()
        server.start()
        try {
            server.enqueue(MockResponse().setBody("""{"ok":true,"protocol":3}"""))
            val result = PairClient().checkHealth(server.url("/").toString()).getOrThrow()
            assertTrue(result.ok)
            assertEquals(3, result.protocol)
            assertTrue(result.latencyMs >= 0L)
            assertEquals("/health", server.takeRequest().path)
        } finally {
            runCatching { server.close() }
        }
    }

    @Test
    fun checkHealthSurfacesHttpErrors() = runBlocking {
        val server = MockWebServer()
        server.start()
        try {
            server.enqueue(MockResponse().setResponseCode(500).setBody("""{"message":"boom"}"""))
            val result = PairClient().checkHealth(server.url("/").toString())
            assertTrue(result.isFailure)
            assertTrue(result.exceptionOrNull()!!.message!!.contains("HTTP 500"))
        } finally {
            runCatching { server.close() }
        }
    }

    @Test
    fun checkHealthFailsOnUnreachableServer() = runBlocking {
        val port: Int
        ServerSocket().use { socket ->
            socket.bind(InetSocketAddress(InetAddress.getLoopbackAddress(), 0))
            port = socket.localPort
        }
        val result = PairClient().checkHealth("http://127.0.0.1:$port")
        assertTrue(result.isFailure)
    }

    @Test
    fun exchangePairCodeParsesSuccessPayload() = runBlocking {
        val server = MockWebServer()
        server.start()
        try {
            server.enqueue(
                MockResponse().setBody(
                    """{"device_id":"dev_1","token":"tok_1","core":{"id":"core_1","name":"ubuntu-home"}}""",
                ),
            )
            val result = PairClient()
                .exchangePairCode(server.url("/").toString(), " GOOD-CODE ", "  Test Device  ")
                .getOrThrow()
            assertEquals("dev_1", result.deviceId)
            assertEquals("tok_1", result.token)
            assertEquals("core_1", result.coreId)
            assertEquals("ubuntu-home", result.coreName)

            val recorded = server.takeRequest()
            assertEquals("/api/v1/pair", recorded.path)
            val sent = recorded.body.readUtf8()
            assertTrue(sent.contains("\"code\":\"GOOD-CODE\""))
            assertTrue(sent.contains("\"name\":\"Test Device\""))
            assertTrue(sent.contains("\"platform\":\"android\""))
        } finally {
            runCatching { server.close() }
        }
    }

    @Test
    fun exchangePairCodeSurfacesApiErrorMessages() = runBlocking {
        val server = MockWebServer()
        server.start()
        try {
            server.enqueue(MockResponse().setResponseCode(401).setBody("""{"message":"invalid code"}"""))
            server.enqueue(MockResponse().setResponseCode(429).setBody("""{"error":"slow down"}"""))

            val unauthorized = PairClient().exchangePairCode(server.url("/").toString(), "BAD-CODE", "device")
            assertTrue(unauthorized.isFailure)
            assertEquals("invalid code", unauthorized.exceptionOrNull()!!.message)

            val rateLimited = PairClient().exchangePairCode(server.url("/").toString(), "RATE-CODE", "device")
            assertTrue(rateLimited.isFailure)
            assertEquals("slow down", rateLimited.exceptionOrNull()!!.message)

            assertEquals("BAD-CODE", server.takeRequest().body.readUtf8().let { body ->
                Regex("\"code\":\"([^\"]*)\"").find(body)?.groupValues?.get(1)
            })
            assertEquals("RATE-CODE", server.takeRequest().body.readUtf8().let { body ->
                Regex("\"code\":\"([^\"]*)\"").find(body)?.groupValues?.get(1)
            })
        } finally {
            runCatching { server.close() }
        }
    }
}
