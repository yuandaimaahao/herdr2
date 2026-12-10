import { ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  CheckpointBisectResult,
  CheckpointCaptureResult,
  CheckpointDiff,
  CheckpointListResult,
  CheckpointRollbackParams,
  CheckpointRollbackResult,
  CommitMessageParams,
  CommitMessageResult,
  H2TargetRecord,
  PairDiffResult,
  PairGetResult,
  PairRollbackResult,
  ReviewParams,
  ReviewResult,
  SubscribeResult,
} from "./types";
import {
  CREDIT_REPLENISH_THRESHOLD,
  FrameDecoder,
  KIND_CLOSE,
  KIND_DATA,
  NdjsonLineSplitter,
  encodeCreditFrame,
  encodeFrame,
} from "./wire";

export class H2RpcError extends Error {
  public readonly code: number | string;
  public readonly hint?: string;

  constructor(message: string, code: number | string = -1, hint?: string) {
    super(hint ? `${message} (${hint})` : message);
    this.name = "H2RpcError";
    this.code = code;
    this.hint = hint;
  }
}

export interface H2ClientOptions {
  h2Path?: string;
  session?: string;
  connectArgs?: string[];
  env?: NodeJS.ProcessEnv;
}

interface PendingRpc {
  method: string;
  resolve: (value: any) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout;
}

export function discoverH2Binary(configuredPath?: string): string {
  const explicit = configuredPath?.trim();
  if (explicit) {
    return explicit;
  }
  const home = os.homedir();
  const isWin = process.platform === "win32";
  const candidates = isWin
    ? [
        path.join(process.env.LOCALAPPDATA || path.join(home, "AppData", "Local"), "Programs", "h2", "h2.exe"),
        path.join(home, ".local", "bin", "h2.exe"),
        path.join(home, ".cargo", "bin", "h2.exe"),
      ]
    : [
        path.join(home, ".local", "bin", "h2"),
        path.join(home, ".cargo", "bin", "h2"),
        "/usr/local/bin/h2",
        "/opt/homebrew/bin/h2",
      ];

  for (const cand of candidates) {
    try {
      if (fs.existsSync(cand) && fs.statSync(cand).isFile()) {
        return cand;
      }
    } catch {
      // ignore inaccessible paths
    }
  }
  return isWin ? "h2.exe" : "h2";
}

/**
 * Persistent framed JSON-RPC 2.0 + `events.subscribe` client over `h2 connect`.
 */
export class H2Client extends EventEmitter {
  private opts: H2ClientOptions;
  private proc: ChildProcessWithoutNullStreams | null = null;
  private connectPromise: Promise<void> | null = null;
  private disposed = false;
  private framed = false;
  private nextId = 1;
  private pending = new Map<number, PendingRpc>();
  private decoder = new FrameDecoder();
  private eventChannel: number | null = null;
  private eventSplitter = new NdjsonLineSplitter();
  private unackedEventBytes = 0;
  private reconnectTimer: NodeJS.Timeout | null = null;
  private reconnectDelayMs = 400;

  constructor(opts: H2ClientOptions = {}) {
    super();
    this.opts = opts;
  }

  public updateOptions(opts: H2ClientOptions): void {
    const changed = opts.h2Path !== this.opts.h2Path || opts.session !== this.opts.session;
    this.opts = opts;
    if (changed && this.proc) {
      this.resetConnection(new Error("H2 client configuration changed"));
    }
  }

  public isConnected(): boolean {
    return Boolean(this.proc && this.framed && !this.disposed);
  }

  public dispose(): void {
    this.disposed = true;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.resetConnection(new Error("H2Client disposed"));
  }

  public async ensureConnected(): Promise<void> {
    if (this.disposed) {
      throw new Error("H2Client is disposed");
    }
    if (this.proc && this.framed) {
      return;
    }
    if (this.connectPromise) {
      return this.connectPromise;
    }
    this.connectPromise = this.dialAndSubscribe().finally(() => {
      this.connectPromise = null;
    });
    return this.connectPromise;
  }

