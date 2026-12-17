package com.herdr2.android

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.herdr2.android.data.GitWorkingDiffResult
import com.herdr2.android.data.PendingImageAttachment
import com.herdr2.android.data.TranscriptState
import com.herdr2.android.model.SessionItem
import com.herdr2.android.service.HerdrMonitorService
import com.herdr2.network.ConnectionStatus
import com.herdr2.network.ServerProfile
import com.herdr2.network.TerminalAttachment
import com.herdr2.network.TransportRoute
import com.herdr2.proto.CheckpointDiffModel
import com.herdr2.proto.CheckpointMetaModel
import com.herdr2.proto.DroveRunSnapshotModel
import com.herdr2.proto.DroveRunSummaryModel
import com.herdr2.proto.DroveWorkerItemModel
import com.herdr2.proto.FileReadModel
import com.herdr2.proto.FsListModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject

data class HerdrUiState(
    val profile: ServerProfile? = null,
    val profiles: List<ServerProfile> = emptyList(),
    val status: ConnectionStatus = ConnectionStatus.Disconnected,
    val activeRoute: TransportRoute? = null,
    val coreName: String? = null,
    val coreVersion: String? = null,
    val lastError: String? = null,
    val agents: List<SessionItem> = emptyList(),
    val terminals: List<SessionItem> = emptyList(),
    val transcripts: Map<String, TranscriptState> = emptyMap(),
    val pairingInProgress: Boolean = false,
    val pairingError: String? = null,
    val healthProbeMessage: String? = null,
    val selectedAddress: String? = null,
    val splitTerminalEnabled: Boolean = false,
    val splitTerminalAddress: String? = null,
    val addingServer: Boolean = false,
    val showServerSettings: Boolean = false,
    val showNewAgentDialog: Boolean = false,
    val creatingAgent: Boolean = false,
    val createAgentError: String? = null,
    val showNewTerminalDialog: Boolean = false,
    val creatingTerminal: Boolean = false,
    val createTerminalError: String? = null,
    val backgroundMonitorEnabled: Boolean = true,
) {
    val attentionItems: List<SessionItem>
        get() = (agents + terminals).filter { it.needsAttention }

    val selectedSession: SessionItem?
        get() = (agents + terminals).firstOrNull { it.address == selectedAddress }
            ?: attentionItems.firstOrNull()
            ?: agents.firstOrNull()
            ?: terminals.firstOrNull()

    val activeSplitTerminal: SessionItem?
        get() = terminals.firstOrNull { it.address == splitTerminalAddress } ?: terminals.firstOrNull()

    val activeWorkspaceCwd: String
        get() = selectedSession?.cwd?.takeIf { it.isNotBlank() }
            ?: agents.firstOrNull { !it.cwd.isNullOrBlank() }?.cwd
            ?: terminals.firstOrNull { !it.cwd.isNullOrBlank() }?.cwd
            ?: "~"
}

class HerdrViewModel(app: Application) : AndroidViewModel(app) {
    private val repo = (app as HerdrApplication).repository
    private val localState = MutableStateFlow(LocalUiExtras())

    val uiState: StateFlow<HerdrUiState> = combine(
        repo.storedProfiles,
        repo.gatewaySnapshot,
        repo.sessions,
        repo.transcripts,
        combine(localState, repo.backgroundMonitorEnabled) { l, bg -> l to bg },
    ) { stored, snap, (agents, terminals), transcripts, (extras, bgEnabled) ->
        HerdrUiState(
            profile = stored.active,
            profiles = stored.profiles,
            status = snap.status,
            activeRoute = snap.activeRoute,
            coreName = snap.coreName ?: stored.active?.name,
            coreVersion = snap.coreVersion,
            lastError = snap.lastError,
            agents = agents,
            terminals = terminals,
            transcripts = transcripts,
            pairingInProgress = extras.pairingInProgress,
            pairingError = extras.pairingError,
            healthProbeMessage = extras.healthProbeMessage,
            selectedAddress = extras.selectedAddress,
            splitTerminalEnabled = extras.splitTerminalEnabled,
            splitTerminalAddress = extras.splitTerminalAddress,
            addingServer = extras.addingServer,
            showServerSettings = extras.showServerSettings,
            showNewAgentDialog = extras.showNewAgentDialog,
            creatingAgent = extras.creatingAgent,
            createAgentError = extras.createAgentError,
            showNewTerminalDialog = extras.showNewTerminalDialog,
            creatingTerminal = extras.creatingTerminal,
            createTerminalError = extras.createTerminalError,
            backgroundMonitorEnabled = bgEnabled,
        )
    }.stateIn(
        scope = viewModelScope,
        started = SharingStarted.WhileSubscribed(5_000L),
        initialValue = HerdrUiState(),
    )

