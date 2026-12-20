import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  parsePorcelainFiles,
  parseAheadCommits,
  parseDiffStat,
  summarizeChildWorktreeDiff,
  buildMergeAndCloseOverlaySpec,
  closeActionLabel,
} from "../defaults/mods/worktree/close_model.js";
import { resolveWorktreeAgents, normalizePath, samePath, buildWorktreeMergePrompt } from "../defaults/mods/worktree/merge_model.js";
import {
  parsePairWorktreeForPath,
  resolveTempWorktreeContext,
  countUnmergedCherryCommits,
  parseH2ErrorMessage,
  isNotBoundPairError,
  collectTempSubAgents,
  removeManagedWorktreeDir,
} from "../defaults/mods/worktree/temp_close_helpers.js";
import { element, loadStrippedMod, makeStrictCx } from "./test_harness.ts";

const closeDialogSource = (await readFile(new URL("../defaults/mods/worktree/close_dialog.js", import.meta.url), "utf8"))
  .replace(/^import[\s\S]*?from\s+["'][^"']+["'];?\s*\n/gm, "")
  .replace("export class WorktreeCloseController", "class WorktreeCloseController");

const themeStub = () => ({
  popover: "#111", raised: "#1a1a1a", background: "#0d0d0d", border: "#333",
  hover: "#222", selected: "#333", foreground: "#fff", muted: "#aaa",
  dim: "#777", accent: "#3b82f6", input: "#444", danger: "#dc2626", chrome: "#111",
});

async function loadGitHelpers(execImpl: any) {
  return loadStrippedMod(
    "../defaults/mods/worktree/git_helpers.js",
    ["exec", "normalizePath", "samePath"],
    [execImpl, normalizePath, samePath],
    ["git", "isManagedWorkerWorktreePath", "isWorktreeAlreadyRemoved", "repoOf", "submodules"],
  );
}

async function buildCloseController(
  props: any,
  execImpl: any,
  hooks: { ran?: Array<[string, any]>; closed?: () => void; h2Impl?: any; agentsList?: any[]; terminalsList?: any[] } = {},
) {
  const ran = hooks.ran ?? [];
  const gh = await loadGitHelpers(execImpl);
  const WorktreeCloseController = new Function(
    "div", "svg", "v_flex", "h_flex", "run", "exec", "h2", "spaces", "agents", "terminals", "panes",
    "openOverlay", "closeOverlay", "theme", "settings", "checking", "appWindow",
    "normalizePath", "folderBaseName", "parsePorcelainFiles", "parseAheadCommits", "parseDiffStat",
    "summarizeChildWorktreeDiff", "buildMergeAndCloseOverlaySpec", "closeActionLabel", "resolveWorktreeAgents", "samePath",
    "git", "isManagedWorkerWorktreePath", "isWorktreeAlreadyRemoved", "repoOf", "submodules",
    "parsePairWorktreeForPath", "resolveTempWorktreeContext", "countUnmergedCherryCommits",
    "parseH2ErrorMessage", "isNotBoundPairError", "collectTempSubAgents", "removeManagedWorktreeDir",
    `${closeDialogSource}; return WorktreeCloseController;`,
  )(
    element, element, element, element,
    (cmd: string, args: any) => ran.push([cmd, args]),
    execImpl,
    hooks.h2Impl ?? (async (args: string[]) => {
      ran.push([`h2 ${args[0]}`, args]);
      return { code: 0, stdout: "", stderr: "" };
    }),
    () => [],
    () => hooks.agentsList ?? [],
    () => hooks.terminalsList ?? [],
    () => [],
    () => {},
    () => { hooks.closed?.(); },
    themeStub,
    () => ({ language: "zh-CN" }),
    () => false,
    () => ({ height: 800 }),
    normalizePath,
    (p: string) => String(p ?? "").split("/").filter(Boolean).pop() ?? "",
    parsePorcelainFiles, parseAheadCommits, parseDiffStat,
    summarizeChildWorktreeDiff, buildMergeAndCloseOverlaySpec, closeActionLabel, resolveWorktreeAgents, samePath,
    gh.git, gh.isManagedWorkerWorktreePath, gh.isWorktreeAlreadyRemoved, gh.repoOf, gh.submodules,
    parsePairWorktreeForPath, resolveTempWorktreeContext, countUnmergedCherryCommits,
    parseH2ErrorMessage, isNotBoundPairError, collectTempSubAgents, removeManagedWorktreeDir,
  );
  const strict = makeStrictCx();
  const cx = {
    focus_handle: () => ({ focus() {} }),
    notify() {},
    spawn: (fn: any) => { const p = fn({ notify() {} }); strict.tasks.push(p); return p; },
  };
  const ctrl = new WorktreeCloseController(props, cx);
  await strict.flush();
  await new Promise((r) => setTimeout(r, 0));
  return { ctrl, cx, ran };
}

