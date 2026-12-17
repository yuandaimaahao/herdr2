import type { Attempt, CoordinatorAwareness, PriorEvidence, SpecRevision, Task, WorktreeGovernanceSummary } from "./types";

export function governanceNeedsWarning(summary: WorktreeGovernanceSummary): boolean {
  return summary.quarantined + summary.unverified + summary.orphans > 0;
}

export function shortSha(value: string): string {
  const text = value.trim();
  return text.length > 12 ? text.slice(0, 7) : text;
}

export function awarenessWarningKey(view: CoordinatorAwareness): string | null {
  if (view.hookIssue === "core_unreachable") return "aware.warn.core_unreachable";
  if (view.hookIssue === "custom_settings") return "aware.warn.custom_settings";
  if (view.launchSource === "shell") return "aware.warn.shell";
  if (view.launchSource === "fresh_fallback") return "aware.warn.fresh_fallback";
  return null;
}

export function clipText(value: string, limit = 160): string {
  const text = value.trim();
  return text.length > limit ? `${text.slice(0, limit - 1)}…` : text;
}

function supersededVersions(revisions: SpecRevision[]): Set<number> {
  return new Set(
    revisions.flatMap((rev) => (rev.kind === "replace" && rev.targetVersion != null ? [rev.targetVersion] : [])),
  );
}

export function effectiveChangePreview(task: Pick<Task, "effectiveChange" | "specRevisions" | "spec">): string {
  if (task.effectiveChange?.trim()) return clipText(task.effectiveChange);
  const revisions = task.specRevisions ?? [];
  const dropped = supersededVersions(revisions);
  const live = [...revisions].reverse().find((rev) => !dropped.has(rev.version));
  return clipText(live?.text || task.spec.change);
}

export function latestAttempt(attempts: readonly Attempt[]): Attempt | undefined {
  return [...attempts].sort((a, b) => (a.startedAt < b.startedAt ? -1 : a.startedAt > b.startedAt ? 1 : a.id < b.id ? -1 : 1)).at(-1);
}

export function unconfirmedRevisions(attempts: readonly Attempt[]): number[] {
  return latestAttempt(attempts)?.unconfirmedRevisions ?? [];
}

export function showSpecMeta(task: Pick<Task, "specVersion" | "specRevisions">, attempts: readonly Attempt[]): boolean {
  return (task.specVersion ?? 0) > 0 || (task.specRevisions?.length ?? 0) > 0 || unconfirmedRevisions(attempts).length > 0;
}

export function rebaseCommand(
  task: Pick<Task, "key" | "runId" | "status" | "delivery">,
  attempts: readonly Pick<Attempt, "failure">[],
): string | null {
  const conflict = attempts.some((item) => item.failure?.kind === "merge_conflict");
  const gitApproval = task.status === "awaiting_approval" && Boolean(task.delivery?.candidate?.commit);
  if (!conflict && !gitApproval) return null;
  return `h2 drove rebase ${task.key} --run ${task.runId} [--delegate]`;
}

export function priorEvidenceRows(items: readonly PriorEvidence[]): {
  sha: string;
  recoveryRef: string;
  hadVerify: boolean;
  hadReview: boolean;
  superseded: boolean;
}[] {
  return items.map((item) => ({
    sha: shortSha(item.oldCandidate),
    recoveryRef: item.recoveryRef,
    hadVerify: item.hadVerify,
    hadReview: item.hadReview,
    superseded: item.superseded,
  }));
}

export function labeledToken(prefix: "aware.src" | "aware.evt", value: string | undefined): string | null {
  if (!value) return null;
  return `${prefix}.${value}`;
}

export const GOVERNANCE_COMMANDS = [
  { key: "gov.cmd.list", command: "h2 drove worktrees" },
  { key: "gov.cmd.gc", command: "h2 drove gc --dry-run" },
  { key: "gov.cmd.recovery", command: "h2 drove recovery list" },
] as const;
