import { describe, test, expect } from "bun:test";
import { normalizePairChildStatus, collectLiveAgentStates, summarizeBriefingButtonState, buildLocalFallbackBriefing } from "../defaults/mods/agents/briefing_model.js";

describe("pair sub-agent and reviewer status constraints", () => {
  test("normalizePairChildStatus only allows idle, working, and done", () => {
    expect(normalizePairChildStatus("idle", { turn: 0 })).toBe("idle");
    expect(normalizePairChildStatus("working", { turn: 1 })).toBe("working");
    expect(normalizePairChildStatus("done", { turn: 2 })).toBe("done");
    expect(normalizePairChildStatus("starting", { turn: 0 })).toBe("idle");
    expect(normalizePairChildStatus("blocked", { turn: 0 })).toBe("idle");
    expect(normalizePairChildStatus("blocked", { turn: 2 })).toBe("done");
    expect(normalizePairChildStatus("error", { turn: 0 })).toBe("idle");
    expect(normalizePairChildStatus("error", { turn: 1 })).toBe("done");
    expect(normalizePairChildStatus({ state: "blocked" }, { turn: 0 })).toBe("idle");
  });

  test("briefing never classifies pair sub-agent or reviewer as blocked / needsYou", () => {
    const terminals = [
      { address: "t1", state: "live", status: "working", program: { agent: true } },
      {
        address: "t2",
        parent: "t1",
        state: "live",
        status: "blocked",
        turn: 0,
        program: { agent: true },
        labels: { "pair.role": "sub", "pair.main": "t1" },
      },
      {
        address: "t3",
        parent: "t1",
        state: "live",
        status: "blocked",
        turn: 2,
        program: { agent: true },
        labels: { "pair.role": "reviewer", "pair.main": "t1" },
      },
    ];
    const states = collectLiveAgentStates({ agents: [], terminals });
    const sub = states.find((s) => s.addr === "t2");
    const rev = states.find((s) => s.addr === "t3");
    expect(sub?.status).toBe("idle");
    expect(rev?.status).toBe("done");

    const btn = summarizeBriefingButtonState({ agents: [], terminals });
    expect(btn.blockedCount).toBe(0);
    expect(btn.doneCount).toBe(1);

    const local = buildLocalFallbackBriefing({ agents: [], terminals });
    expect(local.pendingDecisions.length).toBe(0);
    expect(local.criticalBlockers.length).toBe(0);
    expect(local.readyToReview.some((x) => x.address === "t3")).toBe(true);
  });
});
