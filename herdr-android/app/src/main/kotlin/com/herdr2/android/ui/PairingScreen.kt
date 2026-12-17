package com.herdr2.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.herdr2.android.HerdrUiState
import com.herdr2.proto.PairUri

@Composable
fun PairingScreen(
    state: HerdrUiState,
    canCancel: Boolean = false,
    onCancel: () -> Unit = {},
    onProbe: (String) -> Unit,
    onPair: (primaryUrl: String, lanUrl: String?, code: String, deviceName: String?) -> Unit,
) {
    var primaryUrl by remember { mutableStateOf("") }
    var lanUrl by remember { mutableStateOf("") }
    var pairCode by remember { mutableStateOf("") }
    var deviceName by remember { mutableStateOf("") }
    var showScanner by remember { mutableStateOf(false) }

    fun applyQrPayload(raw: String) {
        val parsed = PairUri.parse(raw)
        if (parsed != null) {
            parsed.url?.let { primaryUrl = it }
            pairCode = parsed.code
        }
    }

    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Card(
                modifier = Modifier.widthIn(max = 520.dp).fillMaxWidth(),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            ) {
                Column(modifier = Modifier.padding(24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text("连接 Herdr2 服务器", style = MaterialTheme.typography.headlineSmall)
                        if (canCancel) {
                            TextButton(onClick = onCancel) { Text("取消") }
                        }
                    }

                    Text(
                        "在家里 Ubuntu 终端运行 `h2 gateway enable` 与 `h2 gateway pair`，点击扫码或输入 frp 公网地址与配对码。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )

                    FilledTonalButton(
                        onClick = { showScanner = true },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Icon(Icons.Default.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.size(8.dp))
                        Text("扫描终端二维码一键配对")
                    }

                    OutlinedTextField(
                        value = primaryUrl,
                        onValueChange = { input ->
                            val parsed = PairUri.parse(input)
                            if (parsed != null) {
                                applyQrPayload(input)
                            } else {
                                primaryUrl = input
                            }
                        },
                        label = { Text("服务器地址 (frp HTTPS 或粘贴 herdr2://pair)") },
                        placeholder = { Text("https://h2.example.com") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = pairCode,
                        onValueChange = { pairCode = it },
                        label = { Text("一次性配对码") },
                        placeholder = { Text("XXXX-XXXX") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = lanUrl,
                        onValueChange = { lanUrl = it },
                        label = { Text("家庭局域网优先地址（可选）") },
                        placeholder = { Text("http://192.168.1.10:7798") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = deviceName,
                        onValueChange = { deviceName = it },
                        label = { Text("本机显示名称（可选）") },
                        placeholder = { Text("我的平板 / 手机") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )

                    state.healthProbeMessage?.let {
                        Text(it, color = MaterialTheme.colorScheme.secondary, style = MaterialTheme.typography.bodySmall)
                    }
                    state.pairingError?.let {
                        Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    }

                    Spacer(modifier = Modifier.height(4.dp))

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        OutlinedButton(
                            onClick = { onProbe(primaryUrl) },
                            enabled = primaryUrl.isNotBlank() && !state.pairingInProgress,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("测试连通")
                        }
                        Button(
                            onClick = { onPair(primaryUrl, lanUrl.ifBlank { null }, pairCode, deviceName.ifBlank { null }) },
                            enabled = primaryUrl.isNotBlank() && pairCode.isNotBlank() && !state.pairingInProgress,
                            modifier = Modifier.weight(1f),
                        ) {
                            if (state.pairingInProgress) {
                                CircularProgressIndicator(strokeWidth = 2.dp, modifier = Modifier.height(18.dp))
                            } else {
                                Text("配对并连接")
                            }
                        }
                    }
                }
            }
        }
    }

    if (showScanner) {
        QrScannerDialog(
            onScanned = { raw ->
                showScanner = false
                applyQrPayload(raw)
            },
            onDismiss = { showScanner = false },
        )
    }
}
