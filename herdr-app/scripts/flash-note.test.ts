import { test, expect } from "bun:test";
import {
  CRON_DRAFT_KEY,
  normalizeImages,
  noteImageCount,
  collectEntryImages,
  normalizeNotes,
  upsertNote,
  markEntriesSent,
  moveNoteToTrash,
  restoreNoteFromTrash,
  noteEntryStats,
  noteDisplayTitle,
  formatEntriesForSend,
  catalogForPreset,
  buildSendArgs,
  buildTaskDraftFromFlashNote,
  draftSnapshotSignature,
  autoSaveDraftNotes,
} from "../defaults/mods/flash-note/model.js";

test("Flash note model migrates legacy single notes into single-entry groups cleanly", () => {
  const legacy = [
    {
      id: "n1",
      title: "Legacy idea",
      text: "Fix retry jitter",
      createdAt: 1000,
      updatedAt: 2000,
      sentTo: "Claude (a1)",
      sentAt: 2100,
    },
  ];
  const normalized = normalizeNotes(legacy);
  expect(normalized).toHaveLength(1);
  expect(normalized[0].entries).toEqual([
    { id: "n1-e0", text: "Fix retry jitter", sentTo: "Claude (a1)", sentAt: 2100 },
  ]);
  expect(noteEntryStats(normalized[0])).toEqual({
    total: 1,
    sentCount: 1,
    unsentCount: 0,
    allSent: true,
    partialSent: false,
    isGroup: false,
  });
});

test("Flash note model saves, updates, tracks partial sends, and trashes/restores multi-entry groups", () => {
  const { list: savedList, note: group } = upsertNote([], {
    title: "Release checklist",
    entries: [
      { id: "e1", text: "Add mermaid preview" },
      { id: "e2", text: "   " },
      { id: "e3", text: "Add math formula rendering" },
      { id: "e4", text: "Support flash note groups" },
    ],
    now: 5000,
  });

  expect(group).not.toBeNull();
  expect(savedList).toHaveLength(1);
  expect(group!.entries.map((e: any) => e.text)).toEqual([
    "Add mermaid preview",
    "Add math formula rendering",
    "Support flash note groups",
  ]);
  expect(group!.sentTo).toBeNull();
  expect(noteEntryStats(group)).toEqual({
    total: 3,
    sentCount: 0,
    unsentCount: 3,
    allSent: false,
    partialSent: false,
    isGroup: true,
  });
  expect(noteDisplayTitle({ entries: group!.entries, text: group!.text })).toBe("Add mermaid preview");

  // Send only entry e1 and e4 (partial send)
  const partial = markEntriesSent(savedList, group!.id, ["e1", "e4"], "Claude Code (a1)", 6000);
  expect(partial.note).not.toBeNull();
  expect(partial.note!.sentTo).toBeNull(); // still has e3 unsent
  expect(partial.note!.entries.map((e: any) => [e.id, e.sentTo])).toEqual([
    ["e1", "Claude Code (a1)"],
    ["e3", null],
    ["e4", "Claude Code (a1)"],
  ]);
  expect(noteEntryStats(partial.note)).toEqual({
    total: 3,
    sentCount: 2,
    unsentCount: 1,
    allSent: false,
    partialSent: true,
    isGroup: true,
  });

  // Send remaining entry e3 -> whole group becomes sent
  const full = markEntriesSent(partial.list, group!.id, ["e3"], "Codex (a2)", 7000);
  expect(full.note!.sentTo).toBe("Codex (a2)");
  expect(noteEntryStats(full.note)).toEqual({
    total: 3,
    sentCount: 3,
    unsentCount: 0,
    allSent: true,
    partialSent: false,
    isGroup: true,
  });

  // Move to trash & restore preserves all 3 entries and their sent statuses
  const trashed = moveNoteToTrash(full.list, [], group!.id, 8000);
  expect(trashed.list).toHaveLength(0);
  expect(trashed.trash).toHaveLength(1);
  expect(trashed.trash[0].entries).toHaveLength(3);

  const restored = restoreNoteFromTrash(trashed.list, trashed.trash, group!.id, 9000);
  expect(restored.list).toHaveLength(1);
  expect(restored.list[0].entries.map((e: any) => e.id)).toEqual(["e1", "e3", "e4"]);
});

test("formatEntriesForSend keeps single entry plain and formats multi-entry groups cleanly", () => {
  expect(formatEntriesForSend([{ text: "Only one idea" }], "Ignored title")).toBe("Only one idea");
  expect(formatEntriesForSend([{ text: "First idea" }, { text: "Second idea" }], "")).toBe(
    "1. First idea\n\n2. Second idea",
  );
  expect(formatEntriesForSend([{ text: "First idea" }, { text: "Second idea" }], "Sprint Tasks")).toBe(
    "[Sprint Tasks]\n\n1. First idea\n\n2. Second idea",
  );
});

