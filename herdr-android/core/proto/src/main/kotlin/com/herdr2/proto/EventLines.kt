package com.herdr2.proto

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put

enum class EventKind(val wireName: String) {
    Created("created"),
    Restarted("restarted"),
    Removed("removed"),
    Finished("finished"),
    Lost("lost"),
    Status("status"),
    Turn("turn"),
    Title("title"),
    Digest("digest"),
    Labels("labels"),
    Keep("keep"),
    Size("size"),
    Foreground("foreground"),
    Config("config"),
    Commands("commands"),
    Usage("usage"),
    Transcript("transcript"),
    Checkpoint("checkpoint"),
    Lineage("lineage"),
    Doc("doc");

    companion object {
        private val byName = entries.associateBy { it.wireName }
        fun parse(raw: String?): EventKind? = raw?.let { byName[it] }
    }
}

data class PushedDelta(
    val docs: Boolean = false,
    val terminals: Boolean = false,
)

/**
 * Incremental `events.subscribe` NDJSON stream accumulator and state reducer mirroring
 * `crates/herdr-proto/src/events.rs`.
 */
class EventLines(snapshot: JsonObject? = null) {
    private val json: Json = JsonRpc.json
    private val pending = StringBuilder()

    var seq: Long = snapshot?.get("seq")?.jsonPrimitive?.longOrNull ?: 0L
        private set

    private val terminals: MutableList<JsonObject> =
        snapshot?.get("terminals")?.jsonArray?.mapNotNull { it as? JsonObject }?.toMutableList()
            ?: mutableListOf()

    private val agents: MutableList<JsonObject> =
        snapshot?.get("agents")?.jsonArray?.mapNotNull { it as? JsonObject }?.toMutableList()
            ?: mutableListOf()

    fun liveTerminals(): List<JsonObject> =
        terminals.filter { it["state"]?.jsonPrimitive?.contentOrNull == "live" }

    fun liveAgents(): List<JsonObject> =
        agents.filter { it["state"]?.jsonPrimitive?.contentOrNull == "live" }

    fun allTerminals(): List<JsonObject> = terminals.toList()
    fun allAgents(): List<JsonObject> = agents.toList()

    fun push(bytes: ByteArray): PushedDelta {
        pending.append(bytes.toString(Charsets.UTF_8))
        var docs = false
        var changed = false
        while (true) {
            val nl = pending.indexOf('\n')
            if (nl < 0) break
            val lineStr = pending.substring(0, nl).trim()
            pending.delete(0, nl + 1)
            if (lineStr.isEmpty()) continue
            val line = runCatching { json.parseToJsonElement(lineStr).jsonObject }.getOrNull() ?: continue
            val params = line["params"] as? JsonObject ?: continue
            when (line["method"]?.jsonPrimitive?.contentOrNull) {
                "missed" -> {
                    terminals.clear()
                    params["terminals"]?.jsonArray?.mapNotNull { it as? JsonObject }?.let { terminals.addAll(it) }
                    agents.clear()
                    params["agents"]?.jsonArray?.mapNotNull { it as? JsonObject }?.let { agents.addAll(it) }
                    params["seq"]?.jsonPrimitive?.longOrNull?.let { seq = it }
                    docs = true
                    changed = true
                }
                "event" -> {
                    val eventSeq = params["seq"]?.jsonPrimitive?.longOrNull
                    if (eventSeq == null || eventSeq > seq) {
                        if (eventSeq != null) seq = eventSeq
                        if (EventKind.parse(params["type"]?.jsonPrimitive?.contentOrNull) == EventKind.Doc) {
                            docs = true
                        } else if (apply(params)) {
                            changed = true
                        }
                    }
                }
            }
        }
        return PushedDelta(docs = docs, terminals = changed)
    }

    private fun apply(params: JsonObject): Boolean {
        val termAddr = params["terminal"]?.jsonPrimitive?.contentOrNull
        val agentAddr = params["agent"]?.jsonPrimitive?.contentOrNull
        return when {
            termAddr != null -> applyRecord(params, address = termAddr, isAgent = false)
            agentAddr != null -> applyRecord(params, address = agentAddr, isAgent = true)
            else -> false
        }
    }

