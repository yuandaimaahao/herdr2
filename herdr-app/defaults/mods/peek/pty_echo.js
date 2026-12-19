// Pure optimistic local echo state & reconciliation helpers for PTY/CLI agent conversations.

import { parseUserEnvelope } from "./acp_model.js";

const TS_SKEW_MS = 2000;
const MAX_PENDING_PER_TERMINAL = 32;

function collapseWs(raw) {
  return String(raw ?? "")
    .replace(/\r\n?/g, "\n")
    .replace(/\s+/g, " ")
    .trim();
}

function escapeRegExp(str) {
  return String(str ?? "").replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function baseName(src) {
  const clean = String(src ?? "").trim().replace(/[\\/]+$/, "");
  if (!clean) return "";
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || "";
}

/**
 * Matches Core `put::clean` + `stage_in` collision suffix (`name-2.ext`).
 */
function buildStagedNameMatcher(name) {
  const raw = baseName(name);
  if (!raw) return null;
  const safe = raw.replace(/[^a-zA-Z0-9._-]/g, "_").replace(/^\.+/, "") || "file";
  const dot = safe.lastIndexOf(".");
  if (dot > 0) {
    const stem = escapeRegExp(safe.slice(0, dot));
    const ext = escapeRegExp(safe.slice(dot));
    return new RegExp(`(?:^|[\\s/\\\\])${stem}(?:-\\d+)?${ext}(?:$|[\\s])`);
  }
  const stem = escapeRegExp(safe);
  return new RegExp(`(?:^|[\\s/\\\\])${stem}(?:-\\d+)?(?:$|[\\s])`);
}

function normalizeEchoAttachments(rawAttachments) {
  if (!Array.isArray(rawAttachments) || rawAttachments.length === 0) return [];
  return rawAttachments
    .filter((att) => att && typeof att === "object")
    .map((att) => {
      const path = att.path ? String(att.path) : null;
      const uri = att.uri ? String(att.uri) : null;
      const name = String(att.name || baseName(path || uri || "") || att.kind || "attachment");
      return {
        kind: String(att.kind || "resource"),
        mime_type: att.mime_type ?? att.mimeType ?? null,
        name,
        path,
        uri,
        text: att.summary ? String(att.summary) : (att.text ? String(att.text) : null),
        bytes: Number.isFinite(Number(att.bytes)) ? Number(att.bytes) : null,
      };
    });
}

function collectUserEntries(serverEntries) {
  const users = [];
  if (!Array.isArray(serverEntries)) return users;
  for (let i = 0; i < serverEntries.length; i++) {
    const entry = serverEntries[i];
    if (entry && typeof entry === "object" && entry.kind === "user") {
      users.push(entry);
    }
  }
  return users;
}

function hasAttachmentHint(text, echo) {
  const hay = String(text ?? "");
  if (!hay) return false;
  if (echo.attachmentPaths.some((p) => p && hay.includes(p))) return true;
  if (echo.attachmentNames.some((n) => n && hay.includes(n))) return true;
  if (echo.stagedMatchers.some((re) => re.test(hay))) return true;
  if (/\[Attached folder:/i.test(hay) || /\[Image\b/i.test(hay) || /<image\b/i.test(hay)) return true;
  return false;
}

function entryBodyText(entry) {
  const raw = String(entry?.text ?? "");
  const env = parseUserEnvelope(raw, entry?.from ?? null);
  return (env.body || raw).replace(/\r\n?/g, "\n").trim();
}

/**
 * Returns true when a server `user` entry corresponds to a pending PTY optimistic echo.
 */
export function echoMatchesUserEntry(echo, entry) {
  if (!echo || !entry || entry.kind !== "user") return false;
  const entryTs = Number(entry.ts_ms) || 0;
  if (echo.ts_ms > 0 && entryTs > 0 && entryTs + TS_SKEW_MS < echo.ts_ms) {
    return false;
  }

  const body = entryBodyText(entry);
  const canonEntry = collapseWs(body);
  const canonText = echo.canonText;
  const canonMatch = echo.canonMatch;
  const entryHasAtts = Array.isArray(entry.attachments) && entry.attachments.length > 0;

  if (canonMatch && canonEntry === canonMatch) return true;
  if (canonText && canonEntry === canonText) return true;

  if (echo.hasAttachments) {
    if (canonText) {
      if (canonEntry.startsWith(`${canonText} `)) {
        const rest = canonEntry.slice(canonText.length);
        if (entryHasAtts || hasAttachmentHint(rest, echo)) return true;
      }
      if (entryHasAtts && canonEntry === canonText) return true;
    } else {
      if (entryHasAtts) return true;
      if (canonMatch && canonEntry.includes(canonMatch)) return true;
      if (hasAttachmentHint(body, echo)) return true;
    }
  }

  // Handle providers (e.g. agy) that fold multiple queued stdin lines into one Entry::User.
  if (canonText && body.includes("\n")) {
    const lines = body.split("\n");
    for (const rawLine of lines) {
      const line = collapseWs(rawLine);
      if (!line) continue;
      if (line === canonText) return true;
      if (echo.hasAttachments && line.startsWith(`${canonText} `)) {
        const rest = line.slice(canonText.length);
        if (entryHasAtts || hasAttachmentHint(rest, echo)) return true;
      }
    }
  }

  return false;
}

/**
 * Reconciles pending PTY optimistic echoes 1-to-1 (FIFO) against server `entries`.
 * Returns the original `pendingEchoes` array reference when nothing changed.
 */
export function reconcilePtyEchoes(serverEntries, pendingEchoes) {
  if (!Array.isArray(pendingEchoes) || pendingEchoes.length === 0) return [];
  const serverUsers = collectUserEntries(serverEntries);

  const used = new Set();
  const remaining = [];
  const matched = [];
  let changed = false;

  for (let echoIdx = 0; echoIdx < pendingEchoes.length; echoIdx++) {
    const echo = pendingEchoes[echoIdx];
    const startIdx = serverUsers.length < echo.baselineUserCount ? 0 : echo.baselineUserCount;
    let foundIdx = -1;
    for (let i = startIdx; i < serverUsers.length; i++) {
      if (used.has(i)) continue;
      if (echoMatchesUserEntry(echo, serverUsers[i])) {
        foundIdx = i;
        break;
      }
    }
    if (foundIdx >= 0) {
      used.add(foundIdx);
      matched.push({ echoIdx, foundIdx });
      changed = true;
    } else {
      remaining.push({ echoIdx, echo });
    }
  }

  if (remaining.length === 0) return [];

  let baselineAdjusted = false;
  const next = remaining.map(({ echoIdx, echo }) => {
    let nextBaseline = serverUsers.length < echo.baselineUserCount ? serverUsers.length : echo.baselineUserCount;
    for (const m of matched) {
      if (m.echoIdx < echoIdx && nextBaseline <= m.foundIdx) {
        nextBaseline = m.foundIdx + 1;
      }
    }
    if (nextBaseline !== echo.baselineUserCount) {
      baselineAdjusted = true;
      return { ...echo, baselineUserCount: nextBaseline };
    }
    return echo;
  });

  if (!changed && !baselineAdjusted) return pendingEchoes;
  return next;
}

/**
 * Builds the merged entries array (server entries followed by still-pending echoes).
 * Returns `serverEntries` directly when no echoes are pending.
 */
export function mergePtyEchoEntries(serverEntries, pendingEchoes) {
  const base = Array.isArray(serverEntries) ? serverEntries : [];
  if (!Array.isArray(pendingEchoes) || pendingEchoes.length === 0) return base;
  const out = base.slice();
  for (const echo of pendingEchoes) {
    out.push({
      kind: "user",
      turn: echo.turn,
      from: null,
      text: echo.displayText,
      attachments: echo.attachments,
      ts_ms: echo.ts_ms,
      pending: echo.status === "pending",
    });
  }
  return out;
}

/**
 * Creates a per-terminal optimistic echo store with memoized merged entry arrays.
 */
export function createPtyEchoStore() {
  const byTerminal = new Map();
  const mergeCache = new Map();
  let seq = 0;

  const setList = (terminal, next) => {
    if (!next || next.length === 0) {
      byTerminal.delete(terminal);
      mergeCache.delete(terminal);
    } else {
      byTerminal.set(terminal, next);
      mergeCache.delete(terminal);
    }
  };

  return {
    add(terminal, { text = "", matchText = "", attachments = [], serverEntries = [], turn = 1, ts_ms = Date.now() } = {}) {
      if (!terminal) return null;
      const normAttachments = normalizeEchoAttachments(attachments);
      const cleanText = String(text ?? "").trim();
      const cleanMatch = String(matchText ?? cleanText).trim();
      if (!cleanText && !cleanMatch && normAttachments.length === 0) return null;

      const id = `pty-echo-${++seq}`;
      const baselineUserCount = collectUserEntries(serverEntries).length;
      const attachmentNames = [...new Set(normAttachments.map((a) => a.name).filter(Boolean))];
      const attachmentPaths = [...new Set(normAttachments.map((a) => a.path).filter(Boolean))];
      const stagedMatchers = attachmentNames.map(buildStagedNameMatcher).filter(Boolean);
      const echo = {
        id,
        displayText: cleanText,
        text: cleanText,
        matchText: cleanMatch,
        canonText: collapseWs(cleanText),
        canonMatch: collapseWs(cleanMatch),
        attachments: normAttachments,
        hasAttachments: normAttachments.length > 0,
        attachmentNames,
        attachmentPaths,
        stagedMatchers,
        turn: Math.max(1, Number(turn) || 1),
        ts_ms: Number(ts_ms) || Date.now(),
        baselineUserCount,
        status: "pending",
      };
      const prev = byTerminal.get(terminal) ?? [];
      const next = prev.length >= MAX_PENDING_PER_TERMINAL
        ? [...prev.slice(prev.length - MAX_PENDING_PER_TERMINAL + 1), echo]
        : [...prev, echo];
      setList(terminal, next);
      return id;
    },

    markSent(terminal, echoId) {
      if (!terminal || !echoId) return;
      const prev = byTerminal.get(terminal);
      if (!prev || prev.length === 0) return;
      let changed = false;
      const next = prev.map((echo) => {
        if (echo.id === echoId && echo.status !== "sent") {
          changed = true;
          return { ...echo, status: "sent" };
        }
        return echo;
      });
      if (changed) setList(terminal, next);
    },

    drop(terminal, echoId) {
      if (!terminal || !echoId) return;
      const prev = byTerminal.get(terminal);
      if (!prev || prev.length === 0) return;
      const next = prev.filter((echo) => echo.id !== echoId);
      if (next.length !== prev.length) setList(terminal, next);
    },

    reconcile(terminal, serverEntries) {
      if (!terminal) return [];
      const prev = byTerminal.get(terminal);
      if (!prev || prev.length === 0) return [];
      const next = reconcilePtyEchoes(serverEntries, prev);
      if (next !== prev) setList(terminal, next);
      return next;
    },

    merge(terminal, serverEntries) {
      const base = Array.isArray(serverEntries) ? serverEntries : [];
      if (!terminal) return base;
      const echoes = byTerminal.get(terminal);
      if (!echoes || echoes.length === 0) return base;
      const cached = mergeCache.get(terminal);
      if (cached && cached.server === base && cached.echoes === echoes) {
        return cached.merged;
      }
      const merged = mergePtyEchoEntries(base, echoes);
      mergeCache.set(terminal, { server: base, echoes, merged });
      return merged;
    },

    clear(terminal) {
      if (!terminal) return;
      byTerminal.delete(terminal);
      mergeCache.delete(terminal);
    },

    list(terminal) {
      return terminal ? (byTerminal.get(terminal) ?? []) : [];
    },

    size(terminal) {
      return terminal ? (byTerminal.get(terminal)?.length ?? 0) : 0;
    },
  };
}
