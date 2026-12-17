package com.herdr2.network

import org.junit.Assert.assertEquals
import org.junit.Test

class ServerProfileTest {
    @Test
    fun normalizeBaseUrlKeepsHttpAndTrimsTrailingSlashes() {
        assertEquals("https://h2.example.com", normalizeBaseUrl("https://h2.example.com"))
        assertEquals("https://h2.example.com", normalizeBaseUrl("https://h2.example.com/"))
        assertEquals("https://h2.example.com", normalizeBaseUrl("  https://h2.example.com///  "))
        assertEquals("http://192.168.1.10:7798", normalizeBaseUrl("http://192.168.1.10:7798"))
        assertEquals("http://192.168.1.10:7798", normalizeBaseUrl("http://192.168.1.10:7798/"))
        // Scheme matching is case-insensitive and preserves the original spelling.
        assertEquals("HTTPS://H2.Example.Com", normalizeBaseUrl("HTTPS://H2.Example.Com/"))
    }

    @Test
    fun normalizeBaseUrlRewritesWebSocketSchemes() {
        assertEquals("https://h2.example.com", normalizeBaseUrl("wss://h2.example.com"))
        assertEquals("https://h2.example.com", normalizeBaseUrl("wss://h2.example.com/"))
        assertEquals("http://192.168.1.10:7798", normalizeBaseUrl("ws://192.168.1.10:7798"))
        assertEquals("https://H2.Example.Com", normalizeBaseUrl("WSS://H2.Example.Com"))
    }

    @Test
    fun normalizeBaseUrlAssumesHttpsForBareHostnames() {
        assertEquals("https://example.com", normalizeBaseUrl("example.com"))
        assertEquals("https://192.168.1.10:7798", normalizeBaseUrl("192.168.1.10:7798"))
        assertEquals("https://example.com", normalizeBaseUrl("  example.com  "))
        assertEquals("https://", normalizeBaseUrl("///"))
    }

    @Test
    fun toWebSocketUrlMapsHttpSchemesToWebSocketSchemes() {
        assertEquals("wss://h2.example.com/ws", toWebSocketUrl("https://h2.example.com"))
        assertEquals("wss://h2.example.com/ws", toWebSocketUrl("https://h2.example.com/"))
        assertEquals("ws://192.168.1.10:7798/ws", toWebSocketUrl("http://192.168.1.10:7798"))
        assertEquals("ws://192.168.1.10:7798/ws", toWebSocketUrl("ws://192.168.1.10:7798/"))
    }

    @Test
    fun toWebSocketUrlRoundTripsWebSocketInputAndBareHosts() {
        assertEquals("wss://h2.example.com/ws", toWebSocketUrl("wss://h2.example.com"))
        assertEquals("ws://host:1234/ws", toWebSocketUrl("ws://host:1234"))
        assertEquals("wss://example.com/ws", toWebSocketUrl("example.com"))
        assertEquals("wss://EXAMPLE.com/ws", toWebSocketUrl("WSS://EXAMPLE.com"))
    }
}
