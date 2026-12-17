package com.herdr2.proto

import org.junit.Assert.assertArrayEquals
import org.junit.Test

class TerminalKeyEncoderTest {
    @Test
    fun encodesControlAndAltModifiers() {
        assertArrayEquals(byteArrayOf(0x03), TerminalKeyEncoder.ctrl('c'))
        assertArrayEquals(byteArrayOf(0x04), TerminalKeyEncoder.ctrl('D'))
        assertArrayEquals(byteArrayOf(0x1A), TerminalKeyEncoder.ctrl('z'))
        assertArrayEquals(
            byteArrayOf(0x03),
            TerminalKeyEncoder.applyModifiers("c".toByteArray(), ctrlActive = true, altActive = false),
        )
        assertArrayEquals(
            byteArrayOf(0x1B, 'f'.code.toByte()),
            TerminalKeyEncoder.applyModifiers("f".toByteArray(), ctrlActive = false, altActive = true),
        )
        assertArrayEquals(
            byteArrayOf(0x1B, 0x03),
            TerminalKeyEncoder.applyModifiers("c".toByteArray(), ctrlActive = true, altActive = true),
        )
    }
}
