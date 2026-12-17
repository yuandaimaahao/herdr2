package com.herdr2.android.data

import android.content.Context
import android.os.Build
import android.util.Base64
import com.herdr2.android.model.SessionItem
import com.herdr2.android.model.toSessionItem
import com.herdr2.network.ConnectionStatus
import com.herdr2.network.GatewayClient
import com.herdr2.network.GatewaySnapshot
import com.herdr2.network.PairClient
import com.herdr2.network.ServerProfile
import com.herdr2.network.TerminalAttachment
import com.herdr2.network.normalizeBaseUrl
import com.herdr2.proto.AcpModels
import com.herdr2.proto.CheckpointDiffModel
import com.herdr2.proto.CheckpointMetaModel
import com.herdr2.proto.DiffFile
import com.herdr2.proto.DroveModels
import com.herdr2.proto.DroveRunSnapshotModel
import com.herdr2.proto.DroveRunSummaryModel
import com.herdr2.proto.DroveWorkerItemModel
import com.herdr2.proto.FileReadModel
import com.herdr2.proto.FsListModel
import com.herdr2.proto.TranscriptEntry
import com.herdr2.proto.UnifiedDiffParser
import com.herdr2.proto.Wire
import com.herdr2.proto.WorkspaceModels
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import java.util.UUID

data class TranscriptState(
    val entries: List<TranscriptEntry> = emptyList(),
    val fallbackText: String = "",
    val loading: Boolean = false,
    val error: String? = null,
    val loadedSeq: Long = -1L,
)

data class GitWorkingDiffResult(
    val files: List<DiffFile>,
    val statusShort: String,
    val rawPatch: String,
)

data class PendingImageAttachment(
    val fileName: String,
    val mimeType: String,
    val bytes: ByteArray,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is PendingImageAttachment) return false
        return fileName == other.fileName && mimeType == other.mimeType && bytes.contentEquals(other.bytes)
    }

    override fun hashCode(): Int {
        var result = fileName.hashCode()
        result = 31 * result + mimeType.hashCode()
        result = 31 * result + bytes.contentHashCode()
        return result
    }
}

/**
 * Process-wide singleton repository shared by Activities/ViewModels and the Foreground Service
 * so the app keeps exactly one multiplexed WebSocket connection open to `herdr-core`.
 */
class HerdrRepository(context: Context) {
    private val appContext = context.applicationContext
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    val profileStore = ProfileStore(appContext)
    val pairClient = PairClient()
    val gatewayClient = GatewayClient(pairClient = pairClient)

    val storedProfiles: StateFlow<StoredProfiles> = profileStore.storedProfiles.stateIn(
        scope = scope,
        started = SharingStarted.Eagerly,
        initialValue = StoredProfiles(),
    )

    val activeProfile: StateFlow<ServerProfile?> = profileStore.activeProfile.stateIn(
        scope = scope,
        started = SharingStarted.Eagerly,
        initialValue = null,
    )

    val gatewaySnapshot: StateFlow<GatewaySnapshot> = gatewayClient.snapshot

    val sessions: StateFlow<Pair<List<SessionItem>, List<SessionItem>>> = gatewaySnapshot
        .map { snap ->
            snap.agents.map { it.toSessionItem(isAgent = true) } to
                snap.terminals.map { it.toSessionItem(isAgent = false) }
        }
        .stateIn(
            scope = scope,
            started = SharingStarted.Eagerly,
            initialValue = emptyList<SessionItem>() to emptyList(),
        )

    private val _transcripts = MutableStateFlow<Map<String, TranscriptState>>(emptyMap())
    val transcripts: StateFlow<Map<String, TranscriptState>> = _transcripts.asStateFlow()

    private val _backgroundMonitorEnabled = MutableStateFlow(true)
    val backgroundMonitorEnabled: StateFlow<Boolean> = _backgroundMonitorEnabled.asStateFlow()

    @Volatile
    private var currentConnectedProfileId: String? = null

    init {
        scope.launch {
            activeProfile.collect { profile ->
                if (profile != null && profile.id != currentConnectedProfileId) {
                    currentConnectedProfileId = profile.id
                    _transcripts.value = emptyMap()
                    gatewayClient.connect(profile)
                } else if (profile == null && currentConnectedProfileId != null) {
                    currentConnectedProfileId = null
                    gatewayClient.disconnect()
                    _transcripts.value = emptyMap()
                }
            }
        }
    }

    fun setBackgroundMonitorEnabled(enabled: Boolean) {
        _backgroundMonitorEnabled.value = enabled
    }

    fun reconnectActive() {
        val prof = activeProfile.value ?: return
        gatewayClient.connect(prof)
    }

