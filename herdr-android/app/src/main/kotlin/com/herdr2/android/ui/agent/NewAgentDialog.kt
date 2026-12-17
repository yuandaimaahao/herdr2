package com.herdr2.android.ui.agent

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

private val BUILTIN_PRESETS = listOf("claude", "codex", "agy", "opencode", "cursor", "pi")
private val PERMISSION_MODES = listOf(
    "approve-reads" to "只读自动过",
    "ask" to "每次询问",
    "approve-all" to "全部放行",
)

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun NewAgentDialog(
    defaultCwd: String?,
    inProgress: Boolean,
    error: String?,
    onDismiss: () -> Unit,
    onCreate: (preset: String, cwd: String?, name: String?, permissions: String, initialPrompt: String?) -> Unit,
) {
    var preset by remember { mutableStateOf("claude") }
    var cwd by remember { mutableStateOf(defaultCwd.orEmpty()) }
    var name by remember { mutableStateOf("") }
    var permissions by remember { mutableStateOf("approve-reads") }
    var initialPrompt by remember { mutableStateOf("") }

    AlertDialog(
        onDismissRequest = { if (!inProgress) onDismiss() },
        title = { Text("新建 ACP 智能体") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("选择 Agent 预设", style = MaterialTheme.typography.labelMedium)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    for (p in BUILTIN_PRESETS) {
                        FilterChip(
                            selected = preset == p,
                            onClick = { preset = p },
                            label = { Text(p) },
                        )
                    }
                }

                OutlinedTextField(
                    value = cwd,
                    onValueChange = { cwd = it },
                    label = { Text("工作目录（Ubuntu 路径，可选）") },
                    placeholder = { Text("/home/user/project") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )

                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text("名称（可选）") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )

                Text("权限策略", style = MaterialTheme.typography.labelMedium)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    for ((modeKey, modeLabel) in PERMISSION_MODES) {
                        FilterChip(
                            selected = permissions == modeKey,
                            onClick = { permissions = modeKey },
                            label = { Text(modeLabel) },
                        )
                    }
                }

                OutlinedTextField(
                    value = initialPrompt,
                    onValueChange = { initialPrompt = it },
                    label = { Text("首条任务指令（可选）") },
                    maxLines = 3,
                    modifier = Modifier.fillMaxWidth(),
                )

                error?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = {
                    onCreate(
                        preset,
                        cwd.ifBlank { null },
                        name.ifBlank { null },
                        permissions,
                        initialPrompt.ifBlank { null },
                    )
                },
                enabled = !inProgress,
            ) {
                Text(if (inProgress) "启动中…" else "启动")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !inProgress) {
                Text("取消")
            }
        },
    )
}
