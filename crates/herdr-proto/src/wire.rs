//! Binary 9-byte multiplexed frame header and channel constants:
//! `[channel u32 LE][kind u8][len u32 LE][payload]`.

pub const HEADER: usize = 9;
pub const MAX_PAYLOAD: usize = 16 << 20;

/// Payload bytes: JSON-RPC on channel 0, event lines or VT output on >0 channels.
pub const DATA: u8 = 0;
/// u32 LE: receiver consumed this many bytes; sender may transmit more.
pub const CREDIT: u8 = 1;
/// Channel closed (JSON reason from core, empty from client).
pub const CLOSE: u8 = 2;
/// u16 LE cols, u16 LE rows: viewer -> core, core -> observer.
pub const RESIZE: u8 = 3;
/// Viewer -> core: 1 = gained focus, 0 = lost it.
pub const FOCUS: u8 = 4;
/// Viewer -> core: JSON display facts (colors, cell size).
pub const FACTS: u8 = 5;
/// Viewer -> core: terminal-generated replies, not human activity.
pub const AUTOMATIC_INPUT: u8 = 6;

/// Initial sliding credit window before subscriber acknowledgement.
pub const WINDOW: usize = 256 * 1024;
/// Maximum buffered output for a slow subscriber before `missed` resync.
pub const MAX_PENDING: usize = 4 << 20;
/// Maximum buffered control replies before disconnecting an unresponsive client.
pub const MAX_CONTROL: usize = 64 << 20;
/// Maximum DATA chunk emitted per turn on a stream channel.
pub const CHUNK: usize = 16 * 1024;

pub fn encode(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend_from_slice(&channel.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode_header(h: &[u8; HEADER]) -> Result<(u32, u8, usize), String> {
    let channel = u32::from_le_bytes(h[0..4].try_into().unwrap());
    let len = u32::from_le_bytes(h[5..9].try_into().unwrap()) as usize;
    if len > MAX_PAYLOAD {
        return Err(format!("frame of {len} bytes exceeds {MAX_PAYLOAD}"));
    }
    Ok((channel, h[4], len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_oversized_frames() {
        let frame = encode(7, DATA, b"hi");
        let (channel, kind, len) = decode_header(frame[..HEADER].try_into().unwrap()).unwrap();
        assert_eq!(
            (channel, kind, len, &frame[HEADER..]),
            (7, DATA, 2, &b"hi"[..])
        );

        let mut huge = [0u8; HEADER];
        huge[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_header(&huge).is_err());
    }
}
