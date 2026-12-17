package com.herdr2.android.ui.terminal

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardReturn
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ContentPaste
import androidx.compose.material.icons.filled.Keyboard
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.filled.StopCircle
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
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
import com.herdr2.android.model.SessionItem
import com.herdr2.network.ConnectionStatus
import com.herdr2.network.TerminalAttachState
import com.herdr2.network.TerminalAttachment
import com.herdr2.proto.TerminalKeyEncoder
import kotlinx.coroutines.launch

/**
 * Full interactive PTY terminal pane with:
 * - Auto-attach & auto-reattach on WebSocket reconnect (`ghostty-vt` full repaint)
 * - Fit mode vs fixed 80/100-col horizontal pan mode (ideal for narrow portrait phones)
 * - Dual-row scrollable mobile shortcut bar with sticky Ctrl/Alt modifiers
 * - Native Android IME command composer (clean Chinese/voice input -> UTF-8 + Enter to PTY)
 */
@Composable
fun TerminalPane(
    session: SessionItem,
    connectionStatus: ConnectionStatus,
    compactMode: Boolean,
    createAttachment: (String) -> TerminalAttachment,
    onInterruptTerminal: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    val attachment = remember(session.address) { createAttachment(session.address) }
    val attachState by attachment.state.collectAsState()
    val attachError by attachment.error.collectAsState()

    var fontSizeSp by remember(compactMode) { mutableIntStateOf(if (compactMode) 12 else 14) }
    var panCols by remember(compactMode) { mutableIntStateOf(0) } // 0 = fit, 80, 100
    var showShortcutBar by remember(compactMode) { mutableStateOf(true) }
    var showImeHelper by remember { mutableStateOf(false) }
    var imeCommand by remember(session.address) { mutableStateOf("") }
    var ctrlSticky by remember { mutableStateOf(false) }
    var altSticky by remember { mutableStateOf(false) }
    var readyCols by remember { mutableIntStateOf(0) }
    var readyRows by remember { mutableIntStateOf(0) }

    DisposableEffect(attachment) {
        onDispose { attachment.detach() }
    }

    // Attach once xterm reports its initial dimensions and automatically re-attach on WS reconnect.
    LaunchedEffect(attachment, connectionStatus, readyCols, readyRows) {
        if (connectionStatus == ConnectionStatus.Connected && readyCols > 0 && readyRows > 0) {
            val isResume = attachState == TerminalAttachState.Closed || attachState == TerminalAttachState.Error
            if (attachState != TerminalAttachState.Attached) {
                attachment.attach(cols = readyCols, rows = readyRows, resumed = isResume)
            }
        }
    }

    fun sendWithStickyModifiers(raw: ByteArray) {
        val encoded = TerminalKeyEncoder.applyModifiers(raw, ctrlActive = ctrlSticky, altActive = altSticky)
        if (ctrlSticky) ctrlSticky = false
        if (altSticky) altSticky = false
        attachment.sendInput(encoded)
    }

    Column(modifier = modifier.fillMaxSize()) {
        // Compact Terminal Toolbar
        Surface(color = MaterialTheme.colorScheme.surface) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    text = buildString {
                        append(session.address)
                        append(" · ")
                        append(session.title)
                        if (readyCols > 0) append(" (${readyCols}×${readyRows})")
                    },
                    style = MaterialTheme.typography.labelMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )

                // Fit / 80-col / 100-col pan toggle
                FilterChip(
                    selected = panCols > 0,
                    onClick = {
                        panCols = when (panCols) {
                            0 -> 80
                            80 -> 100
                            else -> 0
                        }
                    },
                    leadingIcon = { Icon(Icons.Default.SwapHoriz, contentDescription = null, modifier = Modifier.size(14.dp)) },
                    label = {
                        Text(
                            text = when (panCols) {
                                0 -> "自适应"
                                else -> "${panCols}列"
                            },
                            style = MaterialTheme.typography.labelSmall,
                        )
                    },
                )

                IconButton(
                    onClick = { fontSizeSp = (fontSizeSp - 1).coerceAtLeast(9) },
                    modifier = Modifier.size(28.dp),
                ) {
                    Icon(Icons.Default.Remove, contentDescription = "缩小字体", modifier = Modifier.size(16.dp))
                }
                IconButton(
                    onClick = { fontSizeSp = (fontSizeSp + 1).coerceAtMost(24) },
                    modifier = Modifier.size(28.dp),
                ) {
                    Icon(Icons.Default.Add, contentDescription = "放大字体", modifier = Modifier.size(16.dp))
                }
                IconButton(
                    onClick = { showShortcutBar = !showShortcutBar },
                    modifier = Modifier.size(28.dp),
                ) {
                    Icon(
                        Icons.Default.Keyboard,
                        contentDescription = "快捷按键条",
                        tint = if (showShortcutBar) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.size(16.dp),
                    )
                }
                IconButton(
                    onClick = onInterruptTerminal,
                    modifier = Modifier.size(28.dp),
                ) {
                    Icon(
                        Icons.Default.StopCircle,
                        contentDescription = "发送 Ctrl+C 中断",
                        tint = MaterialTheme.colorScheme.error,
                        modifier = Modifier.size(16.dp),
                    )
                }
                IconButton(
                    onClick = {
                        scope.launch {
                            if (readyCols > 0 && readyRows > 0) {
                                attachment.attach(readyCols, readyRows, resumed = true)
                            }
                        }
                    },
                    modifier = Modifier.size(28.dp),
                ) {
                    Icon(Icons.Default.Refresh, contentDescription = "重连终端画面", modifier = Modifier.size(16.dp))
                }
            }
        }
        HorizontalDivider()

        // Terminal Canvas
        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            TerminalSurface(
                outputStream = attachment.events,
                fontSizeSp = fontSizeSp,
                panCols = panCols,
                onReady = { c, r ->
                    readyCols = c
                    readyRows = r
                },
                onResize = { c, r ->
                    readyCols = c
                    readyRows = r
                    attachment.sendResize(c, r)
                },
                onInputBytes = { bytes -> sendWithStickyModifiers(bytes) },
                modifier = Modifier.fillMaxSize(),
            )

            if (attachState == TerminalAttachState.Error && attachError != null) {
                Surface(
                    color = MaterialTheme.colorScheme.error.copy(alpha = 0.9f),
                    modifier = Modifier.align(Alignment.TopCenter).padding(8.dp),
                    shape = MaterialTheme.shapes.small,
                ) {
                    Text(
                        text = attachError.orEmpty(),
                        color = MaterialTheme.colorScheme.onError,
                        style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                    )
                }
            }
        }

        // Native Chinese/Voice IME Command Input Bar (avoids Android IME issues inside WebView)
        if (showImeHelper) {
            HorizontalDivider()
            Surface(color = MaterialTheme.colorScheme.surface) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    OutlinedTextField(
                        value = imeCommand,
                        onValueChange = { imeCommand = it },
                        placeholder = { Text("原生输入法命令栏（支持中文/语音）…") },
                        singleLine = true,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(
                        onClick = {
                            if (imeCommand.isNotEmpty()) {
                                attachment.sendInput(imeCommand.toByteArray(Charsets.UTF_8))
                                imeCommand = ""
                            }
                        },
                        enabled = imeCommand.isNotEmpty(),
                    ) {
                        Icon(Icons.Default.ContentPaste, contentDescription = "仅粘贴不回车")
                    }
                    IconButton(
                        onClick = {
                            val line = imeCommand + "\r"
                            attachment.sendInput(line.toByteArray(Charsets.UTF_8))
                            imeCommand = ""
                        },
                    ) {
                        Icon(
                            Icons.AutoMirrored.Filled.KeyboardReturn,
                            contentDescription = "发送并回车",
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    }
                }
            }
        }

        // Dual-Row Scrollable Mobile Shortcut Key Bar
        if (showShortcutBar) {
            HorizontalDivider()
            Surface(color = MaterialTheme.colorScheme.surfaceVariant) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 4.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    // Row 1: Control & Navigation
                    Row(
                        modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        TermKeyButton("ESC") { attachment.sendInput(TerminalKeyEncoder.ESC) }
                        TermKeyButton("TAB") { attachment.sendInput(TerminalKeyEncoder.TAB) }
                        TermKeyButton("CTRL", active = ctrlSticky) { ctrlSticky = !ctrlSticky }
                        TermKeyButton("ALT", active = altSticky) { altSticky = !altSticky }
                        TermKeyButton("↑") { attachment.sendInput(TerminalKeyEncoder.UP) }
                        TermKeyButton("↓") { attachment.sendInput(TerminalKeyEncoder.DOWN) }
                        TermKeyButton("←") { attachment.sendInput(TerminalKeyEncoder.LEFT) }
                        TermKeyButton("→") { attachment.sendInput(TerminalKeyEncoder.RIGHT) }
                        TermKeyButton("HOME") { attachment.sendInput(TerminalKeyEncoder.HOME) }
                        TermKeyButton("END") { attachment.sendInput(TerminalKeyEncoder.END) }
                        TermKeyButton("输入栏", active = showImeHelper) { showImeHelper = !showImeHelper }
                    }
                    // Row 2: Frequent Shell Combos & Symbols
                    Row(
                        modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        TermKeyButton("^C") { attachment.sendInput(TerminalKeyEncoder.ctrl('C')) }
                        TermKeyButton("^D") { attachment.sendInput(TerminalKeyEncoder.ctrl('D')) }
                        TermKeyButton("^Z") { attachment.sendInput(TerminalKeyEncoder.ctrl('Z')) }
                        TermKeyButton("^L") { attachment.sendInput(TerminalKeyEncoder.ctrl('L')) }
                        TermKeyButton("|") { attachment.sendInput("|".toByteArray()) }
                        TermKeyButton("/") { attachment.sendInput("/".toByteArray()) }
                        TermKeyButton("-") { attachment.sendInput("-".toByteArray()) }
                        TermKeyButton("~") { attachment.sendInput("~".toByteArray()) }
                        TermKeyButton("\\") { attachment.sendInput("\\".toByteArray()) }
                        TermKeyButton("PgUp") { attachment.sendInput(TerminalKeyEncoder.PAGE_UP) }
                        TermKeyButton("PgDn") { attachment.sendInput(TerminalKeyEncoder.PAGE_DOWN) }
                    }
                }
            }
        }
    }
}

@Composable
private fun TermKeyButton(
    label: String,
    active: Boolean = false,
    onClick: () -> Unit,
) {
    FilledTonalButton(
        onClick = onClick,
        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 2.dp),
        modifier = Modifier.height(30.dp),
        colors = if (active) {
            ButtonDefaults.filledTonalButtonColors(
                containerColor = MaterialTheme.colorScheme.primary,
                contentColor = MaterialTheme.colorScheme.onPrimary,
            )
        } else {
            ButtonDefaults.filledTonalButtonColors(
                containerColor = MaterialTheme.colorScheme.surface,
                contentColor = MaterialTheme.colorScheme.onSurface,
            )
        },
    ) {
        Text(
            text = label,
            fontSize = 11.sp,
            fontFamily = FontFamily.Monospace,
            maxLines = 1,
        )
    }
}
