package com.herdr2.network

import kotlinx.serialization.Serializable

@Serializable
data class ServerProfile(
    val id: String,
    val name: String,
    /** Primary remote URL (e.g. self-hosted frp HTTPS domain `https://h2.example.com`). */
    val primaryUrl: String,
    /** Optional home LAN URL (e.g. `http://192.168.1.10:7798`) tried first when reachable. */
    val lanUrl: String? = null,
    val deviceId: String,
    val token: String,
    val coreId: String? = null,
)

enum class ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Unauthorized,
}

sealed interface TransportRoute {
    data class Lan(val baseUrl: String) : TransportRoute
    data class Remote(val baseUrl: String) : TransportRoute
}

fun normalizeBaseUrl(raw: String): String {
    val trimmed = raw.trim().trimEnd('/')
    return when {
        trimmed.startsWith("https://", ignoreCase = true) ||
            trimmed.startsWith("http://", ignoreCase = true) -> trimmed
        trimmed.startsWith("wss://", ignoreCase = true) -> "https://" + trimmed.substring(6)
        trimmed.startsWith("ws://", ignoreCase = true) -> "http://" + trimmed.substring(5)
        else -> "https://$trimmed"
    }
}

fun toWebSocketUrl(baseUrl: String): String {
    val http = normalizeBaseUrl(baseUrl)
    val ws = when {
        http.startsWith("https://", ignoreCase = true) -> "wss://" + http.substring(8)
        http.startsWith("http://", ignoreCase = true) -> "ws://" + http.substring(7)
        else -> http
    }
    return "$ws/ws"
}
