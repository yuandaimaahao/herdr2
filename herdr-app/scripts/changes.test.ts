import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  ROW_HEIGHT,
  COMPOSER_HEIGHT,
  annotateDiffRows,
  buildSelectionRange,
  extractSnippet,
  buildDisplayItems,
  buildSplitDiffRows,
  buildSplitDisplayItems,
  resolveTargetCandidates,
  makeDraftScopeKey,
  readScopeDrafts,
  writeScopeDrafts,
  isAbsolutePath,
  parentDirectory,
  pathsEqual,
  deriveLogicalRepoRoot,
  resolvePathAgainstRoot,
  resolvePathAgainstProject,
  parseToolPatchLines,
  resolveChangesLocation,
} from "@herdr/shared/review_model.js";
import {
  GIT_LOG_FORMAT,
  parseGitStatusV2,
  parseGitLog,
  parseCommitCount,
  parseStashCount,
  formatPrimaryRef,
  formatCommitRefs,
  parseCommitNameStatus,
  parseCommitNumstat,
  mergeCommitFiles,
  formatCommitFileDiffLines,
} from "../defaults/mods/changes/git_info.js";

import {
  multiRepoRowKey,
  groupMultiRepoRows,
  multiRepoCommitPlan,
  singleRepoCommitArgs,
  runMultiRepoCommitPlan,
  formatMultiRepoCommitFailures,
} from "../defaults/mods/changes/multi_repo.js";

const source = await readFile(new URL("../defaults/mods/changes/main.js", import.meta.url), "utf8");
const multiRepoSource = await readFile(new URL("../defaults/mods/changes/multi_repo.js", import.meta.url), "utf8");
const rowsSource = source.slice(source.indexOf("const untab ="), source.indexOf("\nexport default class"));
const { diffRows } = new Function(`${rowsSource}; return { diffRows };`)();

test("Changes keeps tab indentation, to the next 4-column stop", () => {
  const rows = diffRows(["@@ -1,2 +1,2 @@", "-\tif x {", "+\t\tif x {", " a\tb", "+    spaces"]);
  expect(rows.map((r: { text: string }) => r.text)).toEqual(["@@ -1,2 +1,2 @@", "    if x {", "        if x {", "a   b", "    spaces"]);
});

test("Changes multi-repo commit plan groups selected rows by repo root and scopes every command", () => {
  const rows = [
    { path: "A1/src/a.js", relPath: "src/a.js", repoRoot: "/ws/A1", repoName: "A1" },
    { path: "A1/README.md", relPath: "README.md", repoRoot: "/ws/A1", repoName: "A1" },
    { path: "A2/lib/b.js", relPath: "lib/b.js", repoRoot: "/ws/A2", repoName: "A2" },
    { path: "A3/c.txt", relPath: "c.txt", repoRoot: "/ws/A3", repoName: "A3" },
  ];
  expect(groupMultiRepoRows(rows).map((g: any) => [g.repoName, g.rows.length])).toEqual([
    ["A1", 2],
    ["A2", 1],
    ["A3", 1],
  ]);
  expect(multiRepoRowKey({ repoRoot: "/ws/A1", relPath: "README.md" })).not.toBe(
    multiRepoRowKey({ repoRoot: "/ws/A2", relPath: "README.md" }),
  );
  const selected = new Set([multiRepoRowKey(rows[1]), multiRepoRowKey(rows[2])]);
  const plan = multiRepoCommitPlan(rows, selected, "fix: scoped");
  expect(plan).toEqual([
    {
      repoRoot: "/ws/A1",
      repoName: "A1",
      paths: ["README.md"],
      add: ["add", "-A", "--", "README.md"],
      commit: ["commit", "-m", "fix: scoped", "--", "README.md"],
    },
    {
      repoRoot: "/ws/A2",
      repoName: "A2",
      paths: ["lib/b.js"],
      add: ["add", "-A", "--", "lib/b.js"],
      commit: ["commit", "-m", "fix: scoped", "--", "lib/b.js"],
    },
  ]);
  for (const group of plan) {
    expect(group.add).not.toEqual(["add", "-A"]);
    expect(group.add.slice(0, 3)).toEqual(["add", "-A", "--"]);
    expect(group.commit).toContain("--");
  }
  const serialized = JSON.stringify(plan);
  expect(serialized).not.toContain("A3");
  expect(serialized).not.toContain("src/a.js");
});

