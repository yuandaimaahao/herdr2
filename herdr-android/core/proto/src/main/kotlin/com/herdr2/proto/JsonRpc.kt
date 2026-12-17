package com.herdr2.proto

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put

data class RpcError(
    val code: Int,
    val kind: String,
    val detail: String,
    val hint: String,
) : Exception("[$kind] $detail${if (hint.isNotBlank()) " ($hint)" else ""}")

object JsonRpc {
    val json: Json = Json {
        ignoreUnknownKeys = true
        isLenient = true
        encodeDefaults = true
    }

    fun buildRequest(id: Long, method: String, params: JsonElement = JsonObject(emptyMap())): ByteArray {
        val obj = buildJsonObject {
            put("jsonrpc", "2.0")
            put("id", id)
            put("method", method)
            put("params", params)
        }
        return obj.toString().toByteArray(Charsets.UTF_8)
    }

    fun parseResponse(payload: ByteArray): Pair<Long?, Result<JsonElement>> {
        val root = json.parseToJsonElement(payload.toString(Charsets.UTF_8)).jsonObject
        val id = root["id"]?.jsonPrimitive?.longOrNull
        val error = root["error"] as? JsonObject
        if (error != null) {
            val data = error["data"] as? JsonObject
            val err = RpcError(
                code = error["code"]?.jsonPrimitive?.intOrNull ?: -32603,
                kind = data?.get("kind")?.jsonPrimitive?.content ?: "internal",
                detail = error["message"]?.jsonPrimitive?.content ?: "RPC error",
                hint = data?.get("hint")?.jsonPrimitive?.content ?: "",
            )
            return id to Result.failure(err)
        }
        return id to Result.success(root["result"] ?: JsonNull)
    }

    fun cancelParams(requestId: Long): JsonObject = buildJsonObject {
        put("id", JsonPrimitive(requestId))
    }
}
