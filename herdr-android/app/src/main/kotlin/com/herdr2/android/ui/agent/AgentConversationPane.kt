package com.herdr2.android.ui.agent

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.PlaylistAddCheck
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.filled.Build
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ErrorOutline
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.Psychology
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.StopCircle
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.herdr2.android.data.PendingImageAttachment
import com.herdr2.android.data.TranscriptState
import com.herdr2.android.model.SessionItem
import com.herdr2.proto.TranscriptEntry
import kotlinx.serialization.json.JsonObject

private const val MAX_ATTACHMENT_BYTES = 8 * 1024 * 1024

@Composable
fun AgentConversationPane(
    session: SessionItem,
    transcript: TranscriptState,
    compactMode: Boolean,
    onRefresh: () -> Unit,
    onSendPrompt: (text: String, steer: Boolean, attachments: List<PendingImageAttachment>) -> Unit,
    onInterrupt: () -> Unit,
    onApprove: (optionId: String?) -> Unit,
    onDeny: (optionId: String?) -> Unit,
    onAnswer: (plainAnswer: String?, structured: JsonObject?, cancel: Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val listState = rememberLazyListState()
    var draft by remember(session.address) { mutableStateOf("") }
    var steerMode by remember(session.address) { mutableStateOf(false) }
    val attachments = remember(session.address) { mutableStateListOf<PendingImageAttachment>() }
    var attachError by remember(session.address) { mutableStateOf<String?>(null) }

    val imagePicker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        runCatching {
            val resolver = context.contentResolver
            val mime = resolver.getType(uri) ?: "image/png"
            var fileName = "image.png"
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) fileName = c.getString(0) ?: fileName
            }
            val bytes = resolver.openInputStream(uri)?.use { it.readBytes() }
                ?: error("无法读取所选图片")
            if (bytes.size > MAX_ATTACHMENT_BYTES) {
                error("图片超过 8 MB 限制")
            }
            attachments += PendingImageAttachment(fileName = fileName, mimeType = mime, bytes = bytes)
            attachError = null
        }.onFailure { err ->
            attachError = err.message
        }
    }

    LaunchedEffect(transcript.entries.size, session.pendingPermission?.requestId, session.pendingQuestion?.requestId) {
        val total = transcript.entries.size
        if (total > 0) {
            val lastVisible = listState.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0
            if (lastVisible >= total - 4 || total <= 6) {
                listState.animateScrollToItem(total - 1)
            }
        }
    }

    fun submitDraft() {
        if (draft.isBlank() && attachments.isEmpty()) return
        val sendingAttachments = attachments.toList()
        val sendingSteer = steerMode && session.isWorking
        onSendPrompt(draft, sendingSteer, sendingAttachments)
        draft = ""
        attachments.clear()
        steerMode = false
    }

    Column(modifier = modifier.fillMaxSize()) {
        // Status & Context Usage Header Strip
        Surface(color = MaterialTheme.colorScheme.surface) {
            Column(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = buildString {
                            append(session.model ?: "ACP")
                            append(" · ")
                            append(session.statusState)
                            if (session.inboxLen > 0) append(" · 队列 ${session.inboxLen}")
                        },
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    session.contextUsage?.let { usage ->
                        val pct = (usage.ratio * 100).toInt()
                        Text(
                            text = "上下文 $pct%",
                            style = MaterialTheme.typography.labelSmall,
                            color = if (pct >= 80) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (session.isWorking) {
                        IconButton(onClick = onInterrupt, modifier = Modifier.size(28.dp)) {
                            Icon(
                                Icons.Default.StopCircle,
                                contentDescription = "打断当前回合",
                                tint = MaterialTheme.colorScheme.error,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }
                    IconButton(onClick = onRefresh, modifier = Modifier.size(28.dp)) {
                        Icon(
                            Icons.Default.Refresh,
                            contentDescription = "刷新对话",
                            modifier = Modifier.size(16.dp),
                        )
                    }
                }
                if (session.isWorking) {
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth().height(2.dp))
                } else {
                    session.contextUsage?.let { usage ->
                        LinearProgressIndicator(
                            progress = { usage.ratio },
                            modifier = Modifier.fillMaxWidth().height(2.dp),
                        )
                    }
                }
                HorizontalDivider()
            }
        }

        // Transcript Stream
        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            when {
                transcript.loading && transcript.entries.isEmpty() -> {
                    CircularProgressIndicator(modifier = Modifier.align(Alignment.Center))
                }
                transcript.error != null && transcript.entries.isEmpty() -> {
                    Text(
                        text = "加载对话失败：${transcript.error}",
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.align(Alignment.Center).padding(24.dp),
                    )
                }
                transcript.entries.isEmpty() && transcript.fallbackText.isBlank() -> {
                    Text(
                        text = "会话已就绪，在下方输入指令开始与 ${session.address} 对话。",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.align(Alignment.Center).padding(24.dp),
                    )
                }
                else -> {
                    LazyColumn(
                        state = listState,
                        modifier = Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(
                            horizontal = if (compactMode) 12.dp else 20.dp,
                            vertical = 12.dp,
                        ),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (transcript.entries.isNotEmpty()) {
                            itemsIndexed(
                                items = transcript.entries,
                                key = { idx, e -> "$idx-${e.tsMs}-${e.javaClass.simpleName}" },
                            ) { _, entry ->
                                TranscriptEntryItem(entry = entry)
                            }
                        } else {
                            item {
                                MarkdownText(markdown = transcript.fallbackText)
                            }
                        }

                        session.pendingPermission?.let { perm ->
                            item(key = "perm-${perm.requestId}") {
                                PermissionRequestCard(
                                    session = session,
                                    permission = perm,
                                    onApprove = onApprove,
                                    onDeny = onDeny,
                                )
                            }
                        }

                        session.pendingQuestion?.let { question ->
                            item(key = "question-${question.requestId}") {
                                QuestionPromptCard(
                                    session = session,
                                    question = question,
                                    onAnswer = onAnswer,
                                )
                            }
                        }
                    }
                }
            }
        }

        // Composer Bar
        HorizontalDivider()
        Surface(color = MaterialTheme.colorScheme.surface) {
            Column(modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp)) {
                if (attachments.isNotEmpty() || session.isWorking || attachError != null) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(bottom = 6.dp),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (session.isWorking) {
                            FilterChip(
                                selected = steerMode,
                                onClick = { steerMode = !steerMode },
                                leadingIcon = {
                                    Icon(Icons.Default.Bolt, contentDescription = null, modifier = Modifier.size(16.dp))
                                },
                                label = { Text(if (steerMode) "插队发送 (Steer)" else "排队发送") },
                            )
                        }
                        for (att in attachments) {
                            AssistChip(
                                onClick = { attachments.remove(att) },
                                leadingIcon = { Icon(Icons.Default.Image, contentDescription = null, modifier = Modifier.size(14.dp)) },
                                trailingIcon = { Icon(Icons.Default.Close, contentDescription = "移除", modifier = Modifier.size(14.dp)) },
                                label = { Text(att.fileName, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                            )
                        }
                        attachError?.let {
                            Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error)
                        }
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.Bottom,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    IconButton(
                        onClick = {
                            imagePicker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                        },
                    ) {
                        Icon(Icons.Default.AttachFile, contentDescription = "附加图片")
                    }

                    OutlinedTextField(
                        value = draft,
                        onValueChange = { draft = it },
                        placeholder = {
                            Text(
                                if (session.isWorking && steerMode) {
                                    "打断并立即发送给 ${session.address}…"
                                } else {
                                    "发消息给 ${session.address}…"
                                },
                            )
                        },
                        maxLines = 5,
                        modifier = Modifier
                            .weight(1f)
                            .onPreviewKeyEvent { ev ->
                                if (ev.type == KeyEventType.KeyDown &&
                                    ev.key == Key.Enter &&
                                    (ev.isCtrlPressed || ev.isMetaPressed)
                                ) {
                                    submitDraft()
                                    true
                                } else {
                                    false
                                }
                            },
                    )

                    IconButton(
                        onClick = { submitDraft() },
                        enabled = draft.isNotBlank() || attachments.isNotEmpty(),
                    ) {
                        Icon(
                            Icons.AutoMirrored.Filled.Send,
                            contentDescription = "发送",
                            tint = if (draft.isNotBlank() || attachments.isNotEmpty()) {
                                MaterialTheme.colorScheme.primary
                            } else {
                                MaterialTheme.colorScheme.onSurfaceVariant
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun TranscriptEntryItem(entry: TranscriptEntry) {
    when (entry) {
        is TranscriptEntry.User -> {
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                Surface(
                    shape = RoundedCornerShape(14.dp),
                    color = MaterialTheme.colorScheme.primaryContainer,
                    modifier = Modifier.fillMaxWidth(0.88f),
                ) {
                    Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        entry.from?.takeIf { it.isNotBlank() }?.let {
                            Text(
                                "来自 $it",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.7f),
                            )
                        }
                        if (entry.text.isNotBlank()) {
                            Text(
                                text = entry.text,
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onPrimaryContainer,
                            )
                        }
                        for (att in entry.attachments) {
                            Text(
                                text = "[${att.kind}: ${att.name ?: att.path ?: "attachment"}]",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.85f),
                            )
                        }
                    }
                }
            }
        }

        is TranscriptEntry.Assistant -> {
            Card(
                modifier = Modifier.fillMaxWidth(),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            ) {
                Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (entry.text.isNotBlank()) {
                        MarkdownText(markdown = entry.text)
                    }
                    for (att in entry.attachments) {
                        Text(
                            text = "[${att.kind}: ${att.name ?: att.path ?: "attachment"}]",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.primary,
                        )
                    }
                }
            }
        }

        is TranscriptEntry.Thought -> {
            var expanded by remember(entry.tsMs, entry.turn) { mutableStateOf(false) }
            Surface(
                shape = RoundedCornerShape(10.dp),
                color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
                modifier = Modifier.fillMaxWidth().clickable { expanded = !expanded },
            ) {
                Column(modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            Icons.Default.Psychology,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            text = if (expanded) "思考过程" else "思考过程 · ${entry.text.lineSequence().firstOrNull().orEmpty().take(50)}",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Icon(
                            if (expanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (expanded) {
                        Spacer(Modifier.height(6.dp))
                        Text(
                            text = entry.text,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }

        is TranscriptEntry.ToolCall -> {
            var expanded by remember(entry.id, entry.tsMs) { mutableStateOf(false) }
            val statusColor = when (entry.status.lowercase()) {
                "completed", "done", "ok" -> MaterialTheme.colorScheme.secondary
                "failed", "error" -> MaterialTheme.colorScheme.error
                else -> MaterialTheme.colorScheme.tertiary
            }
            Surface(
                shape = RoundedCornerShape(10.dp),
                color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.7f),
                modifier = Modifier.fillMaxWidth().clickable(enabled = !entry.detail.isNullOrBlank()) {
                    expanded = !expanded
                },
            ) {
                Column(modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            Icons.Default.Build,
                            contentDescription = null,
                            modifier = Modifier.size(15.dp),
                            tint = statusColor,
                        )
                        Text(
                            text = entry.title.ifBlank { entry.toolKind ?: "tool" },
                            style = MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = entry.status,
                            style = MaterialTheme.typography.labelSmall,
                            color = statusColor,
                        )
                        if (!entry.detail.isNullOrBlank()) {
                            Icon(
                                if (expanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                    if (expanded && !entry.detail.isNullOrBlank()) {
                        Spacer(Modifier.height(6.dp))
                        Text(
                            text = entry.detail.orEmpty(),
                            style = MaterialTheme.typography.bodySmall.copy(
                                fontFamily = FontFamily.Monospace,
                                lineHeight = 16.sp,
                            ),
                            modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                        )
                    }
                }
            }
        }

        is TranscriptEntry.Plan -> {
            Card(
                modifier = Modifier.fillMaxWidth(),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.6f)),
            ) {
                Column(modifier = Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        Icon(Icons.AutoMirrored.Filled.PlaylistAddCheck, contentDescription = null, modifier = Modifier.size(16.dp))
                        Text("执行计划", style = MaterialTheme.typography.labelMedium)
                    }
                    entry.items.forEachIndexed { i, item ->
                        Text("${i + 1}. $item", style = MaterialTheme.typography.bodySmall)
                    }
                }
            }
        }

        is TranscriptEntry.Permission -> {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(
                    Icons.Default.CheckCircle,
                    contentDescription = null,
                    modifier = Modifier.size(14.dp),
                    tint = MaterialTheme.colorScheme.secondary,
                )
                Text(
                    text = "权限：${entry.title} → ${entry.outcome}",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        is TranscriptEntry.Error -> {
            Surface(
                shape = RoundedCornerShape(8.dp),
                color = MaterialTheme.colorScheme.error.copy(alpha = 0.14f),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Icon(
                        Icons.Default.ErrorOutline,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.error,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(entry.message, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }
        }

        is TranscriptEntry.Stderr -> {
            Text(
                text = entry.text,
                style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 6.dp),
            )
        }
    }
}
