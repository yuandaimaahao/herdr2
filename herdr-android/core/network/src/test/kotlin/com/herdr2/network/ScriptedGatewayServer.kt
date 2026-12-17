package com.herdr2.network

import com.herdr2.proto.JsonRpc
import com.herdr2.proto.Wire
import com.herdr2.proto.WireFrame
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/**
 * Deterministic scripted core-side WebSocket peer for gateway tests: answers `hello`,
 * `events.subscribe` and `terminal.attach` RPCs and records every inbound frame.
 */
class ScriptedGatewayServer(
    private val coreName: String = "ubuntu-home",
    private val coreVersion: String = "0.9.1",
) : WebSocketListener() {
    val received = LinkedBlockingQueue<WireFrame>()
    private val socket = AtomicReference<WebSocket?>(null)

    override fun onOpen(webSocket: WebSocket, response: Response) {
        socket.set(webSocket)
    }

    override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
        for (frame in Wire.decodeAll(bytes.toByteArray())) {
            received.add(frame)
            if (frame.channel == 0 && frame.kind == Wire.DATA) {
                answerRpc(frame)
            }
        }
    }

    private fun answerRpc(frame: WireFrame) {
        val request = runCatching {
            JsonRpc.json.parseToJsonElement(frame.payload.toString(Charsets.UTF_8)).jsonObject
        }.getOrNull() ?: return
        val id = request["id"]?.jsonPrimitive?.longOrNull ?: return
        when (request["method"]?.jsonPrimitive?.contentOrNull) {
            "hello" -> sendRpcResult(id, buildJsonObject {
                put("core", buildJsonObject { put("name", coreName) })
                put("version", coreVersion)
            })
            "events.subscribe" -> sendRpcResult(id, buildJsonObject { put("channel", EVENTS_CHANNEL) })
            "terminal.attach" -> sendRpcResult(id, buildJsonObject { put("channel", TERMINAL_CHANNEL) })
            "ping" -> sendRpcResult(id, buildJsonObject { put("pong", true) })
            else -> sendRpcError(id, code = -32601, message = "method not found")
        }
    }

    fun sendRpcResult(id: Long, result: kotlinx.serialization.json.JsonObject) {
        val payload = buildJsonObject {
            put("jsonrpc", "2.0")
            put("id", id)
            put("result", result)
        }.toString().toByteArray(Charsets.UTF_8)
        send(WireFrame(channel = 0, kind = Wire.DATA, payload = payload))
    }

    fun sendRpcError(id: Long, code: Int, message: String) {
        val payload = buildJsonObject {
            put("jsonrpc", "2.0")
            put("id", id)
            put("error", buildJsonObject { put("code", code); put("message", message) })
        }.toString().toByteArray(Charsets.UTF_8)
        send(WireFrame(channel = 0, kind = Wire.DATA, payload = payload))
    }

    fun send(frame: WireFrame) {
        socket.get()?.send(Wire.encode(frame.channel, frame.kind, frame.payload).toByteString())
    }

    /** Polls the inbound queue until a frame on [channel] with [kind] arrives; drops others. */
    fun awaitFrame(channel: Int, kind: Byte, timeoutMs: Long = 5_000L): WireFrame {
        val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
        while (System.nanoTime() < deadline) {
            val frame = received.poll(50, TimeUnit.MILLISECONDS) ?: continue
            if (frame.channel == channel && frame.kind == kind) return frame
        }
        error("no frame ch=$channel kind=$kind within ${timeoutMs}ms; queued=${received.toList()}")
    }

    /** Waits for a channel-0 DATA RPC request whose method matches [method]; drops others. */
    fun awaitRequest(method: String, timeoutMs: Long = 5_000L): WireFrame {
        val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
        while (System.nanoTime() < deadline) {
            val frame = received.poll(50, TimeUnit.MILLISECONDS) ?: continue
            if (frame.channel == 0 && frame.kind == Wire.DATA &&
                frame.payload.toString(Charsets.UTF_8).contains("\"method\":\"$method\"")
            ) {
                return frame
            }
        }
        error("no RPC request '$method' within ${timeoutMs}ms; queued=${received.toList()}")
    }

    companion object {
        const val EVENTS_CHANNEL: Int = 42
        const val TERMINAL_CHANNEL: Int = 7
    }
}