    suspend fun probeServer(url: String) = pairClient.checkHealth(url)

    suspend fun pairAndSave(
        primaryUrl: String,
        lanUrl: String?,
        code: String,
        customDeviceName: String?,
    ): Result<ServerProfile> {
        val deviceName = customDeviceName?.trim()?.takeIf { it.isNotEmpty() }
            ?: "${Build.MANUFACTURER} ${Build.MODEL}".trim()
        val normalizedPrimary = normalizeBaseUrl(primaryUrl)
        val normalizedLan = lanUrl?.trim()?.takeIf { it.isNotEmpty() }?.let(::normalizeBaseUrl)
        return pairClient.exchangePairCode(
            baseUrl = normalizedPrimary,
            code = code,
            deviceName = deviceName,
            platform = "android",
        ).map { paired ->
            val profile = ServerProfile(
                id = UUID.randomUUID().toString(),
                name = paired.coreName.ifBlank { "Ubuntu Core" },
                primaryUrl = normalizedPrimary,
                lanUrl = normalizedLan,
                deviceId = paired.deviceId,
                token = paired.token,
                coreId = paired.coreId,
            )
            profileStore.upsertAndActivate(profile)
            profile
        }
    }

    suspend fun selectServer(profileId: String) {
        profileStore.selectActive(profileId)
    }

    suspend fun removeServer(profileId: String) {
        profileStore.removeProfile(profileId)
    }

    suspend fun signOut() {
        val activeId = activeProfile.value?.id
        if (activeId != null) {
            profileStore.removeProfile(activeId)
        } else {
            profileStore.clearAll()
        }
    }

    // --- ACP Agent RPCs -----------------------------------------------------

    suspend fun loadTranscript(address: String, expectedSeq: Long, force: Boolean = false) {
        val existing = _transcripts.value[address]
        if (!force && existing != null && existing.loadedSeq == expectedSeq && existing.error == null) {
            return
        }
        _transcripts.update { map ->
            val prev = map[address] ?: TranscriptState()
            map + (address to prev.copy(loading = prev.entries.isEmpty(), error = null))
        }
        val res = gatewayClient.call(
            "agent.read",
            buildJsonObject { put("agent", address) },
            timeoutMs = 20_000L,
        )
        res.fold(
            onSuccess = { elem ->
                val obj = elem as? JsonObject ?: JsonObject(emptyMap())
                val entries = AcpModels.parseTranscriptEntries(obj)
                val text = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty()
                _transcripts.update { map ->
                    map + (
                        address to TranscriptState(
                            entries = entries,
                            fallbackText = text,
                            loading = false,
                            error = null,
                            loadedSeq = expectedSeq,
                        )
                        )
                }
            },
            onFailure = { err ->
                _transcripts.update { map ->
                    val prev = map[address] ?: TranscriptState()
                    map + (address to prev.copy(loading = false, error = err.message ?: "读取对话失败"))
                }
            },
        )
    }

    suspend fun approveAgent(address: String, optionId: String? = null): Result<JsonElement> {
        val params = buildJsonObject {
            put("agent", address)
            if (!optionId.isNullOrBlank()) put("option", optionId)
        }
        return gatewayClient.call("agent.approve", params)
    }

    suspend fun denyAgent(address: String, optionId: String? = null): Result<JsonElement> {
        val params = buildJsonObject {
            put("agent", address)
            if (!optionId.isNullOrBlank()) put("option", optionId)
        }
        return gatewayClient.call("agent.deny", params)
    }

    suspend fun answerQuestion(
        address: String,
        plainAnswer: String? = null,
        structuredContent: JsonObject? = null,
        cancel: Boolean = false,
    ): Result<JsonElement> {
        val params = buildJsonObject {
            put("agent", address)
            when {
                cancel -> put("cancel", true)
                structuredContent != null -> put("content", structuredContent)
                !plainAnswer.isNullOrBlank() -> put("answer", plainAnswer.trim())
            }
        }
        return gatewayClient.call("agent.answer", params)
    }

    suspend fun sendPrompt(
        address: String,
        text: String,
        steer: Boolean = false,
        attachments: List<PendingImageAttachment> = emptyList(),
    ): Result<JsonElement> {
        val trimmed = text.trim()
        if (trimmed.isEmpty() && attachments.isEmpty()) {
            return Result.failure(IllegalArgumentException("Prompt is empty"))
        }
        val params = buildJsonObject {
            put("agent", address)
            put("text", trimmed)
            if (steer) put("steer", true)
            if (attachments.isNotEmpty()) {
                put(
                    "content",
                    buildJsonArray {
                        for (att in attachments) {
                            add(
                                buildJsonObject {
                                    put("type", "image")
                                    put("mimeType", att.mimeType)
                                    put("data", Base64.encodeToString(att.bytes, Base64.NO_WRAP))
                                },
                            )
                        }
                    },
                )
            }
        }
        return gatewayClient.call("agent.send", params, timeoutMs = 30_000L)
    }

