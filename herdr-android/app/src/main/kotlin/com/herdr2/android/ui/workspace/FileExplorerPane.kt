package com.herdr2.android.ui.workspace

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
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.InsertDriveFile
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.herdr2.proto.FileReadModel
import com.herdr2.proto.FsEntryModel
import com.herdr2.proto.FsListModel
import kotlinx.coroutines.launch

/**
 * Remote file tree browser + line-numbered code reader backed by `fs.list` and `file.read`.
 */
@Composable
fun FileExplorerPane(
    initialPath: String,
    compactMode: Boolean,
    onListDir: suspend (path: String) -> Result<FsListModel>,
    onReadFile: suspend (path: String, offset: Int, limit: Int) -> Result<FileReadModel>,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    var currentDir by remember(initialPath) { mutableStateOf(initialPath.ifBlank { "~" }) }
    var dirListing by remember { mutableStateOf<FsListModel?>(null) }
    var dirLoading by remember { mutableStateOf(false) }
    var dirError by remember { mutableStateOf<String?>(null) }

    var openFile by remember { mutableStateOf<FileReadModel?>(null) }
    var fileOffset by remember { mutableIntStateOf(1) }
    var fileLoading by remember { mutableStateOf(false) }
    var fileError by remember { mutableStateOf<String?>(null) }

    fun loadDir(path: String) {
        scope.launch {
            dirLoading = true
            dirError = null
            onListDir(path).fold(
                onSuccess = {
                    currentDir = it.path.ifBlank { path }
                    dirListing = it
                },
                onFailure = { dirError = it.message },
            )
            dirLoading = false
        }
    }

    fun loadFile(fullPath: String, offset: Int = 1) {
        scope.launch {
            fileLoading = true
            fileError = null
            fileOffset = offset
            onReadFile(fullPath, offset, 350).fold(
                onSuccess = { openFile = it },
                onFailure = { fileError = it.message },
            )
            fileLoading = false
        }
    }

    LaunchedEffect(initialPath) {
        loadDir(initialPath.ifBlank { "~" })
    }

    fun joinPath(base: String, name: String): String =
        if (base.endsWith('/')) "$base$name" else "$base/$name"

    fun parentPath(path: String): String {
        val clean = path.trimEnd('/')
        val idx = clean.lastIndexOf('/')
        return if (idx <= 0) "/" else clean.substring(0, idx)
    }

    if (compactMode && openFile != null) {
        FileReaderPanel(
            file = openFile!!,
            loading = fileLoading,
            error = fileError,
            showBack = true,
            onBack = { openFile = null },
            onLoadPage = { nextOffset -> loadFile(openFile!!.path, nextOffset) },
            modifier = modifier.fillMaxSize(),
        )
        return
    }

    Row(modifier = modifier.fillMaxSize()) {
        // Directory Tree Column
        Column(modifier = if (compactMode) Modifier.fillMaxSize() else Modifier.width(280.dp).fillMaxHeight()) {
            Surface(color = MaterialTheme.colorScheme.surface) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    IconButton(
                        onClick = { loadDir(parentPath(currentDir)) },
                        enabled = currentDir != "/",
                        modifier = Modifier.size(30.dp),
                    ) {
                        Icon(Icons.Default.ArrowUpward, contentDescription = "上级目录", modifier = Modifier.size(18.dp))
                    }
                    Text(
                        text = currentDir,
                        style = MaterialTheme.typography.labelMedium.copy(fontFamily = FontFamily.Monospace),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = { loadDir(currentDir) }, modifier = Modifier.size(30.dp)) {
                        Icon(Icons.Default.Refresh, contentDescription = "刷新目录", modifier = Modifier.size(18.dp))
                    }
                }
            }
            HorizontalDivider()

            when {
                dirLoading -> Column(
                    modifier = Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    CircularProgressIndicator()
                }
                dirError != null -> Text(
                    text = "无法列出目录：$dirError",
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.padding(16.dp),
                )
                else -> {
                    val entries = dirListing?.entries.orEmpty()
                    LazyColumn(
                        modifier = Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(vertical = 4.dp),
                    ) {
                        items(entries, key = { "${it.kind}:${it.name}" }) { entry ->
                            FileRowItem(
                                entry = entry,
                                selected = openFile?.path?.endsWith("/${entry.name}") == true,
                                onClick = {
                                    val target = joinPath(currentDir, entry.name)
                                    if (entry.isDir) {
                                        loadDir(target)
                                    } else {
                                        loadFile(target, offset = 1)
                                    }
                                },
                            )
                        }
                    }
                }
            }
        }

        if (!compactMode) {
            VerticalDivider()
            if (openFile == null) {
                Column(
                    modifier = Modifier.weight(1f).fillMaxHeight().padding(24.dp),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(
                        text = "从左侧点击任意源码文件即可在线阅读。",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                FileReaderPanel(
                    file = openFile!!,
                    loading = fileLoading,
                    error = fileError,
                    showBack = false,
                    onBack = {},
                    onLoadPage = { nextOffset -> loadFile(openFile!!.path, nextOffset) },
                    modifier = Modifier.weight(1f).fillMaxHeight(),
                )
            }
        }
    }
}

