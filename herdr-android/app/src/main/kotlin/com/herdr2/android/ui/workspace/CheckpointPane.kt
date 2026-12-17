package com.herdr2.android.ui.workspace

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Bookmark
import androidx.compose.material.icons.filled.History
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Restore
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.herdr2.proto.CheckpointDiffModel
import com.herdr2.proto.CheckpointMetaModel
import kotlinx.coroutines.launch

/**
 * Hidden Git checkpoint timeline (`checkpoint.list`), pure turn diff inspection (`checkpoint.diff`),
 * and 2-step confirmed rollback (`checkpoint.rollback`).
 */
@Composable
fun CheckpointPane(
    targetAddress: String,
    compactMode: Boolean,
    onListCheckpoints: suspend (String) -> Result<List<CheckpointMetaModel>>,
    onDiffCheckpoint: suspend (target: String, toTurn: Long) -> Result<CheckpointDiffModel>,
    onRollbackCheckpoint: suspend (target: String, toTurn: Long) -> Result<Unit>,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    var checkpoints by remember(targetAddress) { mutableStateOf<List<CheckpointMetaModel>>(emptyList()) }
    var loading by remember(targetAddress) { mutableStateOf(false) }
    var error by remember(targetAddress) { mutableStateOf<String?>(null) }

    var inspectedDiff by remember(targetAddress) { mutableStateOf<CheckpointDiffModel?>(null) }
    var diffLoading by remember(targetAddress) { mutableStateOf(false) }
    var confirmRollbackTurn by remember { mutableStateOf<Long?>(null) }
    var rollbackMessage by remember { mutableStateOf<String?>(null) }

    fun reload() {
        scope.launch {
            loading = true
            error = null
            onListCheckpoints(targetAddress).fold(
                onSuccess = { checkpoints = it.sortedByDescending { c -> c.turn } },
                onFailure = { error = it.message },
            )
            loading = false
        }
    }

    LaunchedEffect(targetAddress) { reload() }

    if (inspectedDiff != null) {
        Column(modifier = modifier.fillMaxSize()) {
            Surface(color = MaterialTheme.colorScheme.surface) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(onClick = { inspectedDiff = null }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "返回检查点列表")
                    }
                    Text(
                        text = "Turn ${inspectedDiff!!.fromTurn} → Turn ${inspectedDiff!!.toTurn} 改动",
                        style = MaterialTheme.typography.titleSmall,
                    )
                }
            }
            HorizontalDivider()
            DiffViewerPane(
                title = "Checkpoint #${inspectedDiff!!.toTurn}",
                files = inspectedDiff!!.files,
                loading = diffLoading,
                compactMode = compactMode,
                modifier = Modifier.weight(1f),
            )
        }
        return
    }

    Column(modifier = modifier.fillMaxSize()) {
        Surface(color = MaterialTheme.colorScheme.surface) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Default.History, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.size(8.dp))
                Text(
                    text = "$targetAddress 检查点 (${checkpoints.size})",
                    style = MaterialTheme.typography.titleSmall,
                    modifier = Modifier.weight(1f),
                )
                IconButton(onClick = { reload() }, modifier = Modifier.size(30.dp)) {
                    Icon(Icons.Default.Refresh, contentDescription = "刷新检查点", modifier = Modifier.size(18.dp))
                }
            }
        }
        HorizontalDivider()

        rollbackMessage?.let { msg ->
            Text(
                text = msg,
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.secondary,
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
            )
        }

        when {
            loading -> Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) { CircularProgressIndicator() }
            error != null -> Text(error.orEmpty(), color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
            checkpoints.isEmpty() -> Text(
                text = "该会话暂无 Git 检查点快照（完成至少 1 轮修改或在 Git 仓库内执行后自动记录）。",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(16.dp),
            )
            else -> LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(checkpoints, key = { it.turn }) { ckpt ->
                    Card(
                        modifier = Modifier.fillMaxWidth(),
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    ) {
                        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text("Turn #${ckpt.turn}", style = MaterialTheme.typography.titleSmall)
                                ckpt.label?.takeIf { it.isNotBlank() }?.let { lbl ->
                                    Icon(
                                        Icons.Default.Bookmark,
                                        contentDescription = null,
                                        tint = MaterialTheme.colorScheme.tertiary,
                                        modifier = Modifier.size(14.dp),
                                    )
                                    Text(
                                        lbl,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.tertiary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                Spacer(Modifier.weight(1f))
                                Text(
                                    "${ckpt.files.size} 文件",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            ckpt.prompt?.takeIf { it.isNotBlank() }?.let { prompt ->
                                Text(
                                    text = prompt,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                OutlinedButton(
                                    onClick = {
                                        scope.launch {
                                            diffLoading = true
                                            onDiffCheckpoint(targetAddress, ckpt.turn).fold(
                                                onSuccess = { inspectedDiff = it },
                                                onFailure = { error = it.message },
                                            )
                                            diffLoading = false
                                        }
                                    },
                                ) {
                                    Text("查看 Diff")
                                }
                                OutlinedButton(
                                    onClick = { confirmRollbackTurn = ckpt.turn },
                                    colors = ButtonDefaults.outlinedButtonColors(
                                        contentColor = MaterialTheme.colorScheme.error,
                                    ),
                                ) {
                                    Icon(Icons.Default.Restore, contentDescription = null, modifier = Modifier.size(16.dp))
                                    Spacer(Modifier.size(4.dp))
                                    Text("回滚到此")
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    confirmRollbackTurn?.let { turn ->
        AlertDialog(
            onDismissRequest = { confirmRollbackTurn = null },
            title = { Text("确认回滚到 Turn #$turn？") },
            text = { Text("这将把 $targetAddress 对应的工作区文件和会话状态回退到 Turn #$turn 的快照。确定继续吗？") },
            confirmButton = {
                Button(
                    onClick = {
                        confirmRollbackTurn = null
                        scope.launch {
                            onRollbackCheckpoint(targetAddress, turn).fold(
                                onSuccess = {
                                    rollbackMessage = "已成功回滚到 Turn #$turn"
                                    reload()
                                },
                                onFailure = { error = "回滚失败：${it.message}" },
                            )
                        }
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
                ) {
                    Text("确认回滚")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmRollbackTurn = null }) { Text("取消") }
            },
        )
    }
}