    init {
        viewModelScope.launch {
            combine(repo.activeProfile, repo.backgroundMonitorEnabled) { p, bg -> p != null && bg }
                .distinctUntilChanged()
                .collect { shouldRun ->
                    if (shouldRun) {
                        HerdrMonitorService.start(getApplication())
                    } else {
                        HerdrMonitorService.stop(getApplication())
                    }
                }
        }

        viewModelScope.launch {
            uiState
                .map { st ->
                    val sel = st.selectedSession
                    if (st.status == ConnectionStatus.Connected && sel != null && sel.isAgent) {
                        Triple(sel.address, sel.transcriptSeq, sel.statusState)
                    } else {
                        null
                    }
                }
                .distinctUntilChanged()
                .collect { active ->
                    if (active != null) {
                        val (addr, seq, _) = active
                        repo.loadTranscript(addr, expectedSeq = seq, force = false)
                    }
                }
        }
    }

    fun createTerminalAttachment(address: String): TerminalAttachment =
        repo.createTerminalAttachment(address)

    fun selectSession(address: String) {
        localState.value = localState.value.copy(selectedAddress = address)
    }

    fun toggleSplitTerminal() {
        localState.value = localState.value.copy(splitTerminalEnabled = !localState.value.splitTerminalEnabled)
    }

    fun selectSplitTerminal(address: String) {
        localState.value = localState.value.copy(splitTerminalAddress = address)
    }

    fun toggleBackgroundMonitor() {
        repo.setBackgroundMonitorEnabled(!repo.backgroundMonitorEnabled.value)
    }

    fun openServerSettings() {
        localState.value = localState.value.copy(showServerSettings = true)
    }

    fun dismissServerSettings() {
        localState.value = localState.value.copy(showServerSettings = false)
    }

    fun startAddServer() {
        localState.value = localState.value.copy(showServerSettings = false, addingServer = true, pairingError = null)
    }

    fun cancelAddServer() {
        localState.value = localState.value.copy(addingServer = false, pairingError = null)
    }

    fun selectServer(profileId: String) {
        viewModelScope.launch { repo.selectServer(profileId) }
    }

    fun removeServer(profileId: String) {
        viewModelScope.launch { repo.removeServer(profileId) }
    }

    fun reconnectNow() {
        repo.reconnectActive()
    }

    fun openNewAgentDialog() {
        localState.value = localState.value.copy(showNewAgentDialog = true, createAgentError = null)
    }

    fun dismissNewAgentDialog() {
        localState.value = localState.value.copy(showNewAgentDialog = false, createAgentError = null)
    }

    fun openNewTerminalDialog() {
        localState.value = localState.value.copy(showNewTerminalDialog = true, createTerminalError = null)
    }

    fun dismissNewTerminalDialog() {
        localState.value = localState.value.copy(showNewTerminalDialog = false, createTerminalError = null)
    }

    fun refreshTranscript(address: String) {
        viewModelScope.launch {
            val seq = uiState.value.agents.firstOrNull { it.address == address }?.transcriptSeq ?: 0L
            repo.loadTranscript(address, expectedSeq = seq, force = true)
        }
    }

    fun probeServer(url: String) {
        viewModelScope.launch {
            localState.value = localState.value.copy(healthProbeMessage = "正在检测连通性…", pairingError = null)
            val result = repo.probeServer(url)
            localState.value = result.fold(
                onSuccess = { h ->
                    localState.value.copy(
                        healthProbeMessage = "连接正常 (协议 v${h.protocol} · ${h.latencyMs}ms)",
                    )
                },
                onFailure = { e ->
                    localState.value.copy(
                        healthProbeMessage = null,
                        pairingError = "无法访问服务器: ${e.message}",
                    )
                },
            )
        }
    }

    fun pairAndConnect(primaryUrl: String, lanUrl: String?, code: String, customDeviceName: String?) {
        viewModelScope.launch {
            localState.value = localState.value.copy(pairingInProgress = true, pairingError = null)
            val res = repo.pairAndSave(primaryUrl, lanUrl, code, customDeviceName)
            localState.value = res.fold(
                onSuccess = {
                    localState.value.copy(
                        pairingInProgress = false,
                        pairingError = null,
                        addingServer = false,
                    )
                },
                onFailure = { err ->
                    localState.value.copy(
                        pairingInProgress = false,
                        pairingError = err.message ?: "配对失败",
                    )
                },
            )
        }
    }

    fun approveAgent(address: String, optionId: String? = null) {
        viewModelScope.launch { repo.approveAgent(address, optionId) }
    }

    fun denyAgent(address: String, optionId: String? = null) {
        viewModelScope.launch { repo.denyAgent(address, optionId) }
    }

    fun answerQuestion(address: String, plainAnswer: String?, structured: JsonObject?, cancel: Boolean) {
        viewModelScope.launch { repo.answerQuestion(address, plainAnswer, structured, cancel) }
    }

    fun sendPrompt(
        address: String,
        text: String,
        steer: Boolean = false,
        attachments: List<PendingImageAttachment> = emptyList(),
    ) {
        viewModelScope.launch { repo.sendPrompt(address, text, steer, attachments) }
    }

