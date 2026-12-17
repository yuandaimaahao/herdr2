package com.herdr2.proto

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull

data class TranscriptAttachment(
    val kind: String,
    val mimeType: String? = null,
    val name: String? = null,
    val path: String? = null,
    val uri: String? = null,
    val text: String? = null,
    val bytes: Long? = null,
)

sealed interface TranscriptEntry {
    val turn: Long
    val tsMs: Long

    data class User(
        override val turn: Long,
        val from: String?,
        val text: String,
        val attachments: List<TranscriptAttachment>,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class Thought(
        override val turn: Long,
        val text: String,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class Assistant(
        override val turn: Long,
        val text: String,
        val attachments: List<TranscriptAttachment>,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class ToolCall(
        override val turn: Long,
        val id: String,
        val title: String,
        val toolKind: String?,
        val status: String,
        val detail: String?,
        val attachments: List<TranscriptAttachment>,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class Plan(
        override val turn: Long,
        val items: List<String>,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class Permission(
        override val turn: Long,
        val title: String,
        val outcome: String,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class Error(
        override val turn: Long,
        val message: String,
        override val tsMs: Long,
    ) : TranscriptEntry

    data class Stderr(
        val text: String,
        override val tsMs: Long,
    ) : TranscriptEntry {
        override val turn: Long = 0L
    }
}

data class PermissionOption(
    val optionId: String,
    val name: String,
    val kind: String,
)

data class PendingPermissionModel(
    val requestId: String,
    val title: String,
    val kind: String?,
    val options: List<PermissionOption>,
)

data class QuestionOptionModel(
    val value: String,
    val label: String,
    val description: String?,
)

data class QuestionItemModel(
    val id: String,
    val header: String?,
    val question: String,
    val multiSelect: Boolean,
    val allowCustom: Boolean,
    val options: List<QuestionOptionModel>,
)

data class PendingQuestionModel(
    val requestId: String,
    val title: String,
    val questions: List<QuestionItemModel>,
)

data class ContextUsageModel(
    val used: Long,
    val size: Long,
) {
    val ratio: Float
        get() = if (size > 0L) (used.toFloat() / size.toFloat()).coerceIn(0f, 1f) else 0f
}

object AcpModels {
    fun parseTranscriptEntries(readResult: JsonObject): List<TranscriptEntry> {
        val rawEntries = readResult["entries"] as? JsonArray ?: return emptyList()
        return rawEntries.mapNotNull { elem ->
            val obj = elem as? JsonObject ?: return@mapNotNull null
            parseEntry(obj)
        }
    }

    fun parseEntry(obj: JsonObject): TranscriptEntry? {
        val kind = obj["kind"]?.jsonPrimitive?.contentOrNull ?: return null
        val turn = obj["turn"]?.jsonPrimitive?.longOrNull ?: 0L
        val tsMs = obj["ts_ms"]?.jsonPrimitive?.longOrNull ?: 0L
        return when (kind) {
            "user" -> TranscriptEntry.User(
                turn = turn,
                from = obj["from"]?.jsonPrimitive?.contentOrNull,
                text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                attachments = parseAttachments(obj["attachments"]),
                tsMs = tsMs,
            )
            "thought" -> TranscriptEntry.Thought(
                turn = turn,
                text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                tsMs = tsMs,
            )
            "assistant" -> TranscriptEntry.Assistant(
                turn = turn,
                text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                attachments = parseAttachments(obj["attachments"]),
                tsMs = tsMs,
            )
            "tool_call" -> TranscriptEntry.ToolCall(
                turn = turn,
                id = obj["id"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                title = obj["title"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                toolKind = obj["tool_kind"]?.jsonPrimitive?.contentOrNull,
                status = obj["status"]?.jsonPrimitive?.contentOrNull ?: "running",
                detail = obj["detail"]?.jsonPrimitive?.contentOrNull,
                attachments = parseAttachments(obj["attachments"]),
                tsMs = tsMs,
            )
            "plan" -> TranscriptEntry.Plan(
                turn = turn,
                items = (obj["items"] as? JsonArray)?.mapNotNull { it.jsonPrimitive.contentOrNull }.orEmpty(),
                tsMs = tsMs,
            )
            "permission" -> TranscriptEntry.Permission(
                turn = turn,
                title = obj["title"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                outcome = obj["outcome"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                tsMs = tsMs,
            )
            "error" -> TranscriptEntry.Error(
                turn = turn,
                message = obj["message"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                tsMs = tsMs,
            )
            "stderr" -> TranscriptEntry.Stderr(
                text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                tsMs = tsMs,
            )
            else -> null
        }
    }

    fun parsePendingPermission(raw: JsonElement?): PendingPermissionModel? {
        val obj = raw?.takeIf { it !is JsonNull } as? JsonObject ?: return null
        val requestId = obj["request_id"]?.jsonPrimitive?.contentOrNull ?: ""
        val title = obj["title"]?.jsonPrimitive?.contentOrNull
            ?: obj["tool"]?.jsonPrimitive?.contentOrNull
            ?: "请求操作权限"
        val kind = obj["kind"]?.jsonPrimitive?.contentOrNull
        val options = (obj["options"] as? JsonArray)?.mapNotNull { el ->
            val o = el as? JsonObject ?: return@mapNotNull null
            val id = o["option_id"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            val name = o["name"]?.jsonPrimitive?.contentOrNull ?: id
            val optKind = o["kind"]?.jsonPrimitive?.contentOrNull ?: ""
            PermissionOption(optionId = id, name = name, kind = optKind)
        }.orEmpty()
        return PendingPermissionModel(requestId = requestId, title = title, kind = kind, options = options)
    }

    fun parsePendingQuestion(raw: JsonElement?): PendingQuestionModel? {
        val obj = raw?.takeIf { it !is JsonNull } as? JsonObject ?: return null
        val requestId = obj["request_id"]?.jsonPrimitive?.contentOrNull ?: ""
        val title = obj["title"]?.jsonPrimitive?.contentOrNull
            ?: obj["prompt"]?.jsonPrimitive?.contentOrNull
            ?: "Agent 提问"
        val questions = (obj["questions"] as? JsonArray)?.mapNotNull { el ->
            val q = el as? JsonObject ?: return@mapNotNull null
            val id = q["id"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            val questionText = q["question"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            val header = q["header"]?.jsonPrimitive?.contentOrNull
            val multiSelect = q["multi_select"]?.jsonPrimitive?.booleanOrNull ?: false
            val allowCustom = q["allow_custom"]?.jsonPrimitive?.booleanOrNull ?: true
            val opts = (q["options"] as? JsonArray)?.mapNotNull { oEl ->
                val o = oEl as? JsonObject ?: return@mapNotNull null
                val value = o["value"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
                val label = o["label"]?.jsonPrimitive?.contentOrNull ?: value
                val desc = o["description"]?.jsonPrimitive?.contentOrNull
                QuestionOptionModel(value = value, label = label, description = desc)
            }.orEmpty()
            QuestionItemModel(
                id = id,
                header = header,
                question = questionText,
                multiSelect = multiSelect,
                allowCustom = allowCustom,
                options = opts,
            )
        }.orEmpty()
        return PendingQuestionModel(requestId = requestId, title = title, questions = questions)
    }

    fun parseContextUsage(raw: JsonElement?): ContextUsageModel? {
        val obj = raw?.takeIf { it !is JsonNull } as? JsonObject ?: return null
        val used = obj["used"]?.jsonPrimitive?.longOrNull ?: return null
        val size = obj["size"]?.jsonPrimitive?.longOrNull ?: 0L
        if (used <= 0L && size <= 0L) return null
        return ContextUsageModel(used = used, size = size)
    }

    private fun parseAttachments(raw: JsonElement?): List<TranscriptAttachment> {
        val arr = raw as? JsonArray ?: return emptyList()
        return arr.mapNotNull { el ->
            val o = el as? JsonObject ?: return@mapNotNull null
            val kind = o["kind"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            TranscriptAttachment(
                kind = kind,
                mimeType = o["mime_type"]?.jsonPrimitive?.contentOrNull,
                name = o["name"]?.jsonPrimitive?.contentOrNull,
                path = o["path"]?.jsonPrimitive?.contentOrNull,
                uri = o["uri"]?.jsonPrimitive?.contentOrNull,
                text = o["text"]?.jsonPrimitive?.contentOrNull,
                bytes = o["bytes"]?.jsonPrimitive?.longOrNull,
            )
        }
    }
}