test("Changes multi-repo commit plan isolates equal paths per repo and rejects unsafe paths", () => {
  const rows = [
    { path: "A1/README.md", relPath: "README.md", repoRoot: "/ws/A1", repoName: "A1" },
    { path: "A2/README.md", relPath: "README.md", repoRoot: "/ws/A2", repoName: "A2" },
    { path: "A1/escape", relPath: "../outside", repoRoot: "/ws/A1", repoName: "A1" },
    { path: "A2/abs", relPath: "/etc/passwd", repoRoot: "/ws/A2", repoName: "A2" },
    { path: "A1/space", relPath: "dir/a b.txt", repoRoot: "/ws/A1", repoName: "A1" },
    { path: "A1/space-dup", relPath: "dir/a b.txt", repoRoot: "/ws/A1", repoName: "A1" },
  ];
  const selected = new Set(rows.map(multiRepoRowKey));
  const plan = multiRepoCommitPlan(rows, selected, "msg");
  expect(plan.map((g: any) => [g.repoName, g.paths])).toEqual([
    ["A1", ["README.md", "dir/a b.txt"]],
    ["A2", ["README.md"]],
  ]);
  expect(JSON.stringify(plan)).not.toContain("outside");
  expect(JSON.stringify(plan)).not.toContain("/etc/passwd");
});

test("Changes multi-repo commit runner reports repository failures without cross-repo paths", async () => {
  const rows = [
    { path: "A1/src/a.js", relPath: "src/a.js", repoRoot: "/ws/A1", repoName: "A1" },
    { path: "A2/lib/b.js", relPath: "lib/b.js", repoRoot: "/ws/A2", repoName: "A2" },
    { path: "A3/c.txt", relPath: "c.txt", repoRoot: "/ws/A3", repoName: "A3" },
  ];
  const selected = new Set(rows.map(multiRepoRowKey));
  const plan = multiRepoCommitPlan(rows, selected, "msg");
  const calls: any[] = [];
  const execFn = async (_cmd: string, args: string[], opts: any) => {
    calls.push({ repo: opts.cwd, args });
    if (opts.cwd === "/ws/A2" && args[0] === "commit") return { code: 1, stdout: "", stderr: "nothing to commit" };
    return { code: 0, stdout: "", stderr: "" };
  };
  const result = await runMultiRepoCommitPlan(plan, execFn, null);
  expect(result.committed).toBe(2);
  expect(result.failures).toHaveLength(1);
  expect(result.failures[0]).toMatchObject({ repoName: "A2", repoRoot: "/ws/A2" });
  expect(result.failures[0].error).toContain("nothing to commit");
  expect(formatMultiRepoCommitFailures(result.failures)).toContain("A2: nothing to commit");
  const a1Calls = calls.filter((call) => call.repo === "/ws/A1");
  expect(a1Calls.map((call) => call.args)).toEqual([
    ["add", "-A", "--", "src/a.js"],
    ["commit", "-m", "msg", "--", "src/a.js"],
  ]);
  expect(JSON.stringify(a1Calls)).not.toContain("lib/b.js");
  expect(JSON.stringify(calls.filter((call) => call.repo === "/ws/A3"))).not.toContain("src/a.js");
});

test("Changes keeps single-repo commit behavior and routes multi-repo commits through the scoped plan", () => {
  expect(singleRepoCommitArgs("fix: one")).toEqual([["add", "-A"], ["commit", "-m", "fix: one"]]);
  expect(source).toContain("for (const args of singleRepoCommitArgs(message))");
  expect(source).toContain("commitMultiRepo(this, cx, { exec, tr });");
  expect(multiRepoSource).toContain("multiRepoCommitPlan(view.files, view.selectedChangeKeys, message)");
  expect(multiRepoSource).toContain("runMultiRepoCommitPlan(plan, exec, on)");
  expect(multiRepoSource).toContain("Partial commit failed:");
  expect(multiRepoSource).toContain("view.message = \"\";");
});

test("Changes mod focuses strictly on git working tree without nested checkpoint tabs", () => {
  expect(source).not.toContain("changes-tab-working");
  expect(source).not.toContain("changes-tab-checkpoints");
});

test("Changes uses resizable left-files / right-diff layout and wraps long lines in both unified and split modes", () => {
  expect(source).toContain('h_resizable("changes-split")');
  expect(source).toContain('id("changes-sidebar")');
  expect(source).toContain('id("changes-detail")');
  expect(source).toContain("this.gitLogOpen = false;");
  expect(source).toContain('id("chg-diff-mode-toggle")');
  expect(source).toContain('id("chg-split-header")');
  expect(source).toContain("list(\n              diffListId,");
  expect(source).not.toContain("v_virtual_list");
  expect(source).not.toContain("changes-diff-x");
  expect(source).toContain(".whitespace_normal().child(row.text)");
});

