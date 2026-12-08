export function formatTokens(n) {
  if (typeof n !== "number" || !Number.isFinite(n) || n < 0) return "0";
  if (n >= 1000000) return `${(n / 1000000).toFixed(1).replace(/\.0$/, "")}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  return String(Math.round(n));
}

export function formatElapsed(ms) {
  const totalSec = Math.max(0, Math.floor((Number(ms) || 0) / 1000));
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = String(totalSec % 60).padStart(2, "0");
  if (h >= 24) return `${Math.floor(h / 24)}d ${h % 24}h`;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${s}`;
  return `${m}:${s}`;
}

export const GIT_STATUS_ARGS = ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch"];

export function parseGitPorcelainV2(stdout) {
  let branch = "";
  let ahead = 0;
  let behind = 0;
  let staged = 0;
  let modified = 0;
  let untracked = 0;
  let conflicts = 0;
  const files = [];
  for (const rawLine of String(stdout || "").split("\n")) {
    const line = rawLine.trimEnd();
    if (!line) continue;
    if (line.startsWith("# branch.head ")) {
      branch = line.slice("# branch.head ".length).trim();
    } else if (line.startsWith("# branch.ab ")) {
      const m = /\+(\d+)\s+-(\d+)/.exec(line);
      if (m) {
        ahead = Number(m[1]) || 0;
        behind = Number(m[2]) || 0;
      }
    } else if (line.startsWith("u ")) {
      conflicts += 1;
      const p = line.split(" ").slice(10).join(" ");
      if (p && files.length < 10) files.push(`! ${p}`);
    } else if (line.startsWith("1 ") || line.startsWith("2 ")) {
      const xy = line.slice(2, 4);
      const x = xy[0] || ".";
      const y = xy[1] || ".";
      if (x !== ".") staged += 1;
      if (y !== ".") modified += 1;
      const parts = line.split(" ");
      const pathPart = line.startsWith("2 ") ? parts.slice(9).join(" ").split("\t")[0] : parts.slice(8).join(" ");
      if (pathPart && files.length < 10) files.push(`${xy} ${pathPart}`);
    } else if (line.startsWith("? ")) {
      untracked += 1;
      const p = line.slice(2).trim();
      if (p && files.length < 10) files.push(`?? ${p}`);
    }
  }
  let changedFiles = 0;
  for (const rawLine of String(stdout || "").split("\n")) {
    if (rawLine.startsWith("1 ") || rawLine.startsWith("2 ") || rawLine.startsWith("u ") || rawLine.startsWith("? ")) {
      changedFiles += 1;
    }
  }
  return { branch, ahead, behind, staged, modified, untracked, conflicts, changedFiles, files, ok: true };
}

export function formatGitSummary(info, fallbackBranch, tr = (en) => en) {
  const branch = info?.ok ? (info.branch === "(detached)" ? tr("detached", "游离 HEAD") : info.branch) : (fallbackBranch || "");
  if (!branch && !info?.ok) return null;
  const abParts = [];
  if (info?.ahead > 0) abParts.push(`↑${info.ahead}`);
  if (info?.behind > 0) abParts.push(`↓${info.behind}`);
  const ab = abParts.length ? ` ${abParts.join(" ")}` : "";
  if (!info?.ok) {
    return {
      text: `${branch}`,
      statusKind: "unknown",
      tooltip: tr(`Git branch: ${branch} — click to open Changes`, `Git 分支：${branch} — 点击打开右侧「变更」面板`),
    };
  }
  if (info.conflicts > 0) {
    const label = tr(`${info.conflicts} conflicts`, `${info.conflicts} 处冲突`);
    return {
      text: `${branch}${ab} · ${label}`,
      statusKind: "conflict",
      tooltip: [
        `${branch}${ab} · ${label}`,
        ...info.files,
        tr("Click to open Changes panel", "点击打开右侧「变更」面板"),
      ].join("\n"),
    };
  }
  if (info.changedFiles === 0) {
    const cleanText = tr("clean", "干净");
    return {
      text: `${branch}${ab} · ✓ ${cleanText}`,
      statusKind: "clean",
      tooltip: `${branch}${ab} · ${tr("Working tree clean", "工作区干净")} — ${tr("Click to open Changes panel", "点击打开右侧「变更」面板")}`,
    };
  }
  const details = [];
  if (info.staged > 0) details.push(tr(`${info.staged} staged`, `暂存 ${info.staged}`));
  if (info.modified > 0) details.push(tr(`${info.modified} mod`, `修改 ${info.modified}`));
  if (info.untracked > 0) details.push(tr(`${info.untracked} new`, `新增 ${info.untracked}`));
  const detailStr = details.length > 0 ? ` (${details.join(" · ")})` : "";
  const countStr = tr(`${info.changedFiles} changed`, `${info.changedFiles} 改动`);
  return {
    text: `${branch}${ab} · ${countStr}${detailStr}`,
    statusKind: "dirty",
    tooltip: [
      `${branch}${ab} · ${countStr}${detailStr}`,
      ...info.files,
      info.changedFiles > info.files.length ? tr(`… and ${info.changedFiles - info.files.length} more`, `… 其余 ${info.changedFiles - info.files.length} 个文件`) : "",
      tr("Click to open Changes panel", "点击打开右侧「变更」面板"),
    ].filter(Boolean).join("\n"),
  };
}
