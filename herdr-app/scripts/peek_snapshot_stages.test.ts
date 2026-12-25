import { describe, expect, test } from "bun:test";
import {
  extractSnapshotStages,
  extractSnapshotTelemetry,
  formatCompactTokens,
  parseAiStagesReply,
  snapshotFingerprint,
} from "../defaults/mods/peek/snapshot_stages.js";
import { classifyEventType, projectEvents } from "../defaults/mods/peek/event_projection.js";

describe("Peek terminal snapshot semantic stage folding & telemetry", () => {
  test("segments Claude/Codex tool steps into explore, edit, verify, and blocker stages", () => {
    const raw = [
      "╭─── Claude Code ───╮",
      "│ ⏺ Read(src/communication/delivery.rs) │",
      "│   Read 120 lines                      │",
      "│ ⏺ Edit(src/communication/delivery.rs) │",
      "│   Added pre-delivery prompt gate      │",
      "│ ⏺ Bash(cargo test --locked)           │",
      "│   test result: ok. 22 passed          │",
      "│ Allow `git push`? [y/n]               │",
      "│ 93.4k / 200k · 46.7% context · $0.18  │",
      "│ ? for shortcuts                       │",
      "╰───────────────────╯",
    ].join("\n");

    const res = extractSnapshotStages(raw);
    expect(res.stages.map((s) => s.phase)).toEqual(["explore", "edit", "verify", "blocker"]);
    expect(res.stages[0].title).toContain("Read(src/communication/delivery.rs)");
    expect(res.stages[2].detail).toContain("test result: ok. 22 passed");
    expect(res.telemetry).toEqual({
      tokensUsed: 93400,
      contextSize: 200000,
      contextPercent: 47,
      costUsd: 0.18,
    });
    expect(formatCompactTokens(93400)).toBe("93.4k");
  });

  test("normalizes timer ticks in snapshotFingerprint and parses AI stage JSON safely", () => {
    const a = "⏺ Bash(cargo test)\n  Running (04s)\n  14k tokens · 78% left";
    const b = "⏺ Bash(cargo test)\n  Running (19s)\n  14k tokens · 78% left";
    expect(snapshotFingerprint(a)).toBe(snapshotFingerprint(b));

    const tel = extractSnapshotTelemetry(a);
    expect(tel.tokensUsed).toBe(14000);
    expect(tel.contextPercent).toBe(22);

    const parsed = parseAiStagesReply(
      '```json\n{"headline":"Verified delivery gate","stages":[{"phase":"explore","text":"Inspected delivery.rs"},{"phase":"invalid","text":"drop me"},{"phase":"verify","text":"22 tests passed"}]}\n```',
    );
    expect(parsed).toMatchObject({
      headline: "Verified delivery gate",
      stages: [
        { phase: "explore", title: "Inspected delivery.rs", fromAi: true },
        { phase: "verify", title: "22 tests passed", fromAi: true },
      ],
    });
  });

  test("projects AI-extracted Pair questions as question cards in Conversation View", () => {
    expect(classifyEventType("pair.question", { source: "ai_extracted", text: "Use option A or B?" })).toBe("question");
    expect(classifyEventType("pair.proposal", { options: ["A", "B"], text: "Choose approach" })).toBe("question");
    expect(classifyEventType("pair.nudged", { nudged_from: "dp_1" })).toBe("task");

    const proj = projectEvents([
      {
        event_id: "evt_q1",
        seq: 1,
        session_id: "t1",
        source: "pair",
        kind: "pair.question",
        task_id: "dp_1",
        payload: {
          dispatch_id: "dp_1",
          task_id: "dp_1",
          task_rev: 0,
          message_id: "ai_q_v0",
          text: "Which branch target should we use?",
          source: "ai_extracted",
        },
        created_at: 1000,
      },
    ]);
    expect(proj.cards).toHaveLength(1);
    expect(proj.cards[0].type).toBe("question");
    expect(proj.cards[0].aiExtracted).toBe(true);
    expect(proj.cards[0].bodyText).toContain("Which branch target");
  });
});
