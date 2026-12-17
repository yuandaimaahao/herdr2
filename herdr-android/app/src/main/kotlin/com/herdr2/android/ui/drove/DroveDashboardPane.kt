package com.herdr2.android.ui.drove

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.AccountTree
import androidx.compose.material.icons.filled.Cancel
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Error
import androidx.compose.material.icons.filled.HourglassEmpty
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.ViewAgenda
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.herdr2.proto.DroveMessageModel
import com.herdr2.proto.DroveRunSnapshotModel
import com.herdr2.proto.DroveRunSummaryModel
import com.herdr2.proto.DroveTaskModel
import com.herdr2.proto.DroveWorkerItemModel
import kotlinx.coroutines.launch

/**
 * Adaptive Drove multi-agent orchestration monitor:
 * - Real-time refresh via `drove.subscribe` channel + `drove.http_proxy`
 * - Phone (`compactMode = true`): status-grouped vertical task timeline cards + inline question replies + toggleable DAG graph
 * - Tablet (`compactMode = false`): interactive layered DAG topology canvas + right task/worker live log inspector
 */
@Composable
fun DroveDashboardPane(
    compactMode: Boolean,
    onListRuns: suspend () -> Result<List<DroveRunSummaryModel>>,
    onGetSnapshot: suspend (String) -> Result<DroveRunSnapshotModel>,
    onListWorkerItems: suspend (String) -> Result<List<DroveWorkerItemModel>>,
    onReplyMessage: suspend (messageId: String, body: String) -> Result<Unit>,
    onControlRun: suspend (runId: String, action: String) -> Result<Unit>,
    onSubscribeEvents: suspend (onEvent: () -> Unit) -> Result<Int>,
    onUnsubscribeEvents: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    var runs by remember { mutableStateOf<List<DroveRunSummaryModel>>(emptyList()) }
    var selectedRunId by remember { mutableStateOf<String?>(null) }
    var snapshot by remember { mutableStateOf<DroveRunSnapshotModel?>(null) }
    var selectedTask by remember { mutableStateOf<DroveTaskModel?>(null) }
    var workerLogs by remember { mutableStateOf<List<DroveWorkerItemModel>>(emptyList()) }
    var loading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var showDagMode by remember(compactMode) { mutableStateOf(!compactMode) }

    fun loadSnapshot(runId: String) {
        scope.launch {
            onGetSnapshot(runId).fold(
                onSuccess = { snap ->
                    snapshot = snap
                    if (selectedTask != null) {
                        selectedTask = snap.tasks.firstOrNull { it.id == selectedTask!!.id }
                    } else if (!compactMode) {
                        selectedTask = snap.tasks.firstOrNull { it.status == "running" } ?: snap.tasks.firstOrNull()
                    }
                },
                onFailure = { error = it.message },
            )
        }
    }

    fun reloadAll() {
        scope.launch {
            loading = runs.isEmpty()
            error = null
            onListRuns().fold(
                onSuccess = { list ->
                    runs = list
                    val target = selectedRunId?.takeIf { id -> list.any { it.id == id } }
                        ?: list.firstOrNull { it.status == "active" }?.id
                        ?: list.firstOrNull()?.id
                    selectedRunId = target
                    if (target != null) loadSnapshot(target)
                },
                onFailure = { error = it.message },
            )
            loading = false
        }
    }

    LaunchedEffect(Unit) { reloadAll() }

    // Subscribe to real-time `drove.subscribe` push events while visible.
    DisposableEffect(Unit) {
        var subscribedCh: Int? = null
        val job = scope.launch {
            onSubscribeEvents {
                val cur = selectedRunId
                if (cur != null) loadSnapshot(cur) else reloadAll()
            }.onSuccess { ch -> subscribedCh = ch }
        }
        onDispose {
            job.cancel()
            subscribedCh?.let { onUnsubscribeEvents(it) }
        }
    }

    LaunchedEffect(selectedTask?.workerId) {
        val wid = selectedTask?.workerId
        if (wid.isNullOrBlank()) {
            workerLogs = emptyList()
        } else {
            onListWorkerItems(wid).onSuccess { workerLogs = it }
        }
    }

    Column(modifier = modifier.fillMaxSize()) {
        // Top Run Selector & Controls Bar
        Surface(color = MaterialTheme.colorScheme.surface) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 10.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                for (run in runs) {
                    FilterChip(
                        selected = run.id == selectedRunId,
                        onClick = {
                            selectedRunId = run.id
                            selectedTask = null
                            loadSnapshot(run.id)
                        },
                        label = { Text("${run.name} (${run.taskCounts.succeeded}/${run.taskCounts.total})", maxLines = 1) },
                    )
                }
                Spacer(Modifier.width(4.dp))
                FilterChip(
                    selected = showDagMode,
                    onClick = { showDagMode = !showDagMode },
                    leadingIcon = {
                        Icon(
                            if (showDagMode) Icons.Default.AccountTree else Icons.Default.ViewAgenda,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                    },
                    label = { Text(if (showDagMode) "DAG 图" else "时间线") },
                )
                IconButton(onClick = { reloadAll() }, modifier = Modifier.size(30.dp)) {
                    Icon(Icons.Default.Refresh, contentDescription = "刷新 Drove", modifier = Modifier.size(18.dp))
                }
            }
        }
        HorizontalDivider()

        when {
            loading && snapshot == null -> Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) { CircularProgressIndicator() }

            error != null && snapshot == null -> Text(
                text = "加载 Drove 失败：$error",
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.padding(20.dp),
            )

            snapshot == null -> Text(
                text = "当前没有 Drove 编排任务。通过 Claude/Codex 运行 `/co` 或 `h2 drove` 后会实时显示在这里。",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(20.dp),
            )

            else -> {
                val snap = snapshot!!
                // Run Summary + Controls Strip
                Surface(color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.5f)) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "${snap.run.name} · ${snap.run.status}",
                                style = MaterialTheme.typography.titleSmall,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = "任务 ${snap.run.taskCounts.succeeded}/${snap.run.taskCounts.total} · " +
                                    "Worker ${snap.workers.size} · ${snap.totalTokens} tok" +
                                    if (snap.totalCost > 0.0) " · $${"%.3f".format(snap.totalCost)}" else "",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        if (snap.run.status == "active") {
                            IconButton(
                                onClick = {
                                    scope.launch {
                                        onControlRun(snap.run.id, "pause")
                                        loadSnapshot(snap.run.id)
                                    }
                                },
                                modifier = Modifier.size(30.dp),
                            ) {
                                Icon(Icons.Default.Pause, contentDescription = "暂停 Run", modifier = Modifier.size(18.dp))
                            }
                        } else if (snap.run.status == "paused") {
                            IconButton(
                                onClick = {
                                    scope.launch {
                                        onControlRun(snap.run.id, "resume")
                                        loadSnapshot(snap.run.id)
                                    }
                                },
                                modifier = Modifier.size(30.dp),
                            ) {
                                Icon(Icons.Default.PlayArrow, contentDescription = "恢复 Run", modifier = Modifier.size(18.dp))
                            }
                        }
                        if (snap.run.status == "active" || snap.run.status == "paused") {
                            IconButton(
                                onClick = {
                                    scope.launch {
                                        onControlRun(snap.run.id, "cancel")
                                        loadSnapshot(snap.run.id)
                                    }
                                },
                                modifier = Modifier.size(30.dp),
                            ) {
                                Icon(
                                    Icons.Default.Cancel,
                                    contentDescription = "取消 Run",
                                    tint = MaterialTheme.colorScheme.error,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }
                    }
                }
                HorizontalDivider()

                if (compactMode) {
                    // Phone Layout: Pending Questions + Status Timeline (or scrollable DAG) + Selected Worker Logs
                    LazyColumn(
                        modifier = Modifier.weight(1f).fillMaxWidth(),
                        contentPadding = PaddingValues(12.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        if (snap.pendingMessages.isNotEmpty()) {
                            items(snap.pendingMessages, key = { it.id }) { msg ->
                                DroveQuestionCard(
                                    msg = msg,
                                    onReply = { body ->
                                        scope.launch {
                                            onReplyMessage(msg.id, body)
                                            loadSnapshot(snap.run.id)
                                        }
                                    },
                                )
                            }
                        }
                        if (showDagMode) {
                            item {
                                DroveDagCanvas(
                                    snapshot = snap,
                                    selectedTaskId = selectedTask?.id,
                                    onSelectTask = { selectedTask = it },
                                )
                            }
                        } else {
                            val ordered = snap.tasks.sortedBy { statusOrder(it.status) }
                            items(ordered, key = { it.id }) { task ->
                                DroveTaskCard(
                                    task = task,
                                    selected = selectedTask?.id == task.id,
                                    onClick = { selectedTask = if (selectedTask?.id == task.id) null else task },
                                )
                            }
                        }

                        selectedTask?.let { t ->
                            item {
                                DroveTaskDetailPanel(task = t, logs = workerLogs)
                            }
                        }
                    }
                } else {
                    // Tablet Layout: Left DAG/Timeline + Right Task/Worker Log & Pending Questions Panel
                    Row(modifier = Modifier.weight(1f).fillMaxWidth()) {
                        Column(modifier = Modifier.weight(1.3f).fillMaxHeight()) {
                            if (showDagMode) {
                                Box(
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .verticalScroll(rememberScrollState())
                                        .padding(14.dp),
                                ) {
                                    DroveDagCanvas(
                                        snapshot = snap,
                                        selectedTaskId = selectedTask?.id,
                                        onSelectTask = { selectedTask = it },
                                    )
                                }
                            } else {
                                LazyColumn(
                                    modifier = Modifier.fillMaxSize(),
                                    contentPadding = PaddingValues(12.dp),
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    items(snap.tasks.sortedBy { statusOrder(it.status) }, key = { it.id }) { task ->
                                        DroveTaskCard(
                                            task = task,
                                            selected = selectedTask?.id == task.id,
                                            onClick = { selectedTask = task },
                                        )
                                    }
                                }
                            }
                        }

                        VerticalDivider()

                        LazyColumn(
                            modifier = Modifier.weight(1f).fillMaxHeight(),
                            contentPadding = PaddingValues(12.dp),
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            if (snap.pendingMessages.isNotEmpty()) {
                                item { Text("待回复消息 (${snap.pendingMessages.size})", style = MaterialTheme.typography.titleSmall) }
                                items(snap.pendingMessages, key = { it.id }) { msg ->
                                    DroveQuestionCard(
                                        msg = msg,
                                        onReply = { body ->
                                            scope.launch {
                                                onReplyMessage(msg.id, body)
                                                loadSnapshot(snap.run.id)
                                            }
                                        },
                                    )
                                }
                            }
                            selectedTask?.let { t ->
                                item { DroveTaskDetailPanel(task = t, logs = workerLogs) }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DroveDagCanvas(
    snapshot: DroveRunSnapshotModel,
    selectedTaskId: String?,
    onSelectTask: (DroveTaskModel) -> Unit,
) {
    val layers = remember(snapshot.tasks) { snapshot.topologicalLayers() }
    val nodeW = 168.dp
    val nodeH = 74.dp
    val colGap = 44.dp
    val rowGap = 16.dp
    val maxRows = (layers.maxOfOrNull { it.size } ?: 1).coerceAtLeast(1)
    val totalHeight = (nodeH * maxRows) + (rowGap * (maxRows - 1)) + 24.dp
    val totalWidth = (nodeW * layers.size.coerceAtLeast(1)) + (colGap * (layers.size - 1).coerceAtLeast(0)) + 24.dp

    val edgeColor = MaterialTheme.colorScheme.outlineVariant
    val posByKey = remember(layers) {
        buildMap<String, Pair<Int, Int>> {
            layers.forEachIndexed { col, list ->
                list.forEachIndexed { row, t -> put(t.key, col to row) }
            }
        }
    }

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState()),
    ) {
        Box(modifier = Modifier.width(totalWidth).height(totalHeight)) {
            Canvas(modifier = Modifier.fillMaxSize()) {
                val wPx = nodeW.toPx()
                val hPx = nodeH.toPx()
                val cgPx = colGap.toPx()
                val rgPx = rowGap.toPx()
                val pad = 12.dp.toPx()

                for (task in snapshot.tasks) {
                    val toPos = posByKey[task.key] ?: continue
                    val toX = pad + toPos.first * (wPx + cgPx)
                    val toY = pad + toPos.second * (hPx + rgPx) + hPx / 2f
                    for (dep in task.deps) {
                        val fromPos = posByKey[dep] ?: continue
                        val fromX = pad + fromPos.first * (wPx + cgPx) + wPx
                        val fromY = pad + fromPos.second * (hPx + rgPx) + hPx / 2f
                        drawLine(
                            color = edgeColor,
                            start = Offset(fromX, fromY),
                            end = Offset(toX, toY),
                            strokeWidth = 2.5f,
                        )
                    }
                }
            }

            Row(
                modifier = Modifier.padding(12.dp),
                horizontalArrangement = Arrangement.spacedBy(colGap),
            ) {
                for (layer in layers) {
                    Column(verticalArrangement = Arrangement.spacedBy(rowGap)) {
                        for (task in layer) {
                            val isSelected = task.id == selectedTaskId
                            Card(
                                modifier = Modifier
                                    .width(nodeW)
                                    .height(nodeH)
                                    .clickable { onSelectTask(task) },
                                colors = CardDefaults.cardColors(
                                    containerColor = if (isSelected) {
                                        MaterialTheme.colorScheme.primaryContainer
                                    } else {
                                        MaterialTheme.colorScheme.surface
                                    },
                                ),
                            ) {
                                Column(
                                    modifier = Modifier.fillMaxSize().padding(8.dp),
                                    verticalArrangement = Arrangement.SpaceBetween,
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                                    ) {
                                        TaskStatusDot(task.status)
                                        Text(
                                            text = task.key,
                                            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Text(
                                        text = task.title,
                                        style = MaterialTheme.typography.bodySmall,
                                        maxLines = 2,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DroveTaskCard(task: DroveTaskModel, selected: Boolean, onClick: () -> Unit) {
    Card(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = if (selected) {
                MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.35f)
            } else {
                MaterialTheme.colorScheme.surface
            },
        ),
    ) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TaskStatusDot(task.status)
                Text(
                    text = "${task.key} · ${task.title}",
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Text(
                    text = task.phase ?: task.status,
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (task.deps.isNotEmpty()) {
                Text(
                    text = "依赖：${task.deps.joinToString(", ")}",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            task.summary?.takeIf { it.isNotBlank() }?.let {
                Text(
                    text = it,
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
private fun DroveTaskDetailPanel(task: DroveTaskModel, logs: List<DroveWorkerItemModel>) {
    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
    ) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("${task.key} · ${task.title}", style = MaterialTheme.typography.titleSmall)
            Text(
                text = "状态: ${task.status}${task.role?.let { " · 角色: $it" }.orEmpty()}${task.workerId?.let { " · Worker: $it" }.orEmpty()}",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            task.summary?.takeIf { it.isNotBlank() }?.let {
                Text(it, style = MaterialTheme.typography.bodySmall)
            }
            if (logs.isNotEmpty()) {
                HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))
                Text("Worker 日志 (${logs.size})", style = MaterialTheme.typography.labelMedium)
                for (item in logs.takeLast(25)) {
                    Text(
                        text = "[${item.kind}] ${item.text}",
                        style = MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.sp,
                        ),
                        maxLines = 4,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun DroveQuestionCard(
    msg: DroveMessageModel,
    onReply: (String) -> Unit,
) {
    var replyText by remember(msg.id) { mutableStateOf("") }
    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant),
    ) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                text = "${msg.subject} (${msg.from})",
                style = MaterialTheme.typography.titleSmall,
                color = MaterialTheme.colorScheme.tertiary,
            )
            if (msg.body.isNotBlank()) {
                Text(msg.body, style = MaterialTheme.typography.bodyMedium)
            }
            if (msg.options.isNotEmpty()) {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    for (opt in msg.options) {
                        AssistChip(onClick = { onReply(opt) }, label = { Text(opt) })
                    }
                }
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = replyText,
                    onValueChange = { replyText = it },
                    placeholder = { Text("输入回复…") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                Button(
                    onClick = {
                        if (replyText.isNotBlank()) {
                            onReply(replyText)
                            replyText = ""
                        }
                    },
                    enabled = replyText.isNotBlank(),
                ) {
                    Text("回复")
                }
            }
        }
    }
}

@Composable
private fun TaskStatusDot(status: String) {
    val (icon, tint) = when (status) {
        "succeeded" -> Icons.Default.CheckCircle to Color(0xFF56D364)
        "failed" -> Icons.Default.Error to Color(0xFFFF7B72)
        "running", "awaiting_approval" -> Icons.Default.PlayArrow to Color(0xFFFFC168)
        else -> Icons.Default.HourglassEmpty to Color(0xFF9BA8B8)
    }
    Icon(icon, contentDescription = status, tint = tint, modifier = Modifier.size(16.dp))
}

private fun statusOrder(status: String): Int = when (status) {
    "awaiting_approval", "blocked" -> 0
    "running" -> 1
    "failed" -> 2
    "ready", "pending" -> 3
    "succeeded" -> 4
    else -> 5
}
