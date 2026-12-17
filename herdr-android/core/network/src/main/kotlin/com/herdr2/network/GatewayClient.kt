package com.herdr2.network

import com.herdr2.proto.EventLines
import com.herdr2.proto.JsonRpc
import com.herdr2.proto.Wire
import com.herdr2.proto.WireFrame
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

data class GatewaySnapshot(
    val status: ConnectionStatus = ConnectionStatus.Disconnected,
    val activeRoute: TransportRoute? = null,
    val coreName: String? = null,
    val coreVersion: String? = null,
    val lastError: String? = null,
    val agents: List<JsonObject> = emptyList(),
    val terminals: List<JsonObject> = emptyList(),
)

/**
 * Single-WebSocket multiplexed client speaking Herdr2's 9-byte framed wire protocol over frp/LAN.
 */
class GatewayClient(
    private val pairClient: PairClient = PairClient(),
    private val http: OkHttpClient = OkHttpClient.Builder()
        .pingInterval(20, TimeUnit.SECONDS)
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .build(),
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val nextRpcId = AtomicLong(1L)
    private val pendingRpcs = ConcurrentHashMap<Long, CompletableDeferred<Result<JsonElement>>>()
    private val streamHandlers = ConcurrentHashMap<Int, (WireFrame) -> Unit>()

    private val _snapshot = MutableStateFlow(GatewaySnapshot())
    val snapshot: StateFlow<GatewaySnapshot> = _snapshot.asStateFlow()

    @Volatile
    private var activeSocket: WebSocket? = null
    @Volatile
    private var eventLines: EventLines? = null
    @Volatile
    private var eventsChannel: Int? = null
    private var connectJob: Job? = null

    fun connect(profile: ServerProfile) {
        disconnect()
        connectJob = scope.launch {
            var backoffMs = 1_000L
            while (isActive) {
                val initialStatus = if (backoffMs == 1_000L) ConnectionStatus.Connecting else ConnectionStatus.Reconnecting
                _snapshot.value = _snapshot.value.copy(status = initialStatus, lastError = null)

                val route = selectBestRoute(profile)
                val closedSignal = CompletableDeferred<Throwable?>()
                val wsUrl = toWebSocketUrl(
                    when (route) {
                        is TransportRoute.Lan -> route.baseUrl
                        is TransportRoute.Remote -> route.baseUrl
                    },
                )
                val req = Request.Builder()
                    .url(wsUrl)
                    .header("Authorization", "Bearer ${profile.token}")
                    .build()

                val opened = CompletableDeferred<Result<WebSocket>>()
                val ws = http.newWebSocket(req, object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        opened.complete(Result.success(webSocket))
                    }

                    override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                        handleBinary(webSocket, bytes.toByteArray())
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                        webSocket.close(1000, null)
                    }

                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        closedSignal.complete(null)
                    }

                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        val failure = if (response?.code == 401) {
                            UnauthorizedException("Token rejected (HTTP 401)")
                        } else {
                            t
                        }
                        if (!opened.isCompleted) opened.complete(Result.failure(failure))
                        if (!closedSignal.isCompleted) closedSignal.complete(failure)
                    }
                })

                val openResult = opened.await()
                if (openResult.isFailure) {
                    val err = openResult.exceptionOrNull()
                    ws.cancel()
                    if (err is UnauthorizedException) {
                        _snapshot.value = _snapshot.value.copy(
                            status = ConnectionStatus.Unauthorized,
                            lastError = err.message,
                        )
                        return@launch
                    }
                    _snapshot.value = _snapshot.value.copy(
                        status = ConnectionStatus.Reconnecting,
                        lastError = err?.message ?: "Connection failed",
                    )
                    delay(backoffMs)
                    backoffMs = (backoffMs * 2).coerceAtMost(30_000L)
                    continue
                }

                activeSocket = ws
                backoffMs = 1_000L

                val handshake = runCatching {
                    val hello = call(
                        "hello",
                        buildJsonObject { put("framed", true) },
                    ).getOrThrow().jsonObject
                    val sub = call("events.subscribe", JsonObject(emptyMap())).getOrThrow().jsonObject
                    val ch = sub["channel"]?.jsonPrimitive?.intOrNull ?: error("missing events channel")
                    val reducer = EventLines(sub)
                    eventLines = reducer
                    eventsChannel = ch
                    streamHandlers[ch] = { frame ->
                        if (frame.kind == Wire.DATA) {
                            sendFrame(Wire.encodeCredit(ch, frame.payload.size))
                            val delta = reducer.push(frame.payload)
                            if (delta.terminals) {
                                _snapshot.value = _snapshot.value.copy(
                                    agents = reducer.liveAgents(),
                                    terminals = reducer.liveTerminals(),
                                )
                            }
                        }
                    }
                    _snapshot.value = _snapshot.value.copy(
                        status = ConnectionStatus.Connected,
                        activeRoute = route,
                        coreName = hello["core"]?.jsonObject?.get("name")?.jsonPrimitive?.content ?: profile.name,
                        coreVersion = hello["version"]?.jsonPrimitive?.content,
                        lastError = null,
                        agents = reducer.liveAgents(),
                        terminals = reducer.liveTerminals(),
                    )
                }

                if (handshake.isFailure) {
                    ws.close(1000, "handshake_failed")
                    failAllPending(handshake.exceptionOrNull() ?: IllegalStateException("handshake failed"))
                    _snapshot.value = _snapshot.value.copy(
                        status = ConnectionStatus.Reconnecting,
                        lastError = handshake.exceptionOrNull()?.message,
                    )
                } else {
                    val closeErr = closedSignal.await()
                    failAllPending(closeErr ?: IllegalStateException("connection closed"))
                    eventsChannel?.let { streamHandlers.remove(it) }
                    eventsChannel = null
                    activeSocket = null
                    if (isActive) {
                        _snapshot.value = _snapshot.value.copy(
                            status = ConnectionStatus.Reconnecting,
                            lastError = closeErr?.message,
                        )
                    }
                }

                if (isActive) {
                    delay(backoffMs)
                    backoffMs = (backoffMs * 2).coerceAtMost(30_000L)
                }
            }
        }
    }

    fun disconnect() {
        connectJob?.cancel()
        connectJob = null
        activeSocket?.close(1000, "client_disconnect")
        activeSocket = null
        streamHandlers.clear()
        eventsChannel = null
        eventLines = null
        failAllPending(IllegalStateException("disconnected"))
        _snapshot.value = GatewaySnapshot(status = ConnectionStatus.Disconnected)
    }

    suspend fun call(
        method: String,
        params: JsonElement = JsonObject(emptyMap()),
        timeoutMs: Long = 15_000L,
    ): Result<JsonElement> {
        val ws = activeSocket ?: return Result.failure(IllegalStateException("Not connected"))
        val id = nextRpcId.getAndIncrement()
        val deferred = CompletableDeferred<Result<JsonElement>>()
        pendingRpcs[id] = deferred
        val frame = Wire.encode(0, Wire.DATA, JsonRpc.buildRequest(id, method, params))
        if (!ws.send(frame.toByteString())) {
            pendingRpcs.remove(id)
            return Result.failure(IllegalStateException("Failed to enqueue frame"))
        }
        return try {
            withTimeout(timeoutMs) { deferred.await() }
        } catch (e: Throwable) {
            pendingRpcs.remove(id)
            Result.failure(e)
        }
    }

    fun attachChannelHandler(channel: Int, handler: (WireFrame) -> Unit) {
        streamHandlers[channel] = handler
    }

    fun detachChannel(channel: Int) {
        streamHandlers.remove(channel)
        sendFrame(Wire.encode(channel, Wire.CLOSE, ByteArray(0)))
    }

    fun sendFrame(encodedFrame: ByteArray): Boolean {
        return activeSocket?.send(encodedFrame.toByteString()) == true
    }

    private suspend fun selectBestRoute(profile: ServerProfile): TransportRoute {
        val lan = profile.lanUrl?.trim()?.takeIf { it.isNotEmpty() }
        if (lan != null) {
            val probe = pairClient.checkHealth(lan, timeoutMs = 500L)
            if (probe.isSuccess && probe.getOrNull()?.ok == true) {
                return TransportRoute.Lan(lan)
            }
        }
        return TransportRoute.Remote(profile.primaryUrl)
    }

    private fun handleBinary(ws: WebSocket, bytes: ByteArray) {
        val frames = runCatching { Wire.decodeAll(bytes) }.getOrElse {
            ws.close(1002, "bad_wire_frame")
            return
        }
        for (frame in frames) {
            if (frame.channel == 0 && frame.kind == Wire.DATA) {
                val parsed = runCatching { JsonRpc.parseResponse(frame.payload) }.getOrNull() ?: continue
                val (id, result) = parsed
                if (id != null) {
                    pendingRpcs.remove(id)?.complete(result)
                }
            } else {
                streamHandlers[frame.channel]?.invoke(frame)
            }
        }
    }

    private fun failAllPending(err: Throwable) {
        val keys = pendingRpcs.keys.toList()
        for (k in keys) {
            pendingRpcs.remove(k)?.complete(Result.failure(err))
        }
    }

    private class UnauthorizedException(message: String) : Exception(message)
}
