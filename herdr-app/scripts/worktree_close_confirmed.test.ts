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
import { resolveWorktreeAgents, normalizePath, samePath } from "../defaults/mods/worktree/merge_model.js";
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

async function buildCloseController(
  props: any,
  hooks: { ran: Array<[string, any]>; spacesList?: any[]; agentsList?: any[]; terminalsList?: any[]; panesList?: any[] },
) {
  const execStub = async (_cmd: string, args: string[], opts?: any) => {
    const joined = args.join(" ");
    if (joined.includes("--show-toplevel")) return { code: 0, stdout: "/wt/feat-ui\n", stderr: "" };
    if (joined.includes("--git-common-dir")) return { code: 0, stdout: "/repo/herdr2/.git\n", stderr: "" };
    if (joined.includes("--absolute-git-dir")) return { code: 0, stdout: "/wt/feat-ui/.git\n", stderr: "" };
    if (joined.includes("symbolic-ref")) return { code: 0, stdout: opts?.cwd === "/repo/herdr2" ? "main\n" : "feat/ui\n", stderr: "" };
    if (joined.includes("rev-parse --verify") && joined.includes("HEAD")) {
      return { code: 0, stdout: opts?.cwd === "/repo/herdr2" ? "1111111\n" : "2222222\n", stderr: "" };
    }
    if (joined.includes("rev-list --count")) return { code: 0, stdout: "0\n", stderr: "" };
    if (joined.includes("status --porcelain")) return { code: 0, stdout: "", stderr: "" };
    if (joined.includes("config") && joined.includes("get-regexp")) return { code: 1, stdout: "", stderr: "" };
    return { code: 0, stdout: "", stderr: "" };
  };
  const gh = await loadStrippedMod(
    "../defaults/mods/worktree/git_helpers.js",
    ["exec", "normalizePath", "samePath"],
    [execStub, normalizePath, samePath],
    ["git", "isManagedWorkerWorktreePath", "isWorktreeAlreadyRemoved", "repoOf", "submodules"],
  );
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
    (cmd: string, args: any) => hooks.ran.push([cmd, args]),
    execStub,
    async () => ({ code: 0, stdout: "", stderr: "" }),
    () => hooks.spacesList ?? [],
    () => hooks.agentsList ?? [],
    () => hooks.terminalsList ?? [],
    () => hooks.panesList ?? [],
    () => {},
    () => {},
    () => ({}),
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
  return { ctrl, cx };
}

test("close dialog: closeOnly without deleting worktree passes confirmed: true to agent.trash", async () => {
  const ranWithSpace: Array<[string, any]> = [];
  const withSpace = await buildCloseController(
    {
      overlay: "ov-close",
      worktreeSpaceId: "sp-wt1",
      worktreeName: "feat/ui",
      worktreeFolder: "/wt/feat-ui",
      worktreeBranch: "feat/ui",
      mainSpaceId: "sp-main",
      mainSpaceName: "herdr2",
      mainFolder: "/repo/herdr2",
      deleteWorktree: false,
      deleteBranch: false,
    },
    {
      ran: ranWithSpace,
      spacesList: [
        { id: "sp-wt1", name: "feat/ui", folder: "/wt/feat-ui", machine: null },
        { id: "sp-other", name: "other", folder: "/other", machine: null },
      ],
      agentsList: [{ address: "a-out", space: "sp-other", acp: true, status: "idle", title: "Outside" }],
      terminalsList: [{ address: "a-out", state: "live", acp: true, cwd: "/wt/feat-ui", labels: {} }],
    },
  );
  await withSpace.ctrl.closeOnly(withSpace.cx);
  expect(ranWithSpace).toContainEqual(["space.close", { id: "sp-wt1", confirmed: true }]);
  expect(ranWithSpace).toContainEqual(["agent.trash", { terminal: "a-out", confirmed: true }]);

  const ranNoSpace: Array<[string, any]> = [];
  const noSpace = await buildCloseController(
    {
      overlay: "ov-close",
      space: null,
      worktreeSpaceId: null,
      worktreeName: "feat/ui",
      worktreeFolder: "/wt/feat-ui",
      worktreeBranch: "feat/ui",
      mainSpaceId: "sp-main",
      mainSpaceName: "herdr2",
      mainFolder: "/repo/herdr2",
      deleteWorktree: false,
      deleteBranch: false,
    },
    {
      ran: ranNoSpace,
      agentsList: [{ address: "a-disc", space: null, acp: true, status: "idle", title: "Discovered" }],
      terminalsList: [{ address: "a-disc", state: "live", acp: true, cwd: "/wt/feat-ui", labels: {} }],
    },
  );
  await noSpace.ctrl.closeOnly(noSpace.cx);
  expect(ranNoSpace).toContainEqual(["agent.trash", { terminal: "a-disc", confirmed: true }]);
});