    fun interruptAgent(address: String) {
        viewModelScope.launch { repo.interruptAgent(address) }
    }

    fun killAgent(address: String) {
        viewModelScope.launch { repo.killAgent(address) }
    }

    fun interruptTerminal(address: String) {
        viewModelScope.launch { repo.interruptTerminal(address) }
    }

    fun killTerminal(address: String) {
        viewModelScope.launch { repo.killTerminal(address) }
    }

    fun createAgent(preset: String, cwd: String?, name: String?, permissions: String, initialPrompt: String?) {
        viewModelScope.launch {
            localState.value = localState.value.copy(creatingAgent = true, createAgentError = null)
            val res = repo.runAgent(preset, cwd, name, permissions, initialPrompt)
            res.fold(
                onSuccess = { addr ->
                    localState.value = localState.value.copy(
                        creatingAgent = false,
                        showNewAgentDialog = false,
                        createAgentError = null,
                        selectedAddress = addr.ifBlank { localState.value.selectedAddress },
                    )
                },
                onFailure = { err ->
                    localState.value = localState.value.copy(
                        creatingAgent = false,
                        createAgentError = err.message ?: "启动 Agent 失败",
                    )
                },
            )
        }
    }

    fun createTerminal(cwd: String?, name: String?, line: String?) {
        viewModelScope.launch {
            localState.value = localState.value.copy(creatingTerminal = true, createTerminalError = null)
            val res = repo.runTerminal(cwd, name, line)
            res.fold(
                onSuccess = { addr ->
                    localState.value = localState.value.copy(
                        creatingTerminal = false,
                        showNewTerminalDialog = false,
                        createTerminalError = null,
                        selectedAddress = if (localState.value.splitTerminalEnabled) {
                            localState.value.selectedAddress
                        } else {
                            addr.ifBlank { localState.value.selectedAddress }
                        },
                        splitTerminalAddress = addr.ifBlank { localState.value.splitTerminalAddress },
                    )
                },
                onFailure = { err ->
                    localState.value = localState.value.copy(
                        creatingTerminal = false,
                        createTerminalError = err.message ?: "启动终端失败",
                    )
                },
            )
        }
    }

    // --- M4 Workspace / Diff / Checkpoint Suspend Facades -------------------

    suspend fun listDir(path: String): Result<FsListModel> = repo.listDirectory(path)

    suspend fun readFile(path: String, offset: Int, limit: Int): Result<FileReadModel> =
        repo.readFile(path, offset = offset, limit = limit)

    suspend fun loadGitDiff(cwd: String): Result<GitWorkingDiffResult> = repo.readGitWorkingDiff(cwd)

    suspend fun listCheckpoints(target: String): Result<List<CheckpointMetaModel>> = repo.listCheckpoints(target)

    suspend fun diffCheckpoint(target: String, toTurn: Long): Result<CheckpointDiffModel> =
        repo.diffCheckpoint(target, toTurn = toTurn)

    suspend fun rollbackCheckpoint(target: String, toTurn: Long): Result<Unit> =
        repo.rollbackCheckpoint(target, toTurn = toTurn).map {}

    // --- M5 Drove Suspend Facades -------------------------------------------

    suspend fun listDroveRuns(): Result<List<DroveRunSummaryModel>> = repo.listDroveRuns()

    suspend fun getDroveRunSnapshot(runId: String): Result<DroveRunSnapshotModel> = repo.getDroveRunSnapshot(runId)

    suspend fun listDroveWorkerItems(workerId: String): Result<List<DroveWorkerItemModel>> =
        repo.listDroveWorkerItems(workerId)

    suspend fun replyDroveMessage(messageId: String, body: String): Result<Unit> =
        repo.replyDroveMessage(messageId, body).map {}

    suspend fun controlDroveRun(runId: String, action: String): Result<Unit> =
        repo.controlDroveRun(runId, action).map {}

    suspend fun subscribeDroveEvents(onEvent: () -> Unit): Result<Int> = repo.subscribeDroveEvents(onEvent)

    fun unsubscribeChannel(channel: Int) = repo.unsubscribeChannel(channel)

    fun signOut() {
        viewModelScope.launch {
            HerdrMonitorService.stop(getApplication())
            repo.signOut()
        }
    }

    private data class LocalUiExtras(
        val pairingInProgress: Boolean = false,
        val pairingError: String? = null,
        val healthProbeMessage: String? = null,
        val selectedAddress: String? = null,
        val splitTerminalEnabled: Boolean = false,
        val splitTerminalAddress: String? = null,
        val addingServer: Boolean = false,
        val showServerSettings: Boolean = false,
        val showNewAgentDialog: Boolean = false,
        val creatingAgent: Boolean = false,
        val createAgentError: String? = null,
        val showNewTerminalDialog: Boolean = false,
        val creatingTerminal: Boolean = false,
        val createTerminalError: String? = null,
    )
}
