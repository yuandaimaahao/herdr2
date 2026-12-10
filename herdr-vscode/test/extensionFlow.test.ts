import { describe, expect, mock, test } from "bun:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { execFileSync } from "node:child_process";

// Lightweight mock of the `vscode` API surface so extension.ts, treeView.ts,
// diffCommands.ts, reviewController.ts, aiCommit.ts, and uriHandler.ts run end-to-end under `bun test`.
const registeredCommands = new Map<string, (...args: any[]) => any>();
const executedCommands: Array<{ cmd: string; args: any[] }> = [];
let registeredUriHandler: { handleUri(uri: any): Promise<void> } | null = null;
let registeredContentProvider: { provideTextDocumentContent(uri: any): Promise<string> } | null = null;
let lastTreeProvider: any = null;
let gitInputBox = { value: "" };
let quickPickQueue: any[] = [];
let quickPickCalls = 0;
let inputBoxQueue: Array<string | undefined> = [];
let warningQueue: Array<string | undefined> = [];

class MockEventEmitter<T> {
  private listeners: Array<(e: T) => void> = [];
  public readonly event = (fn: (e: T) => void) => {
    this.listeners.push(fn);
    return { dispose: () => {} };
  };
  public fire(data?: T): void {
    for (const fn of this.listeners) {
      fn(data as T);
    }
  }
}

class MockUri {
  constructor(
    public readonly scheme: string,
    public readonly fsPath: string,
    public readonly path: string,
    public readonly query: string = "",
  ) {}
  static file(p: string) {
    return new MockUri("file", p, p, "");
  }
  static parse(raw: string) {
    const u = new URL(raw);
    return new MockUri(u.protocol.replace(/:$/, ""), u.pathname, u.pathname, u.search.replace(/^\?/, ""));
  }
  static from(c: { scheme: string; path?: string; query?: string }) {
    return new MockUri(c.scheme, c.path ?? "", c.path ?? "", c.query ?? "");
  }
}

class MockPosition {
  constructor(public readonly line: number, public readonly character: number) {}
}

class MockRange {
  public readonly start: MockPosition;
  public readonly end: MockPosition;
  constructor(a: number | MockPosition, b: number | MockPosition, c?: number, d?: number) {
    if (typeof a === "number" && typeof b === "number") {
      this.start = new MockPosition(a, b);
      this.end = new MockPosition(c ?? a, d ?? b);
    } else {
      this.start = a as MockPosition;
      this.end = b as MockPosition;
    }
  }
}

let mockWorkspaceFolder = "";

