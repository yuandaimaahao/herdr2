package com.herdr2.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Logout
import androidx.compose.material.icons.automirrored.filled.ViewSidebar
import androidx.compose.material.icons.filled.AccountTree
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ChatBubbleOutline
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.FolderOpen
import androidx.compose.material.icons.filled.NotificationsActive
import androidx.compose.material.icons.filled.NotificationsOff
import androidx.compose.material.icons.filled.SettingsEthernet
import androidx.compose.material.icons.filled.Terminal
import androidx.compose.material.icons.filled.VerticalSplit
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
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

/**
 * Medium / Expanded (>= 600dp) Tablet Workstation UI:
 * - NavigationRail: Workbench / Drove (DAG) / Workspace (Side-by-Side Diff + Files + Checkpoints) / Servers / Notifications
 * - Left filterable session sidebar
 * - Main workstation with 50/50 split-pane ACP + PTY Terminal
 * - Toggleable Right Inspector with tabs for Pending Approvals / Live Git Diff / Checkpoints
 */
@Composable
fun TabletShell(
    state: HerdrUiState,
    vm: HerdrViewModel,
    showInspectorByDefault: Boolean,
) {
    var section by remember { mutableIntStateOf(0) } // 0=Workbench, 1=Drove, 2=Files/Diff
    var workspaceTab by remember { mutableIntStateOf(0) } // 0=Git Diff, 1=Files, 2=Checkpoints
    var inspectorTab by remember { mutableIntStateOf(0) } // 0=Approvals, 1=Diff, 2=Checkpoints
    var filterMode by remember { mutableIntStateOf(0) } // 0=all, 1=attention, 2=working
    var showInspector by remember { mutableStateOf(showInspectorByDefault) }

    val filteredSessions = remember(state.agents, state.terminals, filterMode) {
        val all = state.agents + state.terminals
        when (filterMode) {
            1 -> all.filter { it.needsAttention }
            2 -> all.filter { it.isWorking }
            else -> all
        }.sortedWith(
            compareByDescending<SessionItem> { it.needsAttention }
                .thenByDescending { it.isWorking }
                .thenBy { it.address },
        )
    }

    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Row(modifier = Modifier.fillMaxSize()) {
            NavigationRail(
                header = {
                    IconButton(onClick = { showInspector = !showInspector }) {
                        Icon(Icons.AutoMirrored.Filled.ViewSidebar, contentDescription = "切换右侧检查器")
                    }
                },
            ) {
                NavigationRailItem(
                    selected = section == 0,
                    onClick = { section = 0 },
                    icon = {
                        BadgedBox(badge = {
                            if (state.attentionItems.isNotEmpty()) {
                                Badge { Text("${state.attentionItems.size}") }
                            }
                        }) {
                            Icon(Icons.Default.ChatBubbleOutline, contentDescription = "工作台")
                        }
                    },
                    label = { Text("工作台") },
                )
                NavigationRailItem(
                    selected = section == 1,
                    onClick = { section = 1 },
                    icon = { Icon(Icons.Default.AccountTree, contentDescription = "Drove") },
                    label = { Text("Drove") },
                )
                NavigationRailItem(
                    selected = section == 2,
                    onClick = { section = 2 },
                    icon = { Icon(Icons.Default.FolderOpen, contentDescription = "代码") },
                    label = { Text("代码") },
                )
                Spacer(Modifier.weight(1f))
                NavigationRailItem(
                    selected = false,
                    onClick = vm::openServerSettings,
                    icon = { Icon(Icons.Default.SettingsEthernet, contentDescription = "服务器") },
                    label = { Text("服务器") },
                )
                NavigationRailItem(
                    selected = state.backgroundMonitorEnabled,
                    onClick = vm::toggleBackgroundMonitor,
                    icon = {
                        Icon(
                            if (state.backgroundMonitorEnabled) {
                                Icons.Default.NotificationsActive
                            } else {
                                Icons.Default.NotificationsOff
                            },
                            contentDescription = "后台通知",
                        )
                    },
                    label = { Text("通知") },
                )
                NavigationRailItem(
                    selected = false,
                    onClick = vm::signOut,
                    icon = { Icon(Icons.AutoMirrored.Filled.Logout, contentDescription = "退出") },
                    label = { Text("断开") },
                )
            }

            VerticalDivider()

            // Full-width Drove DAG Dashboard
            if (section == 1) {
                DroveDashboardPane(
                    compactMode = false,
                    onListRuns = vm::listDroveRuns,
                    onGetSnapshot = vm::getDroveRunSnapshot,
                    onListWorkerItems = vm::listDroveWorkerItems,
                    onReplyMessage = vm::replyDroveMessage,
                    onControlRun = vm::controlDroveRun,
                    onSubscribeEvents = vm::subscribeDroveEvents,
                    onUnsubscribeEvents = vm::unsubscribeChannel,
                    modifier = Modifier.weight(1f).fillMaxHeight(),
                )
                return@Row
            }

            // Full-width Workspace Files + Side-by-Side Diff + Checkpoints
            if (section == 2) {
                Column(modifier = Modifier.weight(1f).fillMaxHeight()) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        FilterChip(
                            selected = workspaceTab == 0,
                            onClick = { workspaceTab = 0 },
                            label = { Text("Git Diff（支持并排）") },
                        )
                        FilterChip(
                            selected = workspaceTab == 1,
                            onClick = { workspaceTab = 1 },
                            label = { Text("文件与源码阅读") },
                        )
                        FilterChip(
                            selected = workspaceTab == 2,
                            onClick = { workspaceTab = 2 },
                            label = { Text("检查点回滚") },
                        )
                        Spacer(Modifier.weight(1f))
                        Text(
                            text = state.activeWorkspaceCwd,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    HorizontalDivider()
                    when (workspaceTab) {
                        0 -> LiveGitDiffPane(
                            cwd = state.activeWorkspaceCwd,
                            compactMode = false,
                            onLoadGitDiff = vm::loadGitDiff,
                            modifier = Modifier.weight(1f),
                        )
                        1 -> FileExplorerPane(
                            initialPath = state.activeWorkspaceCwd,
                            compactMode = false,
                            onListDir = vm::listDir,
                            onReadFile = vm::readFile,
                            modifier = Modifier.weight(1f),
                        )
                        else -> {
                            val target = state.selectedSession?.address
                            if (target == null) {
                                Column(modifier = Modifier.padding(20.dp)) {
                                    EmptyStateCard("请先在「工作台」选择一个会话以查看检查点。")
                                }
                            } else {
                                CheckpointPane(
                                    targetAddress = target,
                                    compactMode = false,
                                    onListCheckpoints = vm::listCheckpoints,
                                    onDiffCheckpoint = vm::diffCheckpoint,
                                    onRollbackCheckpoint = vm::rollbackCheckpoint,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        }
                    }
                }
                return@Row
            }

            // Section 0: Left Session Sidebar (268dp)
            Column(modifier = Modifier.width(268.dp).fillMaxHeight()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(start = 12.dp, end = 6.dp, top = 10.dp, bottom = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f).clickable { vm.openServerSettings() }) {
                        Text(
                            state.coreName ?: "Herdr2",
                            style = MaterialTheme.typography.titleMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            connectionSubtitle(state),
                            style = MaterialTheme.typography.labelSmall,
                            color = statusColor(state.status),
                        )
                    }
                    IconButton(onClick = vm::openNewAgentDialog, modifier = Modifier.size(34.dp)) {
                        Icon(Icons.Default.Add, contentDescription = "新建 ACP 智能体", modifier = Modifier.size(20.dp))
                    }
                    IconButton(onClick = vm::openNewTerminalDialog, modifier = Modifier.size(34.dp)) {
                        Icon(Icons.Default.Terminal, contentDescription = "新建终端", modifier = Modifier.size(19.dp))
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    FilterChip(selected = filterMode == 0, onClick = { filterMode = 0 }, label = { Text("全部") })
                    FilterChip(
                        selected = filterMode == 1,
                        onClick = { filterMode = 1 },
                        label = { Text("待批 ${state.attentionItems.size}") },
                    )
                    FilterChip(selected = filterMode == 2, onClick = { filterMode = 2 }, label = { Text("运行") })
                }
                HorizontalDivider()
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(10.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (filteredSessions.isEmpty()) {
                        item { EmptyStateCard("当前筛选下无会话") }
                    } else {
                        items(filteredSessions, key = { it.address }) { item ->
                            SessionCard(
                                item = item,
                                selected = state.selectedSession?.address == item.address,
                                onClick = { vm.selectSession(item.address) },
                            )
                        }
                    }
                }
            }

            VerticalDivider()

            // Main Workstation Area (supports 50/50 Split Pane: ACP Agent | PTY Terminal)
            Column(modifier = Modifier.weight(1f).fillMaxHeight()) {
                val active = state.selectedSession
                when {
                    active == null -> Column(modifier = Modifier.padding(20.dp)) {
                        EmptyStateCard("从左侧选择一个 ACP 智能体或 PTY 终端，或点击「+ / >_」启动新会话。")
                    }
                    active.isAgent -> {
                        Row(
                            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    "${active.address} · ${active.title}",
                                    style = MaterialTheme.typography.titleMedium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                active.cwd?.let {
                                    Text(
                                        it,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            FilterChip(
                                selected = state.splitTerminalEnabled,
                                onClick = vm::toggleSplitTerminal,
                                leadingIcon = {
                                    Icon(Icons.Default.VerticalSplit, contentDescription = null, modifier = Modifier.size(16.dp))
                                },
                                label = { Text("分屏终端") },
                            )
                        }
                        HorizontalDivider()

                        Row(modifier = Modifier.weight(1f).fillMaxWidth()) {
                            AgentConversationPane(
                                session = active,
                                transcript = state.transcripts[active.address] ?: TranscriptState(),
                                compactMode = false,
                                onRefresh = { vm.refreshTranscript(active.address) },
                                onSendPrompt = { text, steer, atts -> vm.sendPrompt(active.address, text, steer, atts) },
                                onInterrupt = { vm.interruptAgent(active.address) },
                                onApprove = { opt -> vm.approveAgent(active.address, opt) },
                                onDeny = { opt -> vm.denyAgent(active.address, opt) },
                                onAnswer = { plain, obj, cancel -> vm.answerQuestion(active.address, plain, obj, cancel) },
                                modifier = Modifier.weight(1f).fillMaxHeight(),
                            )

                            if (state.splitTerminalEnabled) {
                                VerticalDivider()
                                Column(modifier = Modifier.weight(1f).fillMaxHeight()) {
                                    val splitTerm = state.activeSplitTerminal
                                    if (splitTerm == null) {
                                        Column(
                                            modifier = Modifier.fillMaxSize().padding(16.dp),
                                            verticalArrangement = Arrangement.spacedBy(10.dp),
                                        ) {
                                            EmptyStateCard("尚无活跃终端，点击下方按钮在右侧分屏打开远程 Shell。")
                                            Button(onClick = vm::openNewTerminalDialog) { Text("新建分屏终端") }
                                        }
                                    } else {
                                        if (state.terminals.size > 1) {
                                            Row(
                                                modifier = Modifier
                                                    .fillMaxWidth()
                                                    .horizontalScroll(rememberScrollState())
                                                    .padding(horizontal = 8.dp, vertical = 4.dp),
                                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                            ) {
                                                for (t in state.terminals) {
                                                    FilterChip(
                                                        selected = t.address == splitTerm.address,
                                                        onClick = { vm.selectSplitTerminal(t.address) },
                                                        label = { Text(t.address) },
                                                    )
                                                }
                                            }
                                            HorizontalDivider()
                                        }
                                        TerminalPane(
                                            session = splitTerm,
                                            connectionStatus = state.status,
                                            compactMode = false,
                                            createAttachment = vm::createTerminalAttachment,
                                            onInterruptTerminal = { vm.interruptTerminal(splitTerm.address) },
                                            modifier = Modifier.weight(1f).fillMaxWidth(),
                                        )
                                    }
                                }
                            }
                        }
                    }
                    else -> TerminalPane(
                        session = active,
                        connectionStatus = state.status,
                        compactMode = false,
                        createAttachment = vm::createTerminalAttachment,
                        onInterruptTerminal = { vm.interruptTerminal(active.address) },
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }

            // Right Inspector Pane (Approvals Queue / Live Git Diff / Checkpoints)
            if (showInspector) {
                VerticalDivider()
                Column(modifier = Modifier.width(320.dp).fillMaxHeight()) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 6.dp),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        FilterChip(
                            selected = inspectorTab == 0,
                            onClick = { inspectorTab = 0 },
                            label = { Text("待批 ${state.attentionItems.size}") },
                        )
                        FilterChip(
                            selected = inspectorTab == 1,
                            onClick = { inspectorTab = 1 },
                            label = { Text("Diff") },
                        )
                        FilterChip(
                            selected = inspectorTab == 2,
                            onClick = { inspectorTab = 2 },
                            label = { Text("检查点") },
                        )
                    }
                    HorizontalDivider()

                    when (inspectorTab) {
                        0 -> LazyColumn(
                            modifier = Modifier.weight(1f).fillMaxWidth(),
                            contentPadding = PaddingValues(12.dp),
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            if (state.attentionItems.isEmpty()) {
                                item { EmptyStateCard("无待审批权限或提问。") }
                            } else {
                                items(state.attentionItems, key = { "ins-${it.address}" }) { item ->
                                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                        item.pendingPermission?.let { perm ->
                                            PermissionRequestCard(
                                                session = item,
                                                permission = perm,
                                                onApprove = { opt -> vm.approveAgent(item.address, opt) },
                                                onDeny = { opt -> vm.denyAgent(item.address, opt) },
                                                onOpenSession = { vm.selectSession(item.address) },
                                            )
                                        }
                                        item.pendingQuestion?.let { question ->
                                            QuestionPromptCard(
                                                session = item,
                                                question = question,
                                                onAnswer = { plain, obj, cancel ->
                                                    vm.answerQuestion(item.address, plain, obj, cancel)
                                                },
                                                onOpenSession = { vm.selectSession(item.address) },
                                            )
                                        }
                                    }
                                }
                            }

                            state.selectedSession?.let { sel ->
                                item {
                                    HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))
                                    Card(
                                        modifier = Modifier.fillMaxWidth(),
                                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                                    ) {
                                        Column(
                                            modifier = Modifier.padding(12.dp),
                                            verticalArrangement = Arrangement.spacedBy(6.dp),
                                        ) {
                                            Text("当前会话详情", style = MaterialTheme.typography.titleSmall)
                                            Text("地址：${sel.address}", style = MaterialTheme.typography.bodySmall)
                                            sel.model?.let { Text("模型：$it", style = MaterialTheme.typography.bodySmall) }
                                            sel.cwd?.let { Text("目录：$it", style = MaterialTheme.typography.bodySmall) }
                                            Text("回合：#${sel.turn} · 队列：${sel.inboxLen}", style = MaterialTheme.typography.bodySmall)
                                            OutlinedButton(
                                                onClick = {
                                                    if (sel.isAgent) vm.killAgent(sel.address) else vm.killTerminal(sel.address)
                                                },
                                                modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
                                            ) {
                                                Icon(Icons.Default.DeleteOutline, contentDescription = null)
                                                Spacer(Modifier.width(6.dp))
                                                Text(if (sel.isAgent) "结束此 Agent" else "关闭此终端")
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        1 -> LiveGitDiffPane(
                            cwd = state.activeWorkspaceCwd,
                            compactMode = true,
                            onLoadGitDiff = vm::loadGitDiff,
                            modifier = Modifier.weight(1f),
                        )

                        else -> {
                            val target = state.selectedSession?.address
                            if (target == null) {
                                Column(modifier = Modifier.padding(14.dp)) {
                                    EmptyStateCard("请选择一个会话以查看检查点。")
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
}