test("buildSplitDiffRows pairs consecutive deletions and additions into aligned before/after rows and preserves comments", () => {
  const rows = diffRows([
    "@@ -10,4 +10,5 @@ fn demo()",
    " ctx before",
    "-old line 1",
    "-old line 2",
    "+new line 1",
    "+new line 2",
    "+new line 3",
    " ctx after",
  ]);
  const annotated = annotateDiffRows(rows, "src/demo.rs");
  const split = buildSplitDiffRows(annotated);

  expect(split.map((r: any) => r.kind)).toEqual(["hunk", "pair", "pair", "pair", "pair", "pair"]);
  expect(split[1].left.text).toBe("ctx before");
  expect(split[1].right.text).toBe("ctx before");
  expect(split[1].left.oldLine).toBe(10);
  expect(split[1].right.newLine).toBe(10);

  expect(split[2].left.text).toBe("old line 1");
  expect(split[2].right.text).toBe("new line 1");
  expect(split[3].left.text).toBe("old line 2");
  expect(split[3].right.text).toBe("new line 2");
  expect(split[4].left).toBeNull();
  expect(split[4].right.text).toBe("new line 3");
  expect(split[5].left.text).toBe("ctx after");
  expect(split[5].right.text).toBe("ctx after");

  const commentNew = { id: "c-new", path: "src/demo.rs", side: "new", start_line: 13, body: "Check extra line" };
  const commentOld = { id: "c-old", path: "src/demo.rs", side: "old", start_line: 11, body: "Why removed?" };
  const { items } = buildSplitDisplayItems(annotated, [commentNew, commentOld], null);
  expect(items.filter((x: any) => x.type === "comment").map((x: any) => x.comment.id)).toEqual(["c-old", "c-new"]);
});

test("annotateDiffRows tracks old/new line numbers and selection ranges accurately", () => {
  const rows = diffRows([
    "@@ -10,3 +10,4 @@ fn demo()",
    " context line",
    "-removed line",
    "+added line 1",
    "+added line 2",
  ]);
  const annotated = annotateDiffRows(rows, "src/demo.rs");
  expect(annotated[0].commentable).toBe(false);
  expect(annotated[1]).toMatchObject({ file: "src/demo.rs", side: "context", oldLine: 10, newLine: 10, commentable: true });
  expect(annotated[2]).toMatchObject({ file: "src/demo.rs", side: "old", oldLine: 11, newLine: null, commentable: true });
  expect(annotated[3]).toMatchObject({ file: "src/demo.rs", side: "new", oldLine: null, newLine: 11, commentable: true });
  expect(annotated[4]).toMatchObject({ file: "src/demo.rs", side: "new", oldLine: null, newLine: 12, commentable: true });

  const range = buildSelectionRange(annotated, 3, 4);
  expect(range).toMatchObject({
    file: "src/demo.rs",
    startRowIdx: 3,
    endRowIdx: 4,
    side: "new",
    startLine: 11,
    endLine: 12,
  });

  const snippet = extractSnippet(annotated, 3, 4, 1);
  expect(snippet).toContain("-removed line");
  expect(snippet).toContain("+added line 1");
  expect(snippet).toContain("+added line 2");
});

test("buildDisplayItems keeps scalar ROW_HEIGHT fast path and expands variable heights for comments/composer", () => {
  const rows = diffRows(["@@ -1,2 +1,2 @@", "-old", "+new"]);
  const annotated = annotateDiffRows(rows, "a.rs");

  const fast = buildDisplayItems(annotated, [], null);
  expect(fast.sizes).toBe(ROW_HEIGHT);
  expect(fast.items.length).toBe(3);

  const comment = { id: "c1", path: "a.rs", side: "new", start_line: 1, body: "Please add error handling" };
  const composer = { file: "a.rs", startRowIdx: 2, endRowIdx: 2, side: "new", startLine: 1, endLine: 1, editingId: "c1" };
  const rich = buildDisplayItems(annotated, [comment], composer);
  expect(Array.isArray(rich.sizes)).toBe(true);
  expect(rich.items.map((x: { type: string }) => x.type)).toEqual(["code", "code", "code", "comment"]);
  expect((rich.items[3] as { editing?: boolean }).editing).toBe(true);
});

