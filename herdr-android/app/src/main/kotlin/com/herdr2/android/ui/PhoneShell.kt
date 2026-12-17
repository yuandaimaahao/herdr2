package com.herdr2.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Logout
import androidx.compose.material.icons.filled.AccountTree
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ChatBubbleOutline
import androidx.compose.material.icons.filled.Difference
import androidx.compose.material.icons.filled.FolderOpen
import androidx.compose.material.icons.filled.Inbox
import androidx.compose.material.icons.filled.NotificationsActive
import androidx.compose.material.icons.filled.NotificationsOff
import androidx.compose.material.icons.filled.SettingsEthernet
import androidx.compose.material.icons.filled.Terminal
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.herdr2.android.HerdrUiState
import com.herdr2.android.HerdrViewModel
import com.herdr2.android.data.TranscriptState
import com.herdr2.android.model.SessionItem
import com.herdr2.android.ui.agent.AgentConversationPane
import com.herdr2.android.ui.agent.PermissionRequestCard
import com.herdr2.android.ui.agent.QuestionPromptCard
import com.herdr2.android.ui.drove.DroveDashboardPane
import com.herdr2.android.ui.terminal.TerminalPane
import com.herdr2.android.ui.workspace.CheckpointPane
import com.herdr2.android.ui.workspace.FileExplorerPane
import com.herdr2.android.ui.workspace.LiveGitDiffPane
import com.herdr2.network.ConnectionStatus
import com.herdr2.network.TransportRoute

