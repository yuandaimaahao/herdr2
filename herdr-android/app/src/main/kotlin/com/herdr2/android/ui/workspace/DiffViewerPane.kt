package com.herdr2.android.ui.workspace

import androidx.compose.foundation.background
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
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.ViewColumn
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.herdr2.proto.DiffFile
import com.herdr2.proto.DiffLine
import com.herdr2.proto.DiffLineKind
import kotlinx.coroutines.launch

private val AddedBg = Color(0x283FB950)
private val RemovedBg = Color(0x28FF7B72)
private val MetaBg = Color(0x2458A6FF)
private val AddedText = Color(0xFF56D364)
private val RemovedText = Color(0xFFFF7B72)

/**
 * Adaptive Git Diff viewer:
 * - Phone (`compactMode = true`): per-file collapsible cards + compact single-column Unified Diff + Prev/Next Hunk jump.
 * - Tablet (`compactMode = false`): left file sidebar + right Unified / Side-by-Side Diff toggle.
 */
@Composable
fun DiffViewerPane(
    title: String,
    files: List<DiffFile>,
    statusSummary: String? = null,
    loading: Boolean = false,
    error: String? = null,
    compactMode: Boolean,
    onRefresh: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    var sideBySide by remember(compactMode) { mutableStateOf(!compactMode) }
    var selectedFileIdx by remember(files) { mutableIntStateOf(0) }

    Column(modifier = modifier.fillMaxSize()) {
        // Header Bar
        Surface(color = MaterialTheme.colorScheme.surface) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                val totalAdd = remember(files) { files.sumOf { it.addedCount } }
                val totalDel = remember(files) { files.sumOf { it.removedCount } }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "$title (${files.size} 文件)",
                        style = MaterialTheme.typography.titleSmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = "+$totalAdd  -$totalDel",
                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (!compactMode && files.isNotEmpty()) {
                    FilterChip(
                        selected = sideBySide,
                        onClick = { sideBySide = !sideBySide },
                        leadingIcon = { Icon(Icons.Default.ViewColumn, contentDescription = null, modifier = Modifier.size(16.dp)) },
                        label = { Text(if (sideBySide) "并排对比" else "单栏对比") },
                    )
                }
                if (onRefresh != null) {
                    IconButton(onClick = onRefresh, modifier = Modifier.size(30.dp)) {
                        Icon(Icons.Default.Refresh, contentDescription = "刷新 Diff", modifier = Modifier.size(18.dp))
                    }
                }
            }
        }
        HorizontalDivider()

        when {
            loading -> Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                CircularProgressIndicator()
            }
            error != null -> Text(
                text = "读取 Diff 失败：$error",
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.padding(20.dp),
            )
            files.isEmpty() -> Column(
                modifier = Modifier.fillMaxSize().padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = "工作区当前没有已追踪文件的 Git 改动。",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (!statusSummary.isNullOrBlank()) {
                    Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)) {
                        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text("git status --short", style = MaterialTheme.typography.labelMedium)
                            Text(
                                text = statusSummary.trimEnd(),
                                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            )
                        }
                    }
                }
            }
            compactMode -> PhoneCollapsibleDiffList(files = files, modifier = Modifier.weight(1f))
            else -> TabletSplitDiffView(
                files = files,
                selectedIdx = selectedFileIdx.coerceIn(0, files.lastIndex),
                sideBySide = sideBySide,
                onSelectFile = { selectedFileIdx = it },
                modifier = Modifier.weight(1f),
            )
        }
    }
}

