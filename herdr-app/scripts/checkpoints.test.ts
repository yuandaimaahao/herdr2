import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  annotateDiffRows,
  buildSelectionRange,
  buildDisplayItems,
  resolveTargetCandidates,
} from "../defaults/mods/checkpoints/review_model.js";

const source = await readFile(new URL("../defaults/mods/checkpoints/main.js", import.meta.url), "utf8");
const helpersSource = source.slice(source.indexOf("const untab ="), source.indexOf("\nexport default class"));
const {
  diffRows,
  parseUnifiedPatchLines,
  normalizeVisibleCheckpoints,
  isManualCheckpointBookmark,
  isCurrentCheckpoint,
  formatCheckpointDisplay,
  formatCheckpointTooltip,
  computePreRepoGapNotice,
  formatNonGitWorkspaceNotice,
} = new Function(
  `const tr = (en, _zh) => en; ${helpersSource}; return { diffRows, parseUnifiedPatchLines, normalizeVisibleCheckpoints, isManualCheckpointBookmark, isCurrentCheckpoint, formatCheckpointDisplay, formatCheckpointTooltip, computePreRepoGapNotice, formatNonGitWorkspaceNotice };`,
)();

test("parseUnifiedPatchLines extracts multi-file checkpoint hunks cleanly for diffRows", () => {
  const patch = [
    "diff --git a/src/a.rs b/src/a.rs",
    "index 111..222 100644",
    "--- a/src/a.rs",
    "+++ b/src/a.rs",
    "@@ -1,2 +1,2 @@",
    "-old",
    "+new",
    " keep",
  ].join("\n");
  const lines = parseUnifiedPatchLines(patch);
  expect(lines).toEqual(["File: src/a.rs", "@@ -1,2 +1,2 @@", "-old", "+new", " keep"]);
  const rows = diffRows(lines);
  expect(rows[0]).toEqual({ kind: "", text: "File: src/a.rs" });
  expect(rows[2]).toEqual({ kind: "-", number: 1, text: "old" });
  expect(rows[3]).toEqual({ kind: "+", number: 1, text: "new" });
});

test("normalizeVisibleCheckpoints sorts chronologically with initial T0 on top", () => {
  const raw = [
    { turn: 2, prompt: "Second", ts_ms: 200 },
    { turn: 0, ts_ms: 50 },
    { turn: 1, prompt: "First", ts_ms: 100 },
    { turn: 3, prompt: "Third", ts_ms: 300 },
  ];
  expect(normalizeVisibleCheckpoints(raw).map((c: { turn: number }) => c.turn)).toEqual([0, 1, 2, 3]);

  // Empty list returns [] unless includeInitialZero is true, which synthesizes T0 on top.
  expect(normalizeVisibleCheckpoints([], false)).toEqual([]);
  expect(normalizeVisibleCheckpoints([], true)).toEqual([{ turn: 0, synthetic: true, files: [] }]);
  expect(normalizeVisibleCheckpoints([{ turn: 1, prompt: "First", ts_ms: 100 }], true).map((c: { turn: number }) => c.turn)).toEqual([0, 1]);

  // Explicit manual bookmark at turn 0 stays visible at the top without duplicating T0.
  const withBookmark = [
    { turn: 2, prompt: "Second", ts_ms: 200 },
    { turn: 0, label: "manual bookmark", ts_ms: 50 },
    { turn: 1, prompt: "First", ts_ms: 100 },
  ];
  expect(normalizeVisibleCheckpoints(withBookmark, true).map((c: { turn: number }) => c.turn)).toEqual([0, 1, 2]);
});

test("Checkpoints mod is standalone without changes sub-tab toggles", () => {
  expect(source).toContain('id("checkpoints")');
  expect(source).not.toContain("changes-tab-working");
});

test("Checkpoints multi-file patch annotation scopes Shift+Click ranges within one file", () => {
  const patch = [
    "diff --git a/src/a.rs b/src/a.rs",
    "@@ -1,1 +1,1 @@",
    "+alpha",
    "diff --git a/src/b.rs b/src/b.rs",
    "@@ -5,1 +5,2 @@",
    "+beta1",
    "+beta2",
  ].join("\n");
  const rows = diffRows(parseUnifiedPatchLines(patch));
  const annotated = annotateDiffRows(rows, null);
  expect(annotated[0].isFileHeader).toBe(true);
  expect(annotated[2]).toMatchObject({ file: "src/a.rs", newLine: 1, commentable: true });
  expect(annotated[5]).toMatchObject({ file: "src/b.rs", newLine: 5, commentable: true });
  expect(annotated[6]).toMatchObject({ file: "src/b.rs", newLine: 6, commentable: true });

  // Shift+Click across file boundary falls back to the focused file's single line.
  const crossFile = buildSelectionRange(annotated, 2, 5);
  expect(crossFile).toMatchObject({ file: "src/b.rs", startLine: 5, endLine: 5 });

  // Same-file range works cleanly and anchors inline comment under src/b.rs L6.
  const sameFile = buildSelectionRange(annotated, 5, 6);
  expect(sameFile).toMatchObject({ file: "src/b.rs", startLine: 5, endLine: 6 });

  const display = buildDisplayItems(annotated, [{ id: "k1", path: "src/b.rs", side: "new", start_line: 5, end_line: 6, body: "Extract helper" }], null);
  expect(display.items.some((x: { type: string; outdated?: boolean }) => x.type === "comment" && !x.outdated)).toBe(true);

  const targets = resolveTargetCandidates({
    preferredAddr: "a7",
    terminalsList: [
      { address: "t1", state: "live", program: { agent: true, name: "Codex" } },
      { address: "a7", state: "live", program: { agent: true, name: "Claude" } },
    ],
  });
  expect(targets.defaultTarget).toBe("a7");
});