    suspend fun interruptAgent(address: String): Result<JsonElement> =
        gatewayClient.call("agent.interrupt", buildJsonObject { put("agent", address) })

    suspend fun killAgent(address: String): Result<JsonElement> =
        gatewayClient.call("agent.kill", buildJsonObject { put("agent", address) })

    suspend fun runAgent(
        preset: String,
        cwd: String?,
        name: String?,
        permissions: String,
        initialPrompt: String?,
    ): Result<String> {
        val params = buildJsonObject {
            put("agent", preset.trim())
            cwd?.trim()?.takeIf { it.isNotEmpty() }?.let { put("cwd", it) }
            name?.trim()?.takeIf { it.isNotEmpty() }?.let { put("name", it) }
            put("permissions", permissions)
            initialPrompt?.trim()?.takeIf { it.isNotEmpty() }?.let { put("prompt", it) }
        }
        return gatewayClient.call("agent.run", params, timeoutMs = 95_000L).map { elem ->
            elem.jsonObject["address"]?.jsonPrimitive?.contentOrNull.orEmpty()
        }
    }

    // --- Terminal PTY RPCs --------------------------------------------------

    fun createTerminalAttachment(address: String): TerminalAttachment =
        TerminalAttachment(gateway = gatewayClient, address = address)

    suspend fun runTerminal(cwd: String?, name: String?, line: String?): Result<String> {
        val params = buildJsonObject {
            cwd?.trim()?.takeIf { it.isNotEmpty() }?.let { put("cwd", it) }
            name?.trim()?.takeIf { it.isNotEmpty() }?.let { put("name", it) }
            line?.trim()?.takeIf { it.isNotEmpty() }?.let { put("line", it) }
        }
        return gatewayClient.call("terminal.run", params, timeoutMs = 20_000L).map { elem ->
            elem.jsonObject["address"]?.jsonPrimitive?.contentOrNull.orEmpty()
        }
    }

    suspend fun interruptTerminal(address: String): Result<JsonElement> =
        gatewayClient.call("terminal.interrupt", buildJsonObject { put("terminal", address) })

    suspend fun killTerminal(address: String): Result<JsonElement> =
        gatewayClient.call("terminal.kill", buildJsonObject { put("terminal", address) })

    // --- M4: Workspace Files, Git Diff, and Checkpoints ---------------------

    suspend fun listDirectory(path: String, cwd: String? = null): Result<FsListModel> {
        val params = buildJsonObject {
            put("path", path.ifBlank { "~" })
            cwd?.takeIf { it.isNotBlank() }?.let { put("cwd", it) }
            put("max_entries", 500)
        }
        return gatewayClient.call("fs.list", params).map { elem ->
            WorkspaceModels.parseFsList(elem.jsonObject)
        }
    }

    suspend fun readFile(
        path: String,
        cwd: String? = null,
        offset: Int = 1,
        limit: Int = 400,
    ): Result<FileReadModel> {
        val params = buildJsonObject {
            put("path", path)
            cwd?.takeIf { it.isNotBlank() }?.let { put("cwd", it) }
            put("offset", offset)
            put("limit", limit)
        }
        return gatewayClient.call("file.read", params).map { elem ->
            WorkspaceModels.parseFileRead(path, elem.jsonObject)
        }
    }

    suspend fun readGitWorkingDiff(cwd: String): Result<GitWorkingDiffResult> {
        val diffRes = execReadOnly(listOf("git", "diff", "HEAD"), cwd)
        val statusRes = execReadOnly(listOf("git", "status", "--short"), cwd)
        if (diffRes.isFailure && statusRes.isFailure) {
            return Result.failure(diffRes.exceptionOrNull() ?: IllegalStateException("git diff failed"))
        }
        val patch = diffRes.getOrDefault("")
        val statusShort = statusRes.getOrDefault("")
        return Result.success(
            GitWorkingDiffResult(
                files = UnifiedDiffParser.parse(patch),
                statusShort = statusShort,
                rawPatch = patch,
            ),
        )
    }