  private async dialAndSubscribe(): Promise<void> {
    const bin = discoverH2Binary(this.opts.h2Path);
    const args = this.opts.connectArgs ?? ["connect"];
    const env: NodeJS.ProcessEnv = { ...process.env, ...this.opts.env };
    if (this.opts.session?.trim()) {
      env.H2_SESSION = this.opts.session.trim();
    }

    const child = spawn(bin, args, {
      stdio: ["pipe", "pipe", "pipe"],
      env,
      windowsHide: true,
    });

    this.proc = child;
    this.framed = false;
    this.decoder.reset();
    this.eventSplitter.reset();
    this.eventChannel = null;
    this.unackedEventBytes = 0;

    let stderrTail = "";
    child.stderr.on("data", (chunk: Buffer) => {
      stderrTail = (stderrTail + chunk.toString("utf8")).slice(-2048);
    });

    await new Promise<void>((resolve, reject) => {
      let handshakeBuffer: Buffer = Buffer.alloc(0);
      let settled = false;
      const timer = setTimeout(() => {
        if (!settled) {
          settled = true;
          cleanup();
          reject(new Error(`Timed out waiting for h2 connect hello handshake (${bin})`));
        }
      }, 10000);

      const onError = (err: Error) => {
        if (!settled) {
          settled = true;
          cleanup();
          reject(new Error(`Failed to start ${bin}: ${err.message}`));
        }
      };

      const onClose = (code: number | null) => {
        if (!settled) {
          settled = true;
          cleanup();
          const detail = stderrTail.trim() || `exit code ${code ?? "unknown"}`;
          reject(new Error(`h2 connect exited before handshake: ${detail}`));
        }
      };

      const onData = (chunk: Buffer) => {
        handshakeBuffer = handshakeBuffer.length === 0 ? chunk : Buffer.concat([handshakeBuffer, chunk]);
        const nl = handshakeBuffer.indexOf(0x0a); // '\n'
        if (nl < 0) {
          return;
        }
        const lineStr = handshakeBuffer.subarray(0, nl).toString("utf8").trim();
        const remainder = handshakeBuffer.subarray(nl + 1);
        settled = true;
        cleanup();

        try {
          const reply = JSON.parse(lineStr);
          if (reply.error) {
            reject(new H2RpcError(reply.error.message || "hello failed", reply.error.code, reply.error.data?.hint || reply.error.hint));
            return;
          }
          if (!reply.result?.framed) {
            reject(new Error("h2 core did not accept framed mode"));
            return;
          }
          this.framed = true;
          this.attachFramedListeners(child);
          if (remainder.length > 0) {
            this.handleFramedChunk(remainder);
          }
          resolve();
        } catch (e) {
          reject(new Error(`Invalid hello response from h2 connect: ${String(e)}`));
        }
      };

      const cleanup = () => {
        clearTimeout(timer);
        child.off("error", onError);
        child.off("close", onClose);
        child.stdout.off("data", onData);
      };

      child.on("error", onError);
      child.on("close", onClose);
      child.stdout.on("data", onData);

      const helloReq = JSON.stringify({
        jsonrpc: "2.0",
        id: 0,
        method: "hello",
        params: { framed: true },
      }) + "\n";
      child.stdin.write(helloReq);
    });

    this.reconnectDelayMs = 400;

    // Subscribe to real-time agent/terminal/checkpoint events on a dedicated channel.
    // Note: `this.eventChannel` is bound synchronously inside `handleControlPayload`
    // as soon as the `events.subscribe` reply frame arrives so coalesced event
    // frames in the same stdout chunk are never dropped.
    try {
      const sub = await this.call<SubscribeResult>("events.subscribe", {});
      this.emit("connected", sub);
    } catch (err) {
      this.emit("connected", { seq: 0, agents: [], terminals: [] });
      this.emit("warn", err);
    }
  }

  private attachFramedListeners(child: ChildProcessWithoutNullStreams): void {
    child.stdout.on("data", (chunk: Buffer) => {
      try {
        this.handleFramedChunk(chunk);
      } catch (err) {
        this.resetConnection(err instanceof Error ? err : new Error(String(err)));
        this.scheduleReconnect();
      }
    });

    const onDisconnect = (reason?: Error) => {
      if (this.proc !== child) {
        return;
      }
      this.resetConnection(reason ?? new Error("h2 connect stream closed"));
      this.scheduleReconnect();
    };

    child.on("error", (err) => onDisconnect(err));
    child.on("close", () => onDisconnect(new Error("h2 connect process closed")));
  }

  private handleFramedChunk(chunk: Buffer): void {
    const frames = this.decoder.push(chunk);
    for (const frame of frames) {
      if (frame.channel === 0 && frame.kind === KIND_DATA) {
        this.handleControlPayload(frame.payload);
      } else if (this.eventChannel !== null && frame.channel === this.eventChannel) {
        if (frame.kind === KIND_DATA) {
          this.unackedEventBytes += frame.payload.length;
          if (this.unackedEventBytes >= CREDIT_REPLENISH_THRESHOLD && this.proc && this.framed) {
            const credit = encodeCreditFrame(this.eventChannel, this.unackedEventBytes);
            this.unackedEventBytes = 0;
            this.proc.stdin.write(credit);
          }
          const lines = this.eventSplitter.push(frame.payload);
          for (const line of lines) {
            try {
              const msg = JSON.parse(line);
              this.emit("event", msg.params ?? msg);
            } catch {
              // ignore malformed event line
            }
          }
        } else if (frame.kind === KIND_CLOSE) {
          this.eventChannel = null;
        }
      }
    }
  }

  private handleControlPayload(payload: Buffer): void {
    const text = payload.toString("utf8").trim();
    if (!text) {
      return;
    }
    let msg: any;
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    if (typeof msg.id === "number") {
      const entry = this.pending.get(msg.id);
      if (!entry) {
        return;
      }
      this.pending.delete(msg.id);
      clearTimeout(entry.timer);
      if (msg.error) {
        entry.reject(
          new H2RpcError(
            msg.error.message || `${entry.method} failed`,
            msg.error.code,
            msg.error.data?.hint || msg.error.hint,
          ),
        );
      } else {
        if (entry.method === "events.subscribe" && typeof msg.result?.channel === "number") {
          this.eventChannel = msg.result.channel;
        }
        entry.resolve(msg.result);
      }
    }
  }