test("catalogForPreset exposes accurate per-model efforts for all ZCode GLM-5 models", () => {
  expect(catalogForPreset({}, "zcode", "GLM-5.4").efforts).toEqual(["low", "high", "max"]);
  expect(catalogForPreset({}, "zcode", "glm-5.4").efforts).toEqual(["low", "high", "max"]);
  expect(catalogForPreset({}, "zcode", "account:bigmodel-individual-coding-plan\\GLM-5.4").efforts).toEqual([
    "low",
    "high",
    "max",
  ]);
  expect(catalogForPreset({}, "zcode", "GLM-5.3").efforts).toEqual(["low", "high", "max"]);
  expect(catalogForPreset({}, "zcode", "GLM-5.3-Flash").efforts).toEqual(["low", "high", "max"]);
  expect(catalogForPreset({}, "zcode", "GLM-5.2").efforts).toEqual(["disabled", "high", "max"]);
  expect(catalogForPreset({}, "zcode", "GLM-5-Turbo").efforts).toEqual(["disabled", "enabled"]);
});

test("buildTaskDraftFromFlashNote creates manual-schedule task drafts from single and grouped flash notes", () => {
  expect(CRON_DRAFT_KEY).toBe("cron.draft");

  const singleZh = buildTaskDraftFromFlashNote({
    title: "",
    entries: [{ id: "e1", text: "检查并修复编译告警" }],
    kind: "acp",
    agent: "antigravity",
    model: "gemini-4-neon-high",
    effort: "HIGH",
    cwd: "/home/u/repo",
    isZh: true,
    sourceNoteId: "note-1",
    now: 123456,
  });
  expect(singleZh).not.toBeNull();
  expect(singleZh!.schedule).toBe("手动执行");
  expect(singleZh!.name).toBe("检查并修复编译告警");
  expect(singleZh!.prompt).toBe("检查并修复编译告警");
  expect(singleZh!.kind).toBe("cli");
  expect(singleZh!.agent).toBe("agy");
  expect(singleZh!.model).toBe("gemini-4-neon-high");
  expect(singleZh!.effort).toBe("high");
  expect(singleZh!.cwd).toBe("/home/u/repo");
  expect(singleZh!.sourceNoteId).toBe("note-1");

  const groupEn = buildTaskDraftFromFlashNote({
    title: "Release Prep",
    entries: [
      { id: "e1", text: "Run smoke suite" },
      { id: "e2", text: "Update changelog" },
    ],
    kind: "cli",
    agent: "codex",
    cwd: "/work/app",
    isZh: false,
    now: 999999,
  });
  expect(groupEn).not.toBeNull();
  expect(groupEn!.schedule).toBe("manual");
  expect(groupEn!.name).toBe("Release Prep");
  expect(groupEn!.prompt).toBe("[Release Prep]\n\n1. Run smoke suite\n\n2. Update changelog");
  expect(groupEn!.kind).toBe("cli");
  expect(groupEn!.agent).toBe("codex");

  expect(buildTaskDraftFromFlashNote({ title: "Empty", entries: [{ id: "e1", text: "   " }], isZh: true })).toBeNull();
});

test("Flash note model supports image-only and text+image entries across save, trash, restore, and task draft", () => {
  const img1 = {
    kind: "image",
    path: "/app/data/flash-note-images/clip-1.png",
    preview: "data/flash-note-images/clip-1.png",
    name: "clip-1.png",
    mimeType: "image/png",
    bytes: 4096,
  };
  const img2 = {
    kind: "image",
    path: "/app/data/flash-note-images/att-2.jpg",
    preview: "data/flash-note-images/att-2.jpg",
    name: "mock.jpg",
    mimeType: "image/jpeg",
    bytes: 8192,
  };

  // Image-only entry is valid and gets a clear fallback display title.
  const { list: saved1, note: imgOnly } = upsertNote([], {
    title: "",
    entries: [{ id: "e1", text: "", images: [img1, img1] }],
    now: 10_000,
  });
  expect(imgOnly).not.toBeNull();
  expect(saved1).toHaveLength(1);
  expect(imgOnly!.entries).toHaveLength(1);
  expect(imgOnly!.entries[0].images).toHaveLength(1); // deduplicated by path
  expect(noteImageCount(imgOnly)).toBe(1);
  expect(noteDisplayTitle(imgOnly)).toBe("[Image] clip-1.png");

  // Multi-entry group with mixed text+image and image-only entries survives trash & restore.
  const { list: saved2, note: mixed } = upsertNote(saved1, {
    id: imgOnly!.id,
    title: "",
    entries: [
      { id: "e1", text: "", images: [img1] },
      { id: "e2", text: "Fix button alignment", images: [img1, img2] },
    ],
    now: 11_000,
  });
  expect(mixed!.entries).toHaveLength(2);
  expect(noteImageCount(mixed)).toBe(3);
  expect(collectEntryImages(mixed!.entries).map((i: any) => i.path)).toEqual([img1.path, img2.path]);
  expect(noteDisplayTitle(mixed)).toBe("Fix button alignment");

  const trashed = moveNoteToTrash(saved2, [], mixed!.id, 12_000);
  const restored = restoreNoteFromTrash(trashed.list, trashed.trash, mixed!.id, 13_000);
  expect(restored.note!.entries[0].images).toEqual(normalizeImages([img1]));
  expect(restored.note!.entries[1].images).toEqual(normalizeImages([img1, img2]));

  // Task draft preserves attached image paths for both mixed and image-only entries.
  const draft = buildTaskDraftFromFlashNote({
    title: "UI Polish",
    entries: restored.note!.entries,
    kind: "acp",
    agent: "claude",
    isZh: false,
    now: 14_000,
  });
  expect(draft).not.toBeNull();
  expect(draft!.prompt).toContain("Fix button alignment");
  expect(draft!.prompt).toContain(`[Attached image: ${img1.path}]`);
  expect(draft!.prompt).toContain(`[Attached image: ${img2.path}]`);

  const imgOnlyDraft = buildTaskDraftFromFlashNote({
    title: "",
    entries: [{ id: "e1", text: "", images: [img1, img2] }],
    kind: "acp",
    agent: "claude",
    isZh: true,
    now: 15_000,
  });
  expect(imgOnlyDraft).not.toBeNull();
  expect(imgOnlyDraft!.name).toBe("[2 Images] clip-1.png");
  expect(imgOnlyDraft!.prompt).toBe(`[Attached image: ${img1.path}]\n[Attached image: ${img2.path}]`);
});

