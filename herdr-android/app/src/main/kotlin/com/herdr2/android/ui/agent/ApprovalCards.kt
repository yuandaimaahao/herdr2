package com.herdr2.android.ui.agent

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.HelpOutline
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Shield
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.herdr2.android.model.SessionItem
import com.herdr2.proto.PendingPermissionModel
import com.herdr2.proto.PendingQuestionModel
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun PermissionRequestCard(
    session: SessionItem,
    permission: PendingPermissionModel,
    onApprove: (optionId: String?) -> Unit,
    onDeny: (optionId: String?) -> Unit,
    onOpenSession: (() -> Unit)? = null,
) {
    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant),
    ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    Icons.Default.Shield,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.tertiary,
                    modifier = Modifier.size(18.dp),
                )
                if (onOpenSession != null) {
                    AssistChip(onClick = onOpenSession, label = { Text(session.address) })
                } else {
                    Text(
                        "权限审批",
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.tertiary,
                    )
                }
                Text(
                    text = session.title,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }

            Text(
                text = permission.title,
                style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium),
            )
            permission.kind?.let { kind ->
                Text(
                    text = "操作类型：$kind",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            if (permission.options.isEmpty()) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    OutlinedButton(onClick = { onDeny(null) }, modifier = Modifier.weight(1f)) {
                        Icon(Icons.Default.Close, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.size(4.dp))
                        Text("拒绝")
                    }
                    Button(onClick = { onApprove(null) }, modifier = Modifier.weight(1f)) {
                        Icon(Icons.Default.Check, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.size(4.dp))
                        Text("允许")
                    }
                }
            } else {
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    for (opt in permission.options) {
                        val isReject = opt.kind.contains("reject", ignoreCase = true) ||
                            opt.kind.contains("deny", ignoreCase = true)
                        if (isReject) {
                            OutlinedButton(
                                onClick = { onDeny(opt.optionId) },
                                colors = ButtonDefaults.outlinedButtonColors(
                                    contentColor = MaterialTheme.colorScheme.error,
                                ),
                            ) {
                                Text(opt.name)
                            }
                        } else {
                            Button(onClick = { onApprove(opt.optionId) }) {
                                Text(opt.name)
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun QuestionPromptCard(
    session: SessionItem,
    question: PendingQuestionModel,
    onAnswer: (plainAnswer: String?, structured: JsonObject?, cancel: Boolean) -> Unit,
    onOpenSession: (() -> Unit)? = null,
) {
    val selectedByField = remember(question.requestId) { mutableStateMapOf<String, List<String>>() }
    val customByField = remember(question.requestId) { mutableStateMapOf<String, String>() }
    var freeReply by remember(question.requestId) { mutableStateOf("") }

    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant),
    ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    Icons.AutoMirrored.Filled.HelpOutline,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.size(18.dp),
                )
                if (onOpenSession != null) {
                    AssistChip(onClick = onOpenSession, label = { Text(session.address) })
                } else {
                    Text(
                        "Agent 提问",
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.primary,
                    )
                }
                Text(
                    text = question.title,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }

            if (question.questions.isEmpty()) {
                OutlinedTextField(
                    value = freeReply,
                    onValueChange = { freeReply = it },
                    placeholder = { Text("输入回复内容…") },
                    modifier = Modifier.fillMaxWidth(),
                )
            } else {
                for (q in question.questions) {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        q.header?.takeIf { it.isNotBlank() }?.let {
                            Text(
                                it,
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.primary,
                            )
                        }
                        Text(q.question, style = MaterialTheme.typography.bodyMedium)

                        if (q.options.isNotEmpty()) {
                            val current = selectedByField[q.id].orEmpty()
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                for (opt in q.options) {
                                    val isSelected = opt.value in current
                                    FilterChip(
                                        selected = isSelected,
                                        onClick = {
                                            selectedByField[q.id] = if (q.multiSelect) {
                                                if (isSelected) current - opt.value else current + opt.value
                                            } else {
                                                listOf(opt.value)
                                            }
                                        },
                                        label = {
                                            Column {
                                                Text(opt.label)
                                                opt.description?.takeIf { it.isNotBlank() }?.let { desc ->
                                                    Text(
                                                        desc,
                                                        style = MaterialTheme.typography.labelSmall,
                                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                    )
                                                }
                                            }
                                        },
                                    )
                                }
                            }
                        }

                        if (q.allowCustom || q.options.isEmpty()) {
                            OutlinedTextField(
                                value = customByField[q.id].orEmpty(),
                                onValueChange = { customByField[q.id] = it },
                                placeholder = { Text("补充说明或自定义回答（可选）") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                    }
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.End,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextButton(onClick = { onAnswer(null, null, true) }) {
                    Text("取消提问")
                }
                Spacer(Modifier.size(8.dp))
                Button(
                    onClick = {
                        if (question.questions.isEmpty()) {
                            onAnswer(freeReply, null, false)
                        } else if (question.questions.size == 1 &&
                            !question.questions[0].multiSelect &&
                            customByField[question.questions[0].id].isNullOrBlank() &&
                            selectedByField[question.questions[0].id]?.size == 1
                        ) {
                            onAnswer(selectedByField[question.questions[0].id]!!.first(), null, false)
                        } else {
                            val obj = buildJsonObject {
                                for (q in question.questions) {
                                    val custom = customByField[q.id]?.trim().orEmpty()
                                    val picks = selectedByField[q.id].orEmpty()
                                    if (q.multiSelect) {
                                        val all = if (custom.isNotEmpty()) picks + custom else picks
                                        put(q.id, JsonArray(all.map { JsonPrimitive(it) }))
                                    } else {
                                        val value = custom.ifEmpty { picks.firstOrNull().orEmpty() }
                                        if (value.isNotEmpty()) put(q.id, JsonPrimitive(value))
                                    }
                                }
                            }
                            onAnswer(null, obj, false)
                        }
                    },
                ) {
                    Text("提交回答")
                }
            }
        }
    }
}
