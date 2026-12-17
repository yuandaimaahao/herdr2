package com.herdr2.proto

/**
 * Pure-Kotlin VT/ANSI key sequence encoder for mobile shortcut bars and sticky Ctrl/Alt modifiers.
 */
object TerminalKeyEncoder {
    val ESC = byteArrayOf(0x1B)
    val TAB = byteArrayOf(0x09)
    val ENTER = byteArrayOf(0x0D)
    val BACKSPACE = byteArrayOf(0x7F)
    val UP = "\u001b[A".toByteArray()
    val DOWN = "\u001b[B".toByteArray()
    val RIGHT = "\u001b[C".toByteArray()
    val LEFT = "\u001b[D".toByteArray()
    val HOME = "\u001b[H".toByteArray()
    val END = "\u001b[F".toByteArray()
    val PAGE_UP = "\u001b[5~".toByteArray()
    val PAGE_DOWN = "\u001b[6~".toByteArray()

    fun ctrl(ch: Char): ByteArray {
        val upper = ch.uppercaseChar()
        val code = when (upper) {
            in 'A'..'Z' -> (upper.code - 'A'.code) + 1
            '@' -> 0x00
            '[' -> 0x1B
            '\\' -> 0x1C
            ']' -> 0x1D
            '^' -> 0x1E
            '_' -> 0x1F
            else -> return ch.toString().toByteArray(Charsets.UTF_8)
        }
        return byteArrayOf(code.toByte())
    }

    /**
     * Applies sticky mobile Ctrl/Alt modifier state to raw UTF-8 terminal input bytes.
     */
    fun applyModifiers(raw: ByteArray, ctrlActive: Boolean, altActive: Boolean): ByteArray {
        if (!ctrlActive && !altActive) return raw
        if (raw.isEmpty()) return raw
        val text = raw.toString(Charsets.UTF_8)
        if (text.length == 1) {
            val ch = text[0]
            val base = if (ctrlActive) ctrl(ch) else raw
            return if (altActive) byteArrayOf(0x1B) + base else base
        }
        return if (altActive) byteArrayOf(0x1B) + raw else raw
    }
}