test("resolveTargetCandidates prioritizes same-machine focused & same-repo agents and draft store scopes cleanly", () => {
  const { candidates, defaultTarget } = resolveTargetCandidates({
    machine: "box",
    repoRoot: "/work/app",
    panesList: [
      { pane: "p1", terminal: "box/t1", cwd: "/work/other", focused: false, program: { agent: true, name: "Codex" } },
      { pane: "p2", terminal: "box/a2", cwd: "/work/app", focused: true, acp: true, program: { agent: true, name: "Claude" } },
    ],
    agentsList: [{ address: "box/a2", acp: true, status: "working", focused: true, program: { agent: true, name: "Claude" } }],
    terminalsList: [
      { address: "t1", state: "live", cwd: "/work/app", program: { agent: true, name: "Local" } },
      { address: "box/t1", state: "live", cwd: "/work/other", program: { agent: true, name: "Codex" } },
      { address: "box/a2", state: "live", cwd: "/work/app", program: { agent: true, name: "Claude" } },
    ],
  });
  expect(candidates.map((c) => c.address)).toEqual(["box/a2", "box/t1"]);
  expect(defaultTarget).toBe("box/a2");

  const k = makeDraftScopeKey("box", "/work/app/");
  const store = writeScopeDrafts({}, k, [{ id: "1", path: "a.rs", start_line: 2, body: "fix" }]);
  expect(readScopeDrafts(store, k).length).toBe(1);
});

test("parseGitStatusV2 parses branch, tracking, ahead/behind, and staged/unstaged/untracked/conflict counts", () => {
  const raw = [
    "# branch.oid 8962c5907e763c13a7f1a885e20dbc7a2bc2ffca",
    "# branch.head feat/git-panel",
    "# branch.upstream origin/feat/git-panel",
    "# branch.ab +2 -1",
    "1 M. N... 100644 100644 100644 h1 h2 src/staged file.js",
    "1 .M N... 100644 100644 100644 h1 h2 src/unstaged.js",
    "1 MM N... 100644 100644 100644 h1 h2 src/both.js",
    "u UU N... 100644 100644 100644 100644 h1 h2 h3 src/conflict.js",
    "? docs/new note.md",
    "",
  ].join("\0");
  const res = parseGitStatusV2(raw);
  expect(res.branch).toMatchObject({
    name: "feat/git-panel",
    detached: false,
    hasHead: true,
    headShort: "8962c59",
    upstream: "origin/feat/git-panel",
    upstreamGone: false,
    ahead: 2,
    behind: 1,
  });
  expect(res.status).toEqual({
    staged: 2,
    unstaged: 2,
    untracked: 1,
    conflicts: 1,
    total: 5,
    clean: false,
  });
  expect(res.files.map((f) => [f.path, f.status, f.staged, f.fresh])).toEqual([
    ["src/staged file.js", "M", true, false],
    ["src/unstaged.js", "M", false, false],
    ["src/both.js", "M", true, false],
    ["src/conflict.js", "U", false, false],
    ["docs/new note.md", "A", false, true],
  ]);
});

test("parseGitLog, parseStashCount, and formatPrimaryRef handle recent commit entries cleanly", () => {
  const raw = [
    "8962c5907e763c13a7f1a885e20dbc7a2bc2ffca\x1f8962c590\x1ffeat(pty): track cli\x1fAlice\x1f3 mins ago\x1fHEAD -> master, origin/master\x1e",
    "0206eaeede86ac76fd67e79065cf054f0af33300\x1f0206eaee\x1ffix(ui): layout polish\x1fBob\x1f2 hours ago\x1ftag: v0.4.1\x1e",
  ].join("\n");
  const log = parseGitLog(raw);
  expect(log.length).toBe(2);
  expect(log[0]).toMatchObject({
    shortHash: "8962c590",
    subject: "feat(pty): track cli",
    author: "Alice",
    relTime: "3 mins ago",
    refs: ["HEAD -> master", "origin/master"],
  });
  expect(formatPrimaryRef(log[0].refs)).toBe("master");
  expect(formatPrimaryRef(log[1].refs)).toBe("v0.4.1");
  expect(parseStashCount("stash@{0}: WIP on master\nstash@{1}: draft\n")).toBe(2);
  expect(parseStashCount("")).toBe(0);
});