@Composable
private fun PhoneCollapsibleDiffList(
    files: List<DiffFile>,
    modifier: Modifier = Modifier,
) {
    val expandedMap = remember(files) {
        mutableStateMapOf<String, Boolean>().apply {
            files.firstOrNull()?.let { put(it.displayPath, true) }
        }
    }
    val listState = rememberLazyListState()
    val scope = rememberCoroutineScope()

    LazyColumn(
        state = listState,
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(10.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        items(files, key = { it.displayPath }) { file ->
            val expanded = expandedMap[file.displayPath] == true
            var activeHunk by remember(file.displayPath) { mutableIntStateOf(0) }

            Card(
                modifier = Modifier.fillMaxWidth(),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            ) {
                Column(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable { expandedMap[file.displayPath] = !expanded }
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = file.displayPath,
                            style = MaterialTheme.typography.labelLarge.copy(fontFamily = FontFamily.Monospace),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = "+${file.addedCount}",
                            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                            color = AddedText,
                        )
                        Text(
                            text = "-${file.removedCount}",
                            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                            color = RemovedText,
                        )
                        Icon(
                            if (expanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                            contentDescription = null,
                            modifier = Modifier.size(18.dp),
                        )
                    }

                    if (expanded && file.hunks.isNotEmpty()) {
                        if (file.hunks.size > 1) {
                            HorizontalDivider()
                            Row(
                                modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 2.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(
                                    text = "变更块 ${activeHunk + 1} / ${file.hunks.size}",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                Row {
                                    IconButton(
                                        onClick = {
                                            activeHunk = (activeHunk - 1).coerceAtLeast(0)
                                            scope.launch { listState.animateScrollToItem(files.indexOf(file)) }
                                        },
                                        enabled = activeHunk > 0,
                                        modifier = Modifier.size(28.dp),
                                    ) {
                                        Icon(Icons.Default.ArrowUpward, contentDescription = "上一块", modifier = Modifier.size(16.dp))
                                    }
                                    IconButton(
                                        onClick = { activeHunk = (activeHunk + 1).coerceAtMost(file.hunks.lastIndex) },
                                        enabled = activeHunk < file.hunks.lastIndex,
                                        modifier = Modifier.size(28.dp),
                                    ) {
                                        Icon(Icons.Default.ArrowDownward, contentDescription = "下一块", modifier = Modifier.size(16.dp))
                                    }
                                }
                            }
                        }
                        HorizontalDivider()
                        val hunksToShow = if (file.hunks.size > 1) listOf(file.hunks[activeHunk]) else file.hunks
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState())
                                .padding(vertical = 4.dp),
                        ) {
                            for (hunk in hunksToShow) {
                                UnifiedDiffLineRow(
                                    line = DiffLine(DiffLineKind.Meta, null, null, hunk.header),
                                )
                                for (line in hunk.lines) {
                                    UnifiedDiffLineRow(line = line)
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
private fun TabletSplitDiffView(
    files: List<DiffFile>,
    selectedIdx: Int,
    sideBySide: Boolean,
    onSelectFile: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val activeFile = files[selectedIdx]
    Row(modifier = modifier.fillMaxSize()) {
        // Left Changed-File List (240dp)
        LazyColumn(
            modifier = Modifier.width(240.dp).fillMaxHeight(),
            contentPadding = PaddingValues(8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            items(files.indices.toList()) { idx ->
                val f = files[idx]
                val isSelected = idx == selectedIdx
                Surface(
                    shape = MaterialTheme.shapes.small,
                    color = if (isSelected) MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.4f) else Color.Transparent,
                    modifier = Modifier.fillMaxWidth().clickable { onSelectFile(idx) },
                ) {
                    Column(modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp)) {
                        Text(
                            text = f.displayPath.substringAfterLast('/'),
                            style = MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(
                                text = f.displayPath.substringBeforeLast('/', ""),
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            Text("+${f.addedCount}", color = AddedText, style = MaterialTheme.typography.labelSmall)
                            Text("-${f.removedCount}", color = RemovedText, style = MaterialTheme.typography.labelSmall)
                        }
                    }
                }
            }
        }

        VerticalDivider()

        // Right Diff Body
        if (sideBySide) {
            val rows = remember(activeFile) { activeFile.sideBySideRows() }
            LazyColumn(
                modifier = Modifier.weight(1f).fillMaxHeight(),
                contentPadding = PaddingValues(vertical = 6.dp),
            ) {
                items(rows) { row ->
                    Row(modifier = Modifier.fillMaxWidth()) {
                        SideCell(line = row.left, modifier = Modifier.weight(1f))
                        VerticalDivider()
                        SideCell(line = row.right, modifier = Modifier.weight(1f))
                    }
                }
            }
        } else {
            LazyColumn(
                modifier = Modifier.weight(1f).fillMaxHeight().horizontalScroll(rememberScrollState()),
                contentPadding = PaddingValues(vertical = 6.dp),
            ) {
                for (hunk in activeFile.hunks) {
                    item { UnifiedDiffLineRow(DiffLine(DiffLineKind.Meta, null, null, hunk.header)) }
                    items(hunk.lines) { line -> UnifiedDiffLineRow(line) }
                }
            }
        }
    }
}

@Composable
private fun UnifiedDiffLineRow(line: DiffLine) {
    val bg = when (line.kind) {
        DiffLineKind.Added -> AddedBg
        DiffLineKind.Removed -> RemovedBg
        DiffLineKind.Meta -> MetaBg
        DiffLineKind.Context -> Color.Transparent
    }
    val prefix = when (line.kind) {
        DiffLineKind.Added -> "+"
        DiffLineKind.Removed -> "-"
        DiffLineKind.Context -> " "
        DiffLineKind.Meta -> ""
    }
    val numText = if (line.kind == DiffLineKind.Meta) {
        "      "
    } else {
        "${line.oldLineNo?.toString()?.padStart(4) ?: "    "} ${line.newLineNo?.toString()?.padStart(4) ?: "    "}"
    }
    Row(
        modifier = Modifier.fillMaxWidth().background(bg).padding(horizontal = 8.dp, vertical = 1.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = numText,
            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 11.sp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(Modifier.width(8.dp))
        Text(
            text = "$prefix${line.text}",
            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp),
            color = when (line.kind) {
                DiffLineKind.Added -> AddedText
                DiffLineKind.Removed -> RemovedText
                DiffLineKind.Meta -> MaterialTheme.colorScheme.primary
                DiffLineKind.Context -> MaterialTheme.colorScheme.onSurface
            },
            softWrap = false,
        )
    }
}

@Composable
private fun SideCell(line: DiffLine?, modifier: Modifier = Modifier) {
    val bg = when (line?.kind) {
        DiffLineKind.Added -> AddedBg
        DiffLineKind.Removed -> RemovedBg
        DiffLineKind.Meta -> MetaBg
        else -> Color.Transparent
    }
    Row(
        modifier = modifier.background(bg).padding(horizontal = 6.dp, vertical = 1.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val no = (line?.oldLineNo ?: line?.newLineNo)?.toString()?.padStart(4) ?: "    "
        Text(
            text = no,
            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 11.sp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(Modifier.width(6.dp))
        Text(
            text = line?.text.orEmpty(),
            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp),
            color = when (line?.kind) {
                DiffLineKind.Added -> AddedText
                DiffLineKind.Removed -> RemovedText
                DiffLineKind.Meta -> MaterialTheme.colorScheme.primary
                else -> MaterialTheme.colorScheme.onSurface
            },
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
