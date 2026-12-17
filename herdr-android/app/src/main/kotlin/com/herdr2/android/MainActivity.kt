package com.herdr2.android

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.material3.windowsizeclass.ExperimentalMaterial3WindowSizeClassApi
import androidx.compose.material3.windowsizeclass.WindowWidthSizeClass
import androidx.compose.material3.windowsizeclass.calculateWindowSizeClass
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.core.content.ContextCompat
import androidx.lifecycle.viewmodel.compose.viewModel
import com.herdr2.android.ui.PairingScreen
import com.herdr2.android.ui.PhoneShell
import com.herdr2.android.ui.ServerSettingsDialog
import com.herdr2.android.ui.TabletShell
import com.herdr2.android.ui.agent.NewAgentDialog
import com.herdr2.android.ui.terminal.NewTerminalDialog
import com.herdr2.android.ui.theme.HerdrTheme

class MainActivity : ComponentActivity() {
    private val deepLinkAgent = mutableStateOf<String?>(null)

    private val requestNotifPermission = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { /* handled gracefully */ }

    @OptIn(ExperimentalMaterial3WindowSizeClassApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        deepLinkAgent.value = intent?.getStringExtra(EXTRA_AGENT_ADDRESS)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestNotifPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }

        setContent {
            HerdrTheme {
                val vm: HerdrViewModel = viewModel()
                val state by vm.uiState.collectAsState()
                val windowSize = calculateWindowSizeClass(this)
                val targetFromNotif by deepLinkAgent

                if (targetFromNotif != null) {
                    vm.selectSession(targetFromNotif!!)
                }

                if (state.profile == null || state.addingServer) {
                    PairingScreen(
                        state = state,
                        canCancel = state.profile != null && state.addingServer,
                        onCancel = vm::cancelAddServer,
                        onProbe = vm::probeServer,
                        onPair = vm::pairAndConnect,
                    )
                } else {
                    when (windowSize.widthSizeClass) {
                        WindowWidthSizeClass.Compact -> PhoneShell(
                            state = state,
                            vm = vm,
                            openDetailAddress = targetFromNotif,
                            onClearOpenDetail = { deepLinkAgent.value = null },
                        )
                        WindowWidthSizeClass.Medium -> TabletShell(
                            state = state,
                            vm = vm,
                            showInspectorByDefault = false,
                        )
                        else -> TabletShell(
                            state = state,
                            vm = vm,
                            showInspectorByDefault = true,
                        )
                    }

                    if (state.showServerSettings) {
                        ServerSettingsDialog(
                            state = state,
                            profiles = state.profiles,
                            onSelectServer = vm::selectServer,
                            onRemoveServer = vm::removeServer,
                            onAddServer = vm::startAddServer,
                            onReconnect = vm::reconnectNow,
                            onDismiss = vm::dismissServerSettings,
                        )
                    }

                    if (state.showNewAgentDialog) {
                        NewAgentDialog(
                            defaultCwd = state.activeWorkspaceCwd.takeIf { it != "~" },
                            inProgress = state.creatingAgent,
                            error = state.createAgentError,
                            onDismiss = vm::dismissNewAgentDialog,
                            onCreate = vm::createAgent,
                        )
                    }

                    if (state.showNewTerminalDialog) {
                        NewTerminalDialog(
                            defaultCwd = state.activeWorkspaceCwd.takeIf { it != "~" },
                            inProgress = state.creatingTerminal,
                            error = state.createTerminalError,
                            onDismiss = vm::dismissNewTerminalDialog,
                            onCreate = vm::createTerminal,
                        )
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        intent.getStringExtra(EXTRA_AGENT_ADDRESS)?.let { addr ->
            deepLinkAgent.value = addr
        }
    }

    companion object {
        const val EXTRA_AGENT_ADDRESS = "herdr2.extra.agent_address"
    }
}
