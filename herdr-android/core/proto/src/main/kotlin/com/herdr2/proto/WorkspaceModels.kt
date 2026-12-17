package com.herdr2.proto

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull

data class FsEntryModel(
    val name: String,
    val kind: String, // dir, file, symlink, other
    val size: Long,
    val mtimeMs: Long,
) {
    val isDir: Boolean get() = kind == "dir"
}

data class FsListModel(
    val path: String,
    val entries: List<FsEntryModel>,
    val truncated: Boolean,
)

data class FileReadModel(
    val path: String,
    val text: String,
    val firstLine: Int,
    val lastLine: Int,
    val totalLines: Int,
)

data class CheckpointFileStatModel(
    val path: String,
    val status: String,
)

data class CheckpointMetaModel(
    val turn: Long,
    val refName: String,
    val commitOid: String,
    val prompt: String?,
    val label: String?,
    val labelSource: String?,
    val files: List<CheckpointFileStatModel>,
    val tsMs: Long,
)

data class CheckpointDiffModel(
    val fromTurn: Long,
    val toTurn: Long,
    val patch: String,
    val truncated: Boolean,
    val files: List<DiffFile>,
)

object WorkspaceModels {
    fun parseFsList(obj: JsonObject): FsListModel {
        val path = obj["path"]?.jsonPrimitive?.contentOrNull.orEmpty()
        val truncated = obj["truncated"]?.jsonPrimitive?.booleanOrNull ?: false
        val entries = (obj["entries"] as? JsonArray)?.mapNotNull { el ->
            val e = el as? JsonObject ?: return@mapNotNull null
            FsEntryModel(
                name = e["name"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null,
                kind = e["kind"]?.jsonPrimitive?.contentOrNull ?: "file",
                size = e["size"]?.jsonPrimitive?.longOrNull ?: 0L,
                mtimeMs = e["mtime_ms"]?.jsonPrimitive?.longOrNull ?: 0L,
            )
        }.orEmpty()
        return FsListModel(path = path, entries = entries, truncated = truncated)
    }

    fun parseFileRead(path: String, obj: JsonObject): FileReadModel = FileReadModel(
        path = path,
        text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty(),
        firstLine = obj["first"]?.jsonPrimitive?.intOrNull ?: 1,
        lastLine = obj["last"]?.jsonPrimitive?.intOrNull ?: 0,
        totalLines = obj["lines"]?.jsonPrimitive?.intOrNull ?: 0,
    )

    fun parseCheckpointList(obj: JsonObject): List<CheckpointMetaModel> {
        val arr = obj["checkpoints"] as? JsonArray ?: return emptyList()
        return arr.mapNotNull { el ->
            val c = el as? JsonObject ?: return@mapNotNull null
            val files = (c["files"] as? JsonArray)?.mapNotNull { f ->
                val fo = f as? JsonObject ?: return@mapNotNull null
                CheckpointFileStatModel(
                    path = fo["path"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null,
                    status = fo["status"]?.jsonPrimitive?.contentOrNull ?: "M",
                )
            }.orEmpty()
            CheckpointMetaModel(
                turn = c["turn"]?.jsonPrimitive?.longOrNull ?: return@mapNotNull null,
                refName = c["ref_name"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                commitOid = c["commit_oid"]?.jsonPrimitive?.contentOrNull.orEmpty(),
                prompt = c["prompt"]?.jsonPrimitive?.contentOrNull,
                label = c["label"]?.jsonPrimitive?.contentOrNull,
                labelSource = c["label_source"]?.jsonPrimitive?.contentOrNull,
                files = files,
                tsMs = c["ts_ms"]?.jsonPrimitive?.longOrNull ?: 0L,
            )
        }
    }

    fun parseCheckpointDiff(obj: JsonObject): CheckpointDiffModel {
        val patch = obj["patch"]?.jsonPrimitive?.contentOrNull.orEmpty()
        return CheckpointDiffModel(
            fromTurn = obj["from_turn"]?.jsonPrimitive?.longOrNull ?: 0L,
            toTurn = obj["to_turn"]?.jsonPrimitive?.longOrNull ?: 0L,
            patch = patch,
            truncated = obj["truncated"]?.jsonPrimitive?.booleanOrNull ?: false,
            files = UnifiedDiffParser.parse(patch),
        )
    }
}
