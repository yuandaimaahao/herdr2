import { test, expect, beforeEach } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  clearHarnessPairedCache,
  isHarnessRepo,
  pairedCreate,
  pairedStatus,
  pairedSync,
  pairedRemove,
  mergeStatusFromPaired,
  closeDiffInputsFromPaired,
  buildPairedHarnessMergeAddon,
} from "../defaults/shared/harness_paired.js";
import { normalizePath, resolveWorktreeAgents, samePath } from "../defaults/mods/worktree/merge_model.js";

beforeEach(() => {
  clearHarnessPairedCache();
});

test("isHarnessRepo uses pure git cat-file and caches positive/negative results", async () => {
  const calls: Array<{ cmd: string; args: string[]; cwd: string }> = [];
  const execFn = async (cmd: string, args: string[], opts: any) => {
    calls.push({ cmd, args, cwd: opts?.cwd ?? "" });
    if (opts?.cwd === "/work/aosp-harness") return { code: 0, stdout: "", stderr: "" };
    return { code: 128, stdout: "", stderr: "Not a valid object name" };
  };

  expect(await isHarnessRepo("/work/aosp-harness", null, execFn)).toBe(true);
  expect(await isHarnessRepo("/work/aosp-harness", null, execFn)).toBe(true);
  expect(await isHarnessRepo("/work/plain-repo", null, execFn)).toBe(false);
  expect(calls.length).toBe(2);
  expect(calls[0]).toEqual({
    cmd: "git",
    args: ["cat-file", "-e", "HEAD:.herdr2/workspace-provider"],
    cwd: "/work/aosp-harness",
  });
});

test("pairedCreate / pairedStatus / pairedSync / pairedRemove invoke bin/harness with --json", async () => {
  const calls: Array<{ cmd: string; args: string[] }> = [];
  const execFn = async (cmd: string, args: string[]) => {
    calls.push({ cmd, args });
    if (args.includes("paired-create")) {
      return { code: 0, stdout: JSON.stringify({ ok: true, worktree: "/wt/feat-x", branch: "feat-x", aosp_branch: "feat-x" }), stderr: "" };
    }
    if (args.includes("paired-status")) {
      return {
        code: 0,
        stdout: JSON.stringify({
          ok: true,
          synced: true,
          sync_issues: [],
          combined: {
            state: "unmerged",
            dirty_count: 1,
            unmerged_commits: 2,
            total_commits: 2,
            dirty_files: ["M frameworks/base/Foo.java"],
            commits: [{ hash: "abc1234", subject: "frameworks/base: fix sidebar" }],
            diff_files: [{ path: "frameworks/base/Foo.java", stat: "3 ++-" }],
            diff_summary: "1 file changed, 2 insertions(+), 1 deletion(-)",
            parent_branch: "main",
            wt_branch: "feat-x",
          },
        }),
        stderr: "",
      };
    }
    if (args.includes("paired-sync")) {
      return { code: 0, stdout: JSON.stringify({ ok: true, synced: true, added: ["system/sepolicy"] }), stderr: "" };
    }
    if (args.includes("paired-remove")) {
      return { code: 0, stdout: JSON.stringify({ ok: true, removed: true, branch_deleted: true }), stderr: "" };
    }
    return { code: 1, stdout: "", stderr: "unexpected" };
  };

  const created = await pairedCreate("/work/h", "/wt/feat-x", "feat-x", { reuseBranch: false }, null, execFn);
  expect(created.ok).toBe(true);
  expect(calls[0]).toEqual({
    cmd: "/work/h/bin/harness",
    args: ["worktree", "paired-create", "/wt/feat-x", "--branch", "feat-x", "--json"],
  });

  const status = await pairedStatus("/work/h", "/wt/feat-x", null, execFn, { cacheMs: 5000 });
  expect(status.ok).toBe(true);
  expect(mergeStatusFromPaired(status.data)).toEqual({
    state: "unmerged",
    dirtyCount: 1,
    unmergedCommits: 2,
    parentBranch: "main",
    isPairedHarness: true,
    synced: true,
    syncIssues: [],
  });

  const closeInputs = closeDiffInputsFromPaired(status.data);
  expect(closeInputs?.commits).toEqual([{ hash: "abc1234", subject: "frameworks/base: fix sidebar" }]);
  expect(closeInputs?.dirtyFiles).toEqual([{ code: "M", path: "frameworks/base/Foo.java" }]);

  // Cached second status call should not spawn another exec.
  await pairedStatus("/work/h", "/wt/feat-x", null, execFn, { cacheMs: 5000 });
  expect(calls.length).toBe(2);

  const synced = await pairedSync("/work/h", "/wt/feat-x", null, execFn);
  expect(synced.ok).toBe(true);

  const removed = await pairedRemove("/work/h", "/wt/feat-x", { force: true, deleteBranch: true }, null, execFn);
  expect(removed.ok).toBe(true);
  expect(calls.at(-1)).toEqual({
    cmd: "/work/h/bin/harness",
    args: ["worktree", "paired-remove", "/wt/feat-x", "--force", "--delete-branch", "--json"],
  });
});

test("mergeStatusFromPaired marks out-of-sync paired worktree as unmerged", () => {
  const st = mergeStatusFromPaired({
    synced: false,
    sync_issues: ["新增子仓尚未同步：system/sepolicy"],
    combined: { state: "merged", dirty_count: 0, unmerged_commits: 0, parent_branch: "main" },
  });
  expect(st?.state).toBe("unmerged");
  expect(st?.synced).toBe(false);
  expect(st?.syncIssues).toEqual(["新增子仓尚未同步：system/sepolicy"]);
});