test("resolvePathAgainstRoot and parentDirectory classify in-repo vs external files accurately", () => {
  expect(isAbsolutePath("/tmp/audit/a.py")).toBe(true);
  expect(isAbsolutePath("~/notes/a.md")).toBe(true);
  expect(isAbsolutePath("C:\\work\\a.py")).toBe(true);
  expect(isAbsolutePath("src/app.rs")).toBe(false);

  expect(parentDirectory("/tmp/buildlink-audit-claude/harness.py")).toBe("/tmp/buildlink-audit-claude");
  expect(parentDirectory("/solo.txt")).toBe("/");
  expect(parentDirectory("C:\\tmp\\a.py")).toBe("C:/tmp");

  expect(resolvePathAgainstRoot("/work/buildlink/src/agent.py", "/work/buildlink")).toEqual({
    inside: true,
    relPath: "src/agent.py",
    absPath: "/work/buildlink/src/agent.py",
  });
  expect(resolvePathAgainstRoot("/tmp/buildlink-audit-claude/harness.py", "/work/buildlink")).toEqual({
    inside: false,
    relPath: null,
    absPath: "/tmp/buildlink-audit-claude/harness.py",
  });
  expect(resolvePathAgainstRoot("/work/buildlink-extra/a.py", "/work/buildlink")).toEqual({
    inside: false,
    relPath: null,
    absPath: "/work/buildlink-extra/a.py",
  });
  expect(resolvePathAgainstRoot("src/agent.py", "/work/buildlink")).toEqual({
    inside: true,
    relPath: "src/agent.py",
    absPath: "/work/buildlink/src/agent.py",
  });
  // Escaping relative paths must be classified as outside the repo.
  expect(resolvePathAgainstRoot("../other/a.py", "/work/buildlink")).toEqual({
    inside: false,
    relPath: null,
    absPath: "/work/other/a.py",
  });
  // Lexical ., .., and duplicate slashes normalize cleanly.
  expect(resolvePathAgainstRoot("/work/buildlink/./src//sub/../agent.py", "/work/buildlink/")).toEqual({
    inside: true,
    relPath: "src/agent.py",
    absPath: "/work/buildlink/src/agent.py",
  });
  // Windows drive-letter casing, \\?\ UNC prefixes, and Git Bash /c/... paths match case-insensitively.
  expect(resolvePathAgainstRoot("c:\\work\\buildlink\\src\\agent.py", "C:/Work/Buildlink")).toEqual({
    inside: true,
    relPath: "src/agent.py",
    absPath: "c:/work/buildlink/src/agent.py",
  });
  expect(resolvePathAgainstRoot("\\\\?\\C:\\work\\buildlink\\src\\agent.py", "C:/work/buildlink")).toEqual({
    inside: true,
    relPath: "src/agent.py",
    absPath: "C:/work/buildlink/src/agent.py",
  });
  expect(resolvePathAgainstRoot("/c/work/buildlink/src/agent.py", "C:/work/buildlink")).toEqual({
    inside: true,
    relPath: "src/agent.py",
    absPath: "C:/work/buildlink/src/agent.py",
  });
  expect(pathsEqual("c:\\Work\\Proj\\", "C:/work/proj")).toBe(true);
  expect(pathsEqual("/tmp/a", "/tmp/b")).toBe(false);
});

test("deriveLogicalRepoRoot and resolvePathAgainstProject handle symlinks, subdir cwd checkpoints, and non-git workspaces", () => {
  // Symlinked workspace root (e.g. macOS /tmp -> /private/tmp or Linux ~/Work -> /mnt/data/Work).
  expect(deriveLogicalRepoRoot("/tmp/demo", "")).toBe("/tmp/demo");
  expect(deriveLogicalRepoRoot("/home/u/Work/herdr2/herdr-app", "herdr-app/")).toBe("/home/u/Work/herdr2");

  const symlinked = resolvePathAgainstProject(
    { path: "/home/u/Work/herdr2/herdr-core/src/lib.rs" },
    { repoRoot: "/mnt/data/Work/herdr2", logicalRoot: "/home/u/Work/herdr2" },
  );
  expect(symlinked).toEqual({
    inside: true,
    inRepo: true,
    relPath: "herdr-core/src/lib.rs",
    absPath: "/mnt/data/Work/herdr2/herdr-core/src/lib.rs",
  });

  // Checkpoint relative path when agent cwd is a subdirectory (avoids /repo/herdr-app/herdr-app/... doubling).
  const subdirCkpt = resolvePathAgainstProject(
    {
      path: "/work/herdr2/herdr-app/herdr-app/src/window.rs",
      displayPath: "herdr-app/src/window.rs",
      fromCheckpoint: true,
    },
    { repoRoot: "/work/herdr2", logicalRoot: "/work/herdr2" },
  );
  expect(subdirCkpt).toEqual({
    inside: true,
    inRepo: true,
    relPath: "herdr-app/src/window.rs",
    absPath: "/work/herdr2/herdr-app/src/window.rs",
  });

  // Non-Git project workspace: files under projectFolder are in-project, not external.
  expect(
    resolvePathAgainstProject(
      { path: "/work/notes/draft.md" },
      { repoRoot: null, logicalRoot: null, projectFolder: "/work/notes" },
    ),
  ).toEqual({
    inside: true,
    inRepo: false,
    relPath: "draft.md",
    absPath: "/work/notes/draft.md",
  });
  expect(
    resolvePathAgainstProject(
      { path: "/tmp/outside.md" },
      { repoRoot: null, logicalRoot: null, projectFolder: "/work/notes" },
    ),
  ).toEqual({
    inside: false,
    inRepo: false,
    relPath: null,
    absPath: "/tmp/outside.md",
  });
});

