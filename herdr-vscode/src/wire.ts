/**
 * Binary 9-byte multiplexed frame codec matching `crates/herdr-proto/src/wire.rs`:
 * `[channel u32 LE][kind u8][len u32 LE][payload]`.
 */

export const HEADER_LEN = 9;
export const MAX_PAYLOAD = 16 << 20;

export const KIND_DATA = 0;
export const KIND_CREDIT = 1;
export const KIND_CLOSE = 2;

export const CREDIT_WINDOW = 256 * 1024;
export const CREDIT_REPLENISH_THRESHOLD = 64 * 1024;

export interface DecodedFrame {
  channel: number;
  kind: number;
  payload: Buffer;
}

export function encodeFrame(channel: number, kind: number, payload: Buffer | Uint8Array | string): Buffer {
  const body = typeof payload === "string" ? Buffer.from(payload, "utf8") : Buffer.from(payload);
  if (body.length > MAX_PAYLOAD) {
    throw new Error(`frame payload of ${body.length} bytes exceeds ${MAX_PAYLOAD}`);
  }
  const out = Buffer.allocUnsafe(HEADER_LEN + body.length);
  out.writeUInt32LE(channel >>> 0, 0);
  out.writeUInt8(kind & 0xff, 4);
  out.writeUInt32LE(body.length >>> 0, 5);
  body.copy(out, HEADER_LEN);
  return out;
}

export function encodeCreditFrame(channel: number, consumedBytes: number): Buffer {
  const payload = Buffer.allocUnsafe(4);
  payload.writeUInt32LE(consumedBytes >>> 0, 0);
  return encodeFrame(channel, KIND_CREDIT, payload);
}

export class FrameDecoder {
  private buf: Buffer = Buffer.alloc(0);

  public push(chunk: Buffer): DecodedFrame[] {
    if (chunk.length === 0) {
      return [];
    }
    this.buf = this.buf.length === 0 ? chunk : Buffer.concat([this.buf, chunk]);
    const frames: DecodedFrame[] = [];

    let offset = 0;
    while (this.buf.length - offset >= HEADER_LEN) {
      const channel = this.buf.readUInt32LE(offset);
      const kind = this.buf.readUInt8(offset + 4);
      const len = this.buf.readUInt32LE(offset + 5);
      if (len > MAX_PAYLOAD) {
        throw new Error(`frame of ${len} bytes exceeds ${MAX_PAYLOAD}`);
      }
      if (this.buf.length - offset < HEADER_LEN + len) {
        break;
      }
      const payload = this.buf.subarray(offset + HEADER_LEN, offset + HEADER_LEN + len);
      frames.push({ channel, kind, payload: Buffer.from(payload) });
      offset += HEADER_LEN + len;
    }

    if (offset > 0) {
      this.buf = offset === this.buf.length ? Buffer.alloc(0) : Buffer.from(this.buf.subarray(offset));
    }
    return frames;
  }

  public reset(): void {
    this.buf = Buffer.alloc(0);
  }
}

export class NdjsonLineSplitter {
  private pending = "";

  public push(chunk: Buffer | string): string[] {
    this.pending += typeof chunk === "string" ? chunk : chunk.toString("utf8");
    const lines: string[] = [];
    let nl = this.pending.indexOf("\n");
    while (nl >= 0) {
      const line = this.pending.slice(0, nl).trim();
      if (line.length > 0) {
        lines.push(line);
      }
      this.pending = this.pending.slice(nl + 1);
      nl = this.pending.indexOf("\n");
    }
    return lines;
  }

  public reset(): void {
    this.pending = "";
  }
}