test("autoSaveDraftNotes persists non-empty ideas automatically without duplicates", () => {
  // Empty draft is skipped.
  const empty = autoSaveDraftNotes([], { id: null, title: "Draft", entries: [{ id: "e1", text: "   " }], lastSignature: "", now: 1000 });
  expect(empty.saved).toBe(false);
  expect(empty.list).toBeNull();

  // First non-empty entry auto-creates a saved note and returns its id + signature.
  const first = autoSaveDraftNotes([], {
    id: null,
    title: "",
    entries: [{ id: "e1", text: "Remember to add unit tests" }],
    lastSignature: "",
    now: 2000,
  });
  expect(first.saved).toBe(true);
  expect(first.id).toBeTruthy();
  expect(first.list).toHaveLength(1);
  expect(first.signature).toBe(draftSnapshotSignature("", [{ id: "e1", text: "Remember to add unit tests" }]));

  // Identical snapshot skips redundant writes.
  const unchanged = autoSaveDraftNotes(first.list, {
    id: first.id,
    title: "",
    entries: [{ id: "e1", text: "Remember to add unit tests" }],
    lastSignature: first.signature,
    now: 3000,
  });
  expect(unchanged.saved).toBe(false);

  // Adding a second idea updates the SAME note in place (no duplicate note created).
  const second = autoSaveDraftNotes(first.list, {
    id: first.id,
    title: "Testing ideas",
    entries: [
      { id: "e1", text: "Remember to add unit tests" },
      { id: "e2", text: "Also verify auto-save on blur" },
    ],
    lastSignature: first.signature,
    now: 4000,
  });
  expect(second.saved).toBe(true);
  expect(second.id).toBe(first.id);
  expect(second.list).toHaveLength(1);
  expect(second.note!.entries).toHaveLength(2);
  expect(second.note!.title).toBe("Testing ideas");
});

test("buildSendArgs always puts -- before the address so leading-dash notes parse", () => {
  // Plain text.
  expect(buildSendArgs({ address: "t104", text: "fix the login bug" })).toEqual([
    "send", "--json", "--", "t104", "fix the login bug",
  ]);
  // Leading-dash notes ride behind the separator instead of parsing as flags.
  expect(buildSendArgs({ address: "t104", text: "- fix bug" })).toEqual(["send", "--json", "--", "t104", "- fix bug"]);
  expect(buildSendArgs({ address: "t104", text: "--flag" })).toEqual(["send", "--json", "--", "t104", "--flag"]);
  expect(buildSendArgs({ address: "t104", text: "- [ ] item" })).toEqual(["send", "--json", "--", "t104", "- [ ] item"]);
  // Steer mode adds its flag before the separator.
  expect(buildSendArgs({ address: "a3", text: "hi", steer: true })).toEqual([
    "send", "--json", "--steer", "--", "a3", "hi",
  ]);
  // Image attachments keep their flags before the separator, text stays last.
  expect(buildSendArgs({ address: "t1", text: "see shot", images: ["/tmp/a.png", "/tmp/b.png"] })).toEqual([
    "send", "--json", "--image", "/tmp/a.png", "--image", "/tmp/b.png", "--", "t1", "see shot",
  ]);
  // Empty text omits the trailing argument entirely.
  expect(buildSendArgs({ address: "t1" })).toEqual(["send", "--json", "--", "t1"]);
  expect(buildSendArgs({ address: "t1", images: ["/tmp/a.png"] })).toEqual([
    "send", "--json", "--image", "/tmp/a.png", "--", "t1",
  ]);
});