test("parseToolPatchLines normalizes hunkless ACP proto.rs diffs, unified diffs, and apply_patch blocks for unified & split views", () => {
  // Multi-hunk proto.rs ACP Edit diff (just like Claude ACP editing /tmp/buildlink-audit-claude/harness.py).
  const protoPatch = [
    "--- /tmp/buildlink-audit-claude/harness.py",
    "+++ /tmp/buildlink-audit-claude/harness.py",
    "-         self.base = self.root / \"server\"",
    "-         self.write_profile()",
    "+         self.base = self.root / \"server\"",
    "+         atomic_json(self.state)",
    "+         self.write_profile()",
    "",
    "--- /tmp/buildlink-audit-claude/harness.py",
    "+++ /tmp/buildlink-audit-claude/harness.py",
    "- old_port = 5037",
    "+ new_port = free_port()",
  ].join("\n");

  const lines = parseToolPatchLines(protoPatch);
  expect(lines[0]).toBe("@@ -1,2 +1,3 @@ Edit #1");
  expect(lines[1]).toBe("-        self.base = self.root / \"server\"");
  expect(lines[4]).toBe("+        atomic_json(self.state)");
  expect(lines[6]).toBe("@@ -1,1 +1,1 @@ Edit #2");
  expect(lines[7]).toBe("-old_port = 5037");
  expect(lines[8]).toBe("+new_port = free_port()");

  const rows = diffRows(lines);
  const annotated = annotateDiffRows(rows, "/tmp/buildlink-audit-claude/harness.py");
  expect(annotated[1]).toMatchObject({ file: "/tmp/buildlink-audit-claude/harness.py", side: "old", oldLine: 1, commentable: true });
  expect(annotated[3]).toMatchObject({ file: "/tmp/buildlink-audit-claude/harness.py", side: "new", newLine: 1, commentable: true });

  const split = buildSplitDiffRows(annotated);
  expect(split[0].kind).toBe("hunk");
  expect(split[1].kind).toBe("pair");
  expect(split[1].left.text).toBe("        self.base = self.root / \"server\"");
  expect(split[1].right.text).toBe("        self.base = self.root / \"server\"");

  // Standard unified diff with @@ headers preserves line numbers verbatim.
  const unified = [
    "diff --git a/x.py b/x.py",
    "--- a/x.py",
    "+++ b/x.py",
    "@@ -42,2 +42,3 @@ def run():",
    " keep()",
    "-bad()",
    "+good()",
    "+better()",
  ].join("\n");
  expect(parseToolPatchLines(unified)).toEqual([
    "@@ -42,2 +42,3 @@ def run():",
    " keep()",
    "-bad()",
    "+good()",
    "+better()",
  ]);

  expect(source).toContain('shared("changes.open_request")');
  expect(source).toContain('id("changes-external-section")');
  expect(source).toContain('id("chg-ext-banner")');
});

test("resolveChangesLocation never pairs a local Windows cwd with a remote Linux agent's machine", () => {
  // Exact regression: local Windows ACP/shell pane focused while an unrelated remote Linux CLI agent
  // is reported in `focused().agent` (from `shown_agent()`).
  const localWinLoc = resolveChangesLocation({
    space: { id: "sp1", folder: "D:\\Users\\zhihao.zou", machine: null, active: true },
    focused: {
      space: "sp1",
      tab: "tb1",
      pane: "p1",
      terminal: "a1",
      shown: null,
      agent: "linux/t2",
      cwd: "D:\\Users\\zhihao.zou",
    },
    panes: [{ pane: "p1", terminal: "a1", cwd: "D:\\Users\\zhihao.zou" }],
    terminals: [
      { address: "a1", cwd: "D:\\Users\\zhihao.zou" },
      { address: "linux/t2", cwd: "/home/zzh0838/proj" },
    ],
  });
  expect(localWinLoc).toEqual({ cwd: "D:\\Users\\zhihao.zou", on: null });

  // Floating peek/agent block on remote Linux machine must not fall back to local Windows space.folder.
  const peekRemote = resolveChangesLocation({
    space: { id: "sp1", folder: "D:\\Users\\zhihao.zou", machine: null, active: true },
    focused: {
      space: "sp1",
      tab: "tb1",
      pane: null,
      terminal: "linux/t2",
      shown: null,
      agent: "linux/t2",
      cwd: null,
    },
    panes: [{ pane: "p1", terminal: "a1", cwd: "D:\\Users\\zhihao.zou" }],
    terminals: [{ address: "linux/t2", cwd: "/home/zzh0838/proj" }],
  });
  expect(peekRemote).toEqual({ cwd: "/home/zzh0838/proj", on: "linux" });

  // Swapped-in remote terminal inside a local pane uses the swapped terminal's machine and cwd.
  const swappedRemote = resolveChangesLocation({
    space: { id: "sp1", folder: "D:\\Users\\zhihao.zou", machine: null, active: true },
    focused: {
      space: "sp1",
      tab: "tb1",
      pane: "p1",
      terminal: "t1",
      shown: "linux/t2",
      agent: "linux/t2",
      cwd: "D:\\Users\\zhihao.zou",
    },
    panes: [{ pane: "p1", terminal: "t1", cwd: "D:\\Users\\zhihao.zou" }],
    terminals: [{ address: "linux/t2", cwd: "/home/zzh0838/proj" }],
  });
  expect(swappedRemote).toEqual({ cwd: "/home/zzh0838/proj", on: "linux" });

  // Remote space preserves space.machine even when pane terminal id has no slash prefix.
  const remoteSpace = resolveChangesLocation({
    space: { id: "sp2", folder: "/remote/project", machine: "remote", active: true },
    focused: {
      space: "sp2",
      tab: "tb2",
      pane: "p2",
      terminal: "t2",
      shown: null,
      agent: "t2",
      cwd: "/remote/project",
    },
    panes: [{ pane: "p2", terminal: "t2", cwd: "/remote/project" }],
    terminals: [],
  });
  expect(remoteSpace).toEqual({ cwd: "/remote/project", on: "remote" });
});

