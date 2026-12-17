package com.herdr2.proto

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull

data class DroveTaskCounts(
    val total: Int = 0,
    val running: Int = 0,
    val succeeded: Int = 0,
    val failed: Int = 0,
    val pending: Int = 0,
    val blocked: Int = 0,
    val awaitingApproval: Int = 0,
)

data class DroveRunSummaryModel(
    val id: String,
    val name: String,
    val objective: String,
    val status: String,
    val cwd: String,
    val createdAt: String,
    val taskCounts: DroveTaskCounts,
)

data class DroveTaskModel(
    val id: String,
    val key: String,
    val title: String,
    val status: String,
    val phase: String?,
    val role: String?,
    val deps: List<String>,
    val summary: String?,
    val workerId: String?,
)

data class DroveWorkerModel(
    val id: String,
    val name: String,
    val role: String?,
    val state: String,
    val currentTaskId: String?,
    val tokens: Long,
    val cost: Double,
)

data class DroveMessageModel(
    val id: String,
    val kind: String,
    val from: String,
    val subject: String,
    val body: String,
    val options: List<String>,
    val recommend: String?,
    val needsAction: Boolean,
    val createdAt: String,
)

data class DroveWorkerItemModel(
    val seq: Long,
    val kind: String,
    val text: String,
    val ts: String,
)

data class DroveRunSnapshotModel(
    val run: DroveRunSummaryModel,
    val tasks: List<DroveTaskModel>,
    val workers: List<DroveWorkerModel>,
    val pendingMessages: List<DroveMessageModel>,
    val totalTokens: Long,
    val totalCost: Double,
) {
    /**
     * Groups tasks into topological DAG layers based on `deps` keys for clean Canvas DAG layout.
     */
    fun topologicalLayers(): List<List<DroveTaskModel>> {
        if (tasks.isEmpty()) return emptyList()
        val byKey = tasks.associateBy { it.key }
        val memo = mutableMapOf<String, Int>()
        val visiting = mutableSetOf<String>()

        fun depth(key: String): Int {
            memo[key]?.let { return it }
            if (!visiting.add(key)) return 0 // cycle guard
            val task = byKey[key]
            val d = if (task == null || task.deps.isEmpty()) {
                0
            } else {
                task.deps.maxOfOrNull { dep -> depth(dep) + 1 } ?: 0
            }
            visiting.remove(key)
            memo[key] = d
            return d
        }

        val grouped = tasks.groupBy { depth(it.key) }
        return grouped.entries.sortedBy { it.key }.map { it.value }
    }
}

object DroveModels {
    fun parseRunsList(root: JsonObject): List<DroveRunSummaryModel> {
        val runs = root["runs"] as? JsonArray ?: return emptyList()
        return runs.mapNotNull { el ->
            val obj = el as? JsonObject ?: return@mapNotNull null
            val runObj = (obj["run"] as? JsonObject) ?: obj
            val countsObj = (obj["taskCounts"] as? JsonObject) ?: (runObj["taskCounts"] as? JsonObject)
            parseRunSummary(runObj, countsObj)
        }
    }

