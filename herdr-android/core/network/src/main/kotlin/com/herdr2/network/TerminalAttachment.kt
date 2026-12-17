package com.herdr2.network

import com.herdr2.proto.Wire
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import java.nio.ByteBuffer
import java.nio.ByteOrder

sealed interface TerminalStreamEvent {
    data class Output(val bytes: ByteArray) : TerminalStreamEvent
    data class RemoteResize(val cols: Int, val rows: Int) : TerminalStreamEvent
    data class Closed(val reason: String?) : TerminalStreamEvent
}

enum class TerminalAttachState {
    Idle,
    Attaching,
    Attached,
    Closed,
    Error,
}

/**
 * Manages a single multiplexed `terminal.attach` PTY stream channel on top of [GatewayClient],
 * handling credit flow control, input bytes, resize frames, focus notifications, and clean detach.
 */
class TerminalAttachment(
    private val gateway: GatewayClient,
    val address: String,
) {
    private val _events = MutableSharedFlow<TerminalStreamEvent>(
        replay = 64,
        extraBufferCapacity = 256,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val events: SharedFlow<TerminalStreamEvent> = _events.asSharedFlow()

    private val _state = MutableStateFlow(TerminalAttachState.Idle)
    val state: StateFlow<TerminalAttachState> = _state.asStateFlow()

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error.asStateFlow()

    @Volatile
    private var channel: Int? = null
    @Volatile
    private var lastCols: Int = 80
    @Volatile
    private var lastRows: Int = 24

    suspend fun attach(cols: Int, rows: Int, history: Int = 2000, resumed: Boolean = false): Result<Int> {
        detach()
        lastCols = cols.coerceIn(10, 500)
        lastRows = rows.coerceIn(4, 200)
        _state.value = TerminalAttachState.Attaching
        _error.value = null

        val params = buildJsonObject {
            put("terminal", address)
            put("observe", false)
            put("resize_notifications", true)
            put("history", history)
            put("cols", lastCols)
            put("rows", lastRows)
            put("resumed", resumed)
        }
        val res = gateway.call("terminal.attach", params, timeoutMs = 15_000L)
        return res.fold(
            onSuccess = { elem ->
                val ch = elem.jsonObject["channel"]?.jsonPrimitive?.intOrNull
                    ?: return Result.failure(IllegalStateException("missing terminal channel"))
                channel = ch
                gateway.attachChannelHandler(ch) { frame ->
                    when (frame.kind) {
                        Wire.DATA -> {
                            gateway.sendFrame(Wire.encodeCredit(ch, frame.payload.size))
                            _events.tryEmit(TerminalStreamEvent.Output(frame.payload))
                        }
                        Wire.RESIZE -> if (frame.payload.size == 4) {
                            val buf = ByteBuffer.wrap(frame.payload).order(ByteOrder.LITTLE_ENDIAN)
                            val c = buf.short.toInt() and 0xFFFF
                            val r = buf.short.toInt() and 0xFFFF
                            _events.tryEmit(TerminalStreamEvent.RemoteResize(c, r))
                        }
                        Wire.CLOSE -> {
                            val reason = frame.payload.takeIf { it.isNotEmpty() }?.toString(Charsets.UTF_8)
                            channel = null
                            _state.value = TerminalAttachState.Closed
                            _events.tryEmit(TerminalStreamEvent.Closed(reason))
                        }
                    }
                }
                gateway.sendFrame(Wire.encodeFocus(ch, true))
                _state.value = TerminalAttachState.Attached
                Result.success(ch)
            },
            onFailure = { err ->
                _state.value = TerminalAttachState.Error
                _error.value = err.message ?: "无法连接终端"
                Result.failure(err)
            },
        )
    }

    fun sendInput(bytes: ByteArray) {
        val ch = channel ?: return
        if (bytes.isEmpty()) return
        gateway.sendFrame(Wire.encode(ch, Wire.DATA, bytes))
    }

    fun sendResize(cols: Int, rows: Int) {
        val c = cols.coerceIn(10, 500)
        val r = rows.coerceIn(4, 200)
        if (c == lastCols && r == lastRows) return
        lastCols = c
        lastRows = r
        val ch = channel ?: return
        gateway.sendFrame(Wire.encodeResize(ch, c, r))
    }

    fun sendFocus(focused: Boolean) {
        val ch = channel ?: return
        gateway.sendFrame(Wire.encodeFocus(ch, focused))
    }

    fun detach() {
        val ch = channel ?: return
        channel = null
        gateway.detachChannel(ch)
        _state.value = TerminalAttachState.Idle
    }
}
