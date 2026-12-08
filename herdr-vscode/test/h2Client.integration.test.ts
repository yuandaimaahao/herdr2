import { describe, expect, test } from "bun:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { H2Client } from "../src/h2Client";

describe("H2Client framed handshake, RPCs, and events.subscribe stream", () => {
  test("completes hello({framed:true}), receives streamed events, and executes typed checkpoint & review RPCs", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "herdr2-mock-h2-"));
    const mockScript = path.join(tmp, "mock-core.mjs");
    fs.writeFileSync(
      mockScript,
      `
import { Buffer } from "node:buffer";

function encodeFrame(channel, kind, payload) {
  const body = Buffer.isBuffer(payload) ? payload : Buffer.from(payload, "utf8");
  const out = Buffer.allocUnsafe(9 + body.length);
  out.writeUInt32LE(channel >>> 0, 0);
  out.writeUInt8(kind & 0xff, 4);
  out.writeUInt32LE(body.length >>> 0, 5);
  body.copy(out, 9);
  return out;
}

let framed = false;
let buf = Buffer.alloc(0);

process.stdin.on("data", (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  if (!framed) {
    const nl = buf.indexOf(0x0a);
    if (nl < 0) return;
    const line = JSON.parse(buf.subarray(0, nl).toString("utf8"));
    buf = buf.subarray(nl + 1);
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: line.id, result: { version: "h2 2.0.40", framed: true } }) + "\\n");
    framed = true;
  }
  while (buf.length >= 9) {
    const ch = buf.readUInt32LE(0);
    const kind = buf.readUInt8(4);
    const len = buf.readUInt32LE(5);
    if (buf.length < 9 + len) break;
    const payload = buf.subarray(9, 9 + len);
    buf = buf.subarray(9 + len);
    if (ch === 0 && kind === 0) {
      const req = JSON.parse(payload.toString("utf8"));
      let result = {};
      if (req.method === "events.subscribe") {
        result = { seq: 1, channel: 7, agents: [{ address: "a1", turn: 2 }], terminals: [] };
        process.stdout.write(encodeFrame(0, 0, JSON.stringify({ jsonrpc: "2.0", id: req.id, result })));
        process.stdout.write(encodeFrame(7, 0, JSON.stringify({ method: "event", params: { kind: "checkpoint", address: "a1", turn: 2 } }) + "\\n"));
        continue;
      }
      if (req.method === "checkpoint.list") {
        result = {
          target: req.params.target,
          repo_root: "/work/repo",
          isolation: { level: "isolated_worktree" },
          checkpoints: [{ turn: 1, ref_name: "refs/herdr2/checkpoints/s/a1/1", commit_oid: "111", ts_ms: 100 }],
        };
      } else if (req.method === "agent.review") {
        result = {
          target: req.params.target,
          target_kind: "agent",
          comment_count: req.params.comments.length,
          file_count: 1,
          turn: 2,
          inbox_len: 0,
        };
      } else if (req.method === "ai.commit_message") {
        result = { message: "feat(auth): reject empty tokens", usedAi: true };
      }
      process.stdout.write(encodeFrame(0, 0, JSON.stringify({ jsonrpc: "2.0", id: req.id, result })));
    }
  }
});
`,
    );

    const client = new H2Client({
      h2Path: process.execPath,
      connectArgs: [mockScript],
    });

    try {
      const receivedEvents: any[] = [];
      client.on("event", (ev) => receivedEvents.push(ev));

      const ckpts = await client.checkpointList("a1");
      expect(ckpts.target).toBe("a1");
      expect(ckpts.isolation?.level).toBe("isolated_worktree");
      expect(ckpts.checkpoints).toHaveLength(1);

      const rev = await client.sendReview({
        target: "a1",
        source: "checkpoints",
        checkpoint_turn: 1,
        comments: [{ path: "src/a.ts", side: "new", start_line: 10, body: "handle null" }],
      });
      expect(rev.comment_count).toBe(1);

      const commitMsg = await client.generateCommitMessage({ cwd: "/work/repo", language: "zh-CN" });
      expect(commitMsg.message).toBe("feat(auth): reject empty tokens");
      expect(commitMsg.usedAi).toBe(true);

      // Wait a tick for the streamed event on channel 7
      await new Promise((r) => setTimeout(r, 30));
      expect(receivedEvents.some((e) => e.kind === "checkpoint" && e.address === "a1")).toBe(true);
    } finally {
      client.dispose();
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