    private suspend fun execReadOnly(argv: List<String>, cwd: String): Result<String> {
        val params = buildJsonObject {
            put("argv", buildJsonArray { argv.forEach { add(JsonPrimitive(it)) } })
            put("cwd", cwd)
            put("timeout", 15.0)
        }
        return gatewayClient.call("machine.exec", params, timeoutMs = 20_000L).map { elem ->
            val obj = elem.jsonObject
            val stdoutB64 = obj["stdout"]?.jsonPrimitive?.contentOrNull.orEmpty()
            if (stdoutB64.isEmpty()) {
                ""
            } else {
                Base64.decode(stdoutB64, Base64.DEFAULT).toString(Charsets.UTF_8)
            }
        }
    }

    suspend fun listCheckpoints(target: String): Result<List<CheckpointMetaModel>> =
        gatewayClient.call("checkpoint.list", buildJsonObject { put("target", target) }).map { elem ->
            WorkspaceModels.parseCheckpointList(elem.jsonObject)
        }

    suspend fun diffCheckpoint(
        target: String,
        fromTurn: Long? = null,
        toTurn: Long? = null,
    ): Result<CheckpointDiffModel> {
        val params = buildJsonObject {
            put("target", target)
            fromTurn?.let { put("from", it) }
            toTurn?.let { put("to", it) }
        }
        return gatewayClient.call("checkpoint.diff", params).map { elem ->
            WorkspaceModels.parseCheckpointDiff(elem.jsonObject)
        }
    }

    suspend fun rollbackCheckpoint(
        target: String,
        toTurn: Long,
        restoreFiles: Boolean = true,
        confirm: Boolean = true,
    ): Result<JsonElement> {
        val params = buildJsonObject {
            put("target", target)
            put("to", toTurn)
            put("restore_files", restoreFiles)
            put("confirm", confirm)
        }
        return gatewayClient.call("checkpoint.rollback", params, timeoutMs = 30_000L)
    }

    // --- M5: Drove Multi-Agent Orchestration --------------------------------

    suspend fun droveHttpProxy(
        method: String,
        path: String,
        query: String = "",
        body: JsonElement? = null,
    ): Result<JsonObject> {
        val params = buildJsonObject {
            put("method", method)
            put("path", path)
            put("query", query)
            if (body != null) put("body", body)
        }
        return gatewayClient.call("drove.http_proxy", params, timeoutMs = 20_000L).mapCatching { elem ->
            val obj = elem.jsonObject
            val status = obj["status"]?.jsonPrimitive?.intOrNull ?: 500
            val respBody = obj["body"] as? JsonObject ?: JsonObject(emptyMap())
            if (status !in 200..299) {
                val msg = respBody["message"]?.jsonPrimitive?.contentOrNull
                    ?: respBody["error"]?.jsonPrimitive?.contentOrNull
                    ?: "Drove HTTP $status"
                error(msg)
            }
            respBody
        }
    }

    suspend fun listDroveRuns(): Result<List<DroveRunSummaryModel>> =
        droveHttpProxy("GET", "/api/runs").map { DroveModels.parseRunsList(it) }

    suspend fun getDroveRunSnapshot(runId: String): Result<DroveRunSnapshotModel> =
        droveHttpProxy("GET", "/api/runs/$runId").mapCatching {
            DroveModels.parseRunSnapshot(it) ?: error("Invalid run snapshot")
        }

    suspend fun listDroveWorkerItems(workerId: String): Result<List<DroveWorkerItemModel>> =
        droveHttpProxy("GET", "/api/workers/$workerId/items", query = "limit=150").map {
            DroveModels.parseWorkerItems(it)
        }

    suspend fun replyDroveMessage(messageId: String, replyBody: String): Result<JsonObject> =
        droveHttpProxy(
            method = "POST",
            path = "/api/messages/$messageId/reply",
            body = buildJsonObject { put("body", replyBody.trim()) },
        )

    suspend fun controlDroveRun(runId: String, action: String): Result<JsonObject> =
        droveHttpProxy(method = "POST", path = "/api/runs/$runId/$action")

    suspend fun subscribeDroveEvents(onEvent: () -> Unit): Result<Int> {
        return gatewayClient.call("drove.subscribe", JsonObject(emptyMap())).mapCatching { elem ->
            val ch = elem.jsonObject["channel"]?.jsonPrimitive?.intOrNull
                ?: error("missing drove.subscribe channel")
            gatewayClient.attachChannelHandler(ch) { frame ->
                if (frame.kind == Wire.DATA) {
                    gatewayClient.sendFrame(Wire.encodeCredit(ch, frame.payload.size))
                    onEvent()
                }
            }
            ch
        }
    }

    fun unsubscribeChannel(channel: Int) {
        gatewayClient.detachChannel(channel)
    }

    fun isConnected(): Boolean = gatewaySnapshot.value.status == ConnectionStatus.Connected
}