  private resetConnection(err: Error): void {
    const old = this.proc;
    this.proc = null;
    this.framed = false;
    this.eventChannel = null;
    this.decoder.reset();
    this.eventSplitter.reset();
    if (old) {
      old.removeAllListeners();
      old.stdout.removeAllListeners();
      old.stderr.removeAllListeners();
      try {
        old.stdin.end();
        old.kill();
      } catch {
        // ignore
      }
    }
    for (const [, p] of this.pending) {
      clearTimeout(p.timer);
      p.reject(err);
    }
    this.pending.clear();
    this.emit("disconnected", err);
  }

  private scheduleReconnect(): void {
    if (this.disposed || this.reconnectTimer) {
      return;
    }
    const wait = this.reconnectDelayMs;
    this.reconnectDelayMs = Math.min(5000, Math.round(this.reconnectDelayMs * 1.8));
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (!this.disposed) {
        this.ensureConnected().catch(() => {
          this.scheduleReconnect();
        });
      }
    }, wait);
  }

  public async call<T = any>(method: string, params: Record<string, unknown> = {}, timeoutMs = 20000): Promise<T> {
    await this.ensureConnected();
    if (!this.proc || !this.framed) {
      throw new Error("Not connected to h2 core");
    }
    const id = this.nextId++;
    const reqPayload = JSON.stringify({
      jsonrpc: "2.0",
      id,
      method,
      params,
    });
    const frame = encodeFrame(0, KIND_DATA, reqPayload);

    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`RPC ${method} timed out after ${timeoutMs}ms`));
      }, timeoutMs);
      this.pending.set(id, { method, resolve, reject, timer });
      this.proc!.stdin.write(frame, (err) => {
        if (err) {
          this.pending.delete(id);
          clearTimeout(timer);
          reject(err);
        }
      });
    });
  }

  // Typed domain helpers matching `herdr-core/schema/h2.openrpc.json`

  public async listAgents(all = true): Promise<H2TargetRecord[]> {
    const res = await this.call<{ agents?: H2TargetRecord[] }>("agent.list", { all });
    return Array.isArray(res?.agents) ? res.agents : [];
  }

  public async listTerminals(all = true): Promise<H2TargetRecord[]> {
    const res = await this.call<{ terminals?: H2TargetRecord[] }>("terminal.list", { all });
    return Array.isArray(res?.terminals) ? res.terminals : [];
  }

  public async checkpointList(target: string): Promise<CheckpointListResult> {
    return this.call<CheckpointListResult>("checkpoint.list", { target });
  }

  public async checkpointCapture(target: string, label?: string): Promise<CheckpointCaptureResult> {
    const params: Record<string, unknown> = { target };
    if (label && label.trim()) {
      params.label = label.trim();
    }
    return this.call<CheckpointCaptureResult>("checkpoint.capture", params);
  }

  public async checkpointDiff(target: string, opts: { from?: number; to?: number } = {}): Promise<CheckpointDiff> {
    const params: Record<string, unknown> = { target };
    if (typeof opts.from === "number") {
      params.from = opts.from;
    }
    if (typeof opts.to === "number") {
      params.to = opts.to;
    }
    return this.call<CheckpointDiff>("checkpoint.diff", params, 30000);
  }

  public async checkpointRollback(params: CheckpointRollbackParams): Promise<CheckpointRollbackResult> {
    return this.call<CheckpointRollbackResult>(
      "checkpoint.rollback",
      {
        target: params.target,
        to: params.to,
        restore_files: params.restore_files,
        confirm: Boolean(params.confirm),
      },
      90000,
    );
  }

  public async checkpointBisect(target: string, query: string, language?: string): Promise<CheckpointBisectResult> {
    return this.call<CheckpointBisectResult>(
      "checkpoint.bisect",
      {
        target,
        query,
        ...(language ? { language } : {}),
      },
      30000,
    );
  }

  public async sendReview(params: ReviewParams): Promise<ReviewResult> {
    return this.call<ReviewResult>("agent.review", params as unknown as Record<string, unknown>, 25000);
  }

  public async generateCommitMessage(params: CommitMessageParams): Promise<CommitMessageResult> {
    return this.call<CommitMessageResult>("ai.commit_message", params as unknown as Record<string, unknown>, 20000);
  }

  public async pairGet(main: string): Promise<PairGetResult> {
    return this.call<PairGetResult>("pair.get", { main });
  }

  public async pairDiff(main: string, dispatchId?: string): Promise<PairDiffResult> {
    return this.call<PairDiffResult>("pair.diff", {
      main,
      ...(dispatchId ? { dispatchId } : {}),
    });
  }

  public async pairRollback(main: string, dispatchId?: string, force = false): Promise<PairRollbackResult> {
    return this.call<PairRollbackResult>("pair.rollback", {
      main,
      ...(dispatchId ? { dispatchId } : {}),
      force,
    });
  }
}
