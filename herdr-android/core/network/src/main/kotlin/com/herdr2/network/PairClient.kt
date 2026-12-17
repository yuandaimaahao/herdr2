package com.herdr2.network

import com.herdr2.proto.JsonRpc
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.util.concurrent.TimeUnit

data class HealthResult(
    val ok: Boolean,
    val protocol: Int,
    val latencyMs: Long,
)

data class PairExchangeResult(
    val deviceId: String,
    val token: String,
    val coreId: String,
    val coreName: String,
)

class PairClient(
    private val http: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(10, TimeUnit.SECONDS)
        .build(),
) {
    suspend fun checkHealth(baseUrl: String, timeoutMs: Long = 3_000L): Result<HealthResult> =
        withContext(Dispatchers.IO) {
            runCatching {
                val client = http.newBuilder()
                    .connectTimeout(timeoutMs, TimeUnit.MILLISECONDS)
                    .readTimeout(timeoutMs, TimeUnit.MILLISECONDS)
                    .build()
                val started = System.nanoTime()
                val req = Request.Builder()
                    .url("${normalizeBaseUrl(baseUrl)}/health")
                    .get()
                    .build()
                client.newCall(req).execute().use { resp ->
                    if (!resp.isSuccessful) {
                        error("HTTP ${resp.code}")
                    }
                    val body = resp.body?.string().orEmpty()
                    val obj = JsonRpc.json.parseToJsonElement(body).jsonObject
                    val ok = obj["ok"]?.jsonPrimitive?.contentOrNull == "true"
                    val proto = obj["protocol"]?.jsonPrimitive?.intOrNull ?: 0
                    val latencyMs = (System.nanoTime() - started) / 1_000_000L
                    HealthResult(ok = ok, protocol = proto, latencyMs = latencyMs)
                }
            }
        }

    suspend fun exchangePairCode(
        baseUrl: String,
        code: String,
        deviceName: String,
        platform: String = "android",
    ): Result<PairExchangeResult> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("code", code.trim())
                put("name", deviceName.trim())
                put("platform", platform)
            }.toString()
            val req = Request.Builder()
                .url("${normalizeBaseUrl(baseUrl)}/api/v1/pair")
                .post(payload.toRequestBody("application/json; charset=utf-8".toMediaType()))
                .build()
            http.newCall(req).execute().use { resp ->
                val text = resp.body?.string().orEmpty()
                val obj = runCatching { JsonRpc.json.parseToJsonElement(text).jsonObject }.getOrNull()
                if (!resp.isSuccessful) {
                    val msg = obj?.get("message")?.jsonPrimitive?.contentOrNull
                        ?: obj?.get("error")?.jsonPrimitive?.contentOrNull
                        ?: "HTTP ${resp.code}"
                    error(msg)
                }
                val root = obj ?: error("invalid pairing response")
                val core = root["core"]?.jsonObject
                PairExchangeResult(
                    deviceId = root["device_id"]?.jsonPrimitive?.contentOrNull ?: error("missing device_id"),
                    token = root["token"]?.jsonPrimitive?.contentOrNull ?: error("missing token"),
                    coreId = core?.get("id")?.jsonPrimitive?.contentOrNull.orEmpty(),
                    coreName = core?.get("name")?.jsonPrimitive?.contentOrNull.orEmpty(),
                )
            }
        }
    }
}
