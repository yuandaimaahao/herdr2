// Pure deterministic + optional Core AI stage segmentation and footer telemetry
// extraction for raw CLI terminal snapshots in Peek Conversation View.
// Dependency-free so Bun unit tests can import it directly.

const STAGE_PHASES = new Set(["explore", "edit", "verify", "blocker", "summary"]);

const CHROME_BORDER_RE = /^[│┃╭╮╯╰┌┐└┘─━═║╔╗╚╝\s·•-]+$/;
const BOX_TITLE_BORDER_RE = /^[╭┌╔╰└╚][─━═]+.*[─━═]+[╮┐╗╯┘╝]$/;

function trimBoxChrome(line) {
  return String(line ?? "")
    .replace(/^[│┃║]\s?/, "")
    .replace(/\s?[│┃║]$/, "")
    .trim();
}

/**
 * Computes a compact FNV-1a hex fingerprint over normalized snapshot lines
 * (masking volatile timer digits) to cache stage summaries without churn.
 */
export function snapshotFingerprint(rawText) {
  const norm = String(rawText ?? "")
    .replace(/\b\d+m\s*\d+s\b/gi, "<dur>")
    .replace(/\(\d+s\)/gi, "(<s>)")
    .trim();
  let h = 0x811c9dc5;
  for (let i = 0; i < norm.length; i++) {
    h ^= norm.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h.toString(16).padStart(8, "0");
}

function parseCompactNum(raw) {
  const clean = String(raw ?? "").replace(/[^0-9.kKmM]/g, "");
  if (!clean) return null;
  let mult = 1;
  let numStr = clean;
  if (/[kK]$/.test(clean)) {
    mult = 1000;
    numStr = clean.slice(0, -1);
  } else if (/[mM]$/.test(clean)) {
    mult = 1_000_000;
    numStr = clean.slice(0, -1);
  }
  const v = Number(numStr);
  return Number.isFinite(v) && v > 0 ? Math.round(v * mult) : null;
}

export function formatCompactTokens(n) {
  const num = Number(n);
  if (!Number.isFinite(num) || num <= 0) return "";
  if (num >= 1_000_000) return `${(num / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  if (num >= 1000) return `${(num / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  return String(Math.round(num));
}

/**
 * Extracts visible TUI footer usage metrics (`tokensUsed`, `contextSize`, `contextPercent`, `costUsd`)
 * from the bottom lines of a terminal screen snapshot.
 */
export function extractSnapshotTelemetry(rawText) {
  const lines = String(rawText ?? "").split("\n");
  const tail = lines.slice(Math.max(0, lines.length - 12));
  let tokensUsed = null;
  let contextSize = null;
  let contextPercent = null;
  let costUsd = null;

  for (const rawLine of tail) {
    const line = trimBoxChrome(rawLine);
    if (!line) continue;

    const ratioMatch = line.match(/\b(\d+(?:\.\d+)?[kKmM]?)\s*\/\s*(\d+(?:\.\d+)?[kKmM])\b/);
    if (ratioMatch && tokensUsed == null) {
      const used = parseCompactNum(ratioMatch[1]);
      const cap = parseCompactNum(ratioMatch[2]);
      if (used != null && cap != null && cap >= 8000) {
        tokensUsed = used;
        contextSize = cap;
        contextPercent = Math.min(100, Math.max(0, Math.round((used / cap) * 100)));
      }
    }

    const tokMatch = line.match(/\b(\d+(?:\.\d+)?[kKmM]?)\s+tokens\b/i);
    if (tokMatch && tokensUsed == null) {
      tokensUsed = parseCompactNum(tokMatch[1]);
    }

    const pctMatch = line.match(/(?:context|ctx)\s*[:·]?\s*(\d+(?:\.\d+)?)%|(\d+(?:\.\d+)?)%\s*(?:context|ctx|left|remaining|used)/i);
    if (pctMatch && contextPercent == null) {
      const rawPct = Number(pctMatch[1] ?? pctMatch[2]);
      if (Number.isFinite(rawPct) && rawPct >= 0 && rawPct <= 100) {
        const isRemaining = /%\s*(?:left|remaining)/i.test(pctMatch[0]);
        contextPercent = Math.round(isRemaining ? 100 - rawPct : rawPct);
      }
    }

    const costMatch = line.match(/\$(\d+\.\d{2,4})\b/);
    if (costMatch && costUsd == null) {
      const v = Number(costMatch[1]);
      if (Number.isFinite(v) && v > 0 && v < 10000) costUsd = v;
    }
  }

  return { tokensUsed, contextSize, contextPercent, costUsd };
}

function classifyHeaderLine(clean) {
  const stripped = clean.replace(/^[⏺•●▸►✦◆]\s*/, "").trim();
  const lower = stripped.toLowerCase();

  if (
    /^(?:read|search|grep|glob|list|view|find)\s*\(/i.test(stripped) ||
    /^(?:explored|reading|searching|inspecting)\b/i.test(lower)
  ) {
    return { phase: "explore", title: stripped.slice(0, 88) };
  }
  if (
    /^(?:edit|multiedit|write|update|patch|create|delete)\s*\(/i.test(stripped) ||
    /^(?:edited|updated|wrote|created|patched)\b/i.test(lower)
  ) {
    return { phase: "edit", title: stripped.slice(0, 88) };
  }
  if (
    /^(?:bash|run|exec|shell|command)\s*\(/i.test(stripped) ||
    /^\$\s+\S+/.test(stripped) ||
    /^(?:[\w.-]+@[\w.-]+:[^$#%]*[$#%])\s+\S+/.test(stripped) ||
    /^(?:ran|running)\s+`?[\w./-]+/i.test(lower) ||
    /^(?:cargo|bun|npm|pnpm|pytest|python3|git)\s+(?:test|check|clippy|build|status|diff)\b/i.test(lower)
  ) {
    return { phase: "verify", title: stripped.slice(0, 88) };
  }
  if (
    /(?:\[y\/n\]|\(y\/n\))$/i.test(stripped) ||
    /^(?:do you want to|allow\s+\w+|quick safety check|interrupted by user|error(?:\[e\d+\])?:)/i.test(lower)
  ) {
    return { phase: "blocker", title: stripped.slice(0, 88) };
  }
  return null;
}

function isFooterNoiseLine(clean) {
  const lower = clean.toLowerCase();
  return (
    lower.includes("? for shortcuts") ||
    lower.includes("shift+tab to cycle") ||
    lower.includes("bypass permissions on") ||
    clean === "❯" ||
    clean === "›" ||
    clean === ">"
  );
}

/**
 * Segments a raw CLI terminal snapshot into ordered collapsible phases
 * (`explore`, `edit`, `verify`, `blocker`, `summary`) + footer telemetry.
 */
export function extractSnapshotStages(rawText) {
  const src = String(rawText ?? "");
  const telemetry = extractSnapshotTelemetry(src);
  if (!src.trim()) {
    return { stages: [], telemetry, fingerprint: snapshotFingerprint("") };
  }

  const lines = src.split("\n");
  const stages = [];
  let current = null;
  const trailingSummary = [];

  const flushCurrent = () => {
    if (!current) return;
    const detail = current.lines.join("\n").trim();
    stages.push({
      id: `stage-${stages.length}`,
      phase: current.phase,
      title: current.title,
      detail,
      lineCount: current.lines.length,
    });
    current = null;
  };

  for (const rawLine of lines) {
    const clean = trimBoxChrome(rawLine);
    if (!clean || CHROME_BORDER_RE.test(clean) || BOX_TITLE_BORDER_RE.test(clean) || isFooterNoiseLine(clean)) continue;

    const header = classifyHeaderLine(clean);
    if (header) {
      if (current && current.phase === header.phase && current.lines.length <= 2 && stages.length >= 5) {
        current.lines.push(clean);
        continue;
      }
      flushCurrent();
      current = {
        phase: header.phase,
        title: header.title,
        lines: [clean],
      };
      continue;
    }

    if (current) {
      if (current.lines.length < 24) {
        current.lines.push(clean);
      }
    } else if (trailingSummary.length < 16) {
      trailingSummary.push(clean);
    }
  }
  flushCurrent();

  if (stages.length > 0 && trailingSummary.length > 0) {
    stages.unshift({
      id: "stage-intro",
      phase: "summary",
      title: trailingSummary[0].slice(0, 88),
      detail: trailingSummary.join("\n"),
      lineCount: trailingSummary.length,
    });
  }

  return {
    stages: stages.slice(0, 8),
    telemetry,
    fingerprint: snapshotFingerprint(src),
  };
}

/**
 * Parses an optional JSON stage summary returned by Core AI (`ai.complete` / `tui_telemetry`).
 */
export function parseAiStagesReply(rawContent) {
  const text = String(rawContent ?? "").trim();
  if (!text) return null;
  const start = text.indexOf("{");
  const end = text.lastIndexOf("}");
  if (start < 0 || end <= start) return null;
  try {
    const parsed = JSON.parse(text.slice(start, end + 1));
    const rawStages = Array.isArray(parsed?.stages) ? parsed.stages : [];
    const stages = [];
    for (const item of rawStages.slice(0, 6)) {
      const phase = String(item?.phase ?? "").trim().toLowerCase();
      const label = String(item?.text ?? item?.title ?? "").trim();
      if (STAGE_PHASES.has(phase) && label) {
        stages.push({
          id: `ai-stage-${stages.length}`,
          phase,
          title: label.slice(0, 88),
          detail: "",
          lineCount: 0,
          fromAi: true,
        });
      }
    }
    const headline = typeof parsed?.headline === "string" && parsed.headline.trim() ? parsed.headline.trim().slice(0, 120) : null;
    if (stages.length === 0 && !headline) return null;
    return { headline, stages };
  } catch {
    return null;
  }
}