    private fun applyRecord(params: JsonObject, address: String, isAgent: Boolean): Boolean {
        val kind = EventKind.parse(params["type"]?.jsonPrimitive?.contentOrNull) ?: return false
        val data = params["data"] as? JsonObject ?: JsonObject(emptyMap())
        val list = if (isAgent) agents else terminals
        val idx = list.indexOfFirst { it["address"]?.jsonPrimitive?.contentOrNull == address }

        val whole: JsonObject? = when (kind) {
            EventKind.Created, EventKind.Restarted -> data
            EventKind.Labels -> data["record"] as? JsonObject
            else -> null
        }

        if (whole != null) {
            val next = whole.toMutableMap()
            if (idx >= 0) {
                val prevRecord = list[idx]
                for (seqKey in listOf("transcript_seq", "checkpoint_seq")) {
                    val prev = prevRecord[seqKey]?.jsonPrimitive?.longOrNull ?: 0L
                    val bumped = if (kind == EventKind.Restarted) prev + 1 else prev
                    if (bumped > 0L) {
                        next[seqKey] = JsonPrimitive(bumped)
                    }
                }
                if (isAgent && kind == EventKind.Labels && next.containsKey("context_usage")) {
                    next["context_usage"] = mergeContextUsage(
                        prev = prevRecord["context_usage"] ?: JsonNull,
                        next = next["context_usage"] ?: JsonNull,
                    )
                }
                list[idx] = JsonObject(next)
            } else {
                list.add(JsonObject(next))
            }
            return true
        }

        if (idx < 0) return false
        if (kind == EventKind.Removed) {
            list.removeAt(idx)
            return true
        }

        val current = list[idx].toMutableMap()
        fun copyKeys(vararg keys: String) {
            for (k in keys) {
                current[k] = data[k] ?: JsonNull
            }
        }

        when (kind) {
            EventKind.Finished, EventKind.Lost -> {
                copyKeys("reason", "exit_code", "signal", "finished_ms")
                current["state"] = JsonPrimitive(if (kind == EventKind.Lost) "live" else "finished")
                if (kind == EventKind.Lost) {
                    current["pid"] = JsonNull
                    data["argv"]?.takeIf { it !is JsonNull }?.let { current["argv"] = it }
                    data["cwd"]?.takeIf { it !is JsonNull }?.let { current["cwd"] = it }
                }
                if (!isAgent || kind == EventKind.Finished) {
                    current["pending_permission"] = JsonNull
                    current["pending_question"] = JsonNull
                }
                if (isAgent && kind == EventKind.Finished) {
                    current["inbox_len"] = JsonPrimitive(0)
                    current["inbox"] = JsonArray(emptyList())
                    current["paused_inbox"] = JsonArray(emptyList())
                }
                current.remove("foreground")
            }
            EventKind.Status -> {
                copyKeys("status", "records", "reported")
                for (k in listOf("working_since", "work_ms", "total_work_ms", "status_ms")) {
                    data[k]?.let { current[k] = it }
                }
                if (isAgent) {
                    current["pending_permission"] = data["pending_permission"] ?: JsonNull
                    current["pending_question"] = data["pending_question"] ?: JsonNull
                    val inboxLen = data["inbox_len"]
                    if (inboxLen != null && inboxLen !is JsonNull) {
                        current["inbox_len"] = inboxLen
                    }
                    val inbox = data["inbox"]
                    if (inbox != null && inbox !is JsonNull) {
                        current["inbox"] = inbox
                    } else if (inboxLen?.jsonPrimitive?.longOrNull == 0L) {
                        current["inbox"] = JsonArray(emptyList())
                    }
                    data["paused_inbox"]?.let { current["paused_inbox"] = it }
                }
            }
            EventKind.Turn -> copyKeys("turn")
            EventKind.Title -> copyKeys("title")
            EventKind.Digest -> copyKeys("semantic_title", "micro_summary")
            EventKind.Labels -> copyKeys("labels")
            EventKind.Keep -> copyKeys("keep")
            EventKind.Lineage -> copyKeys("lineage")
            EventKind.Size -> copyKeys("cols", "rows")
            EventKind.Foreground -> current["foreground"] = data
            EventKind.Config -> if (isAgent) {
                copyKeys("model", "mode", "permission_mode", "config_options")
            } else {
                return false
            }
            EventKind.Commands -> if (isAgent) copyKeys("available_commands") else return false
            EventKind.Usage -> if (isAgent) {
                val prevUsage = current["context_usage"] ?: JsonNull
                val merged = mergeContextUsage(prevUsage, data)
                if (prevUsage == merged) return false
                current["context_usage"] = merged
            } else {
                return false
            }
            EventKind.Transcript -> if (isAgent) {
                val nextSeq = (current["transcript_seq"]?.jsonPrimitive?.longOrNull ?: 0L) + 1L
                current["transcript_seq"] = JsonPrimitive(nextSeq)
            } else {
                return false
            }
            EventKind.Checkpoint -> {
                val nextSeq = (current["checkpoint_seq"]?.jsonPrimitive?.longOrNull ?: 0L) + 1L
                current["checkpoint_seq"] = JsonPrimitive(nextSeq)
            }
            else -> return false
        }
        list[idx] = JsonObject(current)
        return true
    }
}

fun mergeContextUsage(prev: JsonElement, next: JsonElement): JsonElement {
    val nextObj = next as? JsonObject
    val prevObj = prev as? JsonObject
    val nextUsed = nextObj?.get("used")?.jsonPrimitive?.longOrNull
    val nextSize = nextObj?.get("size")?.jsonPrimitive?.longOrNull
    val prevUsed = prevObj?.get("used")?.jsonPrimitive?.longOrNull ?: 0L
    val prevSize = prevObj?.get("size")?.jsonPrimitive?.longOrNull ?: 0L
    if (nextObj != null && nextUsed == 0L && prevUsed > 0L) {
        val size = nextSize?.takeIf { it > 0L } ?: prevSize
        val merged = nextObj.toMutableMap()
        merged["used"] = JsonPrimitive(prevUsed)
        if (size > 0L) merged["size"] = JsonPrimitive(size)
        return JsonObject(merged)
    }
    return next
}