mock.module("vscode", () => ({
  env: {
    language: "zh-CN",
    clipboard: { writeText: async () => {} },
  },
  Uri: MockUri,
  Position: MockPosition,
  Range: MockRange,
  EventEmitter: MockEventEmitter,
  ThemeIcon: class {
    static File = { id: "file" };
    constructor(public id: string, public color?: any) {}
  },
  ThemeColor: class {
    constructor(public id: string) {}
  },
  MarkdownString: class {
    constructor(public value: string = "") {}
    appendMarkdown(s: string) {
      this.value += s;
    }
  },
  TreeItemCollapsibleState: { None: 0, Collapsed: 1, Expanded: 2 },
  TreeItem: class {
    public description?: string;
    public tooltip?: any;
    public iconPath?: any;
    public contextValue?: string;
    public command?: any;
    public resourceUri?: any;
    constructor(public label: string, public collapsibleState: number = 0) {}
  },
  StatusBarAlignment: { Left: 1, Right: 2 },
  ProgressLocation: { SourceControl: 1, Window: 10, Notification: 15 },
  CommentMode: { Editing: 0, Preview: 1 },
  CommentThreadCollapsibleState: { Collapsed: 0, Expanded: 1 },
  workspace: {
    get workspaceFolders() {
      return mockWorkspaceFolder ? [{ uri: MockUri.file(mockWorkspaceFolder) }] : [];
    },
    getConfiguration: () => ({
      get: (_k: string, def?: any) => def,
    }),
    registerTextDocumentContentProvider: (_scheme: string, provider: any) => {
      registeredContentProvider = provider;
      return { dispose: () => {} };
    },
    onDidChangeConfiguration: () => ({ dispose: () => {} }),
    onDidChangeWorkspaceFolders: () => ({ dispose: () => {} }),
    openTextDocument: async (uri: any) => ({ uri, lineCount: 10 }),
    asRelativePath: (u: any) => String(u.fsPath || u),
  },
  window: {
    createTreeView: (_id: string, opts: any) => {
      lastTreeProvider = opts.treeDataProvider;
      return { dispose: () => {} };
    },
    createStatusBarItem: () => ({
      text: "",
      tooltip: "",
      command: "",
      show() {},
      hide() {},
      dispose() {},
    }),
    registerUriHandler: (handler: any) => {
      registeredUriHandler = handler;
      return { dispose: () => {} };
    },
    showQuickPick: async (items: any[]) => {
      quickPickCalls += 1;
      const next = quickPickQueue.shift();
      if (typeof next === "function") return next(items);
      return next ?? items[0];
    },
    showInputBox: async () => inputBoxQueue.shift(),
    showInformationMessage: async () => undefined,
    showWarningMessage: async () => warningQueue.shift(),
    showErrorMessage: async () => undefined,
    showTextDocument: async () => ({}),
    withProgress: async (_opts: any, task: () => Promise<any>) => task(),
  },
  commands: {
    registerCommand: (cmd: string, cb: (...args: any[]) => any) => {
      registeredCommands.set(cmd, cb);
      return { dispose: () => {} };
    },
    executeCommand: async (cmd: string, ...args: any[]) => {
      executedCommands.push({ cmd, args });
      const handler = registeredCommands.get(cmd);
      if (handler) return handler(...args);
      return undefined;
    },
  },
  comments: {
    createCommentController: (_id: string, _label: string) => ({
      options: {},
      commentingRangeProvider: null,
      dispose() {},
    }),
  },
  extensions: {
    getExtension: (id: string) => {
      if (id === "vscode.git") {
        return {
          isActive: true,
          exports: {
            getAPI: () => ({
              repositories: [{ rootUri: MockUri.file(mockWorkspaceFolder), inputBox: gitInputBox }],
            }),
          },
        };
      }
      return undefined;
    },
  },
}));

