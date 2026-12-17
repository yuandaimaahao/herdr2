import { expect, test } from "bun:test";
import {
  awarenessWarningKey,
  effectiveChangePreview,
  governanceNeedsWarning,
  priorEvidenceRows,
  rebaseCommand,
  shortSha,
  showSpecMeta,
  unconfirmedRevisions,
} from "../src/governance";
import type { Attempt, CoordinatorAwareness, PriorEvidence, Task, WorktreeGovernanceSummary } from "../src/types";

function summary(patch: Partial<WorktreeGovernanceSummary>): WorktreeGovernanceSummary {
  return {
    occupied: 0,
    retired: 0,
    quarantined: 0,
    retry: 0,
    unverified: 0,
    orphans: 0,
    attentionItems: [],
    ...patch,
  };
}

function awareness(patch: Partial<CoordinatorAwareness>): CoordinatorAwareness {
  return {
    hostSession: "t1",
    launchSource: "managed",
    recoveryPending: false,
    pendingMidTurnNotice: false,
    generation: 1,
    ...patch,
  };
}

const task = {
  key: "impl",
  runId: "run_1",
  status: "awaiting_approval",
  spec: { target: "src", change: "original change", acceptance: "works" },
  specVersion: 2,
  effectiveChange: "",
  specRevisions: [
    { version: 1, kind: "replace", targetVersion: 0, text: "replaced base", createdAt: "", delivered: true, acknowledged: true },
    { version: 2, kind: "append", text: "keep this requirement", createdAt: "", delivered: true, acknowledged: false },
  ],
  delivery: { worktree: "/tmp/wt", candidate: { commit: "abcdef1234567890", targetBranch: "main" } },
} as Task;

test("governance warning ignores quiet retry-only counts", () => {
  expect(governanceNeedsWarning(summary({ retry: 3, retired: 2 }))).toBe(false);
  expect(governanceNeedsWarning(summary({ orphans: 1 }))).toBe(true);
  expect(governanceNeedsWarning(summary({ quarantined: 1, unverified: 1 }))).toBe(true);
});

test("awareness warnings stay on hook and launch class, not raw commands", () => {
  expect(awarenessWarningKey(awareness({}))).toBeNull();
  expect(awarenessWarningKey(awareness({ hookIssue: "core_unreachable", launchSource: "shell" }))).toBe("aware.warn.core_unreachable");
  expect(awarenessWarningKey(awareness({ hookIssue: "custom_settings" }))).toBe("aware.warn.custom_settings");
  expect(awarenessWarningKey(awareness({ launchSource: "shell" }))).toBe("aware.warn.shell");
  expect(awarenessWarningKey(awareness({ launchSource: "fresh_fallback" }))).toBe("aware.warn.fresh_fallback");
  expect(awarenessWarningKey(awareness({ launchSource: "managed_resume", lastContextEvent: "mid_turn" }))).toBeNull();
});

test("prior evidence, spec preview, and rebase hint classify without paths", () => {
  expect(shortSha("abcdef1234567890")).toBe("abcdef1");
  const rows = priorEvidenceRows([{
    oldCandidate: "deadbeefcafebabe",
    oldBase: "base",
    oldTree: "tree",
    supersededAt: "2026-01-01T00:00:00Z",
    recoveryRef: "refs/herdr2/recovery/keep",
    hadVerify: true,
    hadReview: false,
    superseded: true,
  } satisfies PriorEvidence]);
  expect(rows).toEqual([{
    sha: "deadbee",
    recoveryRef: "refs/herdr2/recovery/keep",
    hadVerify: true,
    hadReview: false,
    superseded: true,
  }]);
  expect(JSON.stringify(rows)).not.toContain("/tmp");
  expect(effectiveChangePreview(task)).toBe("keep this requirement");
  expect(showSpecMeta(task, [])).toBe(true);
  const older = { id: "a1", startedAt: "2026-01-01T00:00:00Z", unconfirmedRevisions: [1] } as Attempt;
  const newer = { id: "a2", startedAt: "2026-01-02T00:00:00Z", unconfirmedRevisions: [2] } as Attempt;
  expect(unconfirmedRevisions([newer, older])).toEqual([2]);
  expect(rebaseCommand(task, [])).toBe("h2 drove rebase impl --run run_1 [--delegate]");
  expect(rebaseCommand({ ...task, status: "running", delivery: { worktree: "/tmp/wt", providerHash: "hash" } }, [])).toBeNull();
  expect(rebaseCommand(
    { ...task, status: "failed" },
    [{ failure: { kind: "merge_conflict", message: "conflict" } } as Attempt],
  )).toBe("h2 drove rebase impl --run run_1 [--delegate]");
});
