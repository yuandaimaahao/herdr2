// Pure view-model helpers for rendering headless ACP transcripts in a T3 Code-style conversation UI.

function parseAttrs(raw) {
  const attrs = {};
  const re = /([a-zA-Z0-9_-]+)\s*=\s*"([^"]*)"/g;
  let m;
  while ((m = re.exec(raw)) !== null) {
    attrs[m[1]] = m[2];
  }
  return attrs;
}

export function stripHandoffEnvelope(rawText) {
  let text = String(rawText ?? "").replace(/\r\n/g, "\n");
  let handoffMeta = null;
  const openClosed = text.trimStart().match(/^<herdr2-handoff\b([^>]*)>([\s\S]*?)<\/herdr2-handoff>\s*([\s\S]*)$/i);
  if (openClosed) {
    const attrs = parseAttrs(openClosed[1] ?? "");
    handoffMeta = { kind: attrs.kind || "handoff", from: attrs.from || "" };
    text = openClosed[3] ?? "";
  }
  return { handoffMeta, text: text.trim() };
}

export function isSyntheticCaller(raw) {
  const s = String(raw ?? "").trim();
  if (!s) return false;
  const slash = s.lastIndexOf("/");
  const local = slash >= 0 ? s.slice(slash + 1) : s;
  return /^ppid:\d+$/i.test(local);
}

/**
 * Strips herdr2's `<h2 ...>...</h2>` envelope around delegated user prompts and
 * `<herdr2-handoff ...>...</herdr2-handoff>` context envelopes, returning the
 * extracted sender metadata plus clean message text.
 */
export function parseUserEnvelope(rawText, entryFrom = null) {
  let text = String(rawText ?? "").replace(/\r\n/g, "\n");
  let from = entryFrom && !isSyntheticCaller(entryFrom) ? entryFrom : null;
  let reach = null;
  let handoff = null;

  for (let i = 0; i < 3; i++) {
    const trimmed = text.trim();
    const closed = trimmed.match(/^<h2\b([^>]*)>\s*([\s\S]*?)\s*<\/h2>$/i);
    if (closed) {
      const attrs = parseAttrs(closed[1] ?? "");
      if (!from && attrs.from && !isSyntheticCaller(attrs.from)) from = attrs.from;
      if (!reach && attrs.reach) reach = attrs.reach;
      text = closed[2] ?? "";
      continue;
    }
    const openOnly = trimmed.match(/^<h2\b([^>]*)>\s*([\s\S]*)$/i);
    if (openOnly) {
      const attrs = parseAttrs(openOnly[1] ?? "");
      if (!from && attrs.from && !isSyntheticCaller(attrs.from)) from = attrs.from;
      if (!reach && attrs.reach) reach = attrs.reach;
      text = openOnly[2] ?? "";
      continue;
    }
    break;
  }

  const ho = stripHandoffEnvelope(text);
  if (ho.handoffMeta) {
    handoff = ho.handoffMeta;
    text = ho.text;
  }

  return {
    from,
    reach,
    handoff,
    body: text.trim(),
  };
}

/**
 * Formats an epoch millisecond timestamp as local `HH:MM`.
 */
export function formatTime(tsMs) {
  if (!Number.isFinite(tsMs) || tsMs <= 0) return "";
  try {
    const d = new Date(tsMs);
    if (Number.isNaN(d.getTime())) return "";
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    return `${hh}:${mm}`;
  } catch {
    return "";
  }
}

/**
 * Returns true when an attachment descriptor represents an image.
 */
export function isImageAttachment(att) {
  if (!att || typeof att !== "object") return false;
  if (String(att.kind ?? "").toLowerCase() === "image") return true;
  const mime = String(att.mime_type ?? att.mimeType ?? "").toLowerCase();
  return mime.startsWith("image/");
}

/**
 * Formats a byte size concisely for attachment badges (`420 B`, `18 KB`, `1.4 MB`).
 */