test("AI-labeled latest checkpoint remains Current while manual bookmarks stay restorable", () => {
  const aiLatest = { turn: 4, label: "拆分存储锁并修复死锁", label_source: "ai", prompt: "继续" };
  const manualBookmark = { turn: 4, label: "release-baseline", label_source: "manual", prompt: null };
  const legacyManual = { turn: 4, label: "old-manual", prompt: null };

  expect(isManualCheckpointBookmark(aiLatest)).toBe(false);
  expect(isCurrentCheckpoint(aiLatest, 4, 4)).toBe(true);
  expect(isManualCheckpointBookmark(manualBookmark)).toBe(true);
  expect(isCurrentCheckpoint(manualBookmark, 4, 4)).toBe(false);
  expect(isManualCheckpointBookmark(legacyManual)).toBe(true);
  expect(isCurrentCheckpoint(legacyManual, 4, 4)).toBe(false);

  const tip = formatCheckpointTooltip(aiLatest, 4);
  expect(tip).toContain("拆分存储锁并修复死锁");
  expect(tip).toContain("继续");
});

test("Checkpoints mod wires fault-introduction bisect bar and badges", () => {
  expect(source).toContain('id("ckpt-bisect-bar")');
  expect(source).toContain('id("ckpt-bisect-card")');
  expect(source).toContain('"checkpoint", "bisect"');
});

test("Checkpoints diff wraps long lines and file headers to viewport width in both unified and split modes", () => {
  expect(source).toContain('id("ckpt-diff-mode-toggle")');
  expect(source).toContain('id("ckpt-split-header")');
  expect(source).toContain("list(\n              diffListId,");
  expect(source).not.toContain("v_virtual_list");
  expect(source).not.toContain("checkpoints-diff-x");
  expect(source).toContain(".whitespace_normal().child(row.text)");
});

test("Checkpoints diff renders git-style '-' for removed lines and '+' for added lines without a misleading '+' comment gutter", () => {
  expect(source).toContain('const sign = isDel ? "-" : isAdd ? "+" : "";');
  expect(source).toContain(".text_color(signColor)\n          .child(sign)");
  expect(source).not.toContain('row.commentable ? (hasComment ? "●" : "+") : ""');
});

test("formatCheckpointDisplay keeps user prompt primary with AI summary subtitle, and gap/non-git notices explain missing turns", () => {
  const aiTurn = {
    turn: 19,
    session_turn: 9,
    prompt: "一并存到 docs/ 下，接着按计划开始执行 Milestone 1",
    label: "初始化工作区并落地文档",
    label_source: "ai",
  };
  const disp = formatCheckpointDisplay(aiTurn, 19);
  expect(disp.primary).toBe("一并存到 docs/ 下，接着按计划开始执行 Milestone 1");
  expect(disp.secondary).toBe("初始化工作区并落地文档");
  expect(disp.isAiLabel).toBe(true);
  expect(disp.sessionTurn).toBe(9);

  const tip = formatCheckpointTooltip(aiTurn, 19);
  expect(tip).toContain("一并存到 docs/ 下，接着按计划开始执行 Milestone 1");
  expect(tip).toContain("初始化工作区并落地文档");
  expect(tip).toContain("#9");

  // Pre-Git gap notice explains both legacy offset turns (T0 -> T19) and contiguous late-init turns (T0 -> T1 with session_turn 8).
  expect(computePreRepoGapNotice([{ turn: 0 }, aiTurn])).toContain("T1–T18 (first 8 conversation turns)");
  expect(computePreRepoGapNotice([{ turn: 0 }, { turn: 1, session_turn: 8, prompt: "M1" }])).toContain(
    "First 7 conversation turn(s) ran before Git repo initialization",
  );
  expect(computePreRepoGapNotice([{ turn: 0 }, { turn: 1, session_turn: 1, prompt: "M1" }])).toBeNull();

  // Non-Git workspace notice includes cwd and does not synthesize a fake T0 row.
  expect(normalizeVisibleCheckpoints([], false)).toEqual([]);
  expect(formatNonGitWorkspaceNotice("/home/user/temp")).toContain("/home/user/temp");
  expect(formatNonGitWorkspaceNotice("/home/user/temp")).toContain("not a Git repository");
});