test("closeTempWorktreeNow handles empty non-git managed dir, passes --force, and purges subAgentAddr", async () => {
  const wtDir = "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1218438-empty";
  const execCalls: Array<[string, string[]]> = [];
  const h2Calls: string[][] = [];
  let closed = 0;

  const execImpl = async (cmd: string, args: string[]) => {
    execCalls.push([cmd, args]);
    if (cmd === "git" && args.includes("rev-parse")) {
      return { code: 128, stdout: "", stderr: "fatal: not a git repository" };
    }
    if (cmd === "git" && args.includes("status")) {
      return { code: 128, stdout: "", stderr: "fatal: not a git repository" };
    }
    if (cmd === "git" && args[0] === "worktree" && args[1] === "list") {
      return {
        code: 0,
        stdout: `worktree /repo/herdr2\nHEAD aaa\n\nworktree ${wtDir}\nHEAD bbb\nprunable gitdir file points to non-existent location\n`,
        stderr: "",
      };
    }
    if (cmd === "git" && args[0] === "worktree" && args[1] === "prune") {
      return { code: 0, stdout: "", stderr: "" };
    }
    if (cmd === "test" && args[0] === "-L") {
      return { code: 1, stdout: "", stderr: "" };
    }
    if (cmd === "rm") {
      return { code: 0, stdout: "", stderr: "" };
    }
    return { code: 0, stdout: "", stderr: "" };
  };

  const { ctrl, cx, ran } = await buildCloseController(
    {
      overlay: "ov-empty",
      action: "close",
      worktreeFolder: wtDir,
      mainFolder: "",
      mainAgentAddr: "t12f",
      subAgentAddr: "t12m",
      subAgents: [],
      isTempWorktree: true,
      deleteWorktree: true,
    },
    execImpl,
    {
      closed: () => closed++,
      terminalsList: [{ address: "t12m", state: "live" }],
      h2Impl: async (args: string[]) => {
        h2Calls.push(args);
        if (args[0] === "pair" && args[1] === "worktrees") {
          return { code: 0, stdout: JSON.stringify({ entries: [] }), stderr: "" };
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
    },
  );

  expect(ctrl.canDeleteWorktree()).toBe(true);
  expect(ctrl.error).toBe("");
  await ctrl.closeOnly(cx);
  expect(closed).toBe(1);
  expect(ctrl.error).toBe("");
  expect(h2Calls.some((a) => a[0] === "pair" && a[1] === "unbind" && a.includes("t12f") && a.includes("--force"))).toBe(true);
  expect(h2Calls.some((a) => a[0] === "kill" && a[1] === "t12m")).toBe(true);
  expect(h2Calls.some((a) => a[0] === "rm" && a[1] === "t12m")).toBe(true);
  expect(ran.some(([cmd, args]) => cmd === "agent.purge" && args?.terminal === "t12m" && args?.confirmed === true)).toBe(true);
  expect(execCalls.some(([cmd, args]) => cmd === "rm" && args[0] === "-rf" && args[1] === "--" && args[2] === wtDir)).toBe(true);
});

test("closeTempWorktreeNow finishes when herdr.exec rejects for a worktree folder already removed", async () => {
  const mainDir = "/repo/herdr2";
  const wtDir = "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-gone";
  const branch = "herdr2/task/dp_gone";
  const execCalls: Array<{ cmd: string; args: string[]; cwd?: string }> = [];
  const h2Calls: string[][] = [];
  let closed = 0;

  const execImpl = async (cmd: string, args: string[], opts?: any) => {
    execCalls.push({ cmd, args, cwd: opts?.cwd });
    if (opts?.cwd === wtDir) {
      // What the app's herdr.exec returns when the working folder vanished.
      throw new Error(`herdr.exec: cannot start folder \`${wtDir}\`: No such file or directory (os error 2)`);
    }
    if (cmd === "git" && args[0] === "worktree" && args[1] === "list") {
      return { code: 0, stdout: `worktree ${mainDir}\nHEAD aaa\n`, stderr: "" };
    }
    if (cmd === "test" && args[0] === "-L") return { code: 1, stdout: "", stderr: "" };
    return { code: 0, stdout: "", stderr: "" };
  };

  const { ctrl, cx, ran } = await buildCloseController(
    {
      overlay: "ov-gone",
      action: "close",
      worktreeFolder: wtDir,
      worktreeBranch: branch,
      mainFolder: mainDir,
      mainAgentAddr: "t12f",
      subAgentAddr: "t12m",
      subAgents: [],
      isTempWorktree: true,
      deleteWorktree: true,
      deleteBranch: true,
    },
    execImpl,
    {
      closed: () => closed++,
      terminalsList: [{ address: "t12m", state: "live" }],
      h2Impl: async (args: string[]) => {
        h2Calls.push(args);
        if (args[0] === "pair" && args[1] === "worktrees") {
          return { code: 0, stdout: JSON.stringify({ entries: [] }), stderr: "" };
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
    },
  );

  expect(ctrl.error).toBe("");
  await ctrl.closeOnly(cx);
  expect(ctrl.error).toBe("");
  expect(closed).toBe(1);
  expect(h2Calls.some((a) => a[0] === "pair" && a[1] === "unbind" && a.includes("--force"))).toBe(true);
  expect(h2Calls.some((a) => a[0] === "kill" && a[1] === "t12m")).toBe(true);
  expect(h2Calls.some((a) => a[0] === "rm" && a[1] === "t12m")).toBe(true);
  expect(ran.some(([cmd, args]) => cmd === "agent.purge" && args?.terminal === "t12m" && args?.confirmed === true)).toBe(true);
  expect(execCalls.some((c) => c.cmd === "rm" && c.args[0] === "-rf" && c.args[2] === wtDir)).toBe(true);
  expect(execCalls.some((c) => c.cmd === "git" && c.cwd === mainDir && c.args.includes("branch") && c.args.includes(branch))).toBe(true);
});

test("closeTempWorktreeNow surfaces real pair unbind errors and ignores not_found", async () => {
  const wtDir = "/state/herdr2/default/pair/worktrees/herdr2-wt-err";
  let closed = 0;

  const failing = await buildCloseController(
    {
      overlay: "ov-fail",
      action: "close",
      worktreeFolder: wtDir,
      mainFolder: "/repo/herdr2",
      mainAgentAddr: "t1",
      subAgentAddr: "t2",
      isTempWorktree: true,
      deleteWorktree: true,
    },
    async () => ({ code: 128, stdout: "", stderr: "fatal: not a git repository" }),
    {
      closed: () => closed++,
      h2Impl: async (args: string[]) => {
        if (args[0] === "pair" && args[1] === "unbind") {
          return {
            code: 1,
            stdout: "",
            stderr: JSON.stringify({ error: { kind: "busy", message: "a dispatch is still active", hint: "wait" } }),
          };
        }
        return { code: 0, stdout: JSON.stringify({ entries: [] }), stderr: "" };
      },
    },
  );
  await failing.ctrl.closeOnly(failing.cx);
  expect(closed).toBe(0);
  expect(failing.ctrl.error).toContain("a dispatch is still active");

  const alreadyUnbound = await buildCloseController(
    {
      overlay: "ov-already",
      action: "close",
      worktreeFolder: wtDir,
      mainFolder: "/repo/herdr2",
      mainAgentAddr: "t1",
      subAgentAddr: "t2",
      isTempWorktree: true,
      deleteWorktree: true,
    },
    async (cmd: string, args: string[]) => {
      if (cmd === "test" && args[0] === "-L") return { code: 1, stdout: "", stderr: "" };
      if (cmd === "rm") return { code: 0, stdout: "", stderr: "" };
      return { code: 128, stdout: "", stderr: "fatal: not a git repository" };
    },
    {
      closed: () => closed++,
      h2Impl: async (args: string[]) => {
        if (args[0] === "pair" && args[1] === "unbind") {
          return {
            code: 1,
            stdout: "",
            stderr: JSON.stringify({ error: { kind: "not_found", message: "t1 has no paired sub-agent" } }),
          };
        }
        return { code: 0, stdout: JSON.stringify({ entries: [] }), stderr: "" };
      },
    },
  );
  await alreadyUnbound.ctrl.closeOnly(alreadyUnbound.cx);
  expect(closed).toBe(1);
  expect(alreadyUnbound.ctrl.error).toBe("");
});

test("closeTempWorktreeNow removes lingering empty managed dir after git worktree remove", async () => {
  const wtDir = "/state/herdr2/default/pair/worktrees/herdr2-wt-linger";
  const execCalls: Array<[string, string[]]> = [];
  const { ctrl, cx } = await buildCloseController(
    {
      overlay: "ov-linger",
      action: "close",
      worktreeFolder: wtDir,
      mainFolder: "/repo/herdr2",
      mainAgentAddr: "t1",
      subAgentAddr: "a2",
      isTempWorktree: true,
      deleteWorktree: true,
    },
    async (cmd: string, args: string[]) => {
      execCalls.push([cmd, args]);
      if (cmd === "git" && args.includes("--show-toplevel")) return { code: 0, stdout: `${wtDir}\n`, stderr: "" };
      if (cmd === "git" && args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/herdr2/.git\n", stderr: "" };
      return { code: 0, stdout: "", stderr: "" };
    },
  );
  await ctrl.closeOnly(cx);
  expect(ctrl.error).toBe("");
  expect(execCalls.some(([cmd, args]) => cmd === "git" && args[0] === "worktree" && args[1] === "remove" && args[2] === "--force")).toBe(true);
  expect(execCalls.some(([cmd, args]) => cmd === "rmdir" && args[0] === "--" && args[1] === wtDir)).toBe(true);
});

test("removeManagedWorktreeDir refuses non-managed paths, traversal, mainFolder, and symlinks", async () => {
  const calls: string[][] = [];
  const execOk = async (cmd: string, args: string[]) => {
    calls.push([cmd, ...args]);
    return { code: cmd === "test" ? 1 : 0, stdout: "", stderr: "" };
  };
  const isManaged = (p: string) => p.includes("/pair/worktrees/herdr2-wt-");

  expect(await removeManagedWorktreeDir(execOk, "/tmp/not-managed", null, "/repo", isManaged, samePath)).toBe(false);
  expect(await removeManagedWorktreeDir(execOk, "/state/pair/worktrees/herdr2-wt-1", null, "/state/pair/worktrees/herdr2-wt-1", isManaged, samePath)).toBe(false);
  await expect(removeManagedWorktreeDir(execOk, "/state/pair/worktrees/herdr2-wt-1/../../etc", null, "/repo", isManaged, samePath)).rejects.toThrow("..");
  expect(calls.length).toBe(0);

  const execSymlink = async (cmd: string) => ({ code: cmd === "test" ? 0 : 1, stdout: "", stderr: "" });
  await expect(removeManagedWorktreeDir(execSymlink, "/state/pair/worktrees/herdr2-wt-sym", null, "/repo", isManaged, samePath)).rejects.toThrow("symlink");
});

test("PairDialog taskUi.unbind routes managed temp worktree through worktree close dialog", async () => {
  const settings = () => ({ language: "zh-CN" });
  const { statusMeta } = await loadStrippedMod("../defaults/mods/pair/reviewer_ui.js", ["settings"], [settings], ["statusMeta"]);
  const { taskUi } = await loadStrippedMod(
    "../defaults/mods/pair/task_ui.js",
    ["settings", "statusMeta", "div", "v_flex", "h_flex", "Input"],
    [settings, statusMeta, element, element, element, { new: element }],
    ["taskUi"],
  );
  const opened: any[] = [];
  let directUnbindCalled = false;
  const d: any = {
    mainLocal: "t12f",
    mainFull: "t12f",
    machine: null,
    binding: {
      subAddr: "t12m",
      cwd: "/repo/herdr2",
      spec: { agent: "codex" },
      activeWorktree: "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1218438-abc",
      activeWorktreeBranch: "herdr2/task/dp_1",
      history: [{ id: "dp1", status: "done", worktree: "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1218438-abc" }],
    },
    openTempWorktreeClose: (spec: any) => opened.push(spec),
    doSimpleAction: async () => { directUnbindCalled = true; },
  };
  await taskUi.unbind(d, { notify() {} }, d.binding.history[0]);
  expect(directUnbindCalled).toBe(false);
  expect(opened.length).toBe(1);
  expect(opened[0].mod).toBe("worktree");
  expect(opened[0].kind).toBe("dialog");
  expect(opened[0].props.action).toBe("close");
  expect(opened[0].props.isTempWorktree).toBe(true);
  expect(opened[0].props.deleteWorktree).toBe(true);
  expect(opened[0].props.subAgentAddr).toBe("t12m");
  expect(opened[0].props.mainAgentAddr).toBe("t12f");
});

test("temp close helper parsers stay strict", () => {
  expect(isNotBoundPairError({ stderr: JSON.stringify({ error: { kind: "not_found", message: "no paired sub-agent" } }) })).toBe(true);
  expect(isNotBoundPairError({ stderr: JSON.stringify({ error: { kind: "invalid_state", message: "not found in dirty state" } }) })).toBe(false);
  expect(isNotBoundPairError({ stderr: "busy: active dispatch" })).toBe(false);
  expect(parseH2ErrorMessage({ stderr: JSON.stringify({ error: { message: "boom", hint: "retry" } }) })).toBe("boom — retry");
  expect(collectTempSubAgents([{ address: "a1" }], "a2").map((a) => a.address)).toEqual(["a1", "a2"]);
  expect(collectTempSubAgents([{ address: "a1" }], "a1").length).toBe(1);
});

test("buildWorktreeMergePrompt handles detached temp worktree and unbind cleanup", () => {
  const prompt = buildWorktreeMergePrompt({
    worktreeBranch: "(detached)",
    worktreeFolder: "/state/herdr2/default/pair/worktrees/herdr2-wt-sub",
    wtHeadCommit: "deadbeef",
    mainFolder: "/state/sessions/main-wt",
    mainBranch: "bug-repair",
    isTempWorktree: true,
    mainAgentAddr: "t9c",
    cleanupAgents: [{ address: "a_sub", displayName: "Sub" }],
    cleanupAfterMerge: true,
    isZh: true,
  });
  expect(prompt).toContain("游离 HEAD");
  expect(prompt).toContain("deadbeef");
  expect(prompt).toContain("h2 pair unbind --main \"t9c\"");
  expect(prompt).toContain("h2 kill \"a_sub\"");
});