/**
 * Compact (< 600dp) Phone-first UI:
 * - Bottom 4-Tab thumb-zone navigation (Inbox / Sessions / Drove / Workspace)
 * - Action-inbox first with rich ACP option buttons & inline question replies
 * - Immersive full-screen Agent conversation with BottomSheet Git Diff & Checkpoints (no context loss)
 * - Workspace tab with quick chips for Terminal / Diff / Files / Checkpoints
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PhoneShell(
    state: HerdrUiState,
    vm: HerdrViewModel,
    openDetailAddress: String?,
    onClearOpenDetail: () -> Unit,
) {
    var tab by remember { mutableIntStateOf(0) }
    var workspaceSubTab by remember { mutableIntStateOf(0) } // 0=Terminal, 1=Diff, 2=Files, 3=Checkpoints
    var inDetail by remember(openDetailAddress) { mutableStateOf(openDetailAddress != null) }
    var showDiffBottomSheet by remember { mutableStateOf(false) }
    var bottomSheetTab by remember { mutableIntStateOf(0) } // 0=Git Diff, 1=Checkpoints
    var selectedWorkspaceTerminalAddr by remember { mutableStateOf<String?>(null) }

    val activeSession = if (openDetailAddress != null) {
        (state.agents + state.terminals).firstOrNull { it.address == openDetailAddress } ?: state.selectedSession
    } else {
        state.selectedSession
    }

    if (inDetail && activeSession != null) {
        Scaffold(
            topBar = {
                TopAppBar(
                    navigationIcon = {
                        IconButton(
                            onClick = {
                                inDetail = false
                                onClearOpenDetail()
                            },
                        ) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "返回列表")
                        }
                    },
                    title = {
                        Column {
                            Text(
                                text = "${activeSession.address} · ${activeSession.title}",
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.titleMedium,
                            )
                            activeSession.cwd?.let {
                                Text(
                                    text = it,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    },
                    actions = {
                        if (activeSession.isAgent && !activeSession.cwd.isNullOrBlank()) {
                            IconButton(onClick = { showDiffBottomSheet = true }) {
                                Icon(Icons.Default.Difference, contentDescription = "查看 Git Diff 与检查点")
                            }
                        }
                    },
                )
            },
        ) { padding ->
            if (activeSession.isAgent) {
                AgentConversationPane(
                    session = activeSession,
                    transcript = state.transcripts[activeSession.address] ?: TranscriptState(),
                    compactMode = true,
                    onRefresh = { vm.refreshTranscript(activeSession.address) },
                    onSendPrompt = { text, steer, atts -> vm.sendPrompt(activeSession.address, text, steer, atts) },
                    onInterrupt = { vm.interruptAgent(activeSession.address) },
                    onApprove = { opt -> vm.approveAgent(activeSession.address, opt) },
                    onDeny = { opt -> vm.denyAgent(activeSession.address, opt) },
                    onAnswer = { plain, obj, cancel -> vm.answerQuestion(activeSession.address, plain, obj, cancel) },
                    modifier = Modifier.padding(padding),
                )
            } else {
                TerminalPane(
                    session = activeSession,
                    connectionStatus = state.status,
                    compactMode = true,
                    createAttachment = vm::createTerminalAttachment,
                    onInterruptTerminal = { vm.interruptTerminal(activeSession.address) },
                    modifier = Modifier.padding(padding),
                )
            }
        }

        if (showDiffBottomSheet) {
            val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = false)
            ModalBottomSheet(
                onDismissRequest = { showDiffBottomSheet = false },
                sheetState = sheetState,
            ) {
                Column(modifier = Modifier.fillMaxWidth().fillMaxHeight(0.82f)) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        FilterChip(
                            selected = bottomSheetTab == 0,
                            onClick = { bottomSheetTab = 0 },
                            label = { Text("Git 改动") },
                        )
                        FilterChip(
                            selected = bottomSheetTab == 1,
                            onClick = { bottomSheetTab = 1 },
                            label = { Text("检查点回滚") },
                        )
                    }
                    HorizontalDivider()
                    if (bottomSheetTab == 0) {
                        LiveGitDiffPane(
                            cwd = activeSession.cwd ?: state.activeWorkspaceCwd,
                            compactMode = true,
                            onLoadGitDiff = vm::loadGitDiff,
                            modifier = Modifier.weight(1f),
                        )
                    } else {
                        CheckpointPane(
                            targetAddress = activeSession.address,
                            compactMode = true,
                            onListCheckpoints = vm::listCheckpoints,
                            onDiffCheckpoint = vm::diffCheckpoint,
                            onRollbackCheckpoint = vm::rollbackCheckpoint,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
        }
        return
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Column(modifier = Modifier.clickable { vm.openServerSettings() }) {
                        Text(
                            text = state.coreName ?: "Herdr2",
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = connectionSubtitle(state),
                            style = MaterialTheme.typography.labelSmall,
                            color = statusColor(state.status),
                        )
                    }
                },
                actions = {
                    IconButton(onClick = vm::openServerSettings) {
                        Icon(Icons.Default.SettingsEthernet, contentDescription = "服务器管理与 frp 向导")
                    }
                    IconButton(onClick = vm::toggleBackgroundMonitor) {
                        Icon(
                            imageVector = if (state.backgroundMonitorEnabled) {
                                Icons.Default.NotificationsActive
                            } else {
                                Icons.Default.NotificationsOff
                            },
                            contentDescription = "后台审批通知开关",
                            tint = if (state.backgroundMonitorEnabled) {
                                MaterialTheme.colorScheme.primary
                            } else {
                                MaterialTheme.colorScheme.onSurfaceVariant
                            },
                        )
                    }
                    IconButton(onClick = vm::signOut) {
                        Icon(Icons.AutoMirrored.Filled.Logout, contentDescription = "断开并退出")
                    }
                },
            )
        },
        floatingActionButton = {
            when {
                tab == 1 -> FloatingActionButton(onClick = vm::openNewAgentDialog) {
                    Icon(Icons.Default.Add, contentDescription = "新建 Agent")
                }
                tab == 3 && workspaceSubTab == 0 -> FloatingActionButton(onClick = vm::openNewTerminalDialog) {
                    Icon(Icons.Default.Terminal, contentDescription = "新建终端")
                }
            }
        },
        bottomBar = {
            NavigationBar {
                NavigationBarItem(
                    selected = tab == 0,
                    onClick = { tab = 0 },
                    icon = {
                        BadgedBox(badge = {
                            if (state.attentionItems.isNotEmpty()) {
                                Badge { Text("${state.attentionItems.size}") }
                            }
                        }) {
                            Icon(Icons.Default.Inbox, contentDescription = "收件箱")
                        }
                    },
                    label = { Text("收件箱") },
                )
                NavigationBarItem(
                    selected = tab == 1,
                    onClick = { tab = 1 },
                    icon = { Icon(Icons.Default.ChatBubbleOutline, contentDescription = "会话") },
                    label = { Text("会话") },
                )
                NavigationBarItem(
                    selected = tab == 2,
                    onClick = { tab = 2 },
                    icon = { Icon(Icons.Default.AccountTree, contentDescription = "编排") },
                    label = { Text("Drove") },
                )
                NavigationBarItem(
                    selected = tab == 3,
                    onClick = { tab = 3 },
                    icon = { Icon(Icons.Default.FolderOpen, contentDescription = "工作区") },
                    label = { Text("工作区") },
                )
            }
        },
    ) { padding ->
        when (tab) {
            0 -> PhoneInboxTab(
                state = state,
                padding = padding,
                onApprove = vm::approveAgent,
                onDeny = vm::denyAgent,
                onAnswer = vm::answerQuestion,
                onOpenSession = { addr ->
                    vm.selectSession(addr)
                    tab = 1
                    inDetail = true
                },
            )
            1 -> {
                val sorted = remember(state.agents, state.terminals) {
                    (state.agents + state.terminals).sortedWith(
                        compareByDescending<SessionItem> { it.needsAttention }
                            .thenByDescending { it.isWorking }
                            .thenBy { it.address },
                    )
                }
                LazyColumn(
                    modifier = Modifier.fillMaxSize().padding(padding),
                    contentPadding = PaddingValues(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (sorted.isEmpty()) {
                        item { EmptyStateCard("当前没有运行中的 Agent 或终端。点击右下角「+」新建一个 ACP 智能体。") }
                    } else {
                        items(sorted, key = { it.address }) { item ->
                            SessionCard(
                                item = item,
                                selected = state.selectedSession?.address == item.address,
                                onClick = {
                                    vm.selectSession(item.address)
                                    inDetail = true
                                },
                            )
                        }
                    }
                }
            }
            2 -> DroveDashboardPane(
                compactMode = true,
                onListRuns = vm::listDroveRuns,
                onGetSnapshot = vm::getDroveRunSnapshot,
                onListWorkerItems = vm::listDroveWorkerItems,
                onReplyMessage = vm::replyDroveMessage,
                onControlRun = vm::controlDroveRun,
                onSubscribeEvents = vm::subscribeDroveEvents,
                onUnsubscribeEvents = vm::unsubscribeChannel,
                modifier = Modifier.padding(padding),
            )
            else -> Column(modifier = Modifier.fillMaxSize().padding(padding)) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    FilterChip(selected = workspaceSubTab == 0, onClick = { workspaceSubTab = 0 }, label = { Text("终端") })
                    FilterChip(selected = workspaceSubTab == 1, onClick = { workspaceSubTab = 1 }, label = { Text("Git Diff") })
                    FilterChip(selected = workspaceSubTab == 2, onClick = { workspaceSubTab = 2 }, label = { Text("文件") })
                    FilterChip(selected = workspaceSubTab == 3, onClick = { workspaceSubTab = 3 }, label = { Text("检查点") })
                }
                HorizontalDivider()

                when (workspaceSubTab) {
                    0 -> {
                        val activeTerminal = state.terminals.firstOrNull { it.address == selectedWorkspaceTerminalAddr }
                            ?: state.terminals.firstOrNull()
                        if (activeTerminal == null) {
                            Column(
                                modifier = Modifier.fillMaxSize().padding(20.dp),
                                verticalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                EmptyStateCard("当前没有运行中的远程终端 (t*)。点击下方按钮在 Ubuntu 上打开一个交互式 Shell。")
                                Button(onClick = vm::openNewTerminalDialog) {
                                    Icon(Icons.Default.Terminal, contentDescription = null, modifier = Modifier.size(18.dp))
                                    Spacer(Modifier.size(8.dp))
                                    Text("新建远程终端")
                                }
                            }
                        } else {
                            if (state.terminals.size > 1) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .horizontalScroll(rememberScrollState())
                                        .padding(horizontal = 10.dp, vertical = 4.dp),
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    for (term in state.terminals) {
                                        FilterChip(
                                            selected = term.address == activeTerminal.address,
                                            onClick = { selectedWorkspaceTerminalAddr = term.address },
                                            label = { Text("${term.address} · ${term.title}", maxLines = 1) },
                                        )
                                    }
                                }
                                HorizontalDivider()
                            }
                            TerminalPane(
                                session = activeTerminal,
                                connectionStatus = state.status,
                                compactMode = true,
                                createAttachment = vm::createTerminalAttachment,
                                onInterruptTerminal = { vm.interruptTerminal(activeTerminal.address) },
                                modifier = Modifier.weight(1f).fillMaxWidth(),
                            )
                        }
                    }
                    1 -> LiveGitDiffPane(
                        cwd = state.activeWorkspaceCwd,
                        compactMode = true,
                        onLoadGitDiff = vm::loadGitDiff,
                        modifier = Modifier.weight(1f),
                    )
                    2 -> FileExplorerPane(
                        initialPath = state.activeWorkspaceCwd,
                        compactMode = true,
                        onListDir = vm::listDir,
                        onReadFile = vm::readFile,
                        modifier = Modifier.weight(1f),
                    )
                    else -> {
                        val target = state.selectedSession?.address
                        if (target == null) {
                            Box(modifier = Modifier.fillMaxSize().padding(16.dp)) {
                                EmptyStateCard("请先选择一个 Agent 或终端会话以查看其 Git 检查点。")
                            }
                        } else {
                            CheckpointPane(
                                targetAddress = target,
                                compactMode = true,
                                onListCheckpoints = vm::listCheckpoints,
                                onDiffCheckpoint = vm::diffCheckpoint,
                                onRollbackCheckpoint = vm::rollbackCheckpoint,
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PhoneInboxTab(
    state: HerdrUiState,
    padding: PaddingValues,
    onApprove: (String, String?) -> Unit,
    onDeny: (String, String?) -> Unit,
    onAnswer: (String, String?, kotlinx.serialization.json.JsonObject?, Boolean) -> Unit,
    onOpenSession: (String) -> Unit,
) {
    val workingAgents = remember(state.agents) { state.agents.filter { it.isWorking && !it.needsAttention } }

    LazyColumn(
        modifier = Modifier.fillMaxSize().padding(padding),
        contentPadding = PaddingValues(14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (state.attentionItems.isEmpty()) {
            item {
                EmptyStateCard(
                    "暂无待审批权限或提问。活跃会话：${state.agents.size} 个 Agent · ${state.terminals.size} 个终端。" +
                        if (state.backgroundMonitorEnabled) "\n后台审批通知已开启，切后台后可直接在通知栏审批。" else "",
                )
            }
        } else {
            item {
                Text("待处理审批与提问 (${state.attentionItems.size})", style = MaterialTheme.typography.titleMedium)
            }
            items(state.attentionItems, key = { "att-${it.address}" }) { item ->
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    item.pendingPermission?.let { perm ->
                        PermissionRequestCard(
                            session = item,
                            permission = perm,
                            onApprove = { opt -> onApprove(item.address, opt) },
                            onDeny = { opt -> onDeny(item.address, opt) },
                            onOpenSession = { onOpenSession(item.address) },
                        )
                    }
                    item.pendingQuestion?.let { question ->
                        QuestionPromptCard(
                            session = item,
                            question = question,
                            onAnswer = { plain, obj, cancel -> onAnswer(item.address, plain, obj, cancel) },
                            onOpenSession = { onOpenSession(item.address) },
                        )
                    }
                }
            }
        }

        if (workingAgents.isNotEmpty()) {
            item {
                Spacer(Modifier.height(4.dp))
                Text("正在执行中的 Agent (${workingAgents.size})", style = MaterialTheme.typography.titleSmall)
            }
            items(workingAgents, key = { "work-${it.address}" }) { item ->
                SessionCard(
                    item = item,
                    selected = false,
                    onClick = { onOpenSession(item.address) },
                )
            }
        }
    }
}

@Composable
fun SessionCard(
    item: SessionItem,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val container = if (selected) {
        MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.35f)
    } else {
        MaterialTheme.colorScheme.surface
    }
    Card(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = container),
    ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(
                    imageVector = if (item.isAgent) Icons.Default.ChatBubbleOutline else Icons.Default.Terminal,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                    tint = when {
                        item.needsAttention -> MaterialTheme.colorScheme.tertiary
                        item.isWorking -> MaterialTheme.colorScheme.secondary
                        else -> MaterialTheme.colorScheme.primary
                    },
                )
                Text(
                    text = "${item.address} · ${item.title}",
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Text(
                    text = if (item.needsAttention) "待处理" else item.statusState,
                    style = MaterialTheme.typography.labelSmall,
                    color = if (item.needsAttention) MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (item.subtitle.isNotBlank()) {
                Text(
                    text = item.subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
fun EmptyStateCard(message: String) {
    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
    ) {
        Text(
            text = message,
            modifier = Modifier.padding(20.dp),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
fun connectionSubtitle(state: HerdrUiState): String {
    val routeLabel = when (state.activeRoute) {
        is TransportRoute.Lan -> "局域网直连"
        is TransportRoute.Remote -> "frp 远程"
        null -> ""
    }
    return when (state.status) {
        ConnectionStatus.Connected -> listOfNotNull("已连接", routeLabel.takeIf { it.isNotEmpty() }, state.coreVersion?.let { "v$it" })
            .joinToString(" · ")
        ConnectionStatus.Connecting -> "正在连接…"
        ConnectionStatus.Reconnecting -> "断线重连中… ${state.lastError.orEmpty()}"
        ConnectionStatus.Unauthorized -> "凭证已吊销或失效，请重新配对"
        ConnectionStatus.Disconnected -> "未连接"
    }
}

@Composable
fun statusColor(status: ConnectionStatus) = when (status) {
    ConnectionStatus.Connected -> MaterialTheme.colorScheme.secondary
    ConnectionStatus.Connecting, ConnectionStatus.Reconnecting -> MaterialTheme.colorScheme.tertiary
    ConnectionStatus.Unauthorized, ConnectionStatus.Disconnected -> MaterialTheme.colorScheme.error
}
