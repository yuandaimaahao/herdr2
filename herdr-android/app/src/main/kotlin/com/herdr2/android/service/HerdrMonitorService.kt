package com.herdr2.android.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.herdr2.android.HerdrApplication
import com.herdr2.android.MainActivity
import com.herdr2.android.model.SessionItem
import com.herdr2.network.ConnectionStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch

object HerdrNotificationChannels {
    const val CHANNEL_CONNECTION = "herdr2_connection"
    const val CHANNEL_APPROVALS = "herdr2_approvals"

    fun ensureCreated(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        val connChannel = NotificationChannel(
            CHANNEL_CONNECTION,
            "后台连接状态",
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = "保持与 Ubuntu herdr-core 的轻量事件连接"
            setShowBadge(false)
        }
        val approvalChannel = NotificationChannel(
            CHANNEL_APPROVALS,
            "权限审批与提问提醒",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "Agent 等待权限审批或提问时的高优先级提醒，支持通知栏一键审批"
        }
        manager.createNotificationChannel(connChannel)
        manager.createNotificationChannel(approvalChannel)
    }
}

class HerdrMonitorService : Service() {
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var monitorJob: Job? = null
    private val activeAlertIds = mutableMapOf<String, Int>()
    private val lastAlertSignature = mutableMapOf<String, String>()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopSelf()
            return START_NOT_STICKY
        }

        HerdrNotificationChannels.ensureCreated(this)
        val initialNotification = buildStatusNotification("正在连接 Herdr2…")
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                STATUS_NOTIFICATION_ID,
                initialNotification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
            )
        } else {
            startForeground(STATUS_NOTIFICATION_ID, initialNotification)
        }

        if (monitorJob == null) {
            val repo = (application as HerdrApplication).repository
            monitorJob = serviceScope.launch {
                combine(repo.gatewaySnapshot, repo.sessions) { snap, (agents, terminals) ->
                    Triple(snap.status, snap.coreName, agents to terminals)
                }.collect { (status, coreName, pair) ->
                    val (agents, terminals) = pair
                    val workingCount = agents.count { it.isWorking } + terminals.count { it.isWorking }
                    val pendingCount = agents.count { it.needsAttention }
                    val summary = when (status) {
                        ConnectionStatus.Connected -> buildString {
                            append(coreName ?: "Herdr2")
                            append(" 已连接")
                            if (workingCount > 0) append(" · $workingCount 运行中")
                            if (pendingCount > 0) append(" · $pendingCount 待审批")
                        }
                        ConnectionStatus.Reconnecting -> "正在重连 ${coreName ?: "Herdr2"}…"
                        ConnectionStatus.Connecting -> "正在连接 ${coreName ?: "Herdr2"}…"
                        ConnectionStatus.Unauthorized -> "凭证已失效，请重新配对"
                        ConnectionStatus.Disconnected -> "未连接"
                    }
                    notifySafely(STATUS_NOTIFICATION_ID, buildStatusNotification(summary))
                    syncApprovalNotifications(agents)
                }
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        monitorJob?.cancel()
        monitorJob = null
        val nm = NotificationManagerCompat.from(this)
        activeAlertIds.values.forEach { id -> runCatching { nm.cancel(id) } }
        activeAlertIds.clear()
        lastAlertSignature.clear()
        serviceScope.cancel()
        super.onDestroy()
    }

    private fun syncApprovalNotifications(agents: List<SessionItem>) {
        val nm = NotificationManagerCompat.from(this)
        val currentAttention = agents.filter { it.needsAttention }.associateBy { it.address }

        // Auto-dismiss alerts resolved on desktop, tablet, or notification shade.
        val resolvedAddresses = activeAlertIds.keys.filter { it !in currentAttention }
        for (addr in resolvedAddresses) {
            activeAlertIds.remove(addr)?.let { id -> runCatching { nm.cancel(id) } }
            lastAlertSignature.remove(addr)
        }

        // Emit or update high-priority notifications for newly blocked agents.
        for ((addr, item) in currentAttention) {
            val sig = "${item.pendingPermission?.requestId}|${item.pendingQuestion?.requestId}"
            if (lastAlertSignature[addr] == sig) continue
            lastAlertSignature[addr] = sig
            val notifId = activeAlertIds.getOrPut(addr) { ALERT_ID_BASE + (addr.hashCode() and 0x0FFF) }
            notifySafely(notifId, buildApprovalNotification(item))
        }
    }

    private fun buildStatusNotification(text: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, HerdrNotificationChannels.CHANNEL_CONNECTION)
            .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
            .setContentTitle("Herdr2 远程工作台")
            .setContentText(text)
            .setOngoing(true)
            .setSilent(true)
            .setContentIntent(openIntent)
            .build()
    }

    private fun buildApprovalNotification(item: SessionItem): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            item.address.hashCode(),
            Intent(this, MainActivity::class.java)
                .putExtra(MainActivity.EXTRA_AGENT_ADDRESS, item.address)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val perm = item.pendingPermission
        val question = item.pendingQuestion
        val title = if (perm != null) {
            "权限审批 · ${item.address} (${item.title})"
        } else {
            "Agent 提问 · ${item.address} (${item.title})"
        }
        val body = perm?.title ?: question?.title ?: "需要你的确认"

        val builder = NotificationCompat.Builder(this, HerdrNotificationChannels.CHANNEL_APPROVALS)
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setContentIntent(openIntent)

        if (perm != null) {
            val approveIntent = PendingIntent.getBroadcast(
                this,
                (item.address + ":approve").hashCode(),
                Intent(this, ApprovalActionReceiver::class.java)
                    .setAction(ApprovalActionReceiver.ACTION_APPROVE)
                    .putExtra(ApprovalActionReceiver.EXTRA_ADDRESS, item.address),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            val denyIntent = PendingIntent.getBroadcast(
                this,
                (item.address + ":deny").hashCode(),
                Intent(this, ApprovalActionReceiver::class.java)
                    .setAction(ApprovalActionReceiver.ACTION_DENY)
                    .putExtra(ApprovalActionReceiver.EXTRA_ADDRESS, item.address),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            builder.addAction(0, "允许", approveIntent)
            builder.addAction(0, "拒绝", denyIntent)
        }

        return builder.build()
    }

    private fun notifySafely(id: Int, notification: Notification) {
        runCatching {
            NotificationManagerCompat.from(this).notify(id, notification)
        }
    }

    companion object {
        private const val STATUS_NOTIFICATION_ID = 2001
        private const val ALERT_ID_BASE = 3000
        private const val ACTION_STOP = "com.herdr2.android.action.STOP_MONITOR"

        fun start(context: Context) {
            val intent = Intent(context, HerdrMonitorService::class.java)
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            val intent = Intent(context, HerdrMonitorService::class.java).setAction(ACTION_STOP)
            runCatching { context.startService(intent) }
        }
    }
}

class ApprovalActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val address = intent.getStringExtra(EXTRA_ADDRESS)?.takeIf { it.isNotBlank() } ?: return
        val action = intent.action ?: return
        val app = context.applicationContext as? HerdrApplication ?: return
        val pendingResult = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                when (action) {
                    ACTION_APPROVE -> app.repository.approveAgent(address)
                    ACTION_DENY -> app.repository.denyAgent(address)
                }
            } finally {
                pendingResult.finish()
            }
        }
    }

    companion object {
        const val ACTION_APPROVE = "com.herdr2.android.action.APPROVE"
        const val ACTION_DENY = "com.herdr2.android.action.DENY"
        const val EXTRA_ADDRESS = "agent_address"
    }
}
