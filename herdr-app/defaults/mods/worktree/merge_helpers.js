// Small shared helpers extracted from merge_dialog.js so merge_dialog.js stays
// comfortably under the 48 KiB per-file ratchet.

import { exec } from "herdr";

export function withAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

export async function runGit(cwd, args, on) {
  if (!cwd) return { ok: false, out: "", err: "" };
  try {
    const r = await exec("git", args, { cwd, on: on || undefined });
    return { ok: r.code === 0, out: (r.stdout ?? "").trim(), err: (r.stderr ?? r.stdout ?? "").trim() };
  } catch (e) {
    return { ok: false, out: "", err: String(e?.message ?? e) };
  }
}

export function statusBadgeMeta(t, status, tr) {
  switch (status) {
    case "working": return { label: tr("Working", "运行中"), color: t.working ?? t.accent ?? "#3b82f6" };
    case "blocked": return { label: tr("Needs you", "待确认"), color: t.blocked ?? "#f59e0b" };
    case "done": return { label: tr("Done", "已完成"), color: t.done ?? "#22c55e" };
    default: return { label: tr("Idle", "空闲"), color: t.muted ?? t.dim };
  }
}

export function mergeCleanupAgentsList({
  isBatch,
  isTempWorktree,
  subAgents,
  resolvedAgents,
  excludeAddresses,
}) {
  const excluded = new Set(Array.isArray(excludeAddresses) ? excludeAddresses.filter(Boolean) : []);
  const out = [];
  const seen = new Set();
  for (const ag of isBatch ? [] : (isTempWorktree && Array.isArray(subAgents) ? subAgents : [])) {
    if (!ag?.address || seen.has(ag.address) || excluded.has(ag.address)) continue;
    seen.add(ag.address);
    out.push(ag);
  }
  for (const ag of Array.isArray(resolvedAgents) ? resolvedAgents : []) {
    if (!ag?.address || seen.has(ag.address) || excluded.has(ag.address)) continue;
    seen.add(ag.address);
    out.push(ag);
  }
  return out;
}