export function formatAttachmentBytes(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return "";
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10 * 1024 ? 1 : 0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * Extracts a clean display name for an ACP attachment (image, audio, resource, or resource_link).
 */
export function attachmentDisplayName(att) {
  if (!att || typeof att !== "object") return "attachment";
  const direct = String(att.name ?? "").trim();
  if (direct) return direct;
  const src = String(att.path ?? att.uri ?? "").trim();
  if (src) {
    const noQuery = src.split(/[?#]/)[0].replace(/[\\/]+$/, "");
    const parts = noQuery.split(/[\\/]/);
    const tail = parts[parts.length - 1];
    if (tail) {
      try { return decodeURIComponent(tail); } catch { return tail; }
    }
  }
  return String(att.kind ?? "attachment");
}

function normalizeAttachments(raw) {
  if (!Array.isArray(raw) || raw.length === 0) return [];
  return raw
    .filter((a) => a && typeof a === "object")
    .map((a) => ({
      kind: String(a.kind ?? "resource"),
      mime_type: a.mime_type ?? a.mimeType ?? null,
      name: attachmentDisplayName(a),
      path: a.path ? String(a.path) : null,
      uri: a.uri ? String(a.uri) : null,
      text: a.text ? String(a.text) : null,
      bytes: Number.isFinite(Number(a.bytes)) ? Number(a.bytes) : null,
    }));
}

/**
 * Replaces a leading home directory path with `~` for header breadcrumbs.
 */
export function shortenPath(cwd, homeDir) {
  if (!cwd) return "";
  if (homeDir && cwd === homeDir) return "~";
  if (homeDir && (cwd.startsWith(`${homeDir}/`) || cwd.startsWith(`${homeDir}\\`))) {
    return `~${cwd.slice(homeDir.length)}`;
  }
  return cwd;
}

/**
 * Splits markdown into prose segments, fenced code blocks, and top-level display
 * math blocks (`$$...$$` / `\[...\]`) so code blocks render inside headered code
 * cards and display math renders as centered vector formulas.
 *
 * Indented display math inside lists or blockquotes stays in prose so surrounding
 * list numbering / blockquote structure is preserved and rendered via
 * `rewriteInlineMathInMarkdown`.
 */
export function splitMarkdownBlocks(markdown) {
  const src = String(markdown ?? "").replace(/\r\n/g, "\n");
  if (!src.trim()) return [];

  const lines = src.split("\n");
  const blocks = [];
  let proseLines = [];
  let inCode = false;
  let fenceChar = "`";
  let fenceLen = 3;
  let codeLang = "";
  let codeLines = [];
  let inMath = false;
  let mathDelim = "$$";
  let mathLines = [];

  const flushProse = () => {
    const joined = proseLines.join("\n").replace(/^\n+|\n+$/g, "");
    if (joined.trim().length > 0) {
      blocks.push({ type: "prose", text: joined });
    }
    proseLines = [];
  };

  for (const line of lines) {
    if (inCode) {
      const closeRe = fenceChar === "`" ? /^(`{3,})\s*$/ : /^(~{3,})\s*$/;
      const close = line.match(closeRe);
      if (close && close[1].length >= fenceLen) {
        blocks.push({
          type: "code",
          lang: codeLang,
          code: codeLines.join("\n"),
          closed: true,
        });
        inCode = false;
        fenceChar = "`";
        fenceLen = 3;
        codeLang = "";
        codeLines = [];
      } else {
        codeLines.push(line);
      }
      continue;
    }

    if (inMath) {
      const trimmed = line.trim();
      const isClose = mathDelim === "$$"
        ? (trimmed === "$$" || (trimmed.endsWith("$$") && !trimmed.endsWith("\\$$")))
        : (trimmed === "\\]" || (trimmed.endsWith("\\]") && !trimmed.endsWith("\\\\]")));
      if (isClose) {
        const beforeClose = mathDelim === "$$"
          ? (trimmed === "$$" ? "" : trimmed.slice(0, -2).trimEnd())
          : (trimmed === "\\]" ? "" : trimmed.slice(0, -2).trimEnd());
        if (beforeClose) mathLines.push(beforeClose);
        const expr = mathLines.join("\n").trim();
        if (expr) {
          blocks.push({ type: "math", code: expr, closed: true });
        }
        inMath = false;
        mathDelim = "$$";
        mathLines = [];
      } else {
        mathLines.push(line);
      }
      continue;
    }

    const open = line.match(/^(`{3,}|~{3,})(.*)$/);
    if (open) {
      const marker = open[1];
      const info = (open[2] ?? "").trim();
      // Backtick info strings cannot contain other backticks per CommonMark.
      if (marker[0] === "`" && info.includes("`")) {
        proseLines.push(line);
        continue;
      }
      flushProse();
      inCode = true;
      fenceChar = marker[0];
      fenceLen = marker.length;
      codeLang = info.split(/\s+/)[0] || "";
      codeLines = [];
      continue;
    }

    const singleDollar = line.match(/^\$\$(.+)\$\$\s*$/);
    if (singleDollar && singleDollar[1].trim() && !singleDollar[1].includes("$$")) {
      flushProse();
      blocks.push({ type: "math", code: singleDollar[1].trim(), closed: true });
      continue;
    }
    const openDollar = line.match(/^\$\$(.*)$/);
    if (openDollar && !openDollar[1].includes("$$")) {
      flushProse();
      inMath = true;
      mathDelim = "$$";
      mathLines = [];
      if (openDollar[1].trim()) mathLines.push(openDollar[1]);
      continue;
    }
    const singleBracket = line.match(/^\\\[(.+)\\\]\s*$/);
    if (singleBracket && singleBracket[1].trim()) {
      flushProse();
      blocks.push({ type: "math", code: singleBracket[1].trim(), closed: true });
      continue;
    }
    const openBracket = line.match(/^\\\[(.*)$/);
    if (openBracket && !openBracket[1].includes("\\]")) {
      flushProse();
      inMath = true;
      mathDelim = "\\[";
      mathLines = [];
      if (openBracket[1].trim()) mathLines.push(openBracket[1]);
      continue;
    }

    proseLines.push(line);
  }

  if (inCode) {
    blocks.push({
      type: "code",
      lang: codeLang,
      code: codeLines.join("\n"),
      closed: false,
    });
  }
  if (inMath) {
    const expr = mathLines.join("\n").trim();
    if (expr) {
      blocks.push({ type: "math", code: expr, closed: false });
    }
  }
  flushProse();
  return blocks;
}

const KNOWN_ROOT_FILE_RE = /^(?:Makefile|Dockerfile|Cargo\.(?:toml|lock)|package(?:-lock)?\.json|tsconfig\.json|README\.md|CLAUDE\.md|AGENTS\.md|SKILL\.md|justfile|\.gitignore|\.env(?:\.\w+)?)$/i;
const LINKIFY_CACHE_MAX = 256;
const LINKIFY_CACHE = new Map();
const NON_ASCII_RE = /[^\x00-\x7f]/;
const BARE_PATH_STOP_RE = /[\s\x00-\x1f\x7f<>"'`|;&=(){}[\]*?、。，；：！？「」『』【】《》（）“”‘’]/;
const SPACE_EXTEND_STOP_RE = /[\n\r`<>[\]|;&、。；！？「」『』【】《》“”‘’]/;
const FILE_EXT_WITH_LOC_RE = /\.[A-Za-z0-9]{1,10}(?::\d+(?:-\d+|:\d+)?|#L\d+(?:-L?\d+)?)?$/;
const FILE_EXT_SCAN_RE = /\.[A-Za-z0-9]{1,10}(?::\d+(?:-\d+|:\d+)?|#L\d+(?:-L?\d+)?)?(?=$|[\s,.;:!?()[\]{}<>"'`、。，；：！？「」『』【】《》（）“”‘’])/g;

function safePercentDecode(str) {
  const s = String(str ?? "");
  if (!s.includes("%")) return s;
  return s.replace(/(?:%[0-9A-Fa-f]{2})+/g, (seq) => {
    try {
      return decodeURIComponent(seq);
    } catch {
      return seq;
    }
  });
}

function encodeMarkdownLinkComponent(str, preserveValidPercent = false) {
  const s = String(str ?? "");
  const encodePlain = (chunk) =>
    encodeURI(chunk).replace(/[()#?[\]'"<>\\^`{}|]/g, (ch) => `%${ch.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0")}`);
  if (!preserveValidPercent) return encodePlain(s);
  return s.replace(/(%[0-9A-Fa-f]{2})|([^%]+|%)/g, (_m, pct, plain) => (pct ? pct : encodePlain(plain)));
}

/**
 * Encodes a raw file path (with optional `#L...` anchor) for use inside a
 * Markdown link destination `herdr-file://...`.
 */
export function encodeFilePathForUrl(rawPath) {
  const s = String(rawPath ?? "");
  const hashMatch = s.match(/#L\d+(?:-L?\d+)?$/i);
  if (hashMatch) {
    const base = s.slice(0, hashMatch.index);
    const anchor = hashMatch[0];
    return `${encodeMarkdownLinkComponent(base, false)}${anchor}`;
  }
  return encodeMarkdownLinkComponent(s, false);
}

/**
 * Normalizes a Markdown link destination for `file://`, `herdr-file://`, or local
 * file paths so unencoded spaces, parentheses, or Unicode/CJK characters never
 * break CommonMark link parsing or click resolution.
 */
export function normalizeFileLinkDestination(rawDest) {
  let dest = String(rawDest ?? "").trim();
  if (!dest) return dest;
  const wrapped = dest.startsWith("<") && dest.endsWith(">") && dest.length > 2;
  if (wrapped) dest = dest.slice(1, -1).trim();
  if (!dest || /^https?:\/\//i.test(dest) || /^mailto:/i.test(dest) || dest.startsWith("#")) {
    return rawDest;
  }
  const hashIdx = dest.search(/#L\d+(?:-L?\d+)?$/i);
  const head = hashIdx >= 0 ? dest.slice(0, hashIdx) : dest;
  const anchor = hashIdx >= 0 ? dest.slice(hashIdx) : "";
  if (/^file:\/\//i.test(head)) {
    const scheme = head.slice(0, "file://".length);
    const rest = head.slice("file://".length);
    return `${scheme}${encodeMarkdownLinkComponent(rest, true)}${anchor}`;
  }
  if (/^herdr-file:\/\//i.test(head)) {
    const scheme = head.slice(0, "herdr-file://".length);
    const rest = head.slice("herdr-file://".length);
    return `${scheme}${encodeMarkdownLinkComponent(rest, true)}${anchor}`;
  }
  if (/^\/[A-Za-z]:[\\/]/.test(head)) {
    return `herdr-file://${encodeMarkdownLinkComponent(head.slice(1), true)}${anchor}`;
  }
  if (/^[A-Za-z]:[\\/]/.test(head)) {
    return `herdr-file://${encodeMarkdownLinkComponent(head, true)}${anchor}`;
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]+:/.test(head)) {
    return rawDest;
  }
  return `${encodeMarkdownLinkComponent(head, true)}${anchor}`;
}

export function splitFileLineSuffix(raw) {
  let s = String(raw ?? "").trim();
  if (!s) return null;
  let line = null;
  let endLine = null;
  const hashMatch = s.match(/#L(\d+)(?:-L?(\d+))?$/i);
  if (hashMatch) {
    s = s.slice(0, hashMatch.index);
    line = Number(hashMatch[1]) || null;
    endLine = hashMatch[2] ? Math.max(line ?? 1, Number(hashMatch[2]) || 0) : null;
  } else {
    const rangeMatch = s.match(/:(\d+)-(\d+)$/);
    if (rangeMatch) {
      s = s.slice(0, rangeMatch.index);
      line = Number(rangeMatch[1]) || null;
      endLine = Math.max(line ?? 1, Number(rangeMatch[2]) || 0);
    } else {
      const colMatch = s.match(/:(\d+):(\d+)$/);
      if (colMatch) {
        s = s.slice(0, colMatch.index);
        line = Number(colMatch[1]) || null;
      } else {
        const lineMatch = s.match(/:(\d+)$/);
        if (lineMatch) {
          s = s.slice(0, lineMatch.index);
          line = Number(lineMatch[1]) || null;
        }
      }
    }
  }
  return { path: s, line: line && line > 0 ? line : null, endLine: endLine && endLine > 0 ? endLine : null };
}

export function looksLikeFilePath(raw, opts = {}) {
  const parsed = splitFileLineSuffix(raw);
  if (!parsed || !parsed.path) return false;
  const p = parsed.path;
  const allowSpaces = Boolean(opts.quoted || opts.allowSpaces);
  if (p.length > 512) return false;
  if (/[\x00-\x1f\x7f<>"'`|;&={}[\]*?]/.test(p)) return false;
  if (!allowSpaces && /[\s()]/.test(p)) return false;
  if (allowSpaces && /[\t\r\n]/.test(p)) return false;
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(p)) return false;
  if (p.startsWith("//") || p === "/" || p === "./" || p === "../" || p === "~/") return false;
  const hasSpaces = p.includes(" ");
  if (hasSpaces && /\s--?[A-Za-z]/.test(p)) return false;
  if (/^[A-Za-z]:[\\/]/.test(p)) {
    return p.length > 3 && (!hasSpaces || /\.[a-zA-Z0-9]{1,10}$/.test(p));
  }
  if (/^(?:\/|~\/|\.\/|\.\.\/)/.test(p)) {
    if (p.startsWith("/")) {
      const segs = p.split("/").filter(Boolean);
      const last = segs[segs.length - 1] ?? "";
      if (hasSpaces) {
        return segs.length >= 2 && /\.[a-zA-Z0-9]{1,10}$/.test(last);
      }
      return segs.length >= 2 && (last.includes(".") || segs.length >= 3);
    }
    return p.length > 2 && (!hasSpaces || /\.[a-zA-Z0-9]{1,10}$/.test(p));
  }
  if (p.includes("/") || p.includes("\\")) {
    const segs = p.split(/[\\/]/).filter(Boolean);
    if (segs.length < 2) return false;
    const last = segs[segs.length - 1];
    return /\.[a-zA-Z0-9]{1,10}$/.test(last) || (!hasSpaces && KNOWN_ROOT_FILE_RE.test(last));
  }
  if (hasSpaces) return false;
  return KNOWN_ROOT_FILE_RE.test(p) || (Boolean(parsed.line) && /^[^\s/\\<>:"'`|;&=(){}[\]*?]+\.[a-zA-Z0-9]{1,8}$/.test(p));
}

function tryMatchMarkdownLink(line, start) {
  let i = start;
  const isImage = line[i] === "!";
  if (isImage) i++;
  if (line[i] !== "[") return null;
  let j = i + 1;
  let bracketDepth = 1;
  while (j < line.length) {
    if (line[j] === "\\" && j + 1 < line.length) {
      j += 2;
      continue;
    }
    if (line[j] === "[") bracketDepth++;
    else if (line[j] === "]") {
      bracketDepth--;
      if (bracketDepth === 0) break;
    }
    j++;
  }
  if (bracketDepth !== 0 || line[j + 1] !== "(") return null;
  const label = line.slice(i + 1, j);
  const destSlice = line.slice(j + 2);
  const isWinDest = /^(?:<?[A-Za-z]:\\|<?\\\\|<?file:\/\/\/?[A-Za-z]:\\)/i.test(destSlice);
  let k = j + 2;
  let parenDepth = 1;
  while (k < line.length) {
    if (!isWinDest && line[k] === "\\" && k + 1 < line.length) {
      k += 2;
      continue;
    }
    if (line[k] === "(") parenDepth++;
    else if (line[k] === ")") {
      parenDepth--;
      if (parenDepth === 0) {
        const dest = line.slice(j + 2, k);
        return { isImage, label, dest, end: k + 1 };
      }
    }
    k++;
  }
  return null;
}

function tryExtendSpacedPath(line, start, initialEnd, isRooted) {
  const initial = line.slice(start, initialEnd);
  if (!isRooted || FILE_EXT_WITH_LOC_RE.test(initial)) return initialEnd;
  const lastSeg = initial.slice(initial.lastIndexOf("/") + 1);
  const startsLine = start === 0 || /^\s+$/.test(line.slice(0, start));
  if (!NON_ASCII_RE.test(lastSeg) && !startsLine) return initialEnd;

  // Scan forward on the same line without crossing another path starter or prose break.
  let limit = initialEnd;
  while (limit < line.length) {
    const ch = line[limit];
    if (SPACE_EXTEND_STOP_RE.test(ch)) break;
    if (
      ch === " " &&
      /^ (?:\/|~\/|\.\.?\/|https?:\/\/|file:\/\/|[A-Za-z]:[\\/])/.test(line.slice(limit))
    ) {
      break;
    }
    limit++;
  }
  const windowStr = line.slice(initialEnd, limit);
  if (!windowStr) return initialEnd;
  FILE_EXT_SCAN_RE.lastIndex = 0;
  const hit = FILE_EXT_SCAN_RE.exec(windowStr);
  if (!hit) return initialEnd;
  return initialEnd + hit.index + hit[0].length;
}

function linkifyLine(line) {
  let out = "";
  let i = 0;
  const len = line.length;

  while (i < len) {
    const ch = line[i];

    // 1. Inline code span `...`
    if (ch === "`") {
      let ticks = 0;
      while (i + ticks < len && line[i + ticks] === "`") ticks++;
      const marker = "`".repeat(ticks);
      const close = line.indexOf(marker, i + ticks);
      if (close >= 0) {
        const full = line.slice(i, close + ticks);
        if (ticks === 1) {
          const inner = line.slice(i + 1, close).trim();
          if (looksLikeFilePath(inner, { quoted: true })) {
            out += `[\`${inner}\`](herdr-file://${encodeFilePathForUrl(inner)})`;
            i = close + ticks;
            continue;
          }
        }
        out += full;
        i = close + ticks;
        continue;
      }
      out += marker;
      i += ticks;
      continue;
    }

    // 2. HTML tag <...> (e.g. inline math <img ... /> or <br />)
    if (ch === "<" && /^<\/?[a-zA-Z]/.test(line.slice(i))) {
      const close = line.indexOf(">", i + 1);
      if (close >= 0) {
        out += line.slice(i, close + 1);
        i = close + 1;
        continue;
      }
    }

    // 3. Inline/display math spans ($...$, $$...$$, \(...\), \[...\]) — skip untouched
    if (ch === "\\" && (line[i + 1] === "(" || line[i + 1] === "[")) {
      const closeToken = line[i + 1] === "(" ? "\\)" : "\\]";
      const close = line.indexOf(closeToken, i + 2);
      if (close >= 0) {
        out += line.slice(i, close + 2);
        i = close + 2;
        continue;
      }
    }
    if (ch === "$" && (i === 0 || line[i - 1] !== "\\")) {
      if (line[i + 1] === "$") {
        const close = line.indexOf("$$", i + 2);
        if (close >= 0) {
          out += line.slice(i, close + 2);
          i = close + 2;
          continue;
        }
      } else if (line[i + 1] && !/\s/.test(line[i + 1])) {
        let j = i + 1;
        let found = -1;
        while (j < len) {
          if (line[j] === "`" && line[j - 1] !== "\\") break;
          if (line[j] === "$" && line[j - 1] !== "\\") {
            if (line[j + 1] === "$") break;
            if (j > i + 1 && !/\s/.test(line[j - 1]) && !(line[j + 1] && /[0-9]/.test(line[j + 1]))) {
              found = j;
            }
            break;
          }
          j++;
        }
        if (found > i + 1) {
          out += line.slice(i, found + 1);
          i = found + 1;
          continue;
        }
      }
    }

    // 4. Existing Markdown link / image `[label](dest)` or `![alt](dest)`
    if (ch === "[" || (ch === "!" && line[i + 1] === "[")) {
      const mdLink = tryMatchMarkdownLink(line, i);
      if (mdLink) {
        if (mdLink.isImage) {
          out += line.slice(i, mdLink.end);
        } else {
          const destTrimmed = mdLink.dest.trim();
          const titleSplit = destTrimmed.match(/^(\S+)(\s+(?:"[^"]*"|'[^']*'))$/);
          const rawTarget = titleSplit ? titleSplit[1] : destTrimmed;
          const titlePart = titleSplit ? titleSplit[2] : "";
          const normDest = normalizeFileLinkDestination(rawTarget);
          out += `[${mdLink.label}](${normDest}${titlePart})`;
        }
        i = mdLink.end;
        continue;
      }
    }

    // 5. Bare `http(s)://` URL — keep untouched
    if ((ch === "h" || ch === "H") && /^https?:\/\//i.test(line.slice(i))) {
      let j = i;
      while (j < len && !/[\s)<>]/.test(line[j])) j++;
      out += line.slice(i, j);
      i = j;
      continue;
    }

    // 6. Bare `file://` URL — turn into a properly encoded clickable markdown link
    if ((ch === "f" || ch === "F") && /^file:\/\//i.test(line.slice(i))) {
      const prev = i > 0 ? line[i - 1] : "";
      if (!prev || !/[A-Za-z0-9_:@/]/.test(prev)) {
        let j = i + "file://".length;
        while (j < len && !BARE_PATH_STOP_RE.test(line[j])) j++;
        j = tryExtendSpacedPath(line, i, j, true);
        const rawMatch = line.slice(i, j);
        const clean = rawMatch.replace(/[.,;:]+$/, "");
        const trailing = rawMatch.slice(clean.length);
        if (clean.length > "file://".length + 1) {
          out += `[${clean}](${normalizeFileLinkDestination(clean)})${trailing}`;
          i = j;
          continue;
        }
      }
    }

    // 7. Bare file paths (POSIX rooted, tilde, relative `./`/`../`, Windows drive, or `dir/file.ext`)
    const prev = i > 0 ? line[i - 1] : "";
    const canStartBare = !prev || !/[A-Za-z0-9_:@/]/.test(prev);
    if (canStartBare) {
      const slice = line.slice(i);
      const isWinDrive = /^[A-Za-z]:[\\/]/.test(slice);
      const isRooted = isWinDrive || /^(?:~\/|\.\.?\/|\/(?!\/))/.test(slice);
      let candidateEnd = -1;
      if (isRooted) {
        let j = i;
        while (j < len && !BARE_PATH_STOP_RE.test(line[j])) j++;
        j = tryExtendSpacedPath(line, i, j, true);
        if (j > i + 1) candidateEnd = j;
      } else if (!BARE_PATH_STOP_RE.test(ch) && ch !== "/" && ch !== "\\") {
        // Potential relative path `dir/sub/file.ext` (must contain `/` and not be a scheme).
        let j = i;
        let hasSlash = false;
        while (j < len && !BARE_PATH_STOP_RE.test(line[j])) {
          if (line[j] === "/") hasSlash = true;
          j++;
        }
        if (hasSlash && j > i + 2) {
          candidateEnd = j;
        }
      }

      if (candidateEnd > i) {
        const rawMatch = line.slice(i, candidateEnd);
        const clean = rawMatch.replace(/[.,;:]+$/, "");
        const trailing = rawMatch.slice(clean.length);
        if (looksLikeFilePath(clean, { allowSpaces: true })) {
          out += `[${clean}](herdr-file://${encodeFilePathForUrl(clean)})${trailing}`;
          i = candidateEnd;
          continue;
        }
        // Avoid re-scanning inside the same non-path token.
        out += rawMatch;
        i = candidateEnd;
        continue;
      }
    }

    out += ch;
    i++;
  }

  return out;
}

/**
 * Linkifies bare and inline-code file paths (including Unicode/Chinese paths and
 * space-containing file names) and normalizes `file://` Markdown links so GPUI
 * `TextView.markdown` renders and opens them reliably.
 */
export function linkifyFilePaths(text) {
  if (!text || typeof text !== "string") return "";
  if (text.length > 65536) return text;
  const cached = LINKIFY_CACHE.get(text);
  if (cached !== undefined) return cached;
  const lines = text.split("\n");
  let inFence = false;
  let fenceChar = "";
  const out = lines
    .map((line) => {
      const trimmed = line.trimStart();
      if (/^(`{3,}|~{3,})/.test(trimmed)) {
        const ch = trimmed[0];
        if (!inFence) {
          inFence = true;
          fenceChar = ch;
        } else if (ch === fenceChar) {
          inFence = false;
          fenceChar = "";
        }
        return line;
      }
      if (inFence) return line;
      return linkifyLine(line);
    })
    .join("\n");
  if (LINKIFY_CACHE.size >= LINKIFY_CACHE_MAX) {
    LINKIFY_CACHE.clear();
  }
  LINKIFY_CACHE.set(text, out);
  return out;
}

export function resolveLinkPaths(filePath, cwd) {
  let raw = String(filePath ?? "").trim();
  if (/^\/[A-Za-z]:[\\/]/.test(raw)) {
    raw = raw.slice(1);
  }
  const base = String(cwd ?? "").trim();
  const isAbs = raw.startsWith("/") || /^[A-Za-z]:[\\/]/.test(raw) || raw.startsWith("\\\\") || raw.startsWith("~/");
  if (isAbs) {
    let relativePath = "";
    if (base) {
      const normBase = base.replace(/\\/g, "/").replace(/\/+$/, "");
      const normRaw = raw.replace(/\\/g, "/");
      const winDrive = /^[A-Za-z]:\//.test(normBase) && /^[A-Za-z]:\//.test(normRaw);
      const prefix = `${normBase}/`;
      const matches = winDrive
        ? normRaw.toLowerCase().startsWith(prefix.toLowerCase())
        : normRaw.startsWith(prefix);
      if (matches) {
        relativePath = normRaw.slice(prefix.length);
      }
    }
    return { absolutePath: raw, relativePath };
  }
  const cleanRel = raw.replace(/^\.[\\/]+/, "").replace(/^[/\\]+/, "");
  const sep = base.includes("\\") && !base.includes("/") ? "\\" : "/";
  const normalizedRel = sep === "\\" ? cleanRel.replace(/\//g, "\\") : cleanRel;
  const absolutePath = base ? `${base.replace(/[/\\]+$/, "")}${sep}${normalizedRel}` : "";
  return { absolutePath, relativePath: cleanRel || raw };
}

export function parseClickableFileLink(rawUrl) {
  const url = String(rawUrl ?? "").trim();
  if (!url || /^https?:\/\//i.test(url) || /^mailto:/i.test(url)) return null;
  let rest = url;
  if (url.startsWith("herdr-file://")) {
    rest = url.slice("herdr-file://".length);
  } else if (url.startsWith("file://")) {
    rest = url.slice("file://".length);
    if (rest.startsWith("localhost/")) rest = rest.slice("localhost".length);
  } else if (/^[A-Za-z]:[\\/]/.test(url)) {
    rest = url;
  } else if (/^[a-zA-Z][a-zA-Z0-9+.-]+:/.test(url)) {
    return null;
  }

  let line = null;
  let endLine = null;
  const hashMatch = rest.match(/#L(\d+)(?:-L?(\d+))?$/i);
  if (hashMatch) {
    rest = rest.slice(0, hashMatch.index);
    line = Number(hashMatch[1]) || null;
    endLine = hashMatch[2] ? Math.max(line ?? 1, Number(hashMatch[2]) || 0) : null;
  }

  let decoded = safePercentDecode(rest);
  if (/^\/[A-Za-z]:[\\/]/.test(decoded)) {
    decoded = decoded.slice(1);
  }

  if (line !== null) {
    const clean = decoded.trim();
    return clean ? { path: clean, line, endLine } : null;
  }
  const parsed = splitFileLineSuffix(decoded);
  if (!parsed || !parsed.path) return null;
  return parsed;
}

/**
 * Returns true when a tool call represents an interactive user-question tool
 * (`ask_question`, `AskUserQuestion`, `request_user_input`, or `Asking "..."`).
 */
export function isQuestionTool(toolKind, title = "") {
  const kind = String(toolKind ?? "").trim().toLowerCase();
  const label = String(title ?? "").trim().toLowerCase();
  if (
    kind === "ask_question" ||
    kind === "ask_user_question" ||
    kind === "askuserquestion" ||
    kind === "request_user_input" ||
    kind === "ask_user" ||
    kind === "prompt_user"
  ) {
    return true;
  }
  return (
    /\b(ask_question|ask_user_question|askuserquestion|request_user_input|ask_user|prompt_user)\b/.test(label) ||
    /^asking\s+["'“]/.test(label)
  );
}

/**
 * Formats a compact `Asking "<question>"...` label matching Image-1's question step style.
 */
export function formatAskingTitle(questionText, maxChars = 110) {
  const clean = String(questionText ?? "")
    .replace(/\r?\n/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/^["“]+|["”]+$/g, "");
  if (!clean) return "Asking a question";
  if (clean.length <= maxChars) return `Asking "${clean}"`;
  return `Asking "${clean.slice(0, Math.max(1, maxChars - 1)).trimEnd()}"...`;
}

function isGenericQuestionToolTitle(rawTitle) {
  const low = String(rawTitle ?? "").trim().toLowerCase();
  return (
    !low ||
    low === "ask_question" ||
    low === "run ask_question" ||
    low === "askuserquestion" ||
    low === "run askuserquestion" ||
    low === "ask_user_question" ||
    low === "request_user_input" ||
    low === "asking for your input" ||
    low === "asking question" ||
    low === "tool call"
  );
}

/**
 * Picks an existing shipped SVG icon matching a tool call kind or title.
 */
export function toolIconPath(toolKind, title = "") {
  if (isQuestionTool(toolKind, title)) {
    return "mods/peek/circle-help.svg";
  }
  const kind = String(toolKind ?? "").toLowerCase();
  const label = String(title ?? "").toLowerCase();
  if (kind === "execute" || kind === "command" || /\b(bash|sh|exec|run|shell|shell_command|exec_command)\b/.test(label)) {
    return "mods/workspace-chrome/terminal.svg";
  }
  if (kind === "read" || /\b(read|read_file|view_file)\b/.test(label)) {
    return "mods/workspace-chrome/file-text.svg";
  }
  if (kind === "edit" || kind === "write" || kind === "patch" || /\b(edit|write|patch|create|apply_patch|multiedit|notebookedit)\b/.test(label)) {
    return "mods/workspace-chrome/square-pen.svg";
  }
  if (kind === "search" || /\b(search|grep|rg|glob|find)\b/.test(label)) {
    return "mods/workspace-chrome/search.svg";
  }
  if (kind === "web" || kind === "fetch" || /\b(webfetch|webreader|fetch|curl|http|url)\b/.test(label)) {
    return "mods/peek/globe.svg";
  }
  if (kind === "think" || kind === "thought") {
    return "mods/peek/brain.svg";
  }
  if (kind === "plan" || kind === "todo") {
    return "mods/peek/list-todo.svg";
  }
  return "mods/peek/wrench.svg";
}

/**
 * Extracts a single-line inline preview from markdown reasoning text (matching T3 Code `liveThoughtLine`).
 */
export function thoughtPreview(rawText, maxChars = 110) {
  const src = String(rawText ?? "").replace(/\r\n/g, "\n").trim();
  if (!src) return "";
  const firstNonEmpty = src
    .split("\n")
    .map((l) => l.trim())
    .find(Boolean) ?? "";
  const clean = firstNonEmpty
    .replace(/^#{1,6}\s+/, "")
    .replace(/^[-*+]\s+/, "")
    .replace(/^\d+\.\s+/, "")
    .replace(/^>\s+/, "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/\*([^*]+)\*/g, "$1")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/[ \t]+/g, " ")
    .trim();
  if (clean.length <= maxChars) return clean;
  return `${clean.slice(0, Math.max(1, maxChars - 1))}…`;
}

/**
 * Parses `[x]` / `[~]` / `[ ]` plan entries into structured checklist items.
 */
export function parsePlanItems(items) {
  const list = Array.isArray(items) ? items : [];
  return list
    .map((raw) => {
      const src = String(raw ?? "").trim();
      if (!src) return null;
      if (/^\[x\]/i.test(src)) {
        const text = src.replace(/^\[x\]\s*/i, "").trim() || src;
        return { status: "completed", text };
      }
      if (/^\[[~*]\]/.test(src)) {
        const text = src.replace(/^\[[~*]\]\s*/, "").trim() || src;
        return { status: "in_progress", text };
      }
      if (/^\[\s*\]/.test(src)) {
        const text = src.replace(/^\[\s*\]\s*/, "").trim() || src;
        return { status: "pending", text };
      }
      return { status: "pending", text: src };
    })
    .filter(Boolean);
}

/**
 * Detects interactive shell prompt+command blocks (`$ cmd`, `user@host:~/dir$ cmd`, `~/dir % cmd`, `PS ...> cmd`)
 * inside cleaned terminal snapshots so shell output renders in T3 Code `CommandBlock` style.
 */
export function parseTerminalShellBlocks(cleanedText) {
  const src = String(cleanedText ?? "").replace(/\r\n/g, "\n");
  if (!src.trim()) return [];
  const promptMatchers = [
    /^([a-zA-Z0-9._-]+@[a-zA-Z0-9._-]+[^\n]{0,60}[$#%]\s+)(.+)$/,
    /^((?:\([^)]+\)\s+)?(?:~|\/|\.\.?)(?:\/[^\s$#%]*)*\s+[$%❯›]\s+)(.+)$/,
    /^(\$\s+)(\S[^\n]*)$/,
    /^(PS\s+[^\n>]*>\s+)(.+)$/,
  ];
  const matchPrompt = (line) => {
    for (const re of promptMatchers) {
      const m = line.match(re);
      if (m && m[2].trim()) {
        return { prompt: m[1].trim(), command: m[2].trim() };
      }
    }
    return null;
  };

  const blocks = [];
  let leadingLines = [];
  let current = null;

  const flushCurrent = () => {
    if (!current) return;
    const output = current.outputLines.join("\n").replace(/^\n+|\n+$/g, "");
    blocks.push({
      type: "command",
      prompt: current.prompt,
      command: current.command,
      output,
    });
    current = null;
  };

  for (const line of src.split("\n")) {
    const hit = matchPrompt(line);
    if (hit) {
      if (!current && leadingLines.length > 0) {
        const lead = leadingLines.join("\n").replace(/^\n+|\n+$/g, "");
        if (lead.trim()) blocks.push({ type: "output", text: lead });
        leadingLines = [];
      }
      flushCurrent();
      current = { prompt: hit.prompt, command: hit.command, outputLines: [] };
    } else if (current) {
      current.outputLines.push(line);
    } else {
      leadingLines.push(line);
    }
  }
  flushCurrent();

  if (!blocks.some((b) => b.type === "command")) return [];
  return blocks;
}

/**
 * Builds read-only Composer footer badges for structured PTY terminals from
 * `ReadResult.session_meta` (or record fallback).
 */
export function buildPtySessionBadges(sessionMeta, record) {
  const badges = [];
  const meta = sessionMeta ?? {};
  const model = meta.model || record?.model || null;
  if (model) {
    badges.push({
      id: "model",
      iconKind: "model",
      label: String(model),
      tooltip: `Model: ${model}`,
    });
  }
  if (meta.reasoning_effort) {
    const effort = String(meta.reasoning_effort);
    const nice = effort.charAt(0).toUpperCase() + effort.slice(1);
    badges.push({
      id: "reasoning",
      iconKind: "thinking",
      label: nice,
      effortVisual: resolveEffortVisual(effort),
      tooltip: `Reasoning: ${nice}`,
    });
  }
  if (meta.mode) {
    const mode = String(meta.mode);
    badges.push({
      id: "mode",
      iconKind: "mode",
      label: mode,
      tooltip: `Mode: ${mode}`,
    });
  }
  return badges;
}

/**
 * Extracts a clean one-line summary and extra-line count from potentially
 * multi-line ACP tool call titles (e.g. Codex heredoc shell scripts).
 */
export function summarizeToolTitle(rawTitle, maxChars = 140) {
  const full = String(rawTitle ?? "").replace(/\r\n/g, "\n").trim();
  const rawLines = full ? full.split("\n") : [];
  const nonEmpty = rawLines.map((l) => l.trim()).filter(Boolean);
  let summary = (nonEmpty[0] ?? "").replace(/[ \t]+/g, " ");
  if (summary.length > maxChars) {
    summary = `${summary.slice(0, Math.max(1, maxChars - 1))}…`;
  }
  const extraLines = Math.max(0, nonEmpty.length - 1);
  return {
    summary: summary || "Tool call",
    extraLines,
    full,
    multiline: extraLines > 0 || rawLines.length > 1,
  };
}

/**
 * Separates glued adjacent bold headings emitted when ACP thought chunks lack trailing newlines.
 */
export function normalizeThoughtText(rawText) {
  let out = String(rawText ?? "").replace(/\r\n/g, "\n");
  for (let i = 0; i < 8; i++) {
    const next = out.replace(/(\*\*[^*\n]+?\*\*)[ \t]*(\*\*[^*\n]+?\*\*)/g, "$1\n\n$2");
    if (next === out) break;
    out = next;
  }
  return out.trim();
}

/**
 * Builds a concise one-line T3 Code summary for a collapsed/expanded activity group.
 */
export function summarizeActivityGroup(group) {
  if (!group) return "Activity";
  if (group.runningCount > 0 && group.activeTitle) {
    const firstLine = summarizeToolTitle(group.activeTitle).summary;
    return `Running: ${firstLine}`;
  }
  const steps = group.steps ?? [];
  if (steps.length === 1) {
    const only = steps[0];
    if (only.kind === "thought") return "Reasoning";
    if (only.kind === "tool_call") {
      const info = only.summaryTitle
        ? { summary: only.summaryTitle, extraLines: only.extraLines ?? 0 }
        : summarizeToolTitle(only.title);
      return info.extraLines > 0 ? `${info.summary} (+${info.extraLines} lines)` : (info.summary || "Tool call");
    }
    if (only.kind === "plan") return `Plan (${only.items?.length ?? 0} steps)`;
    if (only.kind === "permission") return only.title || "Approval";
  }
  const parts = [];
  if (group.toolCount > 0) parts.push(`${group.toolCount} tool call${group.toolCount === 1 ? "" : "s"}`);
  if (group.thoughtCount > 0) parts.push(`${group.thoughtCount} thought${group.thoughtCount === 1 ? "" : "s"}`);
  if (group.planCount > 0) parts.push(`${group.planCount} plan${group.planCount === 1 ? "" : "s"}`);
  if (group.permissionCount > 0) parts.push(`${group.permissionCount} approval${group.permissionCount === 1 ? "" : "s"}`);
  if (group.failedCount > 0) parts.push(`${group.failedCount} failed`);
  return parts.length > 0 ? parts.join(" · ") : "Activity";
}

function isRunningStatus(status) {
  return status === "pending" || status === "in_progress";
}

/**
 * Enhances terminal snapshots by normalizing non-breaking spaces, trimming trailing
 * whitespace, removing TUI frame divider/border lines, unwrapping Unicode box rows,
 * and collapsing large runs of empty lines left by fixed-row PTY screens.
 */
export function cleanTerminalSnapshot(rawText) {
  const src = String(rawText ?? "").replace(/\r\n/g, "\n").replace(/\u00a0/g, " ");
  if (!src.trim()) return "";
  const rawLines = src.split("\n");
  const isBoxRule = (t) =>
    /^[╭╮╰╯┌┐└┘├┤┬┴┼─━═┄┈\-_\s]+$/.test(t) &&
    (/[╭╮╰╯┌┐└┘├┤┬┴┼─━═┄┈]{8,}/.test(t) || /^[-_]{24,}$/.test(t));
  const isNeighborBox = (idx) => {
    const prev = rawLines[idx - 1]?.trim() ?? "";
    const next = rawLines[idx + 1]?.trim() ?? "";
    const prevBoxed = Boolean(prev) && !/^[╰└]/.test(prev) && (isBoxRule(prev) || /^[│┃║].*[│┃║]$/.test(prev));
    const nextBoxed = Boolean(next) && !/^[╭┌]/.test(next) && (isBoxRule(next) || /^[│┃║].*[│┃║]$/.test(next));
    return prevBoxed || nextBoxed;
  };
  const cleaned = [];
  let blankRun = 0;
  for (let i = 0; i < rawLines.length; i++) {
    let line = rawLines[i].replace(/[ \t]+$/g, "");
    let trimmed = line.trim();
    if (isBoxRule(trimmed) || /^[│┃║]\s*[│┃║]$/.test(trimmed)) {
      continue;
    }
    const boxed = trimmed.match(/^[│┃]\s*(.+?)\s*[│┃]$/);
    if (boxed && isNeighborBox(i)) {
      line = boxed[1];
      trimmed = line.trim();
      if (!trimmed) continue;
    }
    if (!trimmed) {
      blankRun += 1;
      if (blankRun <= 1 && cleaned.length > 0) {
        cleaned.push("");
      }
      continue;
    }
    blankRun = 0;
    cleaned.push(line);
  }
  while (cleaned.length > 0 && cleaned[cleaned.length - 1] === "") {
    cleaned.pop();
  }
  return cleaned.join("\n");
}

/**
 * Extracts a single-line fold summary from a user prompt (used for delegated subagent prompts).
 */
export function summarizeUserPrompt(rawText, maxChars = 96) {
  const src = String(rawText ?? "").replace(/\r\n/g, "\n").trim();
  if (!src) return "";
  const firstNonEmpty = src
    .split("\n")
    .map((l) => l.trim())
    .find(Boolean) ?? "";
  const clean = firstNonEmpty
    .replace(/^#{1,6}\s+/, "")
    .replace(/^[-*+]\s+/, "")
    .replace(/^\d+\.\s+/, "")
    .replace(/^>\s+/, "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/\*([^*]+)\*/g, "$1")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/[ \t]+/g, " ")
    .trim();
  if (clean.length <= maxChars) return clean;
  return `${clean.slice(0, Math.max(1, maxChars - 1))}…`;
}

/**
 * Parses tool call detail into T3 Code display modes: unified/patch `diff`,
 * shell `command` (+ output), or `plain` monospace output.
 */
export function parseToolDetail(step) {
  const raw = String(step?.detail ?? "").replace(/\r\n/g, "\n");
  const title = String(step?.title ?? "").trim();
  const kind = String(step?.tool_kind ?? "").toLowerCase();
  const isCommand =
    kind === "execute" ||
    kind === "command" ||
    /\b(bash|sh|exec|run|shell|shell_command|exec_command)\b/i.test(title);

  const lines = raw ? raw.split("\n") : [];
  const hasDiffHeaders =
    raw.startsWith("--- ") ||
    raw.startsWith("diff --git") ||
    raw.startsWith("*** Begin Patch") ||
    raw.startsWith("*** Update File:") ||
    raw.startsWith("*** Add File:");
  const hasHunkOrSigns =
    /\n@@[^\n]*@@/.test(raw) ||
    ((/^(?:---|\+\+\+|\*\*\*)/m.test(raw)) && (/^[+-]/m.test(raw)));
  const isDiff = Boolean(raw) && !isCommand && (hasDiffHeaders || hasHunkOrSigns);

  if (isDiff) {
    let additions = 0;
    let deletions = 0;
    const diffLines = [];
    const limit = 120;
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      let lineKind = "ctx";
      if (
        line.startsWith("diff --git") ||
        line.startsWith("index ") ||
        line.startsWith("--- ") ||
        line.startsWith("+++ ") ||
        line.startsWith("*** ")
      ) {
        lineKind = "meta";
      } else if (line.startsWith("@@")) {
        lineKind = "hunk";
      } else if (line.startsWith("+")) {
        lineKind = "add";
        additions += 1;
      } else if (line.startsWith("-")) {
        lineKind = "del";
        deletions += 1;
      }
      if (i < limit) {
        diffLines.push({ kind: lineKind, text: line });
      }
    }
    return {
      mode: "diff",
      diffLines,
      additions,
      deletions,
      truncatedLines: Math.max(0, lines.length - limit),
      command: "",
      output: "",
      raw,
    };
  }

  if (isCommand) {
    let command = title;
    let output = raw.trim();
    if (title && raw) {
      if (raw === title) {
        output = "";
      } else if (raw.startsWith(`${title}\n\n`)) {
        output = raw.slice(title.length + 2).trim();
      } else if (raw.startsWith(`${title}\n`)) {
        output = raw.slice(title.length + 1).trim();
      }
    }
    return {
      mode: "command",
      diffLines: [],
      additions: 0,
      deletions: 0,
      truncatedLines: 0,
      command,
      output,
      raw,
    };
  }

  return {
    mode: "plain",
    diffLines: [],
    additions: 0,
    deletions: 0,
    truncatedLines: 0,
    command: "",
    output: raw.trim(),
    raw,
  };
}

export function isAbsoluteFilePath(p) {
  return typeof p === "string" && /^(\/|~\/|[A-Za-z]:[\\/])/.test(p.trim());
}

function normalizeLexicalPath(p) {
  const raw = String(p ?? "").trim();
  if (!raw) return "";
  const winDrive = raw.match(/^([A-Za-z]:)[\\/](.*)$/);
  if (winDrive) {
    const drive = winDrive[1];
    const parts = winDrive[2].replace(/\\/g, "/").split("/");
    const out = [];
    for (const seg of parts) {
      if (!seg || seg === ".") continue;
      if (seg === "..") {
        if (out.length > 0) out.pop();
      } else {
        out.push(seg);
      }
    }
    return `${drive}/${out.join("/")}`;
  }
  const leadingSlash = raw.startsWith("/");
  const tildePrefix = raw.startsWith("~/");
  const body = tildePrefix ? raw.slice(2) : raw;
  const parts = body.replace(/\\/g, "/").split("/");
  const out = [];
  for (const seg of parts) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
      else if (!leadingSlash && !tildePrefix) out.push("..");
    } else {
      out.push(seg);
    }
  }
  if (tildePrefix) return out.length ? `~/${out.join("/")}` : "~";
  if (leadingSlash) return `/${out.join("/")}`;
  return out.join("/");
}

export function resolveChangedFilePath(rawPath, cwd = "", homeDir = "", on = null) {
  let p = String(rawPath ?? "").trim().replace(/^['"]|['"]$/g, "");
  if (!p) return "";
  if (!on && homeDir && p.startsWith("~/")) {
    p = `${String(homeDir).replace(/[\\/]+$/, "")}/${p.slice(2)}`;
  }
  if (isAbsoluteFilePath(p)) return normalizeLexicalPath(p);
  const cleanCwd = String(cwd ?? "").trim().replace(/[\\/]+$/, "");
  if (!cleanCwd) return normalizeLexicalPath(p);
  return normalizeLexicalPath(`${cleanCwd}/${p.replace(/^\.[\\/]/, "")}`);
}

function normalizeRelativeFilePath(rawPath, cwd = "") {
  let p = String(rawPath ?? "").trim().replace(/^['"]|['"]$/g, "");
  if (!p || p === "/dev/null") return "";
  p = p.replace(/\\/g, "/");
  if (/^\/\/\?\/[A-Za-z]:\//.test(p)) p = p.slice(4);
  if (p.startsWith("a/") || p.startsWith("b/")) p = p.slice(2);
  if (cwd) {
    let cleanCwd = String(cwd).trim().replace(/\\/g, "/");
    if (/^\/\/\?\/[A-Za-z]:\//.test(cleanCwd)) cleanCwd = cleanCwd.slice(4);
    cleanCwd = cleanCwd.replace(/\/+$/, "");
    if (cleanCwd) {
      const prefix = `${cleanCwd}/`;
      const winDrive = /^[A-Za-z]:\//.test(cleanCwd) && /^[A-Za-z]:\//.test(p);
      const matches = winDrive
        ? p.toLowerCase().startsWith(prefix.toLowerCase())
        : p.startsWith(prefix);
      if (matches) {
        p = p.slice(prefix.length);
      }
    }
  }
  if (p.startsWith("./")) p = p.slice(2);
  return p;
}

const EDIT_TOOL_TITLE_RE = /^(?:Edit|MultiEdit|Write|Create|Patch|edit_file|write_file|replace_file_content|apply_patch)\s+(.+)$/i;

function isEditToolStep(step) {
  if (!step || step.status === "failed") return false;
  const toolKind = String(step.tool_kind ?? "").toLowerCase();
  const title = String(step.title ?? "").trim();
  const raw = String(step.detail ?? "");
  const titleEdit = title.match(EDIT_TOOL_TITLE_RE);
  const hasDiffDetail =
    raw.startsWith("--- ") ||
    raw.startsWith("diff --git") ||
    /\*\*\*\s+(?:Update|Add|Delete)\s+File:/.test(raw);
  return {
    isEdit: toolKind === "edit" || toolKind === "write" || toolKind === "patch" || Boolean(titleEdit) || hasDiffDetail,
    titlePath: titleEdit?.[1] ?? null,
    title,
    raw,
  };
}

function extractMatchingPatchSections(raw, targetNorm, cwd) {
  const text = String(raw ?? "").replace(/\r\n/g, "\n");
  if (!text.trim()) return [];

  // 1) Codex/apply_patch style: *** Update/Add/Delete File: <path>
  if (/^\*\*\*\s+(?:Update|Add|Delete)\s+File:/m.test(text)) {
    const lines = text.split("\n");
    const out = [];
    let current = null;
    for (const line of lines) {
      const m = line.match(/^\*\*\*\s+(?:Update|Add|Delete)\s+File:\s*(.+)$/);
      if (m) {
        if (current && current.match) out.push(current.lines.join("\n"));
        const p = normalizeRelativeFilePath(m[1], cwd);
        current = { match: p === targetNorm, lines: [line] };
        continue;
      }
      if (/^\*\*\*\s+End Patch/.test(line)) {
        if (current && current.match) out.push(current.lines.join("\n"));
        current = null;
        continue;
      }
      if (current) current.lines.push(line);
    }
    if (current && current.match) out.push(current.lines.join("\n"));
    return out;
  }

  // 2) Standard diff --git multi-file patches
  if (/^diff --git /m.test(text)) {
    const lines = text.split("\n");
    const out = [];
    let current = null;
    for (const line of lines) {
      if (line.startsWith("diff --git ")) {
        if (current && current.match) out.push(current.lines.join("\n"));
        const bMatch = / b\/(.+)$/.exec(line);
        const p = normalizeRelativeFilePath(bMatch ? bMatch[1] : "", cwd);
        current = { match: p === targetNorm, lines: [line] };
        continue;
      }
      if (current) {
        current.lines.push(line);
        if (!current.match && (line.startsWith("+++ ") || line.startsWith("--- "))) {
          const cand = line.slice(4).trim();
          if (cand !== "/dev/null" && normalizeRelativeFilePath(cand, cwd) === targetNorm) {
            current.match = true;
          }
        }
      }
    }
    if (current && current.match) out.push(current.lines.join("\n"));
    return out;
  }

  // 3) Unified or proto.rs `--- <path>\n+++ <path>` blocks (possibly multiple blocks in one tool call)
  if (/^---\s+/m.test(text) && /^\+\+\+\s+/m.test(text)) {
    const lines = text.split("\n");
    const out = [];
    let current = null;
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (line.startsWith("--- ") && i + 1 < lines.length && lines[i + 1].startsWith("+++ ")) {
        if (current && current.match) out.push(current.lines.join("\n"));
        const minusPath = line.slice(4).trim();
        const plusPath = lines[i + 1].slice(4).trim();
        const chosen = plusPath && plusPath !== "/dev/null" ? plusPath : minusPath;
        const p = normalizeRelativeFilePath(chosen, cwd);
        current = { match: p === targetNorm, lines: [line, lines[i + 1]] };
        i += 1;
        continue;
      }
      if (current) {
        if (!line.trim() && i + 1 < lines.length && lines[i + 1].startsWith("--- ")) {
          continue;
        }
        current.lines.push(line);
      }
    }
    if (current && current.match) out.push(current.lines.join("\n"));
    return out;
  }

  return [];
}

/**
 * Collects recorded diff patch sections from a turn's edit/write tool calls for a specific file.
 */
export function extractTurnFilePatch(entries, turn, targetPath, cwd = "", maxChars = 48000) {
  const list = Array.isArray(entries) ? entries : [];
  const targetNorm = normalizeRelativeFilePath(targetPath, cwd);
  if (!targetNorm) return { patch: "", hasEdits: false, isCreateOnly: false };

  const filterTurn = turn != null && Number(turn) > 0 ? Number(turn) : null;
  const sections = [];
  let hasEdits = false;
  let totalChars = 0;

  for (const entry of list) {
    if (!entry || entry.kind !== "tool_call" || entry.status === "failed") continue;
    if (filterTurn !== null && Number(entry.turn ?? 0) !== filterTurn) continue;
    const info = isEditToolStep(entry);
    if (!info.isEdit) continue;

    let matched = extractMatchingPatchSections(info.raw, targetNorm, cwd);
    if (matched.length === 0 && info.titlePath && normalizeRelativeFilePath(info.titlePath, cwd) === targetNorm) {
      const parsed = parseToolDetail(entry);
      if (parsed.mode === "diff" && parsed.raw) matched = [parsed.raw];
    }
    if (matched.length === 0) continue;

    for (const sec of matched) {
      const cleanSec = sec.trim();
      if (!cleanSec) continue;
      const lines = cleanSec.split("\n");
      const secHasDel = lines.some((l) => l.startsWith("-") && !l.startsWith("---"));
      const secHasHunk = lines.some((l) => l.startsWith("@@"));
      if (secHasDel || secHasHunk) hasEdits = true;
      if (totalChars + cleanSec.length + 2 <= maxChars) {
        sections.push(cleanSec);
        totalChars += cleanSec.length + 2;
      } else if (sections.length === 0) {
        sections.push(cleanSec.slice(0, maxChars));
        totalChars = maxChars;
      }
    }
  }

  return {
    patch: sections.join("\n\n"),
    hasEdits,
    isCreateOnly: sections.length > 0 && !hasEdits,
  };
}

/**
 * Aggregates edited/written file paths and +/- line stats across a turn's tool steps
 * for T3 Code's `ChangedFilesTree` summary card.
 */
export function extractTurnChangedFiles(steps, cwd = "") {
  const list = Array.isArray(steps) ? steps : [];
  const byPath = new Map();

  const recordFile = (rawPath, additions, deletions) => {
    const clean = normalizeRelativeFilePath(rawPath, cwd);
    if (!clean) return;
    const prev = byPath.get(clean);
    if (prev) {
      prev.additions += additions;
      prev.deletions += deletions;
    } else {
      byPath.set(clean, { path: clean, additions, deletions });
    }
  };

  for (const step of list) {
    if (!step || step.kind !== "tool_call" || step.status === "failed") continue;
    const info = isEditToolStep(step);
    if (!info.isEdit) continue;

    const raw = info.raw;
    const parsed = parseToolDetail(step);
    const additions = parsed.mode === "diff" ? parsed.additions : 0;
    const deletions = parsed.mode === "diff" ? parsed.deletions : 0;

    const patchFiles = [...raw.matchAll(/^\*\*\*\s+(?:Update|Add|Delete)\s+File:\s*(.+)$/gm)].map((m) => m[1]);
    if (patchFiles.length > 0) {
      if (patchFiles.length === 1) {
        recordFile(patchFiles[0], additions, deletions);
      } else {
        patchFiles.forEach((pf) => recordFile(pf, 0, 0));
      }
      continue;
    }

    const plusMatch = raw.match(/^\+\+\+\s+([^\n]+)/m);
    const minusMatch = raw.match(/^---\s+([^\n]+)/m);
    const diffPath = (plusMatch && plusMatch[1].trim() !== "/dev/null" ? plusMatch[1] : minusMatch?.[1]) ?? null;
    if (diffPath) {
      recordFile(diffPath, additions, deletions);
      continue;
    }

    if (info.titlePath) {
      recordFile(info.titlePath, additions, deletions);
    }
  }

  const files = [...byPath.values()];
  const totalAdditions = files.reduce((acc, f) => acc + f.additions, 0);
  const totalDeletions = files.reduce((acc, f) => acc + f.deletions, 0);
  return { files, totalAdditions, totalDeletions };
}

/**
 * Resolves T3 Code's 4-bar rising EffortGlyph levels from reasoning effort settings.
 */
export function resolveEffortVisual(rawValue) {
  const v = String(rawValue ?? "").trim().toLowerCase();
  if (!v) return null;
  if (v === "off" || v === "none" || v === "disabled" || v === "false") return { bars: 4, active: 0 };
  if (v === "minimal" || v === "low" || v === "min") return { bars: 4, active: 1 };
  if (v === "medium" || v === "med" || v === "normal" || v === "balanced" || v === "default") {
    return { bars: 4, active: 2 };
  }
  if (v === "high" || v === "on" || v === "enabled" || v === "true") return { bars: 4, active: 3 };
  if (v === "xhigh" || v === "extra_high" || v === "extra-high" || v === "max" || v === "ultra" || v === "ultrathink") {
    return { bars: 4, active: 4 };
  }
  return null;
}

/**
 * Groups structured `ReadResult.entries` into T3 Code conversation items:
 * user cards, collapsible reasoning/tool work logs, markdown assistant turns,
 * terminal snapshots, errors, and collapsible stderr drawers.
 */
export function buildConversationItems(entries, fallbackText = "", agentWorking = false, options = {}) {
  const list = Array.isArray(entries) ? entries : [];
  if (list.length === 0) {
    const { isPty = false, how = null, turn = 0, isAgent = false } = options ?? {};
    if (isPty || how === "screen") {
      const cleaned = cleanTerminalSnapshot(fallbackText);
      if (!cleaned || (isAgent && (turn ?? 0) <= 0 && !agentWorking)) {
        return [];
      }
      return [
        {
          kind: "terminal_snapshot",
          id: "term-snap-0",
          turn: turn ?? 0,
          text: cleaned,
          shellBlocks: parseTerminalShellBlocks(cleaned),
          lineCount: cleaned.split("\n").length,
          ts_ms: 0,
        },
      ];
    }
    const clean = String(fallbackText ?? "").trim();
    if (!clean) return [];
    return [
      {
        kind: "assistant",
        id: "fallback-0",
        turn: 0,
        text: clean,
        blocks: splitMarkdownBlocks(clean),
        showSpeakerHeader: true,
        isFinalTurnReply: true,
        ts_ms: 0,
      },
    ];
  }

  // Filter historical session/load replay artifacts recorded before the real
  // user prompt (`from != null`) on resumed turns (`turn > 1`).
  const firstAuthoritativeByTurn = new Map();
  list.forEach((entry, idx) => {
    const turn = entry?.turn ?? 0;
    if (
      turn > 1 &&
      entry?.kind === "user" &&
      entry?.from != null &&
      !firstAuthoritativeByTurn.has(turn)
    ) {
      firstAuthoritativeByTurn.set(turn, idx);
    }
  });

  const items = [];
  let activeGroup = null;
  let activeStderr = null;
  let currentSpeakerKey = null;
  const checkpointStatsByTurn = new Map();
  const maxEntryTurn = list.reduce((m, e) => Math.max(m, Number(e?.turn) || 0), 0);
  const hasPendingQuestion = Boolean(options?.hasPendingQuestion);
  const pendingQuestionTitle = String(options?.questionTitle ?? "").trim();

  const normalizeCheckpointFiles = (rawFiles) => {
    const files = (Array.isArray(rawFiles) ? rawFiles : []).map((f) => ({
      path: String(f?.path ?? ""),
      additions: Number(f?.added ?? f?.additions ?? 0) || 0,
      deletions: Number(f?.deleted ?? f?.deletions ?? 0) || 0,
      ...(f?.binary ? { binary: true } : {}),
    })).filter((f) => f.path);
    const totalAdditions = files.reduce((s, f) => s + f.additions, 0);
    const totalDeletions = files.reduce((s, f) => s + f.deletions, 0);
    return { files, totalAdditions, totalDeletions };
  };

  if (options?.checkpointsByTurn) {
    const src = options.checkpointsByTurn instanceof Map
      ? Array.from(options.checkpointsByTurn.entries())
      : Array.isArray(options.checkpointsByTurn)
        ? options.checkpointsByTurn.map((c) => [c?.turn, c])
        : Object.entries(options.checkpointsByTurn);
    for (const [k, meta] of src) {
      const turn = Number(meta?.turn ?? k);
      if (!Number.isFinite(turn) || turn <= 0) continue;
      const norm = normalizeCheckpointFiles(meta?.files);
      if (norm.files.length > 0) {
        checkpointStatsByTurn.set(turn, {
          ...norm,
          checkpointTurn: turn,
          fromCheckpoint: true,
        });
      }
    }
  }

  const flushGroup = () => {
    if (!activeGroup) return;
    items.push(activeGroup);
    activeGroup = null;
  };

  const flushStderr = () => {
    if (!activeStderr) return;
    activeStderr.text = activeStderr.lines.join("\n");
    activeStderr.lineCount = activeStderr.text ? activeStderr.text.split("\n").length : 0;
    items.push(activeStderr);
    activeStderr = null;
  };

  const speakerNeeded = (turn) => {
    const key = `turn-${turn ?? 0}`;
    if (currentSpeakerKey !== key) {
      currentSpeakerKey = key;
      return true;
    }
    return false;
  };

  list.forEach((entry, idx) => {
    if (!entry || typeof entry !== "object") return;
    const cutoff = firstAuthoritativeByTurn.get(entry.turn ?? 0);
    if (cutoff !== undefined && idx < cutoff) return;
    const kind = entry.kind;

    if (kind === "user") {
      flushGroup();
      flushStderr();
      currentSpeakerKey = null;
      const env = parseUserEnvelope(entry.text, entry.from ?? null);
      const attachments = normalizeAttachments(entry.attachments);
      const fallbackBody = env.handoff
        ? `[${env.handoff.kind || "handoff"}${env.handoff.from ? ` from ${env.handoff.from}` : ""}]`
        : "";
      const body = env.body || fallbackBody || String(entry.text ?? "").trim();
      const attSummary = attachments.length > 0
        ? `[${attachments.length} ${attachments.length === 1 ? "attachment" : "attachments"}]`
        : "";
      items.push({
        kind: "user",
        id: `u-${idx}`,
        turn: entry.turn ?? 0,
        from: env.from,
        reach: env.reach,
        handoff: env.handoff,
        body,
        attachments,
        isDelegated: Boolean(env.from),
        foldSummary: summarizeUserPrompt(body) || attSummary,
        ts_ms: entry.ts_ms ?? 0,
      });
      return;
    }

    if (kind === "handoff") {
      flushGroup();
      flushStderr();
      currentSpeakerKey = null;
      items.push({
        kind: "handoff",
        id: `ho-${idx}`,
        turn: entry.turn ?? 0,
        handoff_kind: entry.handoff_kind || "handoff",
        from_address: entry.from_address || "",
        from_provider: entry.from_provider || null,
        from_session_id: entry.from_session_id || null,
        from_turns: entry.from_turns || null,
        artifact_path: entry.artifact_path || null,
        context_markdown: entry.context_markdown || null,
        ts_ms: entry.ts_ms ?? 0,
      });
      return;
    }

    if (kind === "thought" || kind === "tool_call" || kind === "plan" || kind === "permission") {
      flushStderr();
      if (!activeGroup || activeGroup.turn !== (entry.turn ?? 0)) {
        flushGroup();
        activeGroup = {
          kind: "activity_group",
          id: `ag-${idx}`,
          turn: entry.turn ?? 0,
          showSpeakerHeader: speakerNeeded(entry.turn),
          steps: [],
          toolCount: 0,
          thoughtCount: 0,
          planCount: 0,
          permissionCount: 0,
          runningCount: 0,
          failedCount: 0,
          activeTitle: null,
          latestPlan: null,
          ts_ms: entry.ts_ms ?? 0,
          defaultExpanded: false,
        };
      }

      if (kind === "thought") {
        const text = normalizeThoughtText(entry.text);
        if (text) {
          activeGroup.thoughtCount += 1;
          activeGroup.steps.push({
            kind: "thought",
            id: `th-${idx}`,
            text,
            preview: thoughtPreview(text),
            ts_ms: entry.ts_ms ?? 0,
          });
        }
      } else if (kind === "tool_call") {
        const rawStatus = String(entry.status || "completed").toLowerCase();
        const entryTurn = Number(entry.turn ?? 0);
        const rawTitle = entry.title || entry.id || "Tool call";
        const qTool = isQuestionTool(entry.tool_kind, rawTitle);
        if (qTool && activeGroup && activeGroup.steps.length > 0) {
          flushGroup();
          activeGroup = {
            kind: "activity_group",
            id: `ag-${idx}`,
            turn: entry.turn ?? 0,
            showSpeakerHeader: speakerNeeded(entry.turn),
            steps: [],
            toolCount: 0,
            thoughtCount: 0,
            planCount: 0,
            permissionCount: 0,
            runningCount: 0,
            failedCount: 0,
            activeTitle: null,
            latestPlan: null,
            ts_ms: entry.ts_ms ?? 0,
            defaultExpanded: false,
          };
        }
        const title = qTool && isGenericQuestionToolTitle(rawTitle) && pendingQuestionTitle && entryTurn === maxEntryTurn
          ? formatAskingTitle(pendingQuestionTitle)
          : rawTitle;
        const isLatestActiveTurn = Boolean(agentWorking) && entryTurn === maxEntryTurn;
        const stepRunning = isRunningStatus(rawStatus) && isLatestActiveTurn && !(qTool && hasPendingQuestion);
        const status = stepRunning
          ? rawStatus
          : rawStatus === "failed"
            ? "failed"
            : rawStatus === "cancelled"
              ? "cancelled"
              : (rawStatus === "waiting" || (qTool && hasPendingQuestion && entryTurn === maxEntryTurn))
                ? "waiting"
                : "completed";
        const info = summarizeToolTitle(title);
        const detail = entry.detail ? String(entry.detail) : null;
        const mayBeDiff = Boolean(
          detail && (
            detail.startsWith("--- ")
            || detail.startsWith("diff --git")
            || detail.startsWith("*** ")
            || detail.includes("\n@@")
            || detail.includes("\n+++ ")
            || detail.includes("\n--- ")
          ),
        );
        const parsedDetail = mayBeDiff ? parseToolDetail({ tool_kind: entry.tool_kind, title, detail }) : null;
        activeGroup.toolCount += 1;
        if (stepRunning) {
          activeGroup.runningCount += 1;
          activeGroup.activeTitle = info.summary;
        } else if (status === "failed") {
          activeGroup.failedCount += 1;
        }
        const attachments = normalizeAttachments(entry.attachments);
        activeGroup.steps.push({
          kind: "tool_call",
          id: `tc-${idx}`,
          call_id: entry.id || `tc-${idx}`,
          title,
          summaryTitle: info.summary,
          extraLines: info.extraLines,
          multiline: info.multiline,
          detail,
          attachments,
          diffStats: parsedDetail?.mode === "diff"
            ? { additions: parsedDetail.additions, deletions: parsedDetail.deletions }
            : null,
          expandable: Boolean(info.multiline || (title && title.length > 120 && !qTool) || detail || attachments.length > 0),
          tool_kind: qTool ? "ask_question" : (entry.tool_kind || "other"),
          isQuestionTool: qTool,
          status,
          ts_ms: entry.ts_ms ?? 0,
        });
        if (qTool) {
          if (!activeGroup.ts_ms && entry.ts_ms) activeGroup.ts_ms = entry.ts_ms;
          flushGroup();
          return;
        }
      } else if (kind === "plan") {
        const planItems = Array.isArray(entry.items) ? entry.items.filter(Boolean) : [];
        if (planItems.length > 0) {
          const parsedItems = parsePlanItems(planItems);
          const planStep = { kind: "plan", id: `pl-${idx}`, items: planItems, parsedItems, ts_ms: entry.ts_ms ?? 0 };
          activeGroup.planCount += 1;
          activeGroup.steps.push(planStep);
          activeGroup.latestPlan = planStep;
        }
      } else if (kind === "permission") {
        activeGroup.permissionCount += 1;
        activeGroup.steps.push({
          kind: "permission",
          id: `pm-${idx}`,
          title: entry.title || "Permission",
          outcome: entry.outcome || "",
          ts_ms: entry.ts_ms ?? 0,
        });
      }
      if (!activeGroup.ts_ms && entry.ts_ms) activeGroup.ts_ms = entry.ts_ms;
      return;
    }

    if (kind === "assistant") {
      flushGroup();
      flushStderr();
      const text = String(entry.text ?? "").trim();
      const attachments = normalizeAttachments(entry.attachments);
      if (!text && attachments.length === 0) return;
      const turnNum = entry.turn ?? 0;
      const prev = items[items.length - 1];
      if (prev && prev.kind === "assistant" && prev.turn === turnNum) {
        if (text) {
          prev.text = prev.text ? `${prev.text}\n\n${text}` : text;
          prev.blocks = splitMarkdownBlocks(prev.text);
        }
        if (attachments.length > 0) {
          prev.attachments = [...(prev.attachments ?? []), ...attachments];
        }
        if (entry.ts_ms) prev.ts_ms = entry.ts_ms;
        return;
      }
      items.push({
        kind: "assistant",
        id: `as-${idx}`,
        turn: turnNum,
        showSpeakerHeader: speakerNeeded(entry.turn),
        text,
        blocks: splitMarkdownBlocks(text),
        attachments,
        ts_ms: entry.ts_ms ?? 0,
      });
      return;
    }

    if (kind === "checkpoint") {
      const turn = Number(entry.turn ?? 0);
      if (turn > 0) {
        const norm = normalizeCheckpointFiles(entry.files);
        if (norm.files.length > 0) {
          checkpointStatsByTurn.set(turn, {
            ...norm,
            checkpointTurn: turn,
            fromCheckpoint: true,
          });
        }
      }
      return;
    }

    if (kind === "rewind") {
      flushGroup();
      flushStderr();
      currentSpeakerKey = null;
      items.push({
        kind: "rewind",
        id: `rw-${idx}`,
        to_turn: entry.to_turn ?? 0,
        restore_files: Boolean(entry.restore_files),
        ts_ms: entry.ts_ms ?? 0,
      });
      return;
    }

    if (kind === "error") {
      flushGroup();
      flushStderr();
      items.push({
        kind: "error",
        id: `er-${idx}`,
        turn: entry.turn ?? 0,
        showSpeakerHeader: speakerNeeded(entry.turn),
        message: String(entry.message ?? "Unknown error"),
        ts_ms: entry.ts_ms ?? 0,
      });
      return;
    }

    if (kind === "stderr") {
      flushGroup();
      const text = String(entry.text ?? "").replace(/\r\n/g, "\n").trim();
      if (!text) return;
      if (!activeStderr) {
        activeStderr = {
          kind: "stderr_group",
          id: `se-${idx}`,
          lines: [],
          text: "",
          lineCount: 0,
          ts_ms: entry.ts_ms ?? 0,
        };
      }
      activeStderr.lines.push(text);
    }
  });

  flushGroup();
  flushStderr();

  // Prune empty activity groups (for instance empty whitespace thoughts).
  const cwd = options?.cwd || "";
  const compact = items.filter((it) => it.kind !== "activity_group" || it.steps.length > 0);
  const lastIdx = compact.length - 1;
  const finalAssistantIdxByTurn = new Map();
  const lastGroupIdxByTurn = new Map();
  const toolStepsByTurn = new Map();
  compact.forEach((it, idx) => {
    const turn = it.turn ?? 0;
    if (it.kind === "assistant") {
      finalAssistantIdxByTurn.set(turn, idx);
    } else if (it.kind === "activity_group") {
      lastGroupIdxByTurn.set(turn, idx);
      const prev = toolStepsByTurn.get(turn) ?? [];
      for (const st of it.steps) {
        if (st.kind === "tool_call") prev.push(st);
      }
      toolStepsByTurn.set(turn, prev);
    }
  });
  const changedByTurn = new Map();
  for (const [turn, steps] of toolStepsByTurn.entries()) {
    const summary = extractTurnChangedFiles(steps, cwd);
    if (summary.files.length > 0) changedByTurn.set(turn, summary);
  }
  const normCwdForMerge = cwd ? normalizeLexicalPath(cwd) : "";
  const isSameRepoPathAsCheckpoint = (absPath, existingPaths) => {
    const normAbs = normalizeLexicalPath(absPath);
    if (existingPaths.has(normAbs)) return true;
    if (!normCwdForMerge) return false;
    const winMode = /^[A-Za-z]:\//.test(normCwdForMerge) && /^[A-Za-z]:\//.test(normAbs);
    const cmpCwd = winMode ? normCwdForMerge.toLowerCase() : normCwdForMerge;
    const cmpAbs = winMode ? normAbs.toLowerCase() : normAbs;
    for (const rel of existingPaths) {
      if (!rel || isAbsoluteFilePath(rel)) continue;
      const cmpRel = winMode ? rel.toLowerCase() : rel;
      const suffix = `/${cmpRel}`;
      if (!cmpAbs.endsWith(suffix)) continue;
      const candidateRoot = cmpAbs.slice(0, cmpAbs.length - suffix.length);
      if (candidateRoot && (cmpCwd === candidateRoot || cmpCwd.startsWith(`${candidateRoot}/`))) {
        return true;
      }
    }
    return false;
  };
  for (const [turn, ckptSummary] of checkpointStatsByTurn.entries()) {
    const toolSummary = changedByTurn.get(turn);
    const existingPaths = new Set(ckptSummary.files.map((f) => f.path));
    const extraExternal = toolSummary
      ? toolSummary.files.filter((f) => isAbsoluteFilePath(f.path) && !isSameRepoPathAsCheckpoint(f.path, existingPaths))
      : [];
    if (extraExternal.length > 0) {
      const mergedFiles = [...ckptSummary.files, ...extraExternal];
      changedByTurn.set(turn, {
        ...ckptSummary,
        files: mergedFiles,
        totalAdditions: mergedFiles.reduce((s, f) => s + (f.additions || 0), 0),
        totalDeletions: mergedFiles.reduce((s, f) => s + (f.deletions || 0), 0),
      });
    } else {
      changedByTurn.set(turn, ckptSummary);
    }
  }
  compact.forEach((it, idx) => {
    const turn = it.turn ?? 0;
    const changed = changedByTurn.get(turn) ?? null;
    if (it.kind === "activity_group") {
      it.defaultExpanded = it.runningCount > 0 || (agentWorking && idx === lastIdx);
      if (
        changed &&
        !finalAssistantIdxByTurn.has(turn) &&
        !agentWorking &&
        lastGroupIdxByTurn.get(turn) === idx
      ) {
        it.changedFiles = changed;
      }
    } else if (it.kind === "assistant") {
      const isFinal = finalAssistantIdxByTurn.get(turn) === idx;
      it.isFinalTurnReply = isFinal;
      if (isFinal && changed) {
        it.changedFiles = changed;
      }
    }
  });
  return compact;
}

const isModeOption = (o) =>
  o?.category === "mode" ||
  o?.id === "mode" ||
  o?.id === "permissions" ||
  o?.id === "permission_mode" ||
  o?.id === "approval_policy";

const isThinkingOption = (o) =>
  o?.category === "thought_level" ||
  o?.id === "thought" ||
  o?.id === "thought_level" ||
  o?.id === "reasoning_effort" ||
  o?.id === "reasoning" ||
  o?.id === "effort" ||
  o?.id === "thinking";

const EFFORT_DISPLAY_LABELS = {
  off: "Off",
  none: "None",
  disabled: "Disabled",
  on: "On",
  enabled: "Enabled",
  minimal: "Minimal",
  low: "Low",
  medium: "Medium",
  med: "Medium",
  high: "High",
  xhigh: "Extra High",
  "extra-high": "Extra High",
  extra_high: "Extra High",
  max: "Max",
  ultra: "Ultra",
  ultrathink: "Ultrathink",
};

function formatEffortChoiceName(value, rawName) {
  const cleanName = String(rawName ?? "").replace(/\u200b/g, "").trim();
  const key = String(value ?? "").trim().toLowerCase();
  if (!cleanName || cleanName.toLowerCase() === key) {
    return EFFORT_DISPLAY_LABELS[key] ?? cleanName ?? String(value ?? "");
  }
  return cleanName;
}

function normalizeThinkingOptionName(rawName, id) {
  const clean = String(rawName || id || "").trim();
  const lower = clean.toLowerCase();
  if (!clean || lower === "thought" || lower === "thought_level" || lower === "thought level") {
    return "Reasoning Effort";
  }
  return clean;
}

function isFastOption(opt) {
  const id = String(opt?.id ?? "").toLowerCase();
  const cat = String(opt?.category ?? "").toLowerCase();
  return id === "fast-mode" || id === "fast" || cat === "speed" || (opt?.kind === "boolean" && cat === "model_config");
}

function isFastValueEnabled(val) {
  if (val === true) return true;
  const lower = String(val ?? "").trim().toLowerCase();
  return lower === "true" || lower === "on" || lower === "1" || lower === "yes" || lower === "fast";
}

function isUnsupportedFastOption(raw, kind, currentValue, choices) {
  if (!isFastOption({ id: raw?.id, category: raw?.category, kind })) return false;
  if (raw?.disabled === true || raw?.supported === false || raw?.available === false) return true;
  if (isFastValueEnabled(currentValue)) return false;
  const desc = String(raw?.description ?? "").trim();
  if (
    desc &&
    /\b(not available|not supported|unsupported|currently unavailable|disabled by|not enabled|requires extra usage)\b/i.test(
      desc,
    )
  ) {
    return true;
  }
  if (kind !== "boolean" && Array.isArray(choices) && choices.length > 0) {
    const hasEnableChoice = choices.some((c) => {
      const v = String(c?.value ?? "").trim().toLowerCase();
      return v.length > 0 && !["false", "off", "0", "no", "disabled", "none"].includes(v);
    });
    if (!hasEnableChoice) return true;
  }
  return false;
}

const CAPABILITY_ORDER = [
  (o) => o.category === "model" || o.id === "model",
  (o) => o.id === "context" || o.id === "context_window",
  isThinkingOption,
  isFastOption,
  isModeOption,
];

function shortLabelFor(opt, rankIdx) {
  if (rankIdx === 0) return "Model";
  if (rankIdx === 1) return "Ctx";
  if (rankIdx === 2) return "Reasoning";
  if (rankIdx === 3) return "Fast";
  if (rankIdx === 4) return "Mode";
  if (opt.id === "collaboration_mode") return "Collab";
  return opt.name || opt.id;
}

function iconKindFor(rankIdx) {
  if (rankIdx === 0) return "model";
  if (rankIdx === 1) return "extra";
  if (rankIdx === 2) return "thinking";
  if (rankIdx === 3) return "fast";
  if (rankIdx === 4) return "mode";
  return "extra";
}

function pillLabelFor(opt, shortLabel, iconKind, currentValue, currentLabel) {
  if (iconKind === "fast") {
    if (opt.kind !== "boolean") {
      const lower = String(currentValue ?? "").trim().toLowerCase();
      return lower === "false" || lower === "off" || lower === "" ? "Fast · Off" : shortLabel;
    }
    return shortLabel;
  }
  if (opt.id === "context" || opt.id === "context_window") {
    const cleanVal = String(currentLabel ?? currentValue ?? "").trim();
    return cleanVal ? `Ctx ${cleanVal}` : shortLabel;
  }
  if (iconKind === "extra") {
    return currentLabel.toLowerCase() === "default" ? shortLabel : currentLabel;
  }
  return currentLabel;
}

const CLAUDE_BYPASS_LABEL = "dangerously-skip-permissions";
const CLAUDE_BYPASS_DESC = "Skip all permission checks (bypassPermissions)";
const CLAUDE_MODE_DEFAULTS = [
  { value: "default", name: "Manual", description: "Always ask before making changes", group: null },
  { value: "acceptEdits", name: "Accept edits", description: "Automatically accept all file edits", group: null },
  { value: "plan", name: "Plan", description: "Create a plan before making changes", group: null },
  { value: "auto", name: "Auto", description: "Claude handles permission decisions", group: null },
  { value: "bypassPermissions", name: CLAUDE_BYPASS_LABEL, description: CLAUDE_BYPASS_DESC, group: null },
];
const HERDR_PERMISSION_DEFAULTS = [
  { value: "ask", name: "Ask every time", description: "Prompt before any permission request", group: null },
  { value: "approve-reads", name: "Approve reads", description: "Auto-approve reads/searches, ask on writes/exec", group: null },
  { value: "approve-all", name: "Approve all", description: "Auto-approve every ACP permission prompt", group: null },
  { value: "dangerously-skip-permissions", name: CLAUDE_BYPASS_LABEL, description: "Skip all permission checks (approve-all policy)", group: null },
  { value: "deny-all", name: "Deny all", description: "Automatically deny permission requests", group: null },
];

/**
 * Returns true when an ACP record or its mode options belong to Claude Code ACP.
 */
export function isClaudeAgentRecord(record, choices = []) {
  if (!record && (!Array.isArray(choices) || !choices.length)) return false;
  if (
    record?.agent === "claude" ||
    record?.program?.key === "claude" ||
    record?.report?.app === "claude-code" ||
    String(record?.program?.name ?? "").toLowerCase().includes("claude") ||
    String(record?.program?.icon ?? "").toLowerCase().includes("claude") ||
    String(record?.template ?? "").toLowerCase().includes("claude") ||
    String(record?.agent_info ?? "").toLowerCase().includes("claude") ||
    (Array.isArray(record?.argv) && String(record.argv[0] ?? "").toLowerCase().includes("claude"))
  ) {
    return true;
  }
  return Array.isArray(choices) && choices.some((c) => c?.value === "bypassPermissions");
}

function normalizeModeChoices(choices, isClaude) {
  if (!isClaude) return choices;
  const out = choices.map((c) =>
    c.value === "bypassPermissions"
      ? { ...c, name: CLAUDE_BYPASS_LABEL, description: c.description || CLAUDE_BYPASS_DESC }
      : c,
  );
  if (!out.some((c) => c.value === "bypassPermissions")) {
    out.push({ value: "bypassPermissions", name: CLAUDE_BYPASS_LABEL, description: CLAUDE_BYPASS_DESC, group: null });
  }
  return out;
}

/**
 * Normalizes ACP session `config_options` (plus `model`/`mode` record fallback)
 * into capability pill descriptors ordered by primary user controls.
 */
export function normalizeConfigOptions(rawOptions, record) {
  const list = Array.isArray(rawOptions) ? rawOptions : [];
  const normalized = [];

  list.forEach((raw, idx) => {
    if (!raw || !raw.id) return;
    const id = String(raw.id);
    const kind = String(raw.kind ?? raw.type ?? "select");
    const category = raw.category ? String(raw.category) : null;
    const currentValue = raw.current_value !== undefined ? raw.current_value : (raw.currentValue ?? null);
    const rawChoices = (Array.isArray(raw.options) ? raw.options : [])
      .map((c) => ({
        value: String(c?.value ?? ""),
        name: String(c?.name ?? c?.value ?? "").replace(/\u200b/g, "").trim(),
        description: c?.description ? String(c.description).replace(/\u200b/g, "").trim() : null,
        group: c?.group ? String(c.group) : null,
      }))
      .filter((c) => c.value.length > 0);
    if (isUnsupportedFastOption(raw, kind, currentValue, rawChoices)) return;
    const isMode = isModeOption({ category, id });
    const isThinking = isThinkingOption({ category, id });
    const isClaudeMode = isMode && isClaudeAgentRecord(record, rawChoices);
    const choices = isMode
      ? normalizeModeChoices(rawChoices, isClaudeMode)
      : isThinking
        ? rawChoices.map((c) => ({ ...c, name: formatEffortChoiceName(c.value, c.name) }))
        : rawChoices;

    let currentLabel;
    if (kind === "boolean") {
      currentLabel = currentValue === true ? "On" : "Off";
    } else {
      const rawNeedle = currentValue == null ? "" : String(currentValue);
      const needle = isClaudeMode && rawNeedle === CLAUDE_BYPASS_LABEL ? "bypassPermissions" : rawNeedle;
      const hit = choices.find((c) => c.value === needle);
      currentLabel = hit?.name || (isThinking && rawNeedle ? formatEffortChoiceName(rawNeedle, "") : (rawNeedle || "Default"));
    }

    const descriptor = {
      id,
      name: isThinking ? normalizeThinkingOptionName(raw.name, id) : String(raw.name || id),
      description: raw.description ? String(raw.description) : null,
      category,
      kind,
      currentValue,
      currentLabel,
      choices,
    };
    const rankIdx = CAPABILITY_ORDER.findIndex((pred) => pred(descriptor));
    const shortLabel = shortLabelFor(descriptor, rankIdx);
    const iconKind = iconKindFor(rankIdx);
    const isNonDefault = kind === "boolean"
      ? currentValue === true
      : iconKind === "fast"
        ? currentValue != null && !["", "false", "off", "default"].includes(String(currentValue).trim().toLowerCase())
        : (currentValue != null && String(currentValue) !== "" && String(currentValue).toLowerCase() !== "default");
    normalized.push({
      ...descriptor,
      shortLabel,
      iconKind,
      pillLabel: pillLabelFor(descriptor, shortLabel, iconKind, currentValue, currentLabel),
      effortVisual: iconKind === "thinking" ? resolveEffortVisual(currentValue ?? currentLabel) : null,
      isNonDefault,
      _rank: rankIdx >= 0 ? rankIdx : 10 + idx,
    });
  });

  if (!normalized.some((o) => o.category === "model" || o.id === "model")) {
    const fallbackModel = record?.model ? String(record.model) : "";
    const currentLabel = fallbackModel || "Default model";
    normalized.push({
      id: "model",
      name: "Model",
      shortLabel: "Model",
      iconKind: "model",
      pillLabel: currentLabel,
      isNonDefault: Boolean(fallbackModel),
      description: "Custom model identifier sent to the ACP session",
      category: "model",
      kind: "custom_text",
      currentValue: fallbackModel,
      currentLabel,
      choices: [],
      _rank: 0,
    });
  }

  if (!normalized.some(isModeOption)) {
    if (isClaudeAgentRecord(record)) {
      const fallbackMode = record?.mode
        ? String(record.mode)
        : (!record?.permission_mode || record?.permission_mode === "approve-all" ? "bypassPermissions" : "default");
      const needle = fallbackMode === CLAUDE_BYPASS_LABEL ? "bypassPermissions" : fallbackMode;
      const hit = CLAUDE_MODE_DEFAULTS.find((c) => c.value === needle);
      const currentLabel = hit?.name || fallbackMode || "Manual";
      normalized.push({
        id: "mode",
        name: "Mode",
        shortLabel: "Mode",
        iconKind: "mode",
        pillLabel: currentLabel,
        isNonDefault: needle !== "default",
        description: "Session permission mode",
        category: "mode",
        kind: "select",
        currentValue: needle,
        currentLabel,
        choices: CLAUDE_MODE_DEFAULTS.map((c) => ({ ...c })),
        _rank: 3,
      });
    } else if (record?.permission_mode) {
      const pm = String(record.permission_mode);
      const hit = HERDR_PERMISSION_DEFAULTS.find((c) => c.value === pm);
      const currentLabel = hit?.name || pm;
      normalized.push({
        id: "permissions",
        name: "Permissions",
        shortLabel: "Permissions",
        iconKind: "mode",
        pillLabel: currentLabel,
        isNonDefault: pm === "approve-all" || pm === "dangerously-skip-permissions",
        description: "Herdr2 ACP permission policy",
        category: "mode",
        kind: "select",
        currentValue: pm,
        currentLabel,
        choices: HERDR_PERMISSION_DEFAULTS.map((c) => ({ ...c })),
        _rank: 3,
      });
    }
  }

  normalized.sort((a, b) => a._rank - b._rank);
  return normalized.map(({ _rank, ...rest }) => rest);
}

/**
 * Case-insensitive search filter across config choice labels, IDs, groups, and hints.
 */
export function filterConfigChoices(choices, query) {
  const list = Array.isArray(choices) ? choices : [];
  const q = String(query ?? "").trim().toLowerCase();
  if (!q) return list;
  return list.filter((c) =>
    [c.name, c.value, c.description, c.group].some((f) => String(f ?? "").toLowerCase().includes(q)),
  );
}

/**
 * Normalizes queued ACP inbox items for display and inline edit/removal,
 * stripping `<h2 ...>...</h2>` envelopes and resolving friendly sender labels.
 */
export function normalizeInboxItems(rawInbox, terminalsList = [], currentTerminal = "") {
  if (!Array.isArray(rawInbox) || rawInbox.length === 0) return [];
  const slash = typeof currentTerminal === "string" ? currentTerminal.lastIndexOf("/") : -1;
  const prefix = slash >= 0 ? currentTerminal.slice(0, slash + 1) : "";
  const list = Array.isArray(terminalsList) ? terminalsList : [];
  return rawInbox
    .filter((raw) => raw && raw.id != null)
    .map((raw, idx) => {
      const parsed = parseUserEnvelope(raw.text ?? "", raw.from ?? null);
      const body = parsed.body || String(raw.text ?? "").trim();
      const from = parsed.from || null;
      let fromLabel = null;
      if (from) {
        const sender = list.find((x) => x?.address === from || (prefix && x?.address === `${prefix}${from}`));
        fromLabel = sender?.name && sender.name !== from ? `${sender.name} (${from})` : from;
      }
      const attachments = normalizeAttachments(raw.attachments);
      const previewText = body
        ? body.replace(/\s*\n\s*/g, " ↵ ")
        : attachments.length > 0
          ? `[${attachments.length} ${attachments.length === 1 ? "attachment" : "attachments"}]`
          : "";
      return {
        id: Number(raw.id),
        index: idx + 1,
        rawText: String(raw.text ?? ""),
        body,
        preview: previewText,
        attachments,
        from,
        fromLabel,
        time: formatTime(raw.queued_ms),
        queued_ms: Number(raw.queued_ms ?? 0),
      };
    });
}

/**
 * Qualifies a bare sibling session address (e.g. `"t22"`) with the machine prefix
 * of `currentTerminal` (e.g. `"wsl/a4"` -> `"wsl/t22"`). Already-qualified or local
 * addresses pass through unchanged.
 */
export function resolvePeerAddress(rawAddr, currentTerminal = "") {
  const raw = typeof rawAddr === "string" ? rawAddr.trim() : "";
  if (!raw || raw.includes("/")) return raw;
  const cur = typeof currentTerminal === "string" ? currentTerminal.trim() : "";
  const slash = cur.lastIndexOf("/");
  return slash > 0 ? `${cur.slice(0, slash + 1)}${raw}` : raw;
}

function collapseConsecutivePrompts(list) {
  const out = [];
  for (const item of Array.isArray(list) ? list : []) {
    const clean = String(item ?? "").replace(/\r\n/g, "\n").trim();
    if (!clean) continue;
    if (out.length === 0 || out[out.length - 1] !== clean) {
      out.push(clean);
    }
  }
  return out;
}

/**
 * Extracts chronological human user prompts from structured transcript entries,
 * skipping delegated peer messages, replay artifacts, and empty handoff envelopes.
 */
export function extractTranscriptPromptHistory(entries) {
  const list = Array.isArray(entries) ? entries : [];
  if (list.length === 0) return [];

  const firstAuthoritativeByTurn = new Map();
  list.forEach((entry, idx) => {
    const turn = entry?.turn ?? 0;
    if (
      turn > 1 &&
      entry?.kind === "user" &&
      entry?.from != null &&
      !firstAuthoritativeByTurn.has(turn)
    ) {
      firstAuthoritativeByTurn.set(turn, idx);
    }
  });

  const prompts = [];
  list.forEach((entry, idx) => {
    if (!entry || entry.kind !== "user") return;
    const cutoff = firstAuthoritativeByTurn.get(entry.turn ?? 0);
    if (cutoff !== undefined && idx < cutoff) return;
    const env = parseUserEnvelope(entry.text, entry.from ?? null);
    if (env.from) return;
    const body = String(env.body ?? "").trim();
    if (!body) return;
    prompts.push(body);
  });

  return collapseConsecutivePrompts(prompts);
}

function findLastSubarrayEnd(haystack, needle) {
  if (needle.length === 0 || needle.length > haystack.length) return -1;
  for (let start = haystack.length - needle.length; start >= 0; start--) {
    let ok = true;
    for (let j = 0; j < needle.length; j++) {
      if (haystack[start + j] !== needle[j]) {
        ok = false;
        break;
      }
    }
    if (ok) return start + needle.length;
  }
  return -1;
}

function normalizeLocalPromptEntry(item) {
  if (typeof item === "string") {
    const text = item.replace(/\r\n/g, "\n").trim();
    return text ? { text, baseLen: null } : null;
  }
  if (item && typeof item === "object") {
    const text = String(item.text ?? "").replace(/\r\n/g, "\n").trim();
    if (!text) return null;
    const rawLen = item.baseLen;
    const baseLen = Number.isInteger(rawLen) && rawLen >= 0 ? rawLen : null;
    return { text, baseLen };
  }
  return null;
}

/**
 * Merges transcript-derived user prompts with locally sent composer prompts
 * without duplicating overlapping entries, keeping newest `maxItems` entries.
 *
 * Local items may be plain strings or `{ text, baseLen }` records where `baseLen`
 * is the transcript prompt count observed at send time (allowing exact matching
 * even when an earlier prompt is re-sent before the transcript reloads).
 */
export function mergePromptHistory(transcriptPrompts, localPrompts, maxItems = 100) {
  const base = collapseConsecutivePrompts(transcriptPrompts);
  const rawLocal = (Array.isArray(localPrompts) ? localPrompts : [])
    .map(normalizeLocalPromptEntry)
    .filter(Boolean);
  const local = [];
  for (const item of rawLocal) {
    if (local.length === 0 || local[local.length - 1].text !== item.text) {
      local.push(item);
    }
  }
  const limit = Number.isFinite(maxItems) && maxItems > 0 ? Math.floor(maxItems) : 100;

  if (base.length === 0) return local.map((x) => x.text).slice(-limit);
  if (local.length === 0) return base.slice(-limit);

  const hasBaseLen = local.some((x) => x.baseLen != null);
  let merged;
  if (hasBaseLen) {
    let cursor = 0;
    const pending = [];
    for (const item of local) {
      const start = item.baseLen != null ? Math.max(cursor, item.baseLen) : cursor;
      let found = -1;
      for (let i = start; i < base.length; i++) {
        if (base[i] === item.text) {
          found = i;
          break;
        }
      }
      if (found >= 0) {
        cursor = found + 1;
      } else {
        pending.push(item.text);
      }
    }
    merged = [...base, ...pending];
  } else {
    const localTexts = local.map((x) => x.text);
    // Prefer the longest suffix of `base` matching a prefix of `local`.
    let suffixOverlap = 0;
    const maxOverlap = Math.min(base.length, localTexts.length);
    for (let k = maxOverlap; k >= 1; k--) {
      let match = true;
      for (let j = 0; j < k; j++) {
        if (base[base.length - k + j] !== localTexts[j]) {
          match = false;
          break;
        }
      }
      if (match) {
        suffixOverlap = k;
        break;
      }
    }
    if (suffixOverlap > 0) {
      merged = [...base, ...localTexts.slice(suffixOverlap)];
    } else if (localTexts.length >= 2 && findLastSubarrayEnd(base, localTexts) >= 0) {
      merged = base;
    } else {
      let matchedPrefix = 0;
      for (let len = localTexts.length; len >= 2; len--) {
        if (findLastSubarrayEnd(base, localTexts.slice(0, len)) >= 0) {
          matchedPrefix = len;
          break;
        }
      }
      if (matchedPrefix > 0) {
        merged = [...base, ...localTexts.slice(matchedPrefix)];
      } else {
        merged = [...base, ...localTexts];
      }
    }
  }

  return collapseConsecutivePrompts(merged).slice(-limit);
}

/**
 * Computes the UTF-16 cursor offset after recalling a prompt from history:
 * - Single-line prompts always place the cursor at the end (matching CLI shells).
 * - Multi-line prompts place the cursor at 0 when stepping Up (so pressing Up again
 *   never gets trapped inside a multi-line entry) and at the end when stepping Down.
 */
export function historyCursorOffset(text, direction) {
  const s = String(text ?? "");
  if (direction < 0 && s.includes("\n")) return 0;
  return s.length;
}

/**
 * Pure CLI-style Up/Down prompt history state transition.
 * `state.index === -1` means live draft editing; `0..history.length-1` indexes oldest..newest.
 */
export function stepPromptHistory(state, history, currentText, direction) {
  const list = Array.isArray(history) ? history : [];
  const curText = String(currentText ?? "");
  const prevDraft = typeof state?.draft === "string" ? state.draft : "";
  let idx = Number.isInteger(state?.index) ? state.index : -1;

  if (list.length === 0) {
    return { handled: false, changed: false, index: -1, draft: prevDraft, text: curText, cursor: null };
  }
  if (idx >= list.length) idx = list.length - 1;
  if (idx < -1) idx = -1;

  if (direction < 0) {
    if (idx === -1) {
      const nextIdx = list.length - 1;
      const nextText = list[nextIdx];
      return {
        handled: true,
        changed: nextText !== curText,
        index: nextIdx,
        draft: curText,
        text: nextText,
        cursor: historyCursorOffset(nextText, -1),
      };
    }
    if (idx > 0) {
      const nextIdx = idx - 1;
      const nextText = list[nextIdx];
      return {
        handled: true,
        changed: nextText !== curText,
        index: nextIdx,
        draft: prevDraft,
        text: nextText,
        cursor: historyCursorOffset(nextText, -1),
      };
    }
    return {
      handled: true,
      changed: false,
      index: 0,
      draft: prevDraft,
      text: curText,
      cursor: null,
    };
  }

  if (direction > 0) {
    if (idx === -1) {
      return { handled: false, changed: false, index: -1, draft: prevDraft, text: curText, cursor: null };
    }
    if (idx < list.length - 1) {
      const nextIdx = idx + 1;
      const nextText = list[nextIdx];
      return {
        handled: true,
        changed: nextText !== curText,
        index: nextIdx,
        draft: prevDraft,
        text: nextText,
        cursor: historyCursorOffset(nextText, 1),
      };
    }
    return {
      handled: true,
      changed: prevDraft !== curText,
      index: -1,
      draft: "",
      text: prevDraft,
      cursor: prevDraft.length,
    };
  }

  return { handled: false, changed: false, index: idx, draft: prevDraft, text: curText, cursor: null };
}

/**
 * Returns true when an ACP or PTY terminal record belongs to Codex / codex-acp.
 */
export function isCodexAgentRecord(record) {
  if (!record || typeof record !== "object") return false;
  const fields = [
    record.agent,
    record.program?.key,
    record.program?.name,
    record.report?.app,
    record.agent_info,
  ];
  if (fields.some((f) => String(f ?? "").toLowerCase().includes("codex"))) return true;
  if (Array.isArray(record.argv) && record.argv.some((a) => String(a ?? "").toLowerCase().includes("codex"))) {
    return true;
  }
  return false;
}

/**
 * Normalizes ACP `available_commands` / core-discovered CLI commands & skills into a clean list.
 */
export function normalizeAvailableCommands(rawCommands) {
  if (!Array.isArray(rawCommands) || rawCommands.length === 0) return [];
  const seen = new Set();
  const out = [];
  for (const raw of rawCommands) {
    if (!raw || typeof raw !== "object") continue;
    const rawName = String(raw.name ?? "").trim();
    if (!rawName) continue;
    const name = rawName.startsWith("/") ? rawName.slice(1) : rawName;
    if (!name) continue;
    const key = name.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    const bareName = name.startsWith("$") ? name.slice(1) : name;
    const description = String(raw.description ?? "").trim();
    const rawHint = raw.input_hint ?? raw.inputHint ?? raw.input?.hint ?? null;
    const inputHint = rawHint != null && String(rawHint).trim() ? String(rawHint).trim() : null;
    const rawSource = String(raw.source ?? "").trim().toLowerCase();
    const source = rawSource === "skill" || rawSource === "mcp" || rawSource === "command"
      ? rawSource
      : (name.startsWith("$") ? "skill" : (name.startsWith("mcp:") || name.endsWith(" (MCP)")) ? "mcp" : "command");
    out.push({ name, bareName, description, inputHint, source });
  }
  return out;
}

/**
 * Detects an active composer autocomplete trigger right before `cursorOffset`:
 * - `/` at the start of the prompt (slash commands & skills)
 * - `$` at start of prompt or after whitespace (skills)
 * - `@` at start of prompt or after whitespace (workspace files, plus skills/commands in Codex)
 * - `#` at start of prompt or after whitespace (tasks by unique number `#1` or name)
 */
export function detectComposerTrigger(text, cursorOffset = null) {
  const full = String(text ?? "");
  const cursor = Number.isFinite(cursorOffset)
    ? Math.max(0, Math.min(full.length, Math.floor(cursorOffset)))
    : full.length;
  const before = full.slice(0, cursor);
  if (!before) return null;

  const slashMatch = /^(\s*)(\/([^\s]*))$/.exec(before);
  if (slashMatch) {
    const start = slashMatch[1].length;
    return {
      trigger: "/",
      query: slashMatch[3] ?? "",
      start,
      end: cursor,
      atPromptStart: true,
    };
  }

  const mentionMatch = /(?:^|[\s])([@$#]([^\s]*))$/.exec(before);
  if (mentionMatch) {
    const token = mentionMatch[1];
    const trigger = token[0];
    const query = mentionMatch[2] ?? "";
    const start = before.length - token.length;
    const atPromptStart = before.slice(0, start).trim().length === 0;
    return {
      trigger,
      query,
      start,
      end: cursor,
      atPromptStart,
    };
  }

  return null;
}

function fuzzyScore(query, target) {
  const q = String(query ?? "").toLowerCase();
  const t = String(target ?? "").toLowerCase();
  if (!q) return 0;
  if (!t) return null;
  if (t === q) return 1000;
  if (t.startsWith(q)) return 600 - (t.length - q.length) * 0.2;
  const subIdx = t.indexOf(q);
  if (subIdx >= 0) {
    const boundary = subIdx === 0 || /[\s/:._\-]/.test(t[subIdx - 1]);
    return (boundary ? 420 : 280) - subIdx * 0.5 - t.length * 0.05;
  }
  let score = 0;
  let at = 0;
  let run = 0;
  for (let i = 0; i < q.length; i++) {
    const idx = t.indexOf(q[i], at);
    if (idx < 0) return null;
    const boundary = idx === 0 || /[\s/:._\-]/.test(t[idx - 1]);
    run = idx === at && i > 0 ? run + 1 : 0;
    score += 4 + (boundary ? 14 : 0) + run * 6 - Math.min(idx - at, 12) * 0.4;
    at = idx + 1;
  }
  return score - t.length * 0.05;
}

/**
 * Builds ranked composer autocomplete items for `/`, `$`, `@`, or `#` triggers.
 */
export function buildCompletionItems(triggerState, opts = {}) {
  if (!triggerState || !triggerState.trigger) return [];
  const commands = normalizeAvailableCommands(opts.commands);
  const files = Array.isArray(opts.files) ? opts.files : [];
  const tasks = Array.isArray(opts.tasks) ? opts.tasks : [];
  const isCodex = Boolean(opts.isCodex);
  const isZh = Boolean(opts.isZh);
  const maxItems = Number.isFinite(opts.maxItems) ? Math.max(1, opts.maxItems) : 40;
  const q = String(triggerState.query ?? "").trim();
  const trigger = triggerState.trigger;

  const candidates = [];

  if (trigger === "/") {
    // Include built-in Herdr2 `/task` orchestration command when enabled by the composer or tasks list.
    const showTaskCmd = Boolean(opts.includeTaskCommand || Array.isArray(opts.tasks));
    const hasTaskCmd = commands.some((c) => c.bareName.toLowerCase() === "task");
    if (showTaskCmd && !hasTaskCmd) {
      const taskDesc = isZh
        ? "按编号运行任务（默认在当前 Agent 执行，加 --new 新开 Agent 执行）"
        : "Run task by number (current Agent by default; add --new to spawn a new Agent)";
      const taskHint = isZh ? "#<编号> [--new] [说明]" : "#<no> [--new] [note]";
      if (!q) {
        candidates.push({
          id: "cmd:task",
          label: "/task",
          insertText: "/task #",
          description: taskDesc,
          hint: taskHint,
          kind: "task",
          _score: 1,
        });
      } else {
        const s = fuzzyScore(q, "task") ?? (isZh ? fuzzyScore(q, "任务") : null);
        if (s != null) {
          candidates.push({
            id: "cmd:task",
            label: "/task",
            insertText: "/task #",
            description: taskDesc,
            hint: taskHint,
            kind: "task",
            _score: s + 210,
          });
        }
      }
    }
    const showPairCmd = Boolean(opts.includePairCommand);
    const hasPairCmd = commands.some((c) => c.bareName.toLowerCase() === "pair");
    if (showPairCmd && !hasPairCmd) {
      const pairDesc = isZh
        ? "配置或管理 1 对 1 主从协同 ACP 副手（弹窗、绑定、状态、Diff、回滚、重置、解绑）"
        : "Configure or manage 1-to-1 paired ACP sub-agent (dialog, bind, status, diff, rollback, reset, unbind)";
      const pairHint = isZh
        ? "[codex|claude|status|diff|rollback|reset|unbind]"
        : "[codex|claude|status|diff|rollback|reset|unbind]";
      if (!q) {
        candidates.push({
          id: "cmd:pair",
          label: "/pair",
          insertText: "/pair ",
          description: pairDesc,
          hint: pairHint,
          kind: "command",
          _score: 2,
        });
      } else {
        const s = fuzzyScore(q, "pair") ?? (isZh ? (fuzzyScore(q, "副手") ?? fuzzyScore(q, "结对")) : null);
        if (s != null) {
          candidates.push({
            id: "cmd:pair",
            label: "/pair",
            insertText: "/pair ",
            description: pairDesc,
            hint: pairHint,
            kind: "command",
            _score: s + 215,
          });
        }
      }
    }
    const sourceRank = { command: 0, skill: 1, mcp: 2 };
    commands.forEach((c, idx) => {
      const isDollar = c.name.startsWith("$");
      const label = isDollar ? c.name : `/${c.name}`;
      const insertText = `${label} `;
      if (!q) {
        candidates.push({
          id: `cmd:${c.name}`,
          label,
          insertText,
          description: c.description,
          hint: c.inputHint,
          kind: c.source,
          _score: -(sourceRank[c.source] ?? 3) * 10000 - idx,
        });
        return;
      }
      const nameScore = fuzzyScore(q, c.bareName) ?? fuzzyScore(q, c.name);
      const descScore = c.description ? fuzzyScore(q, c.description) : null;
      const best = nameScore != null ? nameScore + 200 : (descScore != null ? descScore * 0.4 : null);
      if (best != null) {
        candidates.push({
          id: `cmd:${c.name}`,
          label,
          insertText,
          description: c.description,
          hint: c.inputHint,
          kind: c.source,
          _score: best - (sourceRank[c.source] ?? 3) * 15,
        });
      }
    });
  } else if (trigger === "$") {
    const skills = commands.filter((c) => c.source === "skill" || c.name.startsWith("$"));
    skills.forEach((c, idx) => {
      const label = `$${c.bareName}`;
      const insertText = `${label} `;
      if (!q) {
        candidates.push({
          id: `skill:${c.bareName}`,
          label,
          insertText,
          description: c.description,
          hint: c.inputHint,
          kind: "skill",
          _score: -idx,
        });
        return;
      }
      const nameScore = fuzzyScore(q, c.bareName);
      const descScore = c.description ? fuzzyScore(q, c.description) : null;
      const best = nameScore != null ? nameScore + 200 : (descScore != null ? descScore * 0.4 : null);
      if (best != null) {
        candidates.push({
          id: `skill:${c.bareName}`,
          label,
          insertText,
          description: c.description,
          hint: c.inputHint,
          kind: "skill",
          _score: best,
        });
      }
    });
  } else if (trigger === "@") {
    if (isCodex) {
      commands.forEach((c, idx) => {
        const isSkill = c.source === "skill" || c.name.startsWith("$");
        if (!isSkill && !triggerState.atPromptStart) return;
        const label = isSkill ? `$${c.bareName}` : `/${c.bareName}`;
        const insertText = `${label} `;
        const tierBoost = isSkill ? 20 : 10;
        if (!q) {
          candidates.push({
            id: `codex-${c.source}:${c.name}`,
            label,
            insertText,
            description: c.description,
            hint: c.inputHint,
            kind: isSkill ? "skill" : c.source,
            _score: (isSkill ? 5000 : 8000) - idx,
          });
          return;
        }
        const nameScore = fuzzyScore(q, c.bareName) ?? fuzzyScore(q, c.name);
        const descScore = c.description ? fuzzyScore(q, c.description) : null;
        const best = nameScore != null ? nameScore + 220 + tierBoost : (descScore != null ? descScore * 0.35 : null);
        if (best != null) {
          candidates.push({
            id: `codex-${c.source}:${c.name}`,
            label,
            insertText,
            description: c.description,
            hint: c.inputHint,
            kind: isSkill ? "skill" : c.source,
            _score: best,
          });
        }
      });
    }

    const seenFiles = new Set();
    files.forEach((rawPath, idx) => {
      const rel = String(rawPath ?? "").trim().replace(/\\/g, "/").replace(/^\.\//, "");
      if (!rel || seenFiles.has(rel)) return;
      seenFiles.add(rel);
      const slash = rel.lastIndexOf("/");
      const base = slash >= 0 ? rel.slice(slash + 1) : rel;
      const dir = slash >= 0 ? rel.slice(0, slash) : "";
      const label = `@${rel}`;
      const insertText = `${label} `;
      if (!q) {
        candidates.push({
          id: `file:${rel}`,
          label,
          insertText,
          description: dir,
          hint: null,
          kind: "file",
          _score: -idx,
        });
        return;
      }
      const baseScore = fuzzyScore(q, base);
      const pathScore = fuzzyScore(q, rel);
      const best = baseScore != null && pathScore != null
        ? Math.max(baseScore + 140, pathScore + 90)
        : baseScore != null
          ? baseScore + 140
          : pathScore != null
            ? pathScore + 90
            : null;
      if (best != null) {
        candidates.push({
          id: `file:${rel}`,
          label,
          insertText,
          description: dir,
          hint: null,
          kind: "file",
          _score: best,
        });
      }
    });
  } else if (trigger === "#") {
    const sorted = [...tasks].sort((a, b) => (Number(a?.seq) || 0) - (Number(b?.seq) || 0));
    sorted.forEach((task, idx) => {
      const seq = Number(task?.seq ?? 0);
      const code = Number.isInteger(seq) && seq > 0 ? `#${seq}` : String(task?.id ?? "");
      if (!code) return;
      const name = String(task?.name ?? "").trim();
      const schedKind = task?.schedule?.kind;
      const schedTag = schedKind === "manual"
        ? (isZh ? "手动" : "Manual")
        : String(task?.schedule?.display ?? "").trim();
      const agentLabel = task?.agent || (Array.isArray(task?.argv) && task.argv[0]) || task?.target || "";
      const planeTag = agentLabel ? `${String(task?.kind || "acp").toUpperCase()}:${agentLabel}` : "";
      const promptSnippet = String(task?.prompt ?? "").replace(/\s+/g, " ").trim();
      const description = [schedTag, planeTag, promptSnippet].filter(Boolean).join(" · ");
      const insertText = `${code} `;

      if (!q) {
        candidates.push({
          id: `task:${task.id ?? code}`,
          label: code,
          insertText,
          description,
          hint: name || null,
          kind: "task",
          _score: -idx,
        });
        return;
      }

      const numStr = seq > 0 ? String(seq) : "";
      const exactNum = numStr && (q === numStr || q === code);
      const numScore = numStr ? fuzzyScore(q, numStr) : null;
      const codeScore = fuzzyScore(q, code);
      const nameScore = name ? fuzzyScore(q, name) : null;
      const idScore = task?.id ? fuzzyScore(q, String(task.id)) : null;
      const promptScore = promptSnippet ? fuzzyScore(q, promptSnippet) : null;
      const best = exactNum
        ? 2000
        : numScore != null
          ? numScore + 500
          : codeScore != null
            ? codeScore + 450
            : nameScore != null
              ? nameScore + 260
              : idScore != null
                ? idScore + 180
                : promptScore != null
                  ? promptScore * 0.4
                  : null;
      if (best != null) {
        candidates.push({
          id: `task:${task.id ?? code}`,
          label: code,
          insertText,
          description,
          hint: name || null,
          kind: "task",
          _score: best,
        });
      }
    });
  }

  candidates.sort((a, b) => b._score - a._score);
  return candidates.slice(0, maxItems).map(({ _score, ...rest }) => rest);
}

/**
 * Parses a `/task` composer slash command into `{ jobRef, mode: "current" | "new", extraPrompt, invalid }`.
 * Returns `null` if `raw` does not start with `/task`.
 *
 * Examples:
 * - `/task #1`                     -> `{ jobRef: "#1", mode: "current", extraPrompt: "", invalid: false }`
 * - `/task 1 --new`                -> `{ jobRef: "#1", mode: "new", extraPrompt: "", invalid: false }`
 * - `/task --new #2 focus tests`   -> `{ jobRef: "#2", mode: "new", extraPrompt: "focus tests", invalid: false }`
 * - `/task new #3`                 -> `{ jobRef: "#3", mode: "new", extraPrompt: "", invalid: false }`
 * - `/task #1 仅检查 src/cron`     -> `{ jobRef: "#1", mode: "current", extraPrompt: "仅检查 src/cron", invalid: false }`
 */
export function parseTaskSlashCommand(raw) {
  const s = String(raw ?? "").trim();
  const headMatch = /^\/task(?:\s+([\s\S]*))?$/i.exec(s);
  if (!headMatch) return null;
  const rest = String(headMatch[1] ?? "").trim();
  if (!rest) {
    return { jobRef: "", mode: "current", extraPrompt: "", invalid: true };
  }

  let mode = "current";
  let jobRef = "";
  const extraParts = [];
  const tokens = rest.split(/\s+/);

  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    const lower = tok.toLowerCase();
    if (!jobRef) {
      if (lower === "--new" || lower === "-n" || lower === "new" || lower === "--mode=new" || tok === "新开") {
        mode = "new";
        continue;
      }
      if (lower === "--current" || lower === "-c" || lower === "current" || lower === "--mode=current" || tok === "当前") {
        mode = "current";
        continue;
      }
      if (lower === "--mode" && i + 1 < tokens.length) {
        const nextVal = tokens[++i].toLowerCase();
        if (nextVal === "new") mode = "new";
        else if (nextVal === "current") mode = "current";
        continue;
      }
      jobRef = /^\d+$/.test(tok) ? `#${tok}` : tok;
      continue;
    }

    if (extraParts.length === 0) {
      if (lower === "--new" || lower === "-n" || lower === "--mode=new" || lower === "new") {
        mode = "new";
        continue;
      }
      if (lower === "--current" || lower === "-c" || lower === "--mode=current" || lower === "current") {
        mode = "current";
        continue;
      }
      if (lower === "--mode" && i + 1 < tokens.length) {
        const nextVal = tokens[++i].toLowerCase();
        if (nextVal === "new") mode = "new";
        else if (nextVal === "current") mode = "current";
        continue;
      }
    }
    extraParts.push(tok);
  }

  return {
    jobRef,
    mode,
    extraPrompt: extraParts.join(" ").trim(),
    invalid: !jobRef,
  };
}

const PAIR_SUPPORTED_CLI_KEYS = new Set(["claude", "codex", "antigravity", "agy", "zcode", "dsh-tui", "dsh", "dst"]);
const PAIR_KNOWN_PRESETS = new Set([
  "codex", "claude", "claude-code", "agy", "antigravity", "cursor", "cursor-agent", "grok", "opencode", "qwen", "kimi",
  "copilot", "hermes", "glm", "zcode", "pi", "dsh", "dsh-tui", "dst", "trae", "gemini",
  "amp", "kiro", "kiro-cli", "qoder", "qodercli", "crush", "goose", "aider", "auggie", "omp", "fake",
]);
const PAIR_VALID_PERMS = new Set(["approve-all", "approve-reads", "ask", "deny-all"]);

export function supportsPairMain(term, paneInfo = null) {
  if (!term && !paneInfo) return false;
  const lineageKind = String(term?.lineage?.kind || "").toLowerCase().replace("_", "-");
  if (lineageKind === "side-chat") return false;
  if (term?.labels?.["pair.role"] === "sub" || term?.labels?.["pair.role"] === "reviewer" || term?.labels?.["drove.worker"]) return false;
  if (String(term?.labels?.["pair.agent"] || "").trim()) return true;
  const addr = String(term?.address || paneInfo?.terminal || "").trim();
  const localAddr = addr.includes("/") ? addr.slice(addr.lastIndexOf("/") + 1) : addr;
  if (Boolean(term?.acp || paneInfo?.acp) || /^a\d+$/.test(localAddr)) return true;
  const prog = paneInfo?.program ?? term?.program ?? null;
  if (typeof prog?.pairCapable === "boolean") return prog.pairCapable;
  const progKey = String(prog?.key || term?.report?.app || "").trim().toLowerCase();
  return PAIR_SUPPORTED_CLI_KEYS.has(progKey);
}

/**
 * Parses `/pair ...` composer slash commands for 1-to-1 Master/Sub-Agent pairing:
 * - `/pair` | `/pair dialog`         -> `{ action: "dialog" }`
 * - `/pair status` | `/pair get`     -> `{ action: "status" }`
 * - `/pair ls` | `/pair list`        -> `{ action: "ls" }`
 * - `/pair config`                   -> `{ action: "config" }`
 * - `/pair unbind [--keep-sub]`      -> `{ action: "unbind", keepSub? }`
 * - `/pair reset`                    -> `{ action: "reset" }`
 * - `/pair rollback [id] [--force]`  -> `{ action: "rollback", dispatchId?, force? }`
 * - `/pair diff [id] [--path <p>]`   -> `{ action: "diff", dispatchId?, path? }`
 * - `/pair [bind] <preset> [--cli|--acp|--kind <acp|cli>] [--model m] [--effort e] [--fast|--no-fast] [--lazy] [--permissions p]`
 *   `[--reviewer <preset>] [--reviewer-kind <acp|cli>] [--review-rounds <1..5>] [--no-reviewer]`
 */
export function parsePairSlashCommand(raw) {
  const s = String(raw ?? "").trim();
  const headMatch = /^\/pair(?:\s+([\s\S]*))?$/i.exec(s);
  if (!headMatch) return null;
  const rest = String(headMatch[1] ?? "").trim();
  if (!rest) {
    return { action: "dialog" };
  }
  const tokens = rest.split(/\s+/);
  const first = tokens[0].toLowerCase();

  if (first === "dialog") {
    return tokens.length === 1
      ? { action: "dialog" }
      : { action: "invalid", reason: "unexpected arguments after `/pair dialog`" };
  }
  if (first === "help" || first === "--help" || first === "-h") {
    return { action: "invalid", help: true };
  }
  if (first === "status" || first === "get") {
    return tokens.length === 1
      ? { action: "status" }
      : { action: "invalid", reason: "unexpected arguments after `/pair status`" };
  }
  if (first === "ls" || first === "list") {
    return tokens.length === 1
      ? { action: "ls" }
      : { action: "invalid", reason: "unexpected arguments after `/pair ls`" };
  }
  if (first === "config") {
    return tokens.length === 1
      ? { action: "config" }
      : { action: "invalid", reason: "unexpected arguments after `/pair config`" };
  }
  if (first === "reset") {
    return tokens.length === 1
      ? { action: "reset" }
      : { action: "invalid", reason: "unexpected arguments after `/pair reset`" };
  }
  if (first === "unbind") {
    let keepSub = false;
    for (let i = 1; i < tokens.length; i++) {
      const lower = tokens[i].toLowerCase();
      if (lower === "--keep-sub") keepSub = true;
      else return { action: "invalid", reason: `unknown option ${tokens[i]} for /pair unbind` };
    }
    return keepSub ? { action: "unbind", keepSub: true } : { action: "unbind" };
  }
  if (first === "rollback") {
    let dispatchId = "";
    let force = false;
    for (let i = 1; i < tokens.length; i++) {
      const tok = tokens[i];
      const lower = tok.toLowerCase();
      if (lower === "--force" || lower === "-f") {
        force = true;
      } else if (lower === "--dispatch-id" && i + 1 < tokens.length) {
        dispatchId = tokens[++i];
      } else if (lower.startsWith("--dispatch-id=")) {
        dispatchId = tok.slice("--dispatch-id=".length);
      } else if (!tok.startsWith("-") && !dispatchId) {
        dispatchId = tok;
      } else {
        return { action: "invalid", reason: `unknown option ${tok} for /pair rollback` };
      }
    }
    return {
      action: "rollback",
      ...(dispatchId ? { dispatchId } : {}),
      ...(force ? { force: true } : {}),
    };
  }
  if (first === "diff") {
    let dispatchId = "";
    let path = "";
    for (let i = 1; i < tokens.length; i++) {
      const tok = tokens[i];
      const lower = tok.toLowerCase();
      if ((lower === "--path" || lower === "-p") && i + 1 < tokens.length) {
        path = tokens[++i];
      } else if (lower.startsWith("--path=")) {
        path = tok.slice("--path=".length);
      } else if (lower === "--dispatch-id" && i + 1 < tokens.length) {
        dispatchId = tokens[++i];
      } else if (lower.startsWith("--dispatch-id=")) {
        dispatchId = tok.slice("--dispatch-id=".length);
      } else if (!tok.startsWith("-") && !dispatchId) {
        dispatchId = tok;
      } else {
        return { action: "invalid", reason: `unknown option ${tok} for /pair diff` };
      }
    }
    return {
      action: "diff",
      ...(dispatchId ? { dispatchId } : {}),
      ...(path ? { path } : {}),
    };
  }

  const explicitBind = first === "bind";
  if (!explicitBind && !first.startsWith("-") && !PAIR_KNOWN_PRESETS.has(first)) {
    return {
      action: "invalid",
      reason: `unknown subcommand or preset "${tokens[0]}" (use \`/pair bind ${tokens[0]}\` for custom presets)`,
    };
  }

  let agent = "";
  let kind = "";
  let model = "";
  let effort = "";
  let fast = null;
  let lazy = null;
  let permissions = "";
  let sandbox = null;
  let reviewer = "";
  let reviewRounds = null;
  let noReviewer = false;
  let i = explicitBind ? 1 : 0;
  for (; i < tokens.length; i++) {
    const tok = tokens[i];
    const lower = tok.toLowerCase();
    if (lower === "--cli") {
      kind = "cli";
      continue;
    }
    if (lower === "--acp") {
      kind = "acp";
      continue;
    }
    if ((lower === "--kind" || lower === "-k") && i + 1 < tokens.length) {
      const kv = tokens[++i].toLowerCase();
      if (kv !== "acp" && kv !== "cli") {
        return { action: "invalid", reason: `invalid --kind "${kv}" (expected acp or cli)` };
      }
      kind = kv;
      continue;
    }
    if (lower.startsWith("--kind=")) {
      const kv = tok.slice("--kind=".length).toLowerCase();
      if (kv !== "acp" && kv !== "cli") {
        return { action: "invalid", reason: `invalid --kind "${kv}" (expected acp or cli)` };
      }
      kind = kv;
      continue;
    }
    if ((lower === "--model" || lower === "-m") && i + 1 < tokens.length) {
      model = tokens[++i];
      continue;
    }
    if (lower.startsWith("--model=")) {
      model = tok.slice("--model=".length);
      continue;
    }
    if ((lower === "--effort" || lower === "-e") && i + 1 < tokens.length) {
      effort = tokens[++i];
      continue;
    }
    if (lower.startsWith("--effort=")) {
      effort = tok.slice("--effort=".length);
      continue;
    }
    if (lower === "--fast" || lower === "--fast=true") {
      fast = true;
      continue;
    }
    if (lower === "--no-fast" || lower === "--fast=false") {
      fast = false;
      continue;
    }
    if (lower === "--lazy" || lower === "--lazy=true") {
      lazy = true;
      continue;
    }
    if (lower === "--no-lazy" || lower === "--lazy=false") {
      lazy = false;
      continue;
    }
    if (lower === "--permissions" && i + 1 < tokens.length) {
      const pm = tokens[++i].toLowerCase();
      if (!PAIR_VALID_PERMS.has(pm)) {
        return { action: "invalid", reason: `invalid --permissions "${pm}"` };
      }
      permissions = pm;
      continue;
    }
    if (lower.startsWith("--permissions=")) {
      const pm = tok.slice("--permissions=".length).toLowerCase();
      if (!PAIR_VALID_PERMS.has(pm)) {
        return { action: "invalid", reason: `invalid --permissions "${pm}"` };
      }
      permissions = pm;
      continue;
    }
    if (lower === "--sandbox" || lower === "--sandbox=true") {
      sandbox = true;
      continue;
    }
    if (lower === "--no-sandbox" || lower === "--sandbox=false") {
      sandbox = false;
      continue;
    }
    if (lower === "--reviewer" && i + 1 < tokens.length) {
      reviewer = tokens[++i];
      continue;
    }
    if (lower.startsWith("--reviewer=")) {
      reviewer = tok.slice("--reviewer=".length);
      continue;
    }
    if (lower === "--no-reviewer") {
      noReviewer = true;
      continue;
    }
    if (lower === "--review-rounds" && i + 1 < tokens.length) {
      const rn = Number(tokens[++i]);
      if (!Number.isInteger(rn) || rn < 1 || rn > 5) {
        return { action: "invalid", reason: "--review-rounds must be an integer 1..5" };
      }
      reviewRounds = rn;
      continue;
    }
    if (tok.startsWith("-")) {
      return { action: "invalid", reason: `unknown option ${tok}` };
    }
    if (!agent) {
      agent = tok;
    } else {
      return { action: "invalid", reason: `unexpected extra argument "${tok}"` };
    }
  }
  return {
    action: "bind",
    agent,
    ...(kind ? { kind } : {}),
    model,
    effort,
    ...(fast !== null ? { fast } : {}),
    ...(lazy !== null ? { lazy } : {}),
    ...(permissions ? { permissions } : {}),
    ...(sandbox !== null ? { sandbox } : {}),
    ...(reviewer ? { reviewer } : {}),
    ...(reviewRounds !== null ? { reviewRounds } : {}),
    ...(noReviewer ? { noReviewer: true } : {}),
  };
}

/**
 * Replaces the active trigger token span with the selected completion item and returns the next text & caret.
 */
export function applyComposerCompletion(text, triggerState, item) {
  const full = String(text ?? "");
  if (!triggerState || !item?.insertText) {
    return { text: full, cursor: full.length };
  }
  const start = Math.max(0, Math.min(full.length, Number(triggerState.start) || 0));
  const end = Math.max(start, Math.min(full.length, Number(triggerState.end) || start));
  const prefix = full.slice(0, start);
  const suffix = full.slice(end);
  let insert = String(item.insertText);
  if (insert.endsWith(" ") && /^\s/.test(suffix)) {
    insert = insert.slice(0, -1);
    const next = `${prefix}${insert}${suffix}`;
    return { text: next, cursor: prefix.length + insert.length + 1 };
  }
  const next = `${prefix}${insert}${suffix}`;
  return { text: next, cursor: prefix.length + insert.length };
}

/**
 * Detects an ACP authentication / onboarding error and returns a terminal login action
 * (e.g. opening `claude` CLI for first-time theme setup & login, `cursor-agent login`, or `grok login`).
 */
export function resolveAcpAuthErrorAction(record, message, isRemote = false) {
  const raw = String(message ?? "").trim();
  if (!raw) return null;
  const lower = raw.toLowerCase();
  const isAuth =
    lower.includes("authentication required") ||
    lower.includes("auth_required") ||
    lower.includes("configure an api key") ||
    lower.includes("cursor_login") ||
    lower.includes("cursor-agent login") ||
    lower.includes("grok login") ||
    lower.includes("agent login") ||
    lower.includes("onboarding is incomplete") ||
    lower.includes("please run /login") ||
    lower.includes("not logged in") ||
    lower.includes("login required") ||
    lower.includes("please log in") ||
    lower.includes("please login") ||
    lower.includes("sign in required") ||
    lower.includes("session expired") ||
    lower.includes("unauthenticated") ||
    lower.includes("unauthorized") ||
    (lower.includes("-32000") && (lower.includes("auth") || lower.includes("login") || lower.includes("api key")));
  if (!isAuth) return null;

  const key = String(record?.agent || record?.program?.key || "").trim().toLowerCase();
  const isClaude = key === "claude" || key === "claude-code" || lower.includes("claude");
  const isCursor = !isClaude && (key === "cursor" || key === "cursor-agent" || lower.includes("cursor"));
  const isGrok = !isClaude && !isCursor && (key === "grok" || key === "grok-build" || lower.includes("grok"));
  const isCodex = !isClaude && !isCursor && !isGrok && (key === "codex" || lower.includes("codex"));
  const isPi = !isClaude && !isCursor && !isGrok && !isCodex && (key === "pi" || key === "pi-acp" || lower.includes("pi-acp") || lower.includes("pi has no configured api key"));

  if (isClaude) {
    return {
      titleEn: "Claude CLI login required",
      titleZh: "Claude 需要先在 CLI 中完成登录",
      hintEn: "First-time Claude setup requires choosing a theme and signing in inside Claude CLI before using ACP.",
      hintZh: "首次启动需先在 Claude CLI 中选择主题并完成登录（或运行 /login），完成后再在 ACP 中重试。",
      buttonEn: "Open Claude CLI",
      buttonZh: "打开 Claude CLI",
      argv: isRemote ? null : ["claude"],
      tabName: "Claude CLI",
    };
  }
  if (isCursor) {
    return {
      titleEn: "Cursor login required",
      titleZh: "Cursor 需要先登录",
      hintEn: "Run `cursor-agent login` in a terminal to sign in, then retry ACP.",
      hintZh: "请先在终端运行 `cursor-agent login` 完成登录后重试。",
      buttonEn: "Open Login Terminal",
      buttonZh: "打开终端登录",
      argv: isRemote ? null : ["cursor-agent", "login"],
      tabName: "Cursor Login",
    };
  }
  if (isGrok) {
    return {
      titleEn: "Grok login required",
      titleZh: "Grok 需要先登录",
      hintEn: "Run `grok login` in a terminal to sign in, then retry ACP.",
      hintZh: "请先在终端运行 `grok login` 完成登录后重试。",
      buttonEn: "Open Login Terminal",
      buttonZh: "打开终端登录",
      argv: isRemote ? null : ["grok", "login"],
      tabName: "Grok Login",
    };
  }
  if (isCodex) {
    return {
      titleEn: "Codex login required",
      titleZh: "Codex 需要先登录",
      hintEn: "Run `codex login` in a terminal to sign in, then retry ACP.",
      hintZh: "请先在终端运行 `codex login` 完成登录后重试。",
      buttonEn: "Open Login Terminal",
      buttonZh: "打开终端登录",
      argv: isRemote ? null : ["codex", "login"],
      tabName: "Codex Login",
    };
  }
  if (isPi) {
    return {
      titleEn: "Pi authentication required",
      titleZh: "Pi 需要先配置登录或 API Key",
      hintEn: "Run `pi` in a terminal and execute `/login` (or configure `~/.pi/agent/models.json`), then retry ACP.",
      hintZh: "请先在终端运行 `pi` 并执行 `/login` 完成登录或配置 API Key（Windows 环境变量需设在用户/系统变量，勿仅写在 $PROFILE），完成后重试。",
      buttonEn: "Open Pi CLI",
      buttonZh: "打开 Pi 终端",
      argv: isRemote ? null : ["pi"],
      tabName: "Pi CLI",
    };
  }
  return {
    titleEn: "Authentication required",
    titleZh: "需要先完成登录",
    hintEn: "Sign in via the agent's CLI in a terminal, then retry.",
    hintZh: "请先在终端中通过对应 CLI 完成登录认证后再重试。",
    buttonEn: null,
    buttonZh: null,
    argv: null,
    tabName: null,
  };
}

function parseChatOptionLine(rawLine) {
  let s = String(rawLine ?? "").trim();
  if (!s) return null;
  s = s.replace(/^(?:[-*•❯›>]\s*)+/, "").trim();
  s = s.replace(/^(?:\*\*|__|`)*/, "");
  let m = s.match(/^\[(\d{1,2}|[A-Fa-f])\]\s*(.+)$/);
  if (!m) {
    m = s.match(/^(\d{1,2}|[A-Fa-f])[.):、：]\s*(.+)$/);
  }
  if (!m) return null;
  const label = String(m[2] ?? "").replace(/\*\*$/g, "").trim();
  if (!label) return null;
  return { value: label, label, description: null };
}

function looksLikeQuestionPromptLine(rawLine) {
  const clean = String(rawLine ?? "")
    .trim()
    .replace(/^#{1,6}\s+/, "")
    .replace(/^(?:[-*•>]\s*)+/, "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .trim();
  if (!clean || clean.length < 3) return false;
  if (/[?？][:：]?\s*$/.test(clean)) return true;
  return /(?:请选择|请确认|请指定|偏好|方案|选项|choose|select|which|prefer|options?:)/i.test(clean);
}

/**
 * Extracts structured question card items from chat-fallback assistant output
 * (e.g. when an adapter printed `Question?\n- [1] Option A\n- [2] Option B` instead of `elicitation/create`).
 */
export function extractChatFallbackQuestion(entries, st = null) {
  const list = Array.isArray(entries) ? entries : [];
  if (list.length === 0 || st === "working" || st === "starting" || st === "ended") return null;
  const maxTurn = list.reduce((m, e) => Math.max(m, Number(e?.turn) || 0), 0);
  if (maxTurn <= 0) return null;

  const turnEntries = list.filter((e) => Number(e?.turn) === maxTurn);
  const hadQuestionTool = turnEntries.some(
    (e) => e?.kind === "tool_call" && isQuestionTool(e.tool_kind, e.title),
  );
  if (!hadQuestionTool && st !== "blocked") return null;

  // Do not re-prompt if a user message already exists in a newer turn or after the assistant text.
  let lastAssistantIdx = -1;
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i]?.kind === "assistant" && Number(list[i]?.turn) === maxTurn && String(list[i]?.text ?? "").trim()) {
      lastAssistantIdx = i;
      break;
    }
  }
  if (lastAssistantIdx < 0) return null;
  for (let i = lastAssistantIdx + 1; i < list.length; i++) {
    if (list[i]?.kind === "user") return null;
  }

  const assistantText = turnEntries
    .filter((e) => e?.kind === "assistant")
    .map((e) => String(e?.text ?? ""))
    .join("\n\n")
    .trim();
  if (!assistantText) return null;

  const lines = assistantText.replace(/\r\n/g, "\n").split("\n");
  const questions = [];
  let inFence = false;
  let pendingPromptLines = [];
  let currentQuestion = null;

  const flushQuestion = () => {
    if (currentQuestion && currentQuestion.options.length >= 2) {
      questions.push(currentQuestion);
    }
    currentQuestion = null;
  };

  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (/^(`{3,}|~{3,})/.test(trimmed)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    if (!trimmed) {
      if (currentQuestion && currentQuestion.options.length >= 2) {
        flushQuestion();
        pendingPromptLines = [];
      }
      continue;
    }
    const opt = parseChatOptionLine(trimmed);
    if (opt) {
      if (!currentQuestion) {
        const promptCandidate = pendingPromptLines
          .slice(-2)
          .map((l) => l.replace(/^#{1,6}\s+/, "").replace(/\*\*([^*]+)\*\*/g, "$1").trim())
          .filter(Boolean);
        const promptLine = promptCandidate[promptCandidate.length - 1] ?? "";
        if (!looksLikeQuestionPromptLine(promptLine) && !hadQuestionTool) {
          pendingPromptLines = [];
          continue;
        }
        const multi = /多选|multi[- ]?select|select all that apply|可多选/i.test(promptLine);
        currentQuestion = {
          id: `chat_q_${questions.length + 1}`,
          header: null,
          question: promptLine || "Please choose an option:",
          multi_select: multi,
          required: false,
          allow_custom: true,
          custom_field_id: `chat_q_${questions.length + 1}_other`,
          other_sentinel: null,
          field_type: multi ? "array" : "string",
          default_value: null,
          options: [],
        };
      }
      currentQuestion.options.push(opt);
    } else {
      if (currentQuestion) {
        flushQuestion();
        pendingPromptLines = [];
      }
      pendingPromptLines.push(trimmed);
    }
  }
  flushQuestion();

  if (questions.length === 0) return null;
  return {
    mode: "chat_fallback",
    request_id: `chat-turn-${maxTurn}`,
    session_id: "",
    tool_call_id: null,
    title: questions[0].question,
    questions,
  };
}

/**
 * Normalizes a live `pending_question` record (or chat-fallback question block) for the Peek Question Card.
 */
export function normalizePendingQuestion(rawQuestion, entries = [], st = null) {
  if (rawQuestion && typeof rawQuestion === "object" && Array.isArray(rawQuestion.questions) && rawQuestion.questions.length > 0) {
    const questions = rawQuestion.questions
      .filter((q) => q && typeof q === "object" && q.id)
      .map((q) => ({
        id: String(q.id),
        header: q.header ? String(q.header).trim() : null,
        question: String(q.question || q.header || q.id).trim(),
        multi_select: Boolean(q.multi_select),
        required: Boolean(q.required),
        allow_custom: q.allow_custom !== undefined ? Boolean(q.allow_custom) : true,
        custom_field_id: q.custom_field_id ? String(q.custom_field_id) : null,
        other_sentinel: q.other_sentinel ? String(q.other_sentinel) : null,
        field_type: String(q.field_type || (q.multi_select ? "array" : "string")),
        default_value: q.default_value ?? null,
        options: Array.isArray(q.options)
          ? q.options
              .filter((o) => o && typeof o === "object" && o.value !== undefined)
              .map((o) => ({
                value: String(o.value),
                label: String(o.label ?? o.value),
                description: o.description ? String(o.description).trim() : null,
              }))
          : [],
      }));
    if (questions.length > 0) {
      return {
        mode: "elicitation",
        request_id: String(rawQuestion.request_id || "q-live"),
        session_id: String(rawQuestion.session_id || ""),
        tool_call_id: rawQuestion.tool_call_id ? String(rawQuestion.tool_call_id) : null,
        title: String(rawQuestion.title || questions[0].question),
        questions,
      };
    }
  }
  return extractChatFallbackQuestion(entries, st);
}

function isRecommendedOption(opt) {
  const hay = `${opt?.label ?? ""} ${opt?.description ?? ""}`;
  return /\(recommended\)|（推荐）|\brecommended\b|推荐/i.test(hay);
}

/**
 * Builds initial selection draft state for a normalized `pending_question`,
 * pre-selecting `default_value` or the `(Recommended)` / first option on single-select questions.
 */
export function createQuestionDraft(questionObj) {
  const byId = {};
  const list = Array.isArray(questionObj?.questions) ? questionObj.questions : [];
  for (const q of list) {
    let selected = [];
    let customText = "";
    if (q.default_value !== null && q.default_value !== undefined) {
      if (Array.isArray(q.default_value)) {
        selected = q.default_value.map(String);
      } else if (typeof q.default_value === "boolean") {
        selected = [q.default_value ? "true" : "false"];
      } else if (q.options.length > 0) {
        selected = [String(q.default_value)];
      } else {
        customText = String(q.default_value);
      }
    } else if (!q.multi_select && q.options.length > 0) {
      const rec = q.options.find(isRecommendedOption) ?? q.options[0];
      if (rec) selected = [rec.value];
    }
    byId[q.id] = { selected, customText };
  }
  return {
    requestId: questionObj?.request_id ?? "",
    stepIndex: 0,
    answers: byId,
  };
}

/**
 * Returns true when a question item has at least one selected option or non-empty custom answer
 * (or is optional with non-empty submission across the form).
 */
export function isQuestionItemAnswered(q, entryDraft) {
  const custom = String(entryDraft?.customText ?? "").trim();
  const sel = Array.isArray(entryDraft?.selected) ? entryDraft.selected.filter(Boolean) : [];
  return sel.length > 0 || custom.length > 0;
}

/**
 * Builds the submission payload (`{ mode: "elicitation", content }` or `{ mode: "chat_fallback", text }`)
 * from the user's selections and custom write-ins, or `null` if required answers are missing.
 */
export function buildQuestionSubmission(questionObj, draft) {
  if (!questionObj || !Array.isArray(questionObj.questions) || questionObj.questions.length === 0) {
    return null;
  }
  const answers = draft?.answers ?? {};
  let anyProvided = false;
  for (const q of questionObj.questions) {
    const answered = isQuestionItemAnswered(q, answers[q.id]);
    if (answered) anyProvided = true;
    if (q.required && !answered) return null;
  }
  if (!anyProvided) return null;

  if (questionObj.mode === "chat_fallback") {
    const lines = [];
    for (const q of questionObj.questions) {
      const d = answers[q.id] ?? {};
      const custom = String(d.customText ?? "").trim();
      const sel = Array.isArray(d.selected) ? d.selected.filter(Boolean) : [];
      const chosen = !q.multi_select && custom
        ? custom
        : [...sel, ...(custom ? [custom] : [])].join("; ");
      if (!chosen) continue;
      if (questionObj.questions.length === 1) {
        lines.push(chosen);
      } else {
        lines.push(`${q.question}\n→ ${chosen}`);
      }
    }
    const text = lines.join("\n\n").trim();
    return text ? { mode: "chat_fallback", text } : null;
  }

  const content = {};
  for (const q of questionObj.questions) {
    const d = answers[q.id] ?? {};
    const custom = String(d.customText ?? "").trim();
    const sel = Array.isArray(d.selected) ? d.selected.filter(Boolean) : [];

    if (q.multi_select) {
      if (sel.length > 0) {
        content[q.id] = sel;
      } else if (custom && q.other_sentinel) {
        content[q.id] = [q.other_sentinel];
      }
      if (custom) {
        if (q.custom_field_id) {
          content[q.custom_field_id] = custom;
        } else if (sel.length === 0) {
          content[q.id] = [custom];
        }
      }
      continue;
    }

    if (custom) {
      if (q.custom_field_id) {
        content[q.custom_field_id] = custom;
        if (q.other_sentinel) {
          content[q.id] = q.other_sentinel;
        }
      } else if (q.field_type === "integer" && /^-?\d+$/.test(custom)) {
        content[q.id] = Number.parseInt(custom, 10);
      } else if (q.field_type === "number" && Number.isFinite(Number(custom))) {
        content[q.id] = Number(custom);
      } else {
        content[q.id] = custom;
      }
    } else if (sel.length > 0) {
      const first = sel[0];
      if (q.field_type === "boolean") {
        content[q.id] = first === "true";
      } else if (q.field_type === "integer" && /^-?\d+$/.test(first)) {
        content[q.id] = Number.parseInt(first, 10);
      } else if (q.field_type === "number" && Number.isFinite(Number(first))) {
        content[q.id] = Number(first);
      } else {
        content[q.id] = first;
      }
    }
  }
  return { mode: "elicitation", content };
}
