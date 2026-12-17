package com.herdr2.proto

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * 9-byte binary multiplexed frame codec mirroring `crates/herdr-proto/src/wire.rs`:
 * `[channel: u32 LE][kind: u8][len: u32 LE][payload: len bytes]`.
 */
object Wire {
    const val HEADER_BYTES: Int = 9
    const val MAX_PAYLOAD: Int = 16 shl 20

    const val DATA: Byte = 0
    const val CREDIT: Byte = 1
    const val CLOSE: Byte = 2
    const val RESIZE: Byte = 3
    const val FOCUS: Byte = 4
    const val FACTS: Byte = 5
    const val AUTOMATIC_INPUT: Byte = 6

    const val WINDOW: Int = 256 * 1024
    const val CHUNK: Int = 16 * 1024

    fun encode(channel: Int, kind: Byte, payload: ByteArray): ByteArray {
        require(payload.size <= MAX_PAYLOAD) { "payload ${payload.size} exceeds $MAX_PAYLOAD" }
        val buf = ByteBuffer.allocate(HEADER_BYTES + payload.size).order(ByteOrder.LITTLE_ENDIAN)
        buf.putInt(channel)
        buf.put(kind)
        buf.putInt(payload.size)
        buf.put(payload)
        return buf.array()
    }

    fun encodeCredit(channel: Int, bytesConsumed: Int): ByteArray {
        val payload = ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(bytesConsumed).array()
        return encode(channel, CREDIT, payload)
    }

    fun encodeResize(channel: Int, cols: Int, rows: Int): ByteArray {
        val payload = ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN)
            .putShort(cols.coerceIn(1, 0xFFFF).toShort())
            .putShort(rows.coerceIn(1, 0xFFFF).toShort())
            .array()
        return encode(channel, RESIZE, payload)
    }

    fun encodeFocus(channel: Int, focused: Boolean): ByteArray =
        encode(channel, FOCUS, byteArrayOf(if (focused) 1 else 0))

    fun decodeAll(bytes: ByteArray): List<WireFrame> {
        val out = mutableListOf<WireFrame>()
        var offset = 0
        while (offset < bytes.size) {
            require(bytes.size - offset >= HEADER_BYTES) {
                "truncated wire header: ${bytes.size - offset} bytes remaining"
            }
            val buf = ByteBuffer.wrap(bytes, offset, HEADER_BYTES).order(ByteOrder.LITTLE_ENDIAN)
            val channel = buf.int
            val kind = buf.get()
            val len = buf.int
            require(len in 0..MAX_PAYLOAD) { "invalid frame payload length: $len" }
            val start = offset + HEADER_BYTES
            val end = start + len
            require(end <= bytes.size) { "truncated wire payload: need $len, have ${bytes.size - start}" }
            out += WireFrame(channel = channel, kind = kind, payload = bytes.copyOfRange(start, end))
            offset = end
        }
        return out
    }
}

data class WireFrame(
    val channel: Int,
    val kind: Byte,
    val payload: ByteArray,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is WireFrame) return false
        return channel == other.channel && kind == other.kind && payload.contentEquals(other.payload)
    }

    override fun hashCode(): Int {
        var result = channel
        result = 31 * result + kind.hashCode()
        result = 31 * result + payload.contentHashCode()
        return result
    }
}
