// Pure formatting and transcript-grouping helpers for the Sessions mod.

export const MAX_ENTRY_CHARS = 12000;

const defaultTr = (en) => en;

export function folderBasename(rawPath) {
  const s = String(rawPath ?? "").trim().replace(/[\\/]+$/, "");
  if (!s) return "";
  const parts = s.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? s;
}

export function formatFriendlyTime(tsMs, tr = defaultTr) {
  const ts = Number(tsMs) || 0;
  if (ts <= 0) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return tr("Just now", "刚刚");
  if (diffSec < 3600) {
    const m = Math.floor(diffSec / 60);
    return tr(`${m}m ago`, `${m} 分钟前`);
  }
  if (diffSec < 86400) {
    const h = Math.floor(diffSec / 3600);
    return tr(`${h}h ago`, `${h} 小时前`);
  }
  const days = Math.floor(diffSec / 86400);
  if (days === 1) return tr("Yesterday", "昨天");
  if (days < 7) return tr(`${days}d ago`, `${days} 天前`);
  const d = new Date(ts);
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${mm}-${dd}`;
}

export function formatEntryClock(tsMs) {
  const ts = Number(tsMs) || 0;
  if (ts <= 0) return "";
  const d = new Date(ts);
  const hh = String(d.getHours()).padStart(2, "0");
  const mi = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mi}`;
}

/**
 * Strips internal handoff/envelope wrappers from session titles so rows read cleanly.
 */
export function formatCleanSessionTitle(raw, maxChars = 110, tr = defaultTr) {
  let s = String(raw ?? "")
    .replace(/<\/?h2\b[^>]*>/gi, " ")
    .replace(/<herdr2-handoff\b[^>]*>[\s\S]*?<\/herdr2-handoff>/gi, " ")
    .replace(/<\/?herdr2-handoff\b[^>]*>/gi, " ")
    .replace(/<\/?pasted_content\b[^>]*>/gi, " ")
    .replace(/[\r\n\t]+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim();

  const goalMatch = s.match(/承接上一轮目标继续推进[：:]\s*(.+)$/);
  if (goalMatch && goalMatch[1]?.trim()) {
    s = `${tr("[Handoff] ", "[接力] ")}${goalMatch[1].trim()}`;
  } else if (/^\[来自\s+[^\]]+的旁路讨论\]/.test(s)) {
    const rest = s
      .replace(/^\[来自\s+[^\]]+的旁路讨论\]\s*/, "")
      .replace(/^请先阅读并消化上述携带的交接上下文[。.]?[^。.]*[。.]?\s*/, "")
      .replace(/（当前为只读旁路讨论[^）]*）\s*/g, "")
      .trim();
    s = rest ? `${tr("[Side chat] ", "[旁路] ")}${rest}` : tr("Side chat discussion", "旁路讨论会话");
  }

  return s.length > maxChars ? `${s.slice(0, maxChars)}…` : s;
}

export function cleanUserPromptText(raw) {
  let s = String(raw ?? "").replace(/\r\n/g, "\n");
  s = s
    .replace(/^<h2\b[^>]*>\s*/i, "")
    .replace(/\s*<\/h2>$/i, "")
    .replace(/^<herdr2-handoff\b[^>]*>[\s\S]*?<\/herdr2-handoff>\s*/i, "")
    .replace(/<\/?pasted_content\b[^>]*>/gi, "")
    .trim();
  if (s.length > MAX_ENTRY_CHARS) return `${s.slice(0, MAX_ENTRY_CHARS)}\n…`;
  return s;
}

