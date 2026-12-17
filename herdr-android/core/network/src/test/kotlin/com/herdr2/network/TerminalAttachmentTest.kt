package com.herdr2.network

import com.herdr2.proto.Wire
import com.herdr2.proto.WireFrame
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

class TerminalAttachmentTest {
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
    fun attachLifecycleRoutesOutputCreditResizeInputAndClose() = runBlocking {
        val scripted = ScriptedGatewayServer()
        val server = startServer(scripted)
        val gateway = GatewayClient()
        val attachment = TerminalAttachment(gateway = gateway, address = "t-77")
        try {
            gateway.connect(profile(server.url("/").toString()))
            withTimeout(20_000L) { gateway.snapshot.first { it.status == ConnectionStatus.Connected } }

            // Attach: RPC answered with the scripted channel, then a focus frame is emitted.
            assertEquals(
                ScriptedGatewayServer.TERMINAL_CHANNEL,
                attachment.attach(cols = 120, rows = 40).getOrThrow(),
            )
            assertEquals(TerminalAttachState.Attached, attachment.state.value)
            val attachReq = scripted.awaitRequest("terminal.attach")
            val attachText = attachReq.payload.toString(Charsets.UTF_8)
            assertTrue(attachText.contains("\"method\":\"terminal.attach\""))
            assertTrue(attachText.contains("\"terminal\":\"t-77\""))
            assertTrue(attachText.contains("\"cols\":120"))
            assertTrue(attachText.contains("\"rows\":40"))
            assertArrayEquals(
                byteArrayOf(1),
                scripted.awaitFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.FOCUS).payload,
            )

            // Core output triggers a credit frame plus an Output event.
            val payload = "hello pty".toByteArray(Charsets.UTF_8)
            scripted.send(WireFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.DATA, payload))
            val credit = scripted.awaitFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.CREDIT)
            assertEquals(
                payload.size,
                ByteBuffer.wrap(credit.payload).order(ByteOrder.LITTLE_ENDIAN).int,
            )
            val output = withTimeout(15_000L) {
                attachment.events.filterIsInstance<TerminalStreamEvent.Output>().first()
            }
            assertArrayEquals(payload, output.bytes)

            // Server-initiated resize surfaces as a RemoteResize event.
            val remoteResize = ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN)
            remoteResize.putShort(200)
            remoteResize.putShort(60)
            scripted.send(WireFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.RESIZE, remoteResize.array()))
            val resizeEvent = withTimeout(15_000L) {
                attachment.events.filterIsInstance<TerminalStreamEvent.RemoteResize>().first()
            }
            assertEquals(200, resizeEvent.cols)
            assertEquals(60, resizeEvent.rows)

            // Client input reaches the core as a DATA frame on the attachment channel.
            attachment.sendInput("ls\n".toByteArray(Charsets.UTF_8))
            val input = scripted.awaitFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.DATA)
            assertEquals("ls\n", input.payload.toString(Charsets.UTF_8))

            // Redundant resize (same 120x40) is suppressed...
            val marker = scripted.received.size
            attachment.sendResize(cols = 120, rows = 40)
            delay(300L)
            assertEquals(marker, scripted.received.size)
            // ...while out-of-range dimensions are coerced and forwarded.
            attachment.sendResize(cols = 1000, rows = 50)
            val sentResize = scripted.awaitFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.RESIZE)
            val sentDims = ByteBuffer.wrap(sentResize.payload).order(ByteOrder.LITTLE_ENDIAN)
            assertEquals(500, sentDims.short.toInt() and 0xFFFF)
            assertEquals(50, sentDims.short.toInt() and 0xFFFF)

            // Core closes the stream: Closed event, state transition, and no further input.
            scripted.send(
                WireFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.CLOSE, "exit".toByteArray(Charsets.UTF_8)),
            )
            val closed = withTimeout(15_000L) {
                attachment.events.filterIsInstance<TerminalStreamEvent.Closed>().first()
            }
            assertEquals("exit", closed.reason)
            assertEquals(TerminalAttachState.Closed, attachment.state.value)
            val afterClose = scripted.received.size
            attachment.sendInput("ignored".toByteArray(Charsets.UTF_8))
            delay(300L)
            assertEquals(afterClose, scripted.received.size)

            // Re-attach reuses the multiplexed socket, then detach sends CLOSE and goes Idle.
            assertEquals(
                ScriptedGatewayServer.TERMINAL_CHANNEL,
                attachment.attach(cols = 80, rows = 24, resumed = true).getOrThrow(),
            )
            assertEquals(TerminalAttachState.Attached, attachment.state.value)
            attachment.detach()
            scripted.awaitFrame(ScriptedGatewayServer.TERMINAL_CHANNEL, Wire.CLOSE)
            assertEquals(TerminalAttachState.Idle, attachment.state.value)
        } finally {
            runCatching { attachment.detach() }
            runCatching { gateway.disconnect() }
            runCatching { server.close() }
        }
    }

    @Test
    fun attachFailsIntoErrorStateWhenGatewayIsOffline() = runBlocking {
        val attachment = TerminalAttachment(gateway = GatewayClient(), address = "t-1")
        val result = attachment.attach(cols = 80, rows = 24)
        assertTrue(result.isFailure)
        assertEquals(TerminalAttachState.Error, attachment.state.value)
        assertNotNull(attachment.error.value)
    }
}
