package com.herdr2.android.ui.workspace

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.herdr2.android.data.GitWorkingDiffResult
import kotlinx.coroutines.launch

@Composable
fun LiveGitDiffPane(
    cwd: String,
    compactMode: Boolean,
    onLoadGitDiff: suspend (cwd: String) -> Result<GitWorkingDiffResult>,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    var result by remember(cwd) { mutableStateOf<GitWorkingDiffResult?>(null) }
    var loading by remember(cwd) { mutableStateOf(false) }
    var error by remember(cwd) { mutableStateOf<String?>(null) }

    fun reload() {
        if (cwd.isBlank()) return
        scope.launch {
            loading = true
            error = null
            onLoadGitDiff(cwd).fold(
                onSuccess = { result = it },
                onFailure = { error = it.message },
            )
            loading = false
        }
    }

    LaunchedEffect(cwd) { reload() }

    DiffViewerPane(
        title = cwd.substringAfterLast('/').ifBlank { "Git 变更" },
        files = result?.files.orEmpty(),
        statusSummary = result?.statusShort,
        loading = loading,
        error = error,
        compactMode = compactMode,
        onRefresh = { reload() },
        modifier = modifier,
    )
}