test("Changes diff renders git-style '-' for removed lines and '+' for added lines without a misleading '+' comment gutter", () => {
  expect(source).toContain('const sign = isDel ? "-" : isAdd ? "+" : "";');
  expect(source).toContain(".text_color(signColor)\n          .child(sign)");
  expect(source).not.toContain('row.commentable ? (hasComment ? "●" : "+") : ""');
});

test("parseGitLog parses full multi-line commit messages, metadata, commit counts, and all ref badges", () => {
  expect(GIT_LOG_FORMAT).toContain("%B");
  const fullBody = [
    "[ID]: AR-202612-001234",
    "",
    "[DESCRIPTION]: Support resizing git log height and rendering complete commit info",
    "[TYPE]: func",
    "[AFFECT_PROJECTS]: all",
    "[TEST_SUGGESTIONS]: Verify upward resize handle and multi-line log display",
  ].join("\n");
  const raw = [
    `8962c5907e763c13a7f1a885e20dbc7a2bc2ffca\x1f8962c590\x1f[ID]: AR-202612-001234\x1fAlice\x1f3 mins ago\x1fHEAD -> main, origin/main, tag: v2.1.0\x1falice@example.com\x1f2026-12-03 10:20:30 +0800\x1f${fullBody}\n\x1e`,
    "0206eaeede86ac76fd67e79065cf054f0af33300\x1f0206eaee\x1ffix(ui): single line commit\x1fBob\x1f2 hours ago\x1f\x1fbob@example.com\x1f2026-12-03 08:00:00 +0800\x1ffix(ui): single line commit\n\x1e",
  ].join("\n");

  const log = parseGitLog(raw);
  expect(log.length).toBe(2);
  expect(log[0]).toMatchObject({
    hash: "8962c5907e763c13a7f1a885e20dbc7a2bc2ffca",
    shortHash: "8962c590",
    title: "[ID]: AR-202612-001234",
    body: [
      "[DESCRIPTION]: Support resizing git log height and rendering complete commit info",
      "[TYPE]: func",
      "[AFFECT_PROJECTS]: all",
      "[TEST_SUGGESTIONS]: Verify upward resize handle and multi-line log display",
    ].join("\n"),
    message: fullBody,
    author: "Alice",
    authorEmail: "alice@example.com",
    authorDate: "2026-12-03 10:20:30",
    relTime: "3 mins ago",
  });
  expect(formatCommitRefs(log[0].refs)).toEqual([
    { label: "HEAD → main", kind: "head" },
    { label: "origin/main", kind: "branch" },
    { label: "tag: v2.1.0", kind: "tag" },
  ]);
  expect(log[1]).toMatchObject({
    title: "fix(ui): single line commit",
    body: "",
    authorEmail: "bob@example.com",
    authorDate: "2026-12-03 08:00:00",
  });
  expect(parseCommitCount("2650\n")).toBe(2650);
  expect(parseCommitCount("")).toBe(0);
});