export function cleanSingleLine(raw, maxChars = 140) {
  const s = String(raw ?? "")
    .replace(/<\/?pasted_content\b[^>]*>/gi, " ")
    .replace(/<\/?herdr2-handoff\b[^>]*>/gi, " ")
    .replace(/[\r\n\t]+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim();
  return s.length > maxChars ? `${s.slice(0, maxChars)}…` : s;
}

export function clipBodyText(raw) {
  const s = String(raw ?? "").replace(/\r\n/g, "\n").trim();
  if (s.length <= MAX_ENTRY_CHARS) return s;
  return `${s.slice(0, MAX_ENTRY_CHARS)}\n…`;
}

export function parseAssistantBlocks(raw) {
  const text = clipBodyText(raw);
  if (!text) return [];
  const lines = text.split("\n");
  const blocks = [];
  let inFence = false;
  let fenceLang = "";
  let buf = [];

  const flushProse = () => {
    if (!buf.length) return;
    const joined = buf.join("\n").trim();
    if (joined) {
      for (const para of joined.split(/\n{2,}/)) {
        const p = para.trim();
        if (p) blocks.push({ kind: "prose", text: p });
      }
    }
    buf = [];
  };

  for (const line of lines) {
    const trimmed = line.trimStart();
    const fenceMatch = trimmed.match(/^```([\w.+-]*)\s*$/);
    if (fenceMatch) {
      if (!inFence) {
        flushProse();
        inFence = true;
        fenceLang = fenceMatch[1] || "";
      } else {
        blocks.push({ kind: "code", lang: fenceLang, text: buf.join("\n") });
        buf = [];
        inFence = false;
        fenceLang = "";
      }
      continue;
    }
    buf.push(line);
  }
  if (inFence) {
    blocks.push({ kind: "code", lang: fenceLang, text: buf.join("\n") });
  } else {
    flushProse();
  }
  return blocks;
}

export function cleanInlineMarkdown(line) {
  return String(line ?? "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/`([^`]+)`/g, "$1");
}

/**
 * Groups consecutive intermediate steps (`thought`, `tool_call`, `plan`) into
 * collapsible `activity_group` items so the conversation detail view shows only
 * dialogue (`user` / `assistant`) by default while keeping steps accessible on demand.
 */
export function groupTranscriptItems(rawEntries, tr = defaultTr) {
  const entries = Array.isArray(rawEntries) ? rawEntries : [];
  const items = [];
  let pendingGroup = null;

  const flushGroup = () => {
    if (pendingGroup && pendingGroup.steps.length > 0) {
      items.push(pendingGroup);
    }
    pendingGroup = null;
  };

  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (!entry || typeof entry !== "object") continue;
    const kind = String(entry.kind || entry.type || "");

    if (kind === "thought") {
      const text = clipBodyText(entry.text);
      if (!text) continue;
      if (!pendingGroup) {
        pendingGroup = {
          kind: "activity_group",
          id: `act-${i}`,
          turn: Number(entry.turn) || 0,
          thoughtCount: 0,
          toolCount: 0,
          planCount: 0,
          steps: [],
        };
      }
      pendingGroup.thoughtCount += 1;
      pendingGroup.steps.push({ kind: "thought", idx: i, text, ts_ms: entry.ts_ms });
      continue;
    }

    if (kind === "tool_call") {
      const title = cleanSingleLine(entry.title || entry.tool_kind || tr("Tool call", "工具调用"), 160);
      if (!pendingGroup) {
        pendingGroup = {
          kind: "activity_group",
          id: `act-${i}`,
          turn: Number(entry.turn) || 0,
          thoughtCount: 0,
          toolCount: 0,
          planCount: 0,
          steps: [],
        };
      }
      pendingGroup.toolCount += 1;
      pendingGroup.steps.push({ kind: "tool_call", idx: i, title, status: entry.status, ts_ms: entry.ts_ms });
      continue;
    }

    if (kind === "plan" && Array.isArray(entry.items) && entry.items.length > 0) {
      const summary = cleanSingleLine(entry.items.join(" · "), 180);
      if (!summary) continue;
      if (!pendingGroup) {
        pendingGroup = {
          kind: "activity_group",
          id: `act-${i}`,
          turn: Number(entry.turn) || 0,
          thoughtCount: 0,
          toolCount: 0,
          planCount: 0,
          steps: [],
        };
      }
      pendingGroup.planCount += 1;
      pendingGroup.steps.push({ kind: "plan", idx: i, summary, ts_ms: entry.ts_ms });
      continue;
    }

    if (kind === "user") {
      const body = cleanUserPromptText(entry.text);
      if (!body) continue;
      flushGroup();
      items.push({ kind: "user", idx: i, entry, body });
      continue;
    }

    if (kind === "assistant") {
      const body = clipBodyText(entry.text);
      if (!body) continue;
      flushGroup();
      items.push({ kind: "assistant", idx: i, entry, body });
      continue;
    }

    if (kind === "error") {
      const msg = cleanSingleLine(entry.message || entry.text, 240);
      if (!msg) continue;
      flushGroup();
      items.push({ kind: "error", idx: i, msg });
    }
  }

  flushGroup();
  return items;
}

export function formatActivityGroupSummary(group, tr = defaultTr) {
  const parts = [];
  if (group.thoughtCount > 0) {
    parts.push(tr("Thought", "思考过程"));
  }
  if (group.toolCount > 0) {
    parts.push(
      tr(
        `${group.toolCount} tool call${group.toolCount === 1 ? "" : "s"}`,
        `${group.toolCount} 次工具调用`,
      ),
    );
  }
  if (group.planCount > 0) {
    parts.push(tr("Plan", "执行计划"));
  }
  return parts.length > 0 ? parts.join(" · ") : tr("Steps", "中间步骤");
}

/**
 * Worktree badge metadata for a session: null for main-repository sessions,
 * otherwise a compact label (`Worktree · <branch or name>`) plus tooltip text
 * carrying the branch and the worktree path.
 */
export function formatWorktreeBadge(session, tr = defaultTr) {
  const s = session ?? {};
  if (!s.is_worktree) return null;
  const name = String(s.worktree_name ?? "").trim();
  const branch = String(s.worktree_branch ?? "").trim();
  const word = tr("Worktree", "工作树");
  const detail = branch || name;
  return {
    label: detail ? `${word} · ${detail}` : word,
    tooltip: [word, branch, name, String(s.cwd ?? "").trim()].filter(Boolean).join(" · "),
  };
}

/**
 * The folder a session should be read or resumed in: the session's own
 * workspace path when attributed (worktree sessions resume in their own
 * directory), otherwise the caller's fallback chain.
 */
export function resolveSessionCwd(session, fallbackCwd) {
  const own = String(session?.cwd ?? "").trim();
  return own || String(fallbackCwd ?? "").trim();
}
