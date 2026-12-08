import { describe, expect, test } from "bun:test";
import {
  FrameDecoder,
  KIND_CREDIT,
  KIND_DATA,
  NdjsonLineSplitter,
  encodeCreditFrame,
  encodeFrame,
} from "../src/wire";

describe("Herdr2 9-byte multiplexed wire codec", () => {
  test("encodes and decodes fragmented and coalesced frames accurately", () => {
    const f1 = encodeFrame(0, KIND_DATA, JSON.stringify({ jsonrpc: "2.0", id: 1, result: { ok: true } }));
    const f2 = encodeFrame(3, KIND_DATA, '{"method":"event","params":{"kind":"checkpoint"}}\n');
    const f3 = encodeCreditFrame(3, 65536);

    const combined = Buffer.concat([f1, f2, f3]);
    const decoder = new FrameDecoder();

    // Feed 5 bytes at a time to exercise partial header & partial payload boundaries
    const out = [];
    for (let i = 0; i < combined.length; i += 5) {
      out.push(...decoder.push(combined.subarray(i, i + 5)));
    }

    expect(out).toHaveLength(3);
    expect(out[0].channel).toBe(0);
    expect(out[0].kind).toBe(KIND_DATA);
    expect(JSON.parse(out[0].payload.toString("utf8"))).toEqual({
      jsonrpc: "2.0",
      id: 1,
      result: { ok: true },
    });

    expect(out[1].channel).toBe(3);
    expect(out[1].kind).toBe(KIND_DATA);
    expect(out[1].payload.toString("utf8")).toContain('"checkpoint"');

    expect(out[2].channel).toBe(3);
    expect(out[2].kind).toBe(KIND_CREDIT);
    expect(out[2].payload.readUInt32LE(0)).toBe(65536);
  });

  test("rejects frames exceeding 16 MiB MAX_PAYLOAD", () => {
    const badHeader = Buffer.alloc(9);
    badHeader.writeUInt32LE(0, 0);
    badHeader.writeUInt8(KIND_DATA, 4);
    badHeader.writeUInt32LE(32 << 20, 5);

    const decoder = new FrameDecoder();
    expect(() => decoder.push(badHeader)).toThrow(/exceeds/);
  });

  test("NdjsonLineSplitter splits chunked event lines cleanly", () => {
    const splitter = new NdjsonLineSplitter();
    expect(splitter.push('{"a":1')).toEqual([]);
    expect(splitter.push('}\n{"b":2}\n\n{"c":')).toEqual(['{"a":1}', '{"b":2}']);
    expect(splitter.push('3}\n')).toEqual(['{"c":3}']);
  });
});
