package com.herdr2.android.model

import com.herdr2.proto.AcpModels
import com.herdr2.proto.ContextUsageModel
import com.herdr2.proto.PendingPermissionModel
import com.herdr2.proto.PendingQuestionModel
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull

data class SessionItem(
    val address: String,
    val isAgent: Boolean,
    val title: String,
    val subtitle: String,
    val statusState: String,
    val model: String?,
    val cwd: String?,
    val pendingPermission: PendingPermissionModel?,
    val pendingQuestion: PendingQuestionModel?,
    val contextUsage: ContextUsageModel?,
    val turn: Long,
    val transcriptSeq: Long,
    val inboxLen: Int,
) {
    val needsAttention: Boolean
        get() = pendingPermission != null || pendingQuestion != null

    val isWorking: Boolean
        get() = statusState == "working" || statusState == "starting"
}

fun JsonObject.toSessionItem(isAgent: Boolean): SessionItem {
    val address = this["address"]?.jsonPrimitive?.contentOrNull ?: "?"
    val semanticTitle = this["semantic_title"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() }
    val title = semanticTitle
        ?: this["title"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() }
        ?: this["name"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() }
        ?: address
    val summary = this["micro_summary"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() }
        ?: this["cwd"]?.jsonPrimitive?.contentOrNull
        ?: ""
    val statusObj = this["status"] as? JsonObject
    val statusState = statusObj?.get("state")?.jsonPrimitive?.contentOrNull ?: "idle"
    val model = this["model"]?.jsonPrimitive?.contentOrNull
    val cwd = this["cwd"]?.jsonPrimitive?.contentOrNull
    val turn = this["turn"]?.jsonPrimitive?.longOrNull ?: 0L
    val transcriptSeq = this["transcript_seq"]?.jsonPrimitive?.longOrNull ?: 0L
    val inboxLen = this["inbox_len"]?.jsonPrimitive?.intOrNull ?: 0

    return SessionItem(
        address = address,
        isAgent = isAgent,
        title = title,
        subtitle = summary,
        statusState = statusState,
        model = model,
        cwd = cwd,
        pendingPermission = AcpModels.parsePendingPermission(this["pending_permission"]),
        pendingQuestion = AcpModels.parsePendingQuestion(this["pending_question"]),
        contextUsage = AcpModels.parseContextUsage(this["context_usage"]),
        turn = turn,
        transcriptSeq = transcriptSeq,
        inboxLen = inboxLen,
    )
}