test("buildPairedHarnessMergeAddon outputs bilingual paired-merge instructions", () => {
  const zh = buildPairedHarnessMergeAddon({
    mainFolder: "/work/h",
    worktreeFolder: "/wt/feat-x",
    cleanupAfterMerge: true,
    isZh: true,
  });
  expect(zh).toContain("paired-merge");
  expect(zh).toContain("paired-remove");
  expect(zh).toContain("--cleanup --delete-branch");

  const en = buildPairedHarnessMergeAddon({
    mainFolder: "/work/h",
    worktreeFolder: "/wt/feat-x",
    cleanupAfterMerge: false,
    isZh: false,
  });
  expect(en).toContain("paired-status");
  expect(en).toContain("paired-merge");
  expect(en).not.toContain("--cleanup");
});

test("Worktree dialog delegates create and remove to paired Harness helpers", async () => {
  const source = (await readFile(new URL("../defaults/mods/worktree/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace("export default class Worktree", "class Worktree");

  const executed: Array<{ command: string; args: string[] }> = [];
  const launched: Array<[string, any]> = [];
  let branchExists = false;
  const execMock = async (command: string, args: string[], opts: any) => {
    executed.push({ command, args });
    if (command === "git" && args[0] === "cat-file") return { code: 0, stdout: "", stderr: "" };
    if (command === "git" && args[0] === "show-ref") return { code: branchExists ? 0 : 1, stdout: "", stderr: "" };
    if (command === "/work/h/bin/harness" && args[1] === "paired-create") {
      return { code: 0, stdout: JSON.stringify({ ok: true, worktree: args[2], branch: "feat-demo" }), stderr: "" };
    }
    if (command === "/work/h/bin/harness" && args[1] === "paired-remove") {
      return { code: 0, stdout: JSON.stringify({ ok: true, removed: true, branch_deleted: true }), stderr: "" };
    }
    if (command === "git" && args.includes("status")) return { code: 0, stdout: "", stderr: "" };
    if (command === "git" && args[0] === "rev-parse") return { code: 0, stdout: `${opts.cwd}/.git`, stderr: "" };
    if (command === "git" && args[0] === "symbolic-ref") return { code: 0, stdout: "feat-demo", stderr: "" };
    if (command === "git" && args[0] === "merge-base") return { code: 0, stdout: "", stderr: "" };
    return { code: 0, stdout: "", stderr: "" };
  };

  const globals: Record<string, any> = {
    View: class {},
    div: () => ({}),
    v_flex: () => ({}),
    h_flex: () => ({}),
    Input: { new: () => ({}) },
    InputState: { new: () => ({ on() {}, focus() {}, value: () => "", set_value() {} }) },
    Scrollbar: { vertical: () => ({}) },
    theme: () => ({}),
    home: () => "/home/u",
    appHome: () => "/app",
    readTextFile: async () => null,
    settings: () => ({ language: "zh" }),
    spaces: () => [],
    panes: () => [],
    agents: () => [],
    terminals: () => [],
    shared: () => null,
    normalizePath,
    resolveWorktreeAgents,
    samePath,
    isHarnessRepo,
    pairedCreate,
    pairedStatus,
    pairedRemove,
    git: async (cwd: string, args: string[], on: any) => {
      const r = await execMock("git", args, { cwd, on });
      return { ok: r.code === 0, out: (r.stdout ?? "").trim(), err: (r.stderr ?? "").trim(), code: r.code };
    },
    currentBranch: async () => "feat-demo",
    isBranchUnmerged: async () => false,
    isManagedWorkerWorktreePath: () => false,
    isWorktreeAlreadyRemoved: () => false,
    repoOf: async () => ({ main: "/work/h", top: "/work/h", name: "h", linked: false }),
    submodules: async () => ({ mods: [], unpushed: [] }),
    h2: async () => ({ code: 0, stdout: "{}", stderr: "" }),
    props: () => ({ overlay: "ov", action: "new" }),
    closeOverlay: () => {},
    run: (cmd: string, args: any) => launched.push([cmd, args]),
    exec: execMock,
  };
  const { Worktree } = new Function(...Object.keys(globals), `${source}; return { Worktree };`)(...Object.values(globals));
  const wt = new Worktree();
  wt.root = "/home/u/.herdr/worktrees";
  wt.on = null;
  wt.text = "feat-demo";
  wt.repo = { main: "/work/h", top: "/work/h", name: "h", linked: false };

  const createErr = await wt.create();
  expect(createErr).toBe("");
  expect(executed.some((e) => e.command === "/work/h/bin/harness" && e.args[1] === "paired-create")).toBe(true);
  expect(launched).toEqual([["space.new", { folder: "/home/u/.herdr/worktrees/h/feat-demo", machine: "", tab: undefined, argv: undefined }]]);

  // Now verify paired remove calls paired-remove and does NOT invoke a separate git branch delete.
  branchExists = true;
  wt.repo = { main: "/work/h", top: "/home/u/.herdr/worktrees/h/feat-demo", name: "h", linked: true };
  wt.isPairedHarness = true;
  wt.dirty = false;
  wt.unpushed = [];
  wt.branch = "feat-demo";
  wt.deleteBranch = true;
  wt.branchUnmerged = false;
  wt.worktreeRemoved = false;
  wt.space = () => null;
  const rmErr = await wt.remove();
  expect(rmErr).toBe("");
  expect(executed.some((e) => e.command === "/work/h/bin/harness" && e.args[1] === "paired-remove")).toBe(true);
  expect(executed.some((e) => e.command === "git" && e.args[0] === "branch")).toBe(false);
});