describe("Herdr2 VS Code extension end-to-end workflow", () => {
  test("activates commands, renders timeline + bisect + pair + review drafts, sends grounded review, generates AI commit, and handles deep-link URI", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "herdr2-ext-e2e-"));
    mockWorkspaceFolder = tmp;
    execFileSync("git", ["init"], { cwd: tmp });
    execFileSync("git", ["config", "user.name", "Test"], { cwd: tmp });
    execFileSync("git", ["config", "user.email", "test@local"], { cwd: tmp });
    const srcFile = path.join(tmp, "src", "service.ts");
    fs.mkdirSync(path.dirname(srcFile), { recursive: true });
    fs.writeFileSync(srcFile, "export const limit = 10;\n");
    execFileSync("git", ["add", "."], { cwd: tmp });
    execFileSync("git", ["commit", "-m", "base"], { cwd: tmp });
    const baseOid = execFileSync("git", ["rev-parse", "HEAD"], { cwd: tmp }).toString().trim();

    fs.writeFileSync(srcFile, "export const limit = 25;\n");
    execFileSync("git", ["add", "."], { cwd: tmp });
    const tree1 = execFileSync("git", ["write-tree"], { cwd: tmp }).toString().trim();
    const oid1 = execFileSync("git", ["commit-tree", tree1, "-p", baseOid, "-m", "t1"], { cwd: tmp }).toString().trim();
    const ref1 = "refs/herdr2/checkpoints/s/a1/1";
    execFileSync("git", ["update-ref", ref1, oid1], { cwd: tmp });
    execFileSync("git", ["reset", "HEAD"], { cwd: tmp });

    const receivedRpcs: Array<{ method: string; params: any }> = [];
    const mockServer = path.join(tmp, "server.mjs");
    fs.writeFileSync(
      mockServer,
      `
import { Buffer } from "node:buffer";
import * as fs from "node:fs";
const repo = ${JSON.stringify(tmp)};
const baseOid = ${JSON.stringify(baseOid)};
const ref1 = ${JSON.stringify(ref1)};
const oid1 = ${JSON.stringify(oid1)};

function frame(ch, kind, body) {
  const b = Buffer.from(body, "utf8");
  const out = Buffer.allocUnsafe(9 + b.length);
  out.writeUInt32LE(ch, 0);
  out.writeUInt8(kind, 4);
  out.writeUInt32LE(b.length, 5);
  b.copy(out, 9);
  return out;
}

let framed = false;
let buf = Buffer.alloc(0);
process.stdin.on("data", (c) => {
  buf = Buffer.concat([buf, c]);
  if (!framed) {
    const nl = buf.indexOf(10);
    if (nl < 0) return;
    const req = JSON.parse(buf.subarray(0, nl).toString());
    buf = buf.subarray(nl + 1);
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { framed: true } }) + "\\n");
    framed = true;
  }
  while (buf.length >= 9) {
    const ch = buf.readUInt32LE(0);
    const len = buf.readUInt32LE(5);
    if (buf.length < 9 + len) break;
    const body = buf.subarray(9, 9 + len).toString();
    buf = buf.subarray(9 + len);
    if (ch !== 0) continue;
    const req = JSON.parse(body);
    let result = {};
    if (req.method === "events.subscribe") {
      result = { seq: 1, channel: 2, agents: [], terminals: [] };
    } else if (req.method === "agent.list") {
      result = {
        agents: [
          { address: "a1", name: "codex-lead", cwd: repo, turn: 1, status: { state: "idle" } },
          { address: "a3", name: "claude-helper", cwd: "/tmp/other-workspace", turn: 1, status: { state: "idle" } },
        ],
      };
    } else if (req.method === "terminal.list") {
      result = { terminals: [] };
    } else if (req.method === "checkpoint.list") {
      result = {
        target: "a1",
        repo_root: repo,
        isolation: { level: "isolated_worktree" },
        checkpoints: [{
          turn: 1,
          ref_name: ref1,
          commit_oid: oid1,
          prompt: "Raise rate limit to 25",
          label: "上调限流阈值至 25",
          label_source: "ai",
          files: [{ path: "src/service.ts", status: "M", added: 1, deleted: 1 }],
          ts_ms: Date.now(),
        }],
      };
    } else if (req.method === "checkpoint.diff") {
      result = {
        from_turn: 0,
        to_turn: 1,
        from_ref: baseOid,
        to_ref: ref1,
        files: [{ path: "src/service.ts", status: "M", added: 1, deleted: 1 }],
        patch: "diff --git a/src/service.ts b/src/service.ts\\n--- a/src/service.ts\\n+++ b/src/service.ts\\n@@ -1,1 +1,1 @@\\n-export const limit = 10;\\n+export const limit = 25;\\n",
        truncated: false,
      };
    } else if (req.method === "pair.get") {
      result = {
        mainAddr: "a1",
        bound: true,
        binding: {
          mainAddr: "a1",
          subAddr: "a2",
          recentDispatches: [{ dispatchId: "d1", title: "Update limit", status: "done", files: [{ path: "src/service.ts", added: 1, deleted: 1 }] }],
        },
      };
    } else if (req.method === "checkpoint.bisect") {
      result = {
        target: "a1",
        suspectTurn: 1,
        recommendedRollbackTurn: 0,
        confidence: 0.92,
        reason: "T1 changed limit from 10 to 25",
        evidenceFiles: ["src/service.ts"],
        analyzedTurns: [1],
        fromCache: false,
      };
    } else if (req.method === "agent.review") {
      fs.writeFileSync(${JSON.stringify(path.join(tmp, "last-review.json"))}, JSON.stringify(req.params));
      result = { target: req.params.target, target_kind: "agent", comment_count: req.params.comments.length, file_count: 1, turn: 1, inbox_len: 1 };
    } else if (req.method === "ai.commit_message") {
      result = { message: "feat(service): bump default rate limit to 25", usedAi: true };
    }
    process.stdout.write(frame(0, 0, JSON.stringify({ jsonrpc: "2.0", id: req.id, result })));
  }
});
`,
    );

    // Point H2Client via a thin wrapper script executable
    const h2Shim = path.join(tmp, "h2-shim");
    fs.writeFileSync(h2Shim, `#!/usr/bin/env bash\nexec "${process.execPath}" "${mockServer}" "$@"\n`, { mode: 0o755 });

    const vscodeMod = await import("vscode");
    (vscodeMod.workspace as any).getConfiguration = () => ({
      get: (k: string, def?: any) => (k === "h2Path" ? h2Shim : def),
    });

    const ext = await import("../src/extension");
    const subscriptions: Array<{ dispose(): void }> = [];
    ext.activate({ subscriptions } as any);

    await registeredCommands.get("herdr2.refresh")!();

    // 1. Verify TreeView renders Target Header, T0, T1, and Pair Dispatches
    const roots = await lastTreeProvider.getChildren();
    expect(roots.some((n: any) => n.kind === "targetHeader" && n.candidate?.address === "a1")).toBe(true);
    expect(roots.some((n: any) => n.kind === "turn" && n.meta.turn === 0)).toBe(true);
    const t1Node = roots.find((n: any) => n.kind === "turn" && n.meta.turn === 1);
    expect(t1Node).toBeDefined();
    expect(roots.some((n: any) => n.kind === "pairGroup")).toBe(true);

    const t1Children = await lastTreeProvider.getChildren(t1Node);
    expect(t1Children).toHaveLength(1);
    expect(t1Children[0].stat.path).toBe("src/service.ts");

    // 2. Verify deep-link URI opens Turn 1 diff and virtual content provider reads hidden Git blob
    executedCommands.length = 0;
    await registeredUriHandler!.handleUri(MockUri.parse("vscode://herdr2.herdr2-vscode/open?target=a1&turn=1"));
    const diffCall = executedCommands.find((c) => c.cmd === "vscode.diff");
    expect(diffCall).toBeDefined();
    const [leftUri, rightUri] = diffCall!.args;
    expect(await registeredContentProvider!.provideTextDocumentContent(leftUri)).toBe("export const limit = 10;\n");
    expect(await registeredContentProvider!.provideTextDocumentContent(rightUri)).toBe("export const limit = 25;\n");

    // 3. Verify line-level review comment on rightUri grounds hunk_header + snippet and delivers via agent.review
    const fakeThread: any = {
      uri: rightUri,
      range: new MockRange(0, 0, 0, 10),
      comments: [],
      canReply: true,
      collapsibleState: 0,
      label: "",
      dispose() {},
    };
    await registeredCommands.get("herdr2.addReviewComment")!({ thread: fakeThread, text: "Make limit configurable via env" });
    await registeredCommands.get("herdr2.sendAllReviews")!();

    const sentReview = JSON.parse(fs.readFileSync(path.join(tmp, "last-review.json"), "utf8"));
    expect(sentReview.target).toBe("a1");
    expect(sentReview.source).toBe("checkpoints");
    expect(sentReview.checkpoint_turn).toBe(1);
    expect(sentReview.comments[0].path).toBe("src/service.ts");
    expect(sentReview.comments[0].hunk_header).toContain("@@ -1,1 +1,1 @@");
    expect(sentReview.comments[0].snippet).toContain("+export const limit = 25;");

    // 3b. Verify sending defaults directly to the selected live Agent without prompting QuickPick,
    //     sendThreadReview sends only the selected thread, and switching target via selectTarget redirects subsequent sends
    quickPickCalls = 0;
    const mkThread = (line: number): any => ({
      uri: rightUri,
      range: new MockRange(line, 0, line, 10),
      comments: [],
      canReply: true,
      collapsibleState: 0,
      label: "",
      disposed: false,
      dispose() {
        this.disposed = true;
      },
    });
    const tA = mkThread(0);
    const tB = mkThread(0);
    const tC = mkThread(0);
    await registeredCommands.get("herdr2.addReviewComment")!({ thread: tA, text: "Note A only" });
    await registeredCommands.get("herdr2.addReviewComment")!({ thread: tB, text: "Note B stays" });
    await registeredCommands.get("herdr2.sendThreadReview")!(tA);
    expect(quickPickCalls).toBe(0);
    const sentSingle = JSON.parse(fs.readFileSync(path.join(tmp, "last-review.json"), "utf8"));
    expect(sentSingle.target).toBe("a1");
    expect(sentSingle.comments).toHaveLength(1);
    expect(sentSingle.comments[0].body).toBe("Note A only");
    expect(tA.disposed).toBe(true);
    expect(tB.disposed).toBe(false);

    // Switch target Agent via herdr2.selectTarget -> a3, then send all without another prompt
    quickPickQueue.push((items: any[]) => items.find((it) => it.address === "a3"));
    await registeredCommands.get("herdr2.selectTarget")!();
    expect(quickPickCalls).toBe(1);

    inputBoxQueue.push(""); // skip optional overall note when sending 2 notes
    await registeredCommands.get("herdr2.sendAllReviewsFromReply")!({ thread: tC, text: "Note C with B" });
    expect(quickPickCalls).toBe(1); // no re-prompt on send after target was selected
    const sentAll = JSON.parse(fs.readFileSync(path.join(tmp, "last-review.json"), "utf8"));
    expect(sentAll.target).toBe("a3");
    expect(sentAll.comments).toHaveLength(2);
    expect(sentAll.comments.map((c: any) => c.body)).toEqual(["Note B stays", "Note C with B"]);
    expect(tB.disposed).toBe(true);
    expect(tC.disposed).toBe(true);

    // Restore a1 as selected target for subsequent bisect assertions
    quickPickQueue.push((items: any[]) => items.find((it) => it.address === "a1"));
    await registeredCommands.get("herdr2.selectTarget")!();

    // 4. Verify Core AI commit message populates VS Code SCM inputBox
    gitInputBox.value = "";
    await registeredCommands.get("herdr2.generateCommitMessage")!();
    expect(gitInputBox.value).toBe("feat(service): bump default rate limit to 25");

    // 5. Verify AI Bisect highlights suspect turn in TreeView
    inputBoxQueue.push("Why did rate limit change?");
    await registeredCommands.get("herdr2.bisect")!();
    const rootsAfterBisect = await lastTreeProvider.getChildren();
    expect(rootsAfterBisect.some((n: any) => n.kind === "bisectBanner" && n.result.suspectTurn === 1)).toBe(true);

    for (const d of subscriptions) {
      d.dispose();
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  test("only shows deleteReviewThread title trash icon when thread is non-empty and exposes send-current/send-all buttons", () => {
    const pkg = JSON.parse(fs.readFileSync(path.resolve(__dirname, "../package.json"), "utf8"));
    const titleMenus: Array<{ command: string; when?: string }> = pkg.contributes?.menus?.["comments/commentThread/title"] ?? [];
    for (const cmd of ["herdr2.sendThreadReview", "herdr2.sendAllReviews", "herdr2.deleteReviewThread"]) {
      const entry = titleMenus.find((m) => m.command === cmd);
      expect(entry).toBeDefined();
      expect(entry?.when).toContain("commentController == herdr2-review");
      expect(entry?.when).toContain("!commentThreadIsEmpty");
    }

    const selectEntry = titleMenus.find((m) => m.command === "herdr2.selectTarget");
    expect(selectEntry).toBeDefined();
    expect(selectEntry?.when).toBe("commentController == herdr2-review");

    const contextMenus: Array<{ command: string; when?: string }> = pkg.contributes?.menus?.["comments/commentThread/context"] ?? [];
    for (const cmd of ["herdr2.addReviewComment", "herdr2.sendSingleCommentNow", "herdr2.sendAllReviewsFromReply"]) {
      const entry = contextMenus.find((m) => m.command === cmd && m.when?.includes("commentThreadIsEmpty"));
      expect(entry).toBeDefined();
    }
  });
});