    fun parseRunSnapshot(root: JsonObject): DroveRunSnapshotModel? {
        val runObj = root["run"] as? JsonObject ?: return null
        val tasks = (root["tasks"] as? JsonArray)?.mapNotNull { el ->
            val t = el as? JsonObject ?: return@mapNotNull null
            val id = t["id"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            val key = t["key"]?.jsonPrimitive?.contentOrNull ?: id
            val deps = (t["deps"] as? JsonArray)?.mapNotNull { it.jsonPrimitive.contentOrNull }.orEmpty()
            val resultObj = t["result"] as? JsonObject
            DroveTaskModel(
                id = id,
                key = key,
                title = t["title"]?.jsonPrimitive?.contentOrNull
                    ?: t["goal"]?.jsonPrimitive?.contentOrNull
                    ?: key,
                status = t["status"]?.jsonPrimitive?.contentOrNull ?: "pending",
                phase = t["execPhase"]?.jsonPrimitive?.contentOrNull ?: t["phase"]?.jsonPrimitive?.contentOrNull,
                role = t["role"]?.jsonPrimitive?.contentOrNull,
                deps = deps,
                summary = resultObj?.get("summary")?.jsonPrimitive?.contentOrNull
                    ?: t["failureSummary"]?.jsonPrimitive?.contentOrNull,
                workerId = t["assignedWorkerId"]?.jsonPrimitive?.contentOrNull
                    ?: t["workerId"]?.jsonPrimitive?.contentOrNull,
            )
        }.orEmpty()

        val workers = (root["workers"] as? JsonArray)?.mapNotNull { el ->
            val w = el as? JsonObject ?: return@mapNotNull null
            val id = w["id"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            val totals = w["totals"] as? JsonObject
            DroveWorkerModel(
                id = id,
                name = w["name"]?.jsonPrimitive?.contentOrNull ?: id,
                role = w["role"]?.jsonPrimitive?.contentOrNull,
                state = w["state"]?.jsonPrimitive?.contentOrNull ?: "idle",
                currentTaskId = w["currentTaskId"]?.jsonPrimitive?.contentOrNull,
                tokens = totals?.get("tokens")?.jsonPrimitive?.longOrNull ?: 0L,
                cost = totals?.get("cost")?.jsonPrimitive?.doubleOrNull ?: 0.0,
            )
        }.orEmpty()

        val pendingMessages = (root["pendingMessages"] as? JsonArray)?.mapNotNull { el ->
            val m = el as? JsonObject ?: return@mapNotNull null
            DroveMessageModel(
                id = m["id"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null,
                kind = m["kind"]?.jsonPrimitive?.contentOrNull ?: "question",
                from = m["from"]?.jsonPrimitive?.contentOrNull ?: "worker",
                subject = m["subject"]?.jsonPrimitive?.contentOrNull ?: "待回复消息",
                body = m["body"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                options = (m["options"] as? JsonArray)?.mapNotNull { it.jsonPrimitive.contentOrNull }.orEmpty(),
                recommend = m["recommend"]?.jsonPrimitive?.contentOrNull,
                needsAction = m["needsAction"]?.jsonPrimitive?.booleanOrNull ?: true,
                createdAt = m["createdAt"]?.jsonPrimitive?.contentOrNull.orEmpty(),
            )
        }.orEmpty()

        val stats = root["stats"] as? JsonObject
        val counts = DroveTaskCounts(
            total = tasks.size,
            running = tasks.count { it.status == "running" },
            succeeded = tasks.count { it.status == "succeeded" },
            failed = tasks.count { it.status == "failed" },
            pending = tasks.count { it.status == "pending" || it.status == "ready" },
            blocked = tasks.count { it.status == "blocked" },
            awaitingApproval = tasks.count { it.status == "awaiting_approval" },
        )
        val run = parseRunSummary(runObj, null)?.copy(taskCounts = counts) ?: return null
        return DroveRunSnapshotModel(
            run = run,
            tasks = tasks,
            workers = workers,
            pendingMessages = pendingMessages,
            totalTokens = stats?.get("tokens")?.jsonPrimitive?.longOrNull ?: 0L,
            totalCost = stats?.get("cost")?.jsonPrimitive?.doubleOrNull ?: 0.0,
        )
    }

    fun parseWorkerItems(root: JsonObject): List<DroveWorkerItemModel> {
        val arr = root["items"] as? JsonArray ?: return emptyList()
        return arr.mapNotNull { el ->
            val o = el as? JsonObject ?: return@mapNotNull null
            val text = o["text"]?.jsonPrimitive?.contentOrNull
                ?: o["summary"]?.jsonPrimitive?.contentOrNull
                ?: o["title"]?.jsonPrimitive?.contentOrNull
                ?: o["detail"]?.jsonPrimitive?.contentOrNull
                ?: return@mapNotNull null
            DroveWorkerItemModel(
                seq = o["seq"]?.jsonPrimitive?.longOrNull ?: 0L,
                kind = o["kind"]?.jsonPrimitive?.contentOrNull ?: "log",
                text = text,
                ts = o["ts"]?.jsonPrimitive?.contentOrNull ?: o["createdAt"]?.jsonPrimitive?.contentOrNull.orEmpty(),
            )
        }
    }

    private fun parseRunSummary(runObj: JsonObject, countsObj: JsonObject?): DroveRunSummaryModel? {
        val id = runObj["id"]?.jsonPrimitive?.contentOrNull ?: return null
        val objective = runObj["objective"]?.jsonPrimitive?.contentOrNull.orEmpty()
        val name = runObj["name"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() }
            ?: objective.lineSequence().firstOrNull()?.take(48)
            ?: id
        val counts = if (countsObj != null) {
            DroveTaskCounts(
                total = countsObj["total"]?.jsonPrimitive?.intOrNull ?: 0,
                running = countsObj["running"]?.jsonPrimitive?.intOrNull ?: 0,
                succeeded = countsObj["succeeded"]?.jsonPrimitive?.intOrNull ?: 0,
                failed = countsObj["failed"]?.jsonPrimitive?.intOrNull ?: 0,
                pending = (countsObj["pending"]?.jsonPrimitive?.intOrNull ?: 0) +
                    (countsObj["ready"]?.jsonPrimitive?.intOrNull ?: 0),
                blocked = countsObj["blocked"]?.jsonPrimitive?.intOrNull ?: 0,
                awaitingApproval = countsObj["awaiting_approval"]?.jsonPrimitive?.intOrNull
                    ?: countsObj["awaitingApproval"]?.jsonPrimitive?.intOrNull
                    ?: 0,
            )
        } else {
            DroveTaskCounts()
        }
        return DroveRunSummaryModel(
            id = id,
            name = name,
            objective = objective,
            status = runObj["status"]?.jsonPrimitive?.contentOrNull ?: "active",
            cwd = runObj["cwd"]?.jsonPrimitive?.contentOrNull.orEmpty(),
            createdAt = runObj["createdAt"]?.jsonPrimitive?.contentOrNull.orEmpty(),
            taskCounts = counts,
        )
    }
}