test("diffRows keeps git show commit headers and multi-file headers neutral without drifting hunk line numbers", () => {
  const rows = diffRows([
    "commit 8962c5907e763c13a7f1a885e20dbc7a2bc2ffca",
    "Author: Alice <alice@example.com>",
    "    feat(changes): full commit message",
    "    - bullet line inside commit message",
    " src/a.js | 2 +-",
    "diff --git a/src/a.js b/src/a.js",
    "--- a/src/a.js",
    "+++ b/src/a.js",
    "@@ -10,2 +10,2 @@",
    "-oldA",
    "+newA",
    "diff --git a/src/b.js b/src/b.js",
    "--- a/src/b.js",
    "+++ b/src/b.js",
    "@@ -20,1 +20,1 @@",
    "-oldB",
    "+newB",
  ]);
  expect(rows[2]).toEqual({ kind: "", text: "    feat(changes): full commit message" });
  expect(rows[3]).toEqual({ kind: "", text: "    - bullet line inside commit message" });
  expect(rows[6]).toEqual({ kind: "", text: "--- a/src/a.js" });
  expect(rows[9]).toEqual({ kind: "-", number: 10, text: "oldA" });
  expect(rows[10]).toEqual({ kind: "+", number: 10, text: "newA" });
  expect(rows[12]).toEqual({ kind: "", text: "--- a/src/b.js" });
  expect(rows[15]).toEqual({ kind: "-", number: 20, text: "oldB" });
  expect(rows[16]).toEqual({ kind: "+", number: 20, text: "newB" });
});

test("Changes git log supports upward boundary resize, full history pagination, and untruncated multi-line commit rendering", () => {
  expect(source).toContain('v_resizable("changes-vertical-split")');
  expect(source).toContain('id("chg-git-log-collapsed-grip")');
  expect(source).toContain('"chg-git-log-list"');
  expect(source).toContain("ensureGitLogLoaded");
  expect(source).toContain("cleanBody");
});

test("mergeCommitFiles parses added, modified, deleted, renamed, binary, and spaced commit paths cleanly", () => {
  const nameStatus = [
    "M", "src/app.rs",
    "A", "docs/new guide.md",
    "D", "legacy/old.js",
    "R085", "src/old_name.ts", "src/new_name.ts",
    "M", "assets/logo.png",
    "",
  ].join("\0");
  const numstat = [
    "12\t4\tsrc/app.rs",
    "40\t0\tdocs/new guide.md",
    "0\t19\tlegacy/old.js",
    "7\t3\t", "src/old_name.ts", "src/new_name.ts",
    "-\t-\tassets/logo.png",
    "",
  ].join("\0");

  const parsed = mergeCommitFiles(nameStatus, numstat);
  expect(parsed.total).toBe(5);
  expect(parsed.limited).toBe(false);
  expect(parsed.files).toEqual([
    { path: "src/app.rs", oldPath: null, status: "M", rawStatus: "M", add: 12, del: 4, binary: false },
    { path: "docs/new guide.md", oldPath: null, status: "A", rawStatus: "A", add: 40, del: 0, binary: false },
    { path: "legacy/old.js", oldPath: null, status: "D", rawStatus: "D", add: 0, del: 19, binary: false },
    { path: "src/new_name.ts", oldPath: "src/old_name.ts", status: "R", rawStatus: "R085", add: 7, del: 3, binary: false },
    { path: "assets/logo.png", oldPath: null, status: "M", rawStatus: "M", add: 0, del: 0, binary: true },
  ]);

  const limited = parseCommitNameStatus(nameStatus, { limit: 2 });
  expect(limited.total).toBe(5);
  expect(limited.limited).toBe(true);
  expect(limited.files.length).toBe(2);
  expect(parseCommitNumstat("").size).toBe(0);
});

test("formatCommitFileDiffLines extracts hunks and formats binary, pure-rename, and empty file diffs", () => {
  const patch = [
    "diff --git a/src/a.js b/src/a.js",
    "index 1111111..2222222 100644",
    "--- a/src/a.js",
    "+++ b/src/a.js",
    "@@ -1,2 +1,2 @@",
    "-old",
    "+new",
  ].join("\n");
  expect(formatCommitFileDiffLines(patch, { path: "src/a.js", status: "M", binary: false })).toEqual([
    "@@ -1,2 +1,2 @@",
    "-old",
    "+new",
  ]);
  expect(formatCommitFileDiffLines("Binary files a/x.png and b/x.png differ\n", { path: "x.png", status: "M", binary: true })).toEqual([
    "Binary file changed",
  ]);
  expect(formatCommitFileDiffLines(
    "diff --git a/old.js b/new.js\nsimilarity index 100%\nrename from old.js\nrename to new.js\n",
    { path: "new.js", oldPath: "old.js", status: "R", binary: false },
  )).toEqual(["Renamed: old.js → new.js (no content changes)"]);
  expect(formatCommitFileDiffLines("", { path: "empty.txt", status: "A", binary: false })).toEqual([
    "Empty file added",
  ]);
  expect(source).toContain("loadCommitFiles");
  expect(source).toContain("pickCommitFile");
});
