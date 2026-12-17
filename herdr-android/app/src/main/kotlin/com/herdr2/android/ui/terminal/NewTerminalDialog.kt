package com.herdr2.android.ui.terminal

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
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

@Composable
fun NewTerminalDialog(
    defaultCwd: String?,
    inProgress: Boolean,
    error: String?,
    onDismiss: () -> Unit,
    onCreate: (cwd: String?, name: String?, line: String?) -> Unit,
) {
    var cwd by remember { mutableStateOf(defaultCwd.orEmpty()) }
    var name by remember { mutableStateOf("") }
    var line by remember { mutableStateOf("") }

    AlertDialog(
        onDismissRequest = { if (!inProgress) onDismiss() },
        title = { Text("新建交互式终端 (PTY)") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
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
                    label = { Text("终端名称（可选）") },
                    placeholder = { Text("dev-shell") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = line,
                    onValueChange = { line = it },
                    label = { Text("初始命令（留空则启动默认 Shell）") },
                    placeholder = { Text("例如 htop / tmux attach") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                error?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { onCreate(cwd.ifBlank { null }, name.ifBlank { null }, line.ifBlank { null }) },
                enabled = !inProgress,
            ) {
                Text(if (inProgress) "启动中…" else "创建终端")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !inProgress) {
                Text("取消")
            }
        },
    )
}