@Composable
private fun FileRowItem(entry: FsEntryModel, selected: Boolean, onClick: () -> Unit) {
    Surface(
        color = if (selected) MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.35f) else MaterialTheme.colorScheme.background,
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(
                imageVector = if (entry.isDir) Icons.Default.Folder else Icons.AutoMirrored.Filled.InsertDriveFile,
                contentDescription = null,
                tint = if (entry.isDir) MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.size(18.dp),
            )
            Text(
                text = entry.name,
                style = MaterialTheme.typography.bodyMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (!entry.isDir) {
                Text(
                    text = formatBytes(entry.size),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun FileReaderPanel(
    file: FileReadModel,
    loading: Boolean,
    error: String?,
    showBack: Boolean,
    onBack: () -> Unit,
    onLoadPage: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val lines = remember(file.text) { file.text.replace("\r\n", "\n").lines() }

    Column(modifier = modifier) {
        Surface(color = MaterialTheme.colorScheme.surface) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (showBack) {
                    IconButton(onClick = onBack, modifier = Modifier.size(30.dp)) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "返回目录", modifier = Modifier.size(18.dp))
                    }
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = file.path.substringAfterLast('/'),
                        style = MaterialTheme.typography.titleSmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = "第 ${file.firstLine}–${file.lastLine} 行 / 共 ${file.totalLines} 行",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (file.firstLine > 1) {
                    OutlinedButton(onClick = { onLoadPage((file.firstLine - 350).coerceAtLeast(1)) }) {
                        Text("上一页")
                    }
                }
                if (file.lastLine < file.totalLines) {
                    OutlinedButton(onClick = { onLoadPage(file.lastLine + 1) }) {
                        Text("下一页")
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
            ) { CircularProgressIndicator() }
            error != null -> Text(error, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
            else -> SelectionContainer {
                LazyColumn(
                    modifier = Modifier.fillMaxSize().horizontalScroll(rememberScrollState()),
                    contentPadding = PaddingValues(vertical = 8.dp),
                ) {
                    items(lines.indices.toList()) { idx ->
                        val lineNo = file.firstLine + idx
                        Row(modifier = Modifier.padding(horizontal = 10.dp, vertical = 1.dp)) {
                            Text(
                                text = lineNo.toString().padStart(5),
                                style = MaterialTheme.typography.labelSmall.copy(
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 11.sp,
                                ),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Spacer(Modifier.width(10.dp))
                            Text(
                                text = lines[idx],
                                style = MaterialTheme.typography.bodySmall.copy(
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 12.sp,
                                ),
                                softWrap = false,
                            )
                        }
                    }
                }
            }
        }
    }
}

private fun formatBytes(size: Long): String = when {
    size < 1024 -> "${size}B"
    size < 1024 * 1024 -> "${size / 1024}KB"
    else -> "${size / (1024 * 1024)}MB"
}
