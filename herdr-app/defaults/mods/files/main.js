// A side-by-side collapsible file browser for the focused pane's folder, with Typora-style live Markdown editing, image rendering, and IDE-themed code viewing.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, h_resizable, resizable_panel, Editor, EditorState, Input, InputState, TextareaState, Textarea, Popup, ScrollHandle, TextView } from "gpui-base";
import { spaces, panes, agents, terminals, focused, exec, readTextFile, readImageDataUrl, writeTextFile, watchFolder, theme, settings, window, layout, run, props, shared, setShared, nextCommand, checking, notify, openOverlay, renderMermaid } from "herdr";
import { detectFileKind, CODE_THEMES, MD_THEMES, resolveCodeTheme, resolveMdTheme, resolveRelativeFileLink, resolveRelativeAssetPath } from "./themes.js";
import {
  resolveRepoRelativePath,
  selectionToLines,
  linesToSelectionRange,
  extractFileSnippet,
  computeMarkdownBlockRanges,
  mapCommentsToMarkdownBlocks,
  buildFileRows,
  buildFileSelectionRange,
  shiftCommentsForTextEdit,
  resolveTargetCandidates,
  makeDraftScopeKey,
  readScopeDrafts,
  writeScopeDrafts,
  formatLineTag,
  withAlpha,
} from "@herdr/shared/review_model.js";
import {
  parseMarkdownBlocks,
  serializeMarkdownBlocks,
  prepareBlockMarkdown,
  extractMarkdownImageUrls,
  toggleMarkdownTask,
  estimateEditorRows,
  detectHeadingLevel,
  parseMarkdownTable,
  serializeMarkdownTable,
  parseCodeFence,
  serializeCodeFence,
  resolveFenceLanguage,
  parseMathBlock,
  createSplitScrollSyncState,
  stepSplitScrollSync,
} from "./markdown_blocks.js";
import { renderMermaidSvg } from "@herdr/shared/mermaid_svg.js";
import { renderMathSvg } from "@herdr/shared/math_svg.js";
import { escapeXml } from "@herdr/shared/svg_utils.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);
const stopMouse = (e, cx) => { e?.stopPropagation?.(); cx?.stop_propagation?.(); };

function location() {
  const space = spaces().find(s => s.active) ?? null, f = focused();
  const pane = f?.pane ? panes().find(p => p.pane === f.pane) : null;
  const spaceMachine = space?.machine || null;
  const machineOf = (addr) => {
    const s = String(addr ?? "");
    const i = s.indexOf("/");
    return i > 0 ? s.slice(0, i) : null;
  };
  if (f && f.pane === null) {
    const addr = f.terminal || f.agent || null;
    const on = addr ? machineOf(addr) : spaceMachine;
    const rec = addr ? terminals().find(t => t.address === addr) : null;
    const fallbackFolder = space && spaceMachine === on ? space.folder : null;
    return { cwd: f.cwd || rec?.cwd || fallbackFolder || null, on, space: space?.id };
  }
  const swapped = Boolean(f?.shown && f.shown !== pane?.terminal);
  const addr = (swapped ? f.shown : null) || f?.terminal || pane?.terminal || null;
  const on = swapped ? machineOf(f.shown) : ((addr && machineOf(addr)) || spaceMachine);
  const rec = addr ? terminals().find(t => t.address === addr) : null;
  const paneMachine = pane?.terminal ? (machineOf(pane.terminal) || spaceMachine) : spaceMachine;
  const paneCwd = !swapped && paneMachine === on ? pane?.cwd : null;
  const fallbackFolder = space && spaceMachine === on ? space.folder : null;
  return { cwd: paneCwd || rec?.cwd || (!swapped ? f?.cwd : null) || fallbackFolder || null, on, space: space?.id };
}
const key = () => JSON.stringify(location());
const PER_FOLDER = 500, TOTAL = 5000, MAX_PREVIEW_CHARS = 400000, PREVIEW_MAX_BYTES = 450000;
const TRUNCATED_SENTINEL = "\n\uFFFD__HERDR_TRUNCATED__";
const MAX_FILE_CACHE = 24, MAX_CACHE_TEXT_CHARS = 200000, MAX_CACHE_IMAGE_CHARS = 2000000;
const MAX_SVG_CACHE = 128;
const INITIAL_MD_BLOCKS = 32, MD_PUMP_STEP = 48;
const INLINE_MD_RE = /[*_`~\[\]!<$]|\\\(|https?:\/\//i;
const isMermaidLang = (lang) => String(lang ?? "").trim().toLowerCase() === "mermaid";
const isMathFenceLang = (lang) => {
  const l = String(lang ?? "").trim().toLowerCase();
  return l === "math" || l === "katex";
};

function unpackPreviewText(raw) {
  let text = String(raw ?? "");
  let truncated = false;
  if (text.endsWith(TRUNCATED_SENTINEL)) {
    text = text.slice(0, -TRUNCATED_SENTINEL.length);
    truncated = true;
  }
  if (text.length > MAX_PREVIEW_CHARS) {
    text = text.slice(0, MAX_PREVIEW_CHARS);
    truncated = true;
  }
  return {
    bounded: truncated ? text + "\n… (file truncated)" : text,
    truncated,
  };
}

function isAbsolutePath(p) {
  return typeof p === "string" && /^(\/|~\/|[A-Za-z]:[\\/])/.test(p);
}

function normalizePathSlashes(p) {
  return String(p ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
}

function resolveDiskPath(path, root) {
  if (!path) return "";
  if (isAbsolutePath(path) || path === "~") return path;
  return root ? `${root.replace(/[\\/]+$/, "")}/${path}` : path;
}

function formatAbsolutePath(root, relPath) {
  const r = String(root ?? "");
  const p = String(relPath ?? "").replace(/^[/\\]+/, "");
  if (!p) return r;
  if (isAbsolutePath(p) || p === "~") return p;
  if (!r) return p;
  const useBackslash = r.includes("\\") && !r.includes("/");
  const sep = useBackslash ? "\\" : "/";
  const rel = useBackslash ? p.replace(/\//g, "\\") : p;
  if (r === "/" || r === "\\") return `${r}${rel}`;
  if (/^[A-Za-z]:[\\/]$/.test(r)) return `${r}${rel}`;
  return `${r.replace(/[\\/]+$/, "")}${sep}${rel}`;
}

function relativizeToRoot(targetPath, root) {
  const raw = String(targetPath ?? "").trim();
  if (!raw) return "";
  if (!isAbsolutePath(raw) || raw.startsWith("~/") || !root) return raw;
  const normRoot = normalizePathSlashes(root);
  const normTarget = normalizePathSlashes(raw);
  const winDrive = /^[A-Za-z]:\//.test(normRoot) && /^[A-Za-z]:\//.test(normTarget);
  const prefix = `${normRoot}/`;
  const matches = winDrive
    ? normTarget.toLowerCase().startsWith(prefix.toLowerCase())
    : normTarget.startsWith(prefix);
  if (matches) {
    return normTarget.slice(prefix.length);
  }
  return raw;
}

function readSetting(k, fallback) {
  try {
    const val = shared(k);
    return typeof val === "string" && val ? val : fallback;
  } catch {
    return fallback;
  }
}

function readBool(k, fallback) {
  try {
    const val = shared(k);
    return typeof val === "boolean" ? val : fallback;
  } catch {
    return fallback;
  }
}

function findLayoutNode(node, id) {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  if (Array.isArray(node.children)) {
    for (const child of node.children) {
      const found = findLayoutNode(child, id);
      if (found) return found;
    }
  }
  return null;
}

function editorSignature(language, readonly, softWrap, fontFamily, codeTheme) {
  return JSON.stringify([language, readonly, softWrap, fontFamily ?? null, codeTheme.id, codeTheme.colors.background, codeTheme.colors.foreground, codeTheme.syntax.keyword]);
}

function blockEditorColors(mdTheme) {
  const bg = mdTheme.background;
  return {
    background: bg,
    foreground: mdTheme.textView.foreground,
    gutter: bg,
    line_number: mdTheme.textView.muted,
    active_line: bg,
    selection: mdTheme.textView.selection,
    caret: mdTheme.textView.link ?? mdTheme.textView.foreground,
    border: bg,
  };
}

function codeBlockEditorColors(mdTheme) {
  const bg = mdTheme.textView.code_background ?? mdTheme.surface ?? mdTheme.background;
  return {
    background: bg,
    foreground: mdTheme.textView.foreground,
    gutter: bg,
    line_number: mdTheme.textView.muted,
    active_line: bg,
    selection: mdTheme.textView.selection,
    caret: mdTheme.textView.link ?? mdTheme.textView.foreground,
    border: mdTheme.border,
  };
}

function blockTypography(block, sansFont, monoFont) {
  const level = detectHeadingLevel(block?.raw) || block?.headingLevel || 0;
  if (level === 1) return { fontFamily: sansFont, fontSize: 23, lineHeight: 30, wrapCols: 34, bold: true };
  if (level === 2) return { fontFamily: sansFont, fontSize: 17.5, lineHeight: 24, wrapCols: 42, bold: true };
  if (level === 3) return { fontFamily: sansFont, fontSize: 15, lineHeight: 21, wrapCols: 48, bold: true };
  if (level === 4) return { fontFamily: sansFont, fontSize: 13.5, lineHeight: 20, wrapCols: 52, bold: true };
  if (level >= 5) return { fontFamily: sansFont, fontSize: 13, lineHeight: 19, wrapCols: 56, bold: true };
  if (block?.kind === "frontmatter" || block?.kind === "html" || block?.kind === "math") {
    return { fontFamily: monoFont, fontSize: 12.5, lineHeight: 20, wrapCols: 58, bold: false };
  }
  return { fontFamily: sansFont, fontSize: 13.5, lineHeight: 21, wrapCols: 54, bold: false };
}

async function directory(path, on) {
  const windowsDirectory = async () => {
    // exec decodes UTF-8; curly single quotes are doubled like '.
    const r = await exec("powershell", ["-NoProfile", "-Command", "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); & { param($p) @(Get-ChildItem -LiteralPath $p -Force -ErrorAction Stop | Where-Object Name -ne '.git' | Select-Object -First 501 | ForEach-Object { @{ name=$_.Name; dir=($_.PSIsContainer -and (-not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) -or -not $_.LinkType -or ($_.Target -and [IO.Directory]::Exists(([IO.Path]::Combine([IO.Path]::GetDirectoryName($_.FullName), $_.Target[0])))))) } }) | ConvertTo-Json -Compress } '" + path.replace(/['‘’‚‛]/g, "$&$&") + "'"], { on });
    if (r.code !== 0) throw new Error(r.stderr || "Cannot list this folder");
    const result = JSON.parse(r.stdout || "[]");
    return Array.isArray(result) ? result : [result];
  };
  if (!on && window()?.platform === "windows") return windowsDirectory();
  const script = 'n=0; for p in "$1"/* "$1"/.[!.]* "$1"/..?*; do [ -e "$p" ] || [ -L "$p" ] || continue; name=${p##*/}; [ "$name" = .git ] && continue; if [ -d "$p" ]; then kind=d; else kind=f; fi; printf "%s\\0%s\\0" "$kind" "$name"; n=$((n+1)); [ "$n" -gt 500 ] && break; done; test -d "$1"';
  let r;
  try { r = await exec("sh", ["-c", script, "files", path], { on }); }
  catch (e) {
    if (on && String(e).includes("cannot start sh: program not found")) return windowsDirectory();
    throw e;
  }
  if (r.code !== 0) throw new Error(r.stderr || "Cannot list this folder");
  const fields = r.stdout.split("\0"), out = [];
  for (let i = 0; i + 1 < fields.length; i += 2) out.push({ name: fields[i + 1], dir: fields[i] === "d" });
  return out;
}

function parentDirOf(relPath) {
  const s = String(relPath ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
  const i = s.lastIndexOf("/");
  return i > 0 ? s.slice(0, i) : "";
}

function normalizeCreateInputName(rawName) {
  const cleaned = String(rawName ?? "")
    .trim()
    .replace(/\\/g, "/")
    .replace(/^\/+|\/+$/g, "");
  if (!cleaned || cleaned.includes("\0")) return null;
  const parts = cleaned.split("/").filter(Boolean);
  if (!parts.length || parts.some(p => p === "." || p === "..")) return null;
  return parts.join("/");
}

const isMac = () => typeof window === "function" && window()?.platform === "macos";
const modKeyLabel = () => (isMac() ? "⌘" : "Ctrl+");

function offsetToLineCol(text, offset) {
  const s = String(text ?? "");
  const clamped = Math.max(0, Math.min(s.length, Number(offset) || 0));
  let line = 1;
  let lastNl = -1;
  for (let i = 0; i < clamped; i++) {
    if (s.charCodeAt(i) === 10) {
      line++;
      lastNl = i;
    }
  }
  return { line, col: clamped - lastNl };
}

function lineColToOffset(text, targetLine, targetCol = 1) {
  const s = String(text ?? "");
  const wantLine = Math.max(1, Number(targetLine) || 1);
  const wantCol = Math.max(1, Number(targetCol) || 1);
  let line = 1;
  let lineStart = 0;
  for (let i = 0; i <= s.length; i++) {
    if (i === s.length || s.charCodeAt(i) === 10) {
      if (line === wantLine || i === s.length) {
        const lineLen = i - lineStart;
        return lineStart + Math.min(lineLen, wantCol - 1);
      }
      line++;
      lineStart = i + 1;
    }
  }
  return 0;
}

function findAllMatches(text, query, caseSensitive = false) {
  const q = String(query ?? "");
  if (!q) return [];
  const hay = caseSensitive ? String(text ?? "") : String(text ?? "").toLowerCase();
  const needle = caseSensitive ? q : q.toLowerCase();
  const out = [];
  let from = 0;
  while (from <= hay.length - needle.length) {
    const idx = hay.indexOf(needle, from);
    if (idx < 0) break;
    out.push({ start: idx, end: idx + needle.length });
    from = idx + Math.max(1, needle.length);
    if (out.length >= 5000) break;
  }
  return out;
}

function formatCreateError(err) {
  const raw = String(err?.message ?? err ?? "").trim();
  if (/changed outside Herdr|changed while saving|Already exists|File already exists|File exists|EEXIST|Is a directory|EISDIR|os error 17|os error 80|os error 183/i.test(raw)) {
    return tr("A file or folder with that name already exists", "同名文件或文件夹已存在");
  }
  return raw || tr("Could not complete operation", "操作失败");
}

function psSingleQuote(s) {
  return String(s ?? "").replace(/['‘’‚‛]/g, "$&$&");
}

async function execShellOrPowershell(script, shTag, shArgs, psCommand, on, fallbackErr) {
  const runPs = async () => {
    const r = await exec(
      "powershell",
      ["-NoProfile", "-Command", `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); ${psCommand}`],
      { on },
    );
    if (r.code !== 0) throw new Error((r.stderr || r.stdout || fallbackErr).trim());
  };
  if (!on && window()?.platform === "windows") return runPs();
  let r;
  try {
    r = await exec("sh", ["-c", script, shTag, ...shArgs], { on });
  } catch (e) {
    if (on && String(e).includes("cannot start sh: program not found")) return runPs();
    throw e;
  }
  if (r.code !== 0) throw new Error((r.stderr || r.stdout || fallbackErr).trim());
}

async function createDirectory(path, on) {
  await execShellOrPowershell(
    'if [ -e "$1" ] || [ -L "$1" ]; then echo "Already exists" >&2; exit 2; fi; mkdir -p -- "$1"',
    "files-mkdir",
    [path],
    `& { param($p) if (Test-Path -LiteralPath $p) { throw 'Already exists' }; New-Item -ItemType Directory -Path $p -Force -ErrorAction Stop | Out-Null } '${psSingleQuote(path)}'`,
    on,
    "Cannot create folder",
  );
}

async function renamePathOnDisk(oldPath, newPath, on) {
  await execShellOrPowershell(
    'if [ ! -e "$1" ] && [ ! -L "$1" ]; then echo "Source path not found" >&2; exit 2; fi; if [ -e "$2" ] || [ -L "$2" ]; then echo "Already exists" >&2; exit 2; fi; parent=$(dirname -- "$2"); mkdir -p -- "$parent" && mv -- "$1" "$2"',
    "files-mv",
    [oldPath, newPath],
    `& { param($s,$d) if (-not (Test-Path -LiteralPath $s)) { throw 'Source path not found' }; if (Test-Path -LiteralPath $d) { throw 'Already exists' }; $p = [IO.Path]::GetDirectoryName($d); if ($p -and -not (Test-Path -LiteralPath $p)) { New-Item -ItemType Directory -Path $p -Force | Out-Null }; Move-Item -LiteralPath $s -Destination $d -ErrorAction Stop } '${psSingleQuote(oldPath)}' '${psSingleQuote(newPath)}'`,
    on,
    "Cannot rename path",
  );
}

async function deletePathOnDisk(path, on) {
  await execShellOrPowershell(
    'if [ ! -e "$1" ] && [ ! -L "$1" ]; then echo "Path not found" >&2; exit 2; fi; rm -rf -- "$1"',
    "files-rm",
    [path],
    `& { param($p) if (-not (Test-Path -LiteralPath $p)) { throw 'Path not found' }; Remove-Item -LiteralPath $p -Recurse -Force -ErrorAction Stop } '${psSingleQuote(path)}'`,
    on,
    "Cannot delete path",
  );
}

export default class Files extends View {
  init(_props, cx) {
    let initialProps = null;
    try { initialProps = props?.(); } catch {}
    this.saved = new Map();
    this.entries = new Map(); this.folders = new Set(); this.pending = new Set(); this.marks = {};
    this.diskText = ""; this.liveText = ""; this.dirty = false; this.truncated = false;
    this.doc = parseMarkdownBlocks("");
    this.editingBlock = null;
    this.editingMode = null;
    this.editingCodeFence = null;
    this.blockEditor = null;
    this.blockEditorRows = 2;
    this.blockEditorCols = 54;
    this.blockPress = null;
    this.codeBlockPress = null;
    this.committedOut = null;
    this.editingCell = null;
    this.cellInput = null;
    this.hoveredTable = null;
    this.editingCodeLang = null;
    this.codeLangInput = null;
    this.autoSaveTask = null;
    this.loadingTimer = null;
    this.mdPumpTask = null;
    this.mdRenderLimit = INITIAL_MD_BLOCKS;
    this.mdScrollHandle = ScrollHandle.new();
    this.splitScrollSync = createSplitScrollSyncState();
    try {
      this.mdScrollHandle.on_scroll?.((_event, cx) => {
        this.syncSplitScroll("right", cx);
      });
    } catch {}
    this.previewJumpRange = null;
    this.pendingPreviewJumpLine = null;
    this.pendingPreviewJumpEndLine = null;
    this.fileCache = new Map();
    this.svgRenderCache = new Map();
    this.mermaidSourceBlocks = new Set();
    this.mermaidZoom = new Map();
    this.mermaidScrollHandles = new Map();
    this.mermaidViewportWidths = new Map();
    this.mermaidPan = null;
    this.mermaidPanAnchor = null;
    this.lastMermaidStageBounds = null;
    this.selectedFile = null;
    this.selectedTreePath = null;
    this.selectedTreeDir = false;
    this.hoveredTreePath = null;
    this.creating = null;
    this.createInput = null;
    this.renaming = null;
    this.renameInput = null;
    this.findOpen = false;
    this.replaceOpen = false;
    this.findCaseSensitive = false;
    this.findQuery = "";
    this.findMatches = [];
    this.findMatchIndex = -1;
    this.findInput = null;
    this.replaceInput = null;
    this.gotoOpen = false;
    this.gotoInput = null;
    this.shortcutsOpen = false;
    this.showSeq = 0;
    this.lastHandledOpenSeq = 0;
    this.pendingOpenTask = false;
    this.lastHandledCreateSeq = 0;
    this.pendingCreateTask = false;
    this.lastHandledRenameSeq = 0;
    this.pendingRenameTask = false;
    this.lastHandledDeleteSeq = 0;
    this.pendingDeleteTask = false;
    this.lastExternalOpenAt = 0;
    this.pendingJumpLine = null;
    this.pendingJumpEndLine = null;
    this.fileOnOverride = null;
    this.suppressCodeChange = false;
    this.savedUntil = 0;
    this.sansFont = null;
    try { this.sansFont = cx.theme()?.typography?.sans ?? null; } catch {}
    this.lastLinkClickAt = 0;
    this.lastTaskClickAt = 0;
    this.imageDataUrl = null;
    this.remoteImages = new Map();
    this.remoteAttempted = new Set();
    this.remoteImageRev = 0;
    this.themeMenuOpen = false; this.copiedUntil = 0; this.saving = false;
    this.repoRoot = null;
    this.commentInput = TextareaState.new({
      placeholder: tr("Ask, note, or comment on selected lines… (Ctrl/Cmd+Enter to add)", "针对选中行提问、批注或写修改说明… (Ctrl/Cmd+Enter 添加)"),
    });
    this.commentInput.set_auto_grow(2, 4);
    this.commentTyping = false;
    this.commentInput.on("focus", (_e, cx) => { this.commentTyping = true; cx.notify(); });
    this.commentInput.on("blur", (_e, cx) => { this.commentTyping = false; cx.notify(); });
    this.commentInput.on("change", (_e, cx) => { cx.notify(); });
    this.commentInput.on("submit", (e, cx) => {
      if (e?.ctrl || e?.meta || (!e?.shift && e?.key === "enter")) {
        this.saveReviewComposer(cx, false);
      }
    });
    this.reviewComposer = null;
    this.reviewAnchorRowIdx = null;
    this.reviewAnchorBlockIdx = null;
    this.lastShift = false;
    this._reviewRows = [];
    this._reviewRowsText = null;
    this._reviewRowsPath = null;
    this.reviewTargetOverride = null;
    this.reviewTargetPopupOpen = false;
    this.reviewSteerMode = false;
    this.reviewSendingReqId = null;
    this.reviewSendingIds = [];
    this.reviewError = null;
    this.lastHandledReviewResultId = null;
    this.hoveredMdBlock = null;
    this.handle = cx.focus_handle();
    this.treeHandle = cx.focus_handle();
    if (!checking()) {
      try {
        cx.bind_keys([
          { keystroke: "tab", action: "files.tableNext", context: "FilesMdTable && Input" },
          { keystroke: "shift-tab", action: "files.tablePrev", context: "FilesMdTable && Input" },
          { keystroke: "enter", action: "files.tableEnter", context: "FilesMdTable && Input" },
          { keystroke: "escape", action: "files.tableEscape", context: "FilesMdTable && Input" },
          { keystroke: "ctrl-s", action: "files.save", context: "FilesPanel" },
          { keystroke: "cmd-s", action: "files.save", context: "FilesPanel" },
          { keystroke: "ctrl-f", action: "files.find", context: "FilesPanel" },
          { keystroke: "cmd-f", action: "files.find", context: "FilesPanel" },
          { keystroke: "ctrl-h", action: "files.replace", context: "FilesPanel" },
          { keystroke: "cmd-alt-f", action: "files.replace", context: "FilesPanel" },
          { keystroke: "ctrl-g", action: "files.gotoLine", context: "FilesPanel" },
          { keystroke: "cmd-g", action: "files.gotoLine", context: "FilesPanel" },
          { keystroke: "alt-z", action: "files.toggleWrap", context: "FilesPanel" },
          { keystroke: "ctrl-\\", action: "files.toggleTree", context: "FilesPanel" },
          { keystroke: "cmd-\\", action: "files.toggleTree", context: "FilesPanel" },
          { keystroke: "ctrl-n", action: "files.newFileKey", context: "FilesPanel" },
          { keystroke: "cmd-n", action: "files.newFileKey", context: "FilesPanel" },
          { keystroke: "alt-n", action: "files.newFolderKey", context: "FilesPanel" },
          { keystroke: "f2", action: "files.renameSelected", context: "FilesPanel && !Input" },
          { keystroke: "f2", action: "files.renameSelected", context: "FilesTree && !Input" },
          { keystroke: "delete", action: "files.deleteSelected", context: "FilesTree && !Input" },
          { keystroke: "cmd-backspace", action: "files.deleteSelected", context: "FilesTree && !Input" },
          { keystroke: "up", action: "files.treeUp", context: "FilesTree && !Input" },
          { keystroke: "down", action: "files.treeDown", context: "FilesTree && !Input" },
          { keystroke: "left", action: "files.treeLeft", context: "FilesTree && !Input" },
          { keystroke: "right", action: "files.treeRight", context: "FilesTree && !Input" },
          { keystroke: "enter", action: "files.treeOpen", context: "FilesTree && !Input" },
        ]);
      } catch {}
    }
    this.refresh(cx);
    if (typeof initialProps?.file === "string" && initialProps.file) {
      let currentReqSeq = 0;
      try { currentReqSeq = Number(shared("files.open_request")?.seq ?? 0) || 0; } catch {}
      if (currentReqSeq > this.lastHandledOpenSeq) this.lastHandledOpenSeq = currentReqSeq;
      this.openExternalRequest(
        {
          path: initialProps.file,
          line: initialProps.line ?? null,
          end_line: initialProps.end_line ?? null,
          on: initialProps.on ?? null,
        },
        cx,
      );
    } else {
      this.consumeOpenRequest(cx);
    }
    if (initialProps?.create && typeof initialProps.create === "object") {
      let currentCreateSeq = 0;
      try { currentCreateSeq = Number(shared("files.create_request")?.seq ?? 0) || 0; } catch {}
      if (currentCreateSeq > this.lastHandledCreateSeq) this.lastHandledCreateSeq = currentCreateSeq;
      this.openCreateRequest(initialProps.create, cx);
    } else {
      this.consumeCreateRequest(cx);
    }
    if (initialProps?.rename && typeof initialProps.rename === "object") {
      let currentRenameSeq = 0;
      try { currentRenameSeq = Number(shared("files.rename_request")?.seq ?? 0) || 0; } catch {}
      if (currentRenameSeq > this.lastHandledRenameSeq) this.lastHandledRenameSeq = currentRenameSeq;
      this.openRenameRequest(initialProps.rename, cx);
    } else {
      this.consumeRenameRequest(cx);
    }
    if (initialProps?.delete && typeof initialProps.delete === "object") {
      let currentDeleteSeq = 0;
      try { currentDeleteSeq = Number(shared("files.delete_request")?.seq ?? 0) || 0; } catch {}
      if (currentDeleteSeq > this.lastHandledDeleteSeq) this.lastHandledDeleteSeq = currentDeleteSeq;
      this.openDeleteRequest(initialProps.delete, cx);
    } else {
      this.consumeDeleteRequest(cx);
    }
    if (!checking() && typeof nextCommand === "function") {
      cx.spawn(async cx => {
        for (;;) {
          try {
            const cmd = await nextCommand();
            if (cmd === "open_request") {
              this.consumeOpenRequest(cx);
            } else if (cmd === "create_request") {
              this.consumeCreateRequest(cx);
            } else if (cmd === "rename_request") {
              this.consumeRenameRequest(cx);
            } else if (cmd === "delete_request") {
              this.consumeDeleteRequest(cx);
            }
          } catch {
            break;
          }
        }
      });
    }
    cx.timer.every(10000, cx => this.refresh(cx));
    if (!checking()) cx.timer.every(1500, cx => this.pollOpenFile(cx));
  }

  treeOpen() {
    return readBool("files.treeOpen", true);
  }

  setTreeOpen(open, cx) {
    setShared("files.treeOpen", Boolean(open));
    if (open && this.file && !checking()) this.ensurePanelRoom();
    cx.notify();
  }

  ensurePanelRoom(forSplit = false) {
    try {
      const p = props?.();
      if (p?.tab) return;
      const panel = findLayoutNode(layout(), "panel");
      const minPx = forSplit ? 740 : 520;
      const targetPx = forSplit ? 840 : 640;
      if (panel && !panel.hidden && (panel.size?.px ?? 0) < minPx) {
        run("layout.resize", { id: "panel", px: targetPx });
      }
    } catch {}
  }

  mdMode() {
    const mode = readSetting("files.mdMode", "preview");
    return mode === "code" || mode === "split" ? mode : "preview";
  }

  setMdMode(mode, cx) {
    const prevMode = this.mdMode();
    const next = mode === "code" || mode === "split" ? mode : "preview";
    this.reviewAnchorRowIdx = null;
    if (next === "code" || next === "split") {
      this.commitActiveInlineEdit(cx, false);
    }
    setShared("files.mdMode", next);
    this.themeMenuOpen = false;
    if (next === "split" && this.file && !checking()) {
      this.ensurePanelRoom(true);
    }
    if (next === "preview") {
      this.code?.release();
      this.code = null;
      this.editorSig = null;
      this.doc = parseMarkdownBlocks(this.liveText);
      if (this.on) this.prefetchRemoteImages(cx);
    } else if (next === "split") {
      this.applyMarkdownDoc(this.liveText, cx, this.doc?.blocks?.length ? this.doc : null, { preserveRenderLimit: true });
      if (this.activeFileOn()) this.prefetchRemoteImages(cx);
      if (this.pendingPreviewJumpLine) this.applyPendingPreviewLineJump(cx);
      if (this.file) this.rebuildEditor();
      if (prevMode === "preview") {
        this.scheduleSplitScrollSync("right", cx);
      } else if (prevMode === "code") {
        this.scheduleSplitScrollSync("left", cx);
      }
    } else if (this.file) {
      this.rebuildEditor();
      if (this.findOpen && this.findQuery) this.recomputeFindMatches(false);
    }
    cx.notify();
  }

  isMarkdownSplitActive() {
    if (!this.file || this.loadingFile || this.fileError) return false;
    const kind = detectFileKind(this.file);
    return Boolean(kind.isMarkdown && this.mdMode() === "split" && this.code && this.mdScrollHandle);
  }

  resetSplitScrollSync() {
    this.splitScrollSync = createSplitScrollSyncState();
  }

  syncSplitScroll(source, _cx, { force = false } = {}) {
    if (!this.isMarkdownSplitActive()) return false;
    if (
      typeof this.code?.scroll_offset !== "function"
      || typeof this.code?.max_scroll_offset !== "function"
      || typeof this.code?.set_scroll_offset !== "function"
      || typeof this.mdScrollHandle?.offset !== "function"
      || typeof this.mdScrollHandle?.max_offset !== "function"
      || typeof this.mdScrollHandle?.set_offset !== "function"
    ) {
      return false;
    }
    let leftOff, leftMax, rightOff, rightMax;
    try {
      leftOff = this.code.scroll_offset();
      leftMax = this.code.max_scroll_offset();
      rightOff = this.mdScrollHandle.offset();
      rightMax = this.mdScrollHandle.max_offset();
    } catch {
      return false;
    }
    const action = stepSplitScrollSync(this.splitScrollSync, source, {
      leftY: leftOff?.y ?? 0,
      leftMaxY: leftMax?.y ?? 0,
      rightY: rightOff?.y ?? 0,
      rightMaxY: rightMax?.y ?? 0,
      force,
    });
    if (!action) return false;
    try {
      if (action.target === "right") {
        this.mdScrollHandle.set_offset(rightOff?.x ?? 0, action.y);
      } else {
        this.code.set_scroll_offset(leftOff?.x ?? 0, action.y);
      }
      return true;
    } catch {
      return false;
    }
  }

  scheduleSplitScrollSync(source, cx) {
    this.resetSplitScrollSync();
    const targetFile = this.file;
    const runSync = () => {
      if (this.file !== targetFile || !this.isMarkdownSplitActive()) return;
      this.syncSplitScroll(source, cx, { force: true });
    };
    if (cx?.timer?.after) {
      cx.timer.after(32, runSync);
      cx.timer.after(100, runSync);
    }
  }

  codeThemeId() {
    return readSetting("files.codeTheme", "auto");
  }

  mdThemeId() {
    return readSetting("files.mdTheme", "auto");
  }

  softWrap() {
    return readBool("files.softWrap", true);
  }

  toggleSoftWrap(cx) {
    setShared("files.softWrap", !this.softWrap());
    if (this.file) this.rebuildEditor();
    cx.notify();
  }

  autoSaveEnabled() {
    return readBool("files.autoSave", true);
  }

  toggleAutoSave(cx) {
    const next = !this.autoSaveEnabled();
    setShared("files.autoSave", next);
    if (next && this.dirty && !this.saving && !this.truncated) {
      this.saveFile(cx, { keepEditor: true });
    } else {
      if (!next) this.cancelAutoSave();
      cx.notify();
    }
  }

  watch(root, cx) {
    if (this.watched === root) return;
    this.watched = root;
    const context = this.context;
    cx.spawn(async cx => {
      try {
        while (this.context === context) {
          await watchFolder(root, { on: context.on });
          if (this.current(context)) {
            this.refresh(cx);
            this.pollOpenFile(cx);
          }
        }
      } catch { if (this.context === context) this.watched = null; }
    });
  }

  current(context) {
    return this.context === context && key() === context.key;
  }

  async loadFolder(path, context) {
    const { on, cwd: root } = context;
    const entries = await directory(path ? `${root}/${path}` : root, on);
    if (!this.current(context) || (path && !this.folders.has(path))) return;
    const used = [...this.entries.entries()].filter(([p]) => p !== path).reduce((n, [, e]) => n + e.length, 0);
    this.entries.set(path, entries.slice(0, Math.max(0, Math.min(PER_FOLDER, TOTAL - used))).sort((a, b) => Number(b.dir) - Number(a.dir) || a.name.localeCompare(b.name)));
    if (entries.length > PER_FOLDER || used + entries.length > TOTAL) this.limited = true;
  }

  refresh(cx) {
    const loc = location(), { cwd, on, space } = loc, next = key();
    if (next !== this.context?.key) {
      const prevContext = this.context;
      const keepActiveFile =
        Boolean(this.file) &&
        prevContext?.space === space &&
        (this.hasPendingOpenRequest() || (Date.now() - (this.lastExternalOpenAt ?? 0) < 3000));
      if (this.context) {
        this.saved.set(this.context.key, {
          folders: this.folders,
          file: this.file,
          fileOnOverride: this.fileOnOverride,
        });
      }
      const saved = this.saved.get(next);
      this.cancelCreate();
      this.cancelRename();
      this.closeGotoLine();
      this.closeFind();
      this.shortcutsOpen = false;
      this.selectedTreePath = null;
      this.selectedTreeDir = false;
      this.hoveredTreePath = null;
      this.context = { key: next, cwd, on, space }; this.root = cwd; this.repoRoot = null; this.on = on; this.entries = new Map(); this.folders = new Set(saved?.folders);
      this.pending = new Set(); this.marks = {}; this.reviewComposer = null; this.reviewTargetPopupOpen = false; this.reviewError = null; this.watched = null; this.error = null; this.limited = false;
      this.loading = false;
      if (keepActiveFile) {
        if (prevContext?.cwd && prevContext.cwd !== cwd && this.file && !isAbsolutePath(this.file)) {
          const rebased = relativizeToRoot(resolveDiskPath(this.file, prevContext.cwd), cwd);
          this.file = rebased;
          this.selectedFile = rebased;
        }
        // If an async load was in-flight under `prevContext`, its `this.current(prevContext)` check
        // will drop the result; re-kick it under the new context after render finishes.
        if (this.loadingFile && this.file) {
          const reloadPath = this.file;
          const reloadContext = this.context;
          const reloadOnOverride = this.fileOnOverride;
          cx.spawn(async cx => {
            await Promise.resolve();
            if (this.current(reloadContext) && this.loadingFile && this.file === reloadPath) {
              this.fileOnOverride = reloadOnOverride;
              this.show(reloadPath, cx);
            }
          });
        }
      } else {
        this.fileOnOverride = null;
        this.show(null);
        if (saved?.file) {
          const restorePath = saved.file;
          const restoreOnOverride = saved.fileOnOverride ?? null;
          const restoreContext = this.context;
          // Yield past the synchronous `render()` frame so `show()` runs in `ScopePhase::Task`
          // where `cx.notify()`, `EditorState.new(...)`, and `set_selected_range(...)` are allowed.
          cx.spawn(async cx => {
            await Promise.resolve();
            if (this.current(restoreContext) && !this.file && !this.hasPendingOpenRequest()) {
              this.fileOnOverride = restoreOnOverride;
              this.show(restorePath, cx);
            }
          });
        }
      }
    }
    if (!cwd || this.loading) return;
    const context = this.context;
    this.loading = true;
    this.limited = false;
    cx.spawn(async cx => {
      try {
        for (const path of ["", ...this.folders]) {
          if (!this.current(context)) return;
          await this.loadFolder(path, context);
        }
        const top = await exec("git", ["rev-parse", "--show-toplevel"], { cwd, on }).catch(() => null);
        const marks = {};
        if (top?.code === 0) {
          // Writes nothing under .git (index lock, fsmonitor cookie): the folder watch would refresh again.
          const status = await exec("git", ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"], { cwd, on }).catch(() => null);
          if (status?.code === 0) for (const entry of status.stdout.split("\0").filter(Boolean).slice(0, TOTAL)) {
            const xy = entry.slice(0, 2);
            marks[`${top.stdout.trim()}/${entry.slice(3)}`] = xy === "??" || xy.includes("A") ? "A" : xy.includes("U") ? "U" : xy.includes("D") ? "D" : "M";
          }
        }
        if (!this.current(context)) return;
        this.repoRoot = top?.code === 0 ? top.stdout.trim() : null;
        this.marks = marks; this.error = null; this.watch(cwd, cx);
      } catch (e) { if (this.current(context)) this.error = String(e); }
      finally { if (this.context === context) this.loading = false; cx.notify(); }
    });
  }

  expandParents(path, cx) {
    if (!path || isAbsolutePath(path) || !path.includes("/") || !this.context) return;
    const parts = path.split("/");
    parts.pop();
    let prefix = "";
    const context = this.context;
    for (const part of parts) {
      prefix = prefix ? `${prefix}/${part}` : part;
      this.folders.add(prefix);
      if (!this.entries.has(prefix) && !this.pending.has(prefix) && cx) {
        const dirPath = prefix;
        this.pending.add(dirPath);
        cx.spawn(async cx => {
          try { await this.loadFolder(dirPath, context); }
          catch {}
          finally { if (this.context === context) this.pending.delete(dirPath); cx.notify(); }
        });
      }
    }
  }

  toggle(path, cx) {
    if (this.folders.has(path)) {
      for (const folder of [...this.folders]) if (folder === path || folder.startsWith(path + "/")) {
        this.folders.delete(folder);
        this.entries.delete(folder);
      }
    } else {
      this.folders.add(path);
      if (!this.entries.has(path) && !this.pending.has(path)) {
        const context = this.context;
        this.pending.add(path);
        cx.spawn(async cx => {
          try { await this.loadFolder(path, context); }
          catch (e) { if (this.current(context)) this.error = String(e); }
          finally { if (this.context === context) this.pending.delete(path); cx.notify(); }
        });
      }
    }
    cx.notify();
  }

  activeEditorStyle(kind, appTheme) {
    if (kind.isMarkdown && this.mdMode() !== "code") {
      const md = resolveMdTheme(this.mdThemeId(), appTheme);
      return resolveCodeTheme(md.editorThemeId, appTheme);
    }
    return resolveCodeTheme(this.codeThemeId(), appTheme);
  }

  syncCodeFromLiveText() {
    if (!this.code) return;
    try {
      if (this.code.value() !== this.liveText) {
        this.suppressCodeChange = true;
        try { this.code.set_value(this.liveText); }
        finally { this.suppressCodeChange = false; }
      }
    } catch {}
  }

  shiftAnnotationsAfterEdit(prevText, nextText) {
    if (!this.file || prevText === nextText) return;
    const repoPath = this.repoPathFor(this.file);
    if (!repoPath) return;
    const currentDrafts = this.reviewDrafts();
    const { comments: shifted, changed, shiftLineRange } = shiftCommentsForTextEdit(
      prevText,
      nextText,
      currentDrafts,
      repoPath,
    );
    if (changed) {
      this.setReviewDrafts(shifted);
    }
    if (shiftLineRange && this.reviewComposer && this.reviewComposer.path === repoPath) {
      const nextRange = shiftLineRange(this.reviewComposer.startLine, this.reviewComposer.endLine);
      this.reviewComposer = {
        ...this.reviewComposer,
        startLine: nextRange.startLine,
        endLine: nextRange.endLine,
        startRowIdx: Math.max(0, nextRange.startLine - 1),
        endRowIdx: Math.max(0, nextRange.endLine - 1),
      };
    }
  }

  cancelAutoSave() {
    if (this.autoSaveTask) {
      try { this.autoSaveTask.cancel(); } catch {}
      this.autoSaveTask = null;
    }
  }

  scheduleAutoSave(cx, delayMs = 750) {
    this.cancelAutoSave();
    if (!this.autoSaveEnabled() || !this.dirty || checking() || !this.file || this.truncated || detectFileKind(this.file).isImage) return;
    const targetFile = this.file;
    this.autoSaveTask = cx.timer.after(delayMs, cx => {
      this.autoSaveTask = null;
      if (this.autoSaveEnabled() && this.file === targetFile && this.dirty && !this.saving && !this.truncated) {
        this.saveFile(cx, { keepEditor: true });
      }
    });
  }

  markDirty(cx) {
    this.dirty = this.liveText !== this.diskText;
    if (this.dirty && this.autoSaveEnabled()) {
      this.scheduleAutoSave(cx);
    } else {
      this.cancelAutoSave();
    }
  }

  releaseInlineEditors() {
    this.blockEditor?.release();
    this.blockEditor = null;
    this.editingBlock = null;
    this.editingMode = null;
    this.editingCodeFence = null;
    this.cellInput?.release();
    this.cellInput = null;
    this.editingCell = null;
    this.codeLangInput?.release();
    this.codeLangInput = null;
    this.editingCodeLang = null;
    this.blockPress = null;
    this.codeBlockPress = null;
    this.committedOut = null;
  }

  flushActiveInlineToDoc() {
    if (this.editingBlock !== null && this.blockEditor && this.doc?.blocks?.[this.editingBlock]) {
      const val = this.blockEditor.value();
      this.doc.blocks[this.editingBlock].raw =
        this.editingMode === "code" && this.editingCodeFence
          ? serializeCodeFence(this.editingCodeFence, val)
          : val;
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.dirty = this.liveText !== this.diskText;
    } else if (this.editingCell && this.cellInput && this.doc?.blocks?.[this.editingCell.blockIndex]) {
      const { blockIndex, row, col, table } = this.editingCell;
      const val = this.cellInput.value();
      if (row < 0) table.headers[col] = val;
      else if (table.rows[row]) table.rows[row][col] = val;
      this.doc.blocks[blockIndex].raw = serializeMarkdownTable(table);
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.dirty = this.liveText !== this.diskText;
    } else if (this.editingCodeLang && this.codeLangInput && this.doc?.blocks?.[this.editingCodeLang.blockIndex]) {
      const { blockIndex, fence } = this.editingCodeLang;
      this.doc.blocks[blockIndex].raw = serializeCodeFence(fence, fence.body, this.codeLangInput.value());
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.dirty = this.liveText !== this.diskText;
    }
  }

  commitActiveInlineEdit(cx, notifyView = true) {
    if (this.editingCell || this.cellInput) {
      this.commitTableCellEdit(cx, notifyView);
      return;
    }
    if (this.editingCodeLang || this.codeLangInput) {
      this.commitCodeLangEdit(cx, notifyView);
      return;
    }
    if (this.editingBlock !== null || this.blockEditor) {
      this.commitBlockEdit(cx, notifyView);
    }
  }

  cancelLoadingTimer() {
    if (this.loadingTimer) {
      try { this.loadingTimer.cancel(); } catch {}
      this.loadingTimer = null;
    }
  }

  cancelMdPump() {
    if (this.mdPumpTask) {
      try { this.mdPumpTask.cancel(); } catch {}
      this.mdPumpTask = null;
    }
  }

  pumpMarkdownBlocks(cx) {
    this.cancelMdPump();
    if (!cx || checking()) return;
    const targetFile = this.file;
    const total = this.doc?.blocks?.length ?? 0;
    if ((this.mdRenderLimit ?? 0) >= total) return;
    this.mdPumpTask = cx.timer.after(12, cx => {
      this.mdPumpTask = null;
      if (this.file !== targetFile) return;
      const len = this.doc?.blocks?.length ?? 0;
      if ((this.mdRenderLimit ?? 0) >= len) return;
      this.mdRenderLimit = Math.min(len, (this.mdRenderLimit ?? INITIAL_MD_BLOCKS) + MD_PUMP_STEP);
      cx.notify();
      if (this.mdRenderLimit < len) {
        this.pumpMarkdownBlocks(cx);
      }
    });
  }

  applyMarkdownDoc(text, cx, existingDoc = null, { preserveRenderLimit = false } = {}) {
    const prevTotal = this.doc?.blocks?.length ?? 0;
    const prevLimit = this.mdRenderLimit ?? INITIAL_MD_BLOCKS;
    this.doc = existingDoc ?? parseMarkdownBlocks(text);
    const total = this.doc.blocks.length;
    if (checking() || total <= INITIAL_MD_BLOCKS) {
      this.cancelMdPump();
      this.mdRenderLimit = total;
      return;
    }
    if (preserveRenderLimit && prevLimit > INITIAL_MD_BLOCKS) {
      this.mdRenderLimit = prevLimit >= prevTotal
        ? total
        : Math.max(INITIAL_MD_BLOCKS, Math.min(total, prevLimit));
      if (this.mdRenderLimit < total && cx) this.pumpMarkdownBlocks(cx);
      else this.cancelMdPump();
      return;
    }
    this.mdRenderLimit = INITIAL_MD_BLOCKS;
    if (cx) this.pumpMarkdownBlocks(cx);
  }

  cacheKey(path, on = this.activeFileOn(), root = this.root) {
    return `${on ?? ""}\0${resolveDiskPath(path, root)}`;
  }

  cacheGet(path, on = this.activeFileOn(), root = this.root) {
    const ck = this.cacheKey(path, on, root);
    const entry = this.fileCache.get(ck);
    if (!entry) return null;
    this.fileCache.delete(ck);
    this.fileCache.set(ck, entry);
    return entry;
  }

  cachePut(path, entry, on = this.activeFileOn(), root = this.root) {
    if (!path || !entry) return;
    const ck = this.cacheKey(path, on, root);
    this.fileCache.delete(ck);
    while (this.fileCache.size >= MAX_FILE_CACHE) {
      const oldest = this.fileCache.keys().next().value;
      if (oldest === undefined) break;
      this.fileCache.delete(oldest);
    }
    this.fileCache.set(ck, entry);
  }

  cacheDelete(path, on = this.activeFileOn(), root = this.root) {
    if (!path) return;
    this.fileCache.delete(this.cacheKey(path, on, root));
  }

  cachePutText(path, text, truncated, doc = null, remoteImages = null, on = this.activeFileOn(), root = this.root) {
    if (!path || typeof text !== "string" || text.length > MAX_CACHE_TEXT_CHARS) return;
    this.cachePut(path, {
      kind: "text",
      diskText: text,
      truncated: Boolean(truncated),
      doc,
      remoteImages: remoteImages && remoteImages.size > 0 ? new Map(remoteImages) : null,
    }, on, root);
  }

  cachePutImage(path, dataUrl, on = this.activeFileOn(), root = this.root) {
    if (!path || typeof dataUrl !== "string" || dataUrl.length > MAX_CACHE_IMAGE_CHARS) return;
    this.cachePut(path, { kind: "image", imageDataUrl: dataUrl }, on, root);
  }

  getBlockTable(block) {
    if (block._tableRaw === block.raw) return block._table;
    block._tableRaw = block.raw;
    block._table = parseMarkdownTable(block.raw);
    return block._table;
  }

  getBlockFence(block) {
    if (block._fenceRaw === block.raw) return block._fence;
    block._fenceRaw = block.raw;
    block._fence = parseCodeFence(block.raw);
    return block._fence;
  }

  getBlockMath(block) {
    if (block._mathRaw === block.raw) return block._math;
    block._mathRaw = block.raw;
    block._math = parseMathBlock(block.raw);
    return block._math;
  }

  svgCacheGetOrCompute(cacheKey, computeFn) {
    if (this.svgRenderCache.has(cacheKey)) {
      const hit = this.svgRenderCache.get(cacheKey);
      this.svgRenderCache.delete(cacheKey);
      this.svgRenderCache.set(cacheKey, hit);
      return hit;
    }
    const val = computeFn();
    while (this.svgRenderCache.size >= MAX_SVG_CACHE) {
      const oldest = this.svgRenderCache.keys().next().value;
      if (oldest === undefined) break;
      this.svgRenderCache.delete(oldest);
    }
    this.svgRenderCache.set(cacheKey, val);
    return val;
  }

  getCachedMermaid(source, mdTheme, scale = 1) {
    const themeKey = `${mdTheme.id}|${mdTheme.background}|${mdTheme.surface}|${mdTheme.textView.foreground}|${mdTheme.textView.link}|${mdTheme.border}|${mdTheme.textView.dark ? 1 : 0}`;
    const cacheKey = `m:${scale}:${themeKey}:${source}`;
    return this.svgCacheGetOrCompute(cacheKey, () => {
      const options = { theme: mdTheme, scale };
      if (typeof renderMermaid === "function") {
        try {
          const rendered = renderMermaid(source, options);
          if (rendered != null) return rendered;
        } catch {}
      }
      return renderMermaidSvg(source, options);
    });
  }

  getCachedDisplayMath(latex, mdTheme) {
    const cacheKey = `d:${mdTheme.id}|${mdTheme.textView.foreground}:${latex}`;
    return this.svgCacheGetOrCompute(cacheKey, () =>
      renderMathSvg(latex, { display: true, fontSize: 17, color: mdTheme.textView.foreground })
    );
  }

  getBlockRendered(block, defs, mdTheme) {
    const level = block.headingLevel || 0;
    const mathFontSize = level === 1 ? 22 : level === 2 ? 17.5 : level === 3 ? 15 : 13.5;
    const mathSig = mdTheme ? `${mdTheme.id}|${mdTheme.textView.foreground}|${mathFontSize}|${level > 0 ? 1 : 0}` : "";
    if (
      block._renderedRaw === block.raw &&
      block._renderedDefs === defs &&
      block._renderedRev === this.remoteImageRev &&
      block._renderedFile === this.file &&
      block._renderedMathSig === mathSig
    ) {
      return block._rendered;
    }
    block._renderedRaw = block.raw;
    block._renderedDefs = defs;
    block._renderedRev = this.remoteImageRev;
    block._renderedFile = this.file;
    block._renderedMathSig = mathSig;
    block._rendered = prepareBlockMarkdown(
      block.raw,
      defs,
      this.remoteImages,
      this.file,
      mdTheme
        ? { math: { color: mdTheme.textView.foreground, fontSize: mathFontSize, bold: level > 0 } }
        : null
    );
    return block._rendered;
  }

  close(_cx) {
    this.cancelAutoSave();
    this.cancelLoadingTimer();
    this.cancelMdPump();
    this.flushActiveInlineToDoc();
    if (
      !checking() &&
      this.autoSaveEnabled() &&
      this.file &&
      this.dirty &&
      !this.saving &&
      !this.truncated &&
      (this.root || isAbsolutePath(this.file)) &&
      !detectFileKind(this.file).isImage
    ) {
      const diskPath = resolveDiskPath(this.file, this.root);
      const on = this.activeFileOn();
      Promise.resolve(writeTextFile(diskPath, this.liveText, this.diskText, { on })).catch(() => {});
    }
    this.cancelCreate();
    this.cancelRename();
    this.closeGotoLine();
    this.closeFind();
    this.code?.release();
    this.code = null;
    try { this.mdScrollHandle?.release?.(); } catch {}
    this.mdScrollHandle = null;
    this.releaseInlineEditors();
  }

  rebuildEditor() {
    if (!this.file || this.fileError || this.loadingFile) {
      this.code?.release();
      this.code = null;
      this.editorSig = null;
      return;
    }
    const kind = detectFileKind(this.file);
    const mdMode = this.mdMode();
    if (kind.isImage || (kind.isMarkdown && mdMode === "preview")) {
      this.code?.release();
      this.code = null;
      this.editorSig = null;
      return;
    }

    const readonly = Boolean(this.truncated);
    const softWrap = kind.isMarkdown ? true : this.softWrap();
    const fontFamily = settings()?.font_family;
    const codeTheme = this.activeEditorStyle(kind, theme());
    const sig = editorSignature(kind.language, readonly, softWrap, fontFamily, codeTheme);
    if (this.code && this.editorSig === sig) {
      let reused = true;
      try {
        if (this.code.value() !== this.liveText) {
          this.suppressCodeChange = true;
          try { this.code.set_value(this.liveText); }
          finally { this.suppressCodeChange = false; }
        }
        try { this.code.set_selected_range({ start: 0, end: 0 }); } catch {}
      } catch {
        reused = false;
      }
      if (reused) {
        this.applyPendingLineJump();
        return;
      }
    }

    this.code?.release();
    this.code = null;
    this.editorSig = null;
    const state = EditorState.new({
      language: kind.language,
      readonly,
      folding: false,
      soft_wrap: softWrap,
      value: this.liveText,
      font_family: fontFamily,
      font_size: 12.5,
      colors: codeTheme.colors,
      syntax: codeTheme.syntax,
    });
    state.on("focus", (_event, cx) => {
      if (this.code !== state) return;
      if (this.isEditingInline()) {
        this.commitActiveInlineEdit(cx, false);
        cx.notify();
      }
    });
    state.on("blur", (_event, cx) => {
      if (this.code !== state) return;
      if (this.autoSaveEnabled() && this.dirty && !this.saving && !this.truncated) {
        this.saveFile(cx, { keepEditor: true });
      }
    });
    try {
      state.on("scroll", (_event, cx) => {
        if (this.code !== state) return;
        this.syncSplitScroll("left", cx);
      });
    } catch {}
    if (!readonly) {
      state.on("change", (_event, cx) => {
        if (this.suppressCodeChange || this.code !== state || !this.file) return;
        const prevText = this.liveText;
        this.liveText = state.value();
        this.shiftAnnotationsAfterEdit(prevText, this.liveText);
        this.markDirty(cx);
        if (this.findOpen && this.findQuery) {
          this.recomputeFindMatches(false);
        }
        if (detectFileKind(this.file).isMarkdown) {
          this.applyMarkdownDoc(this.liveText, cx, null, { preserveRenderLimit: true });
        }
        cx.notify();
      });
    }
    try {
      state.on("gutter_click", (event, cx) => {
        if (this.code !== state) return;
        this.handleEditorGutterClick(event, cx);
      });
    } catch {}
    try {
      state.on("annotation_click", (event, cx) => {
        if (this.code !== state) return;
        const id = String(event?.id ?? "");
        if (!id) return;
        const comment = this.reviewDrafts().find((c) => c.id === id);
        if (!comment) return;
        if (
          this.reviewComposer?.editingId === comment.id &&
          String(this.commentInput.value() ?? "").trim() === String(comment.body ?? "").trim()
        ) {
          this.closeReviewComposer(cx);
        } else {
          this.editReviewComment(comment, null, cx);
        }
      });
    } catch {}
    this.code = state;
    this.editorSig = sig;
    this.applyPendingLineJump();
  }

  applyPendingLineJump() {
    if (!this.code || !this.pendingJumpLine || !this.liveText) return;
    const startLine = Number(this.pendingJumpLine) || 0;
    if (startLine <= 0) return;
    const endLine = Number(this.pendingJumpEndLine) || startLine;
    this.pendingJumpLine = null;
    this.pendingJumpEndLine = null;
    try {
      const range = linesToSelectionRange(this.liveText, startLine, endLine);
      this.code.set_selected_range(range);
    } catch {}
  }

  activeFileOn() {
    return this.fileOnOverride !== null && this.fileOnOverride !== undefined ? this.fileOnOverride : this.on;
  }

  hasPendingOpenRequest() {
    let req = null;
    try { req = shared("files.open_request"); } catch {}
    if (!req || typeof req !== "object") return false;
    const seq = Number(req.seq ?? 0);
    return Boolean(seq && seq > this.lastHandledOpenSeq && typeof req.path === "string" && req.path.trim());
  }

  consumeOpenRequest(cx) {
    let req = null;
    try { req = shared("files.open_request"); } catch {}
    if (!req || typeof req !== "object") return;
    const seq = Number(req.seq ?? 0);
    if (!seq || seq <= this.lastHandledOpenSeq) return;
    if (typeof req.path !== "string" || !req.path.trim()) return;
    this.lastHandledOpenSeq = seq;
    this.openExternalRequest(req, cx);
  }

  applyPendingPreviewLineJump(cx) {
    if (!this.file || !this.pendingPreviewJumpLine) return;
    const blocks = this.doc?.blocks ?? [];
    if (!blocks.length) return;
    const startLine = Number(this.pendingPreviewJumpLine) || 0;
    if (startLine <= 0) return;
    const endLine = Math.max(startLine, Number(this.pendingPreviewJumpEndLine) || startLine);
    this.pendingPreviewJumpLine = null;
    this.pendingPreviewJumpEndLine = null;
    this.previewJumpRange = { file: this.file, startLine, endLine };
    const ranges = computeMarkdownBlockRanges(this.doc);
    let targetIdx = ranges.findIndex((r) => r.endLine >= startLine && r.startLine <= endLine);
    if (targetIdx < 0) {
      targetIdx = ranges.findIndex((r) => r.startLine >= startLine);
    }
    if (targetIdx < 0) targetIdx = Math.max(0, blocks.length - 1);
    const minLimit = Math.min(blocks.length, targetIdx + 24);
    if ((this.mdRenderLimit ?? 0) < minLimit) {
      this.mdRenderLimit = minLimit;
      if (this.mdRenderLimit < blocks.length && cx) {
        this.pumpMarkdownBlocks(cx);
      } else if (this.mdRenderLimit >= blocks.length) {
        this.cancelMdPump();
      }
    }
    const targetFile = this.file;
    const scrollToBlock = () => {
      if (this.file !== targetFile || !this.mdScrollHandle) return;
      try { this.mdScrollHandle.scroll_to_item(targetIdx); } catch {}
    };
    scrollToBlock();
    if (cx && !checking()) {
      cx.timer.after(24, () => scrollToBlock());
      cx.timer.after(90, () => scrollToBlock());
    }
    cx?.notify?.();
  }

  openExternalRequest(req, cx) {
    let rawPath = String(req?.path ?? "").trim();
    if (!rawPath) return;
    if (/^(?:file|herdr-file):\/\//i.test(rawPath)) {
      let rest = rawPath.replace(/^(?:file|herdr-file):\/\//i, "");
      if (/^localhost\//i.test(rest)) rest = rest.slice("localhost".length);
      try {
        rest = rest.replace(/(?:%[0-9A-Fa-f]{2})+/g, (seq) => {
          try { return decodeURIComponent(seq); } catch { return seq; }
        });
      } catch {}
      if (/^\/[A-Za-z]:[\\/]/.test(rest)) rest = rest.slice(1);
      rawPath = rest.trim();
      if (!rawPath) return;
    }
    if (/^\/[A-Za-z]:[\\/]/.test(rawPath)) {
      rawPath = rawPath.slice(1);
    }
    const reqOn = req.on ?? null;
    const prevOn = this.activeFileOn() ?? null;
    const sameMachine = (reqOn ?? null) === (this.on ?? null);
    const targetPath = sameMachine ? relativizeToRoot(rawPath, this.root) : rawPath;
    const line = Number(req.line ?? 0) > 0 ? Number(req.line) : null;
    const endLine = Number(req.end_line ?? 0) > 0 ? Number(req.end_line) : line;
    const isMd = detectFileKind(targetPath).isMarkdown;
    this.lastExternalOpenAt = Date.now();
    this.fileOnOverride = sameMachine ? null : reqOn;
    this.pendingJumpLine = line;
    this.pendingJumpEndLine = endLine;
    if (line && isMd) {
      this.pendingPreviewJumpLine = line;
      this.pendingPreviewJumpEndLine = endLine;
      this.previewJumpRange = { file: targetPath, startLine: line, endLine };
    } else {
      this.pendingPreviewJumpLine = null;
      this.pendingPreviewJumpEndLine = null;
      this.previewJumpRange = null;
    }
    if (targetPath === this.file && prevOn === (reqOn ?? null) && !this.fileError && !this.loadingFile) {
      this.themeMenuOpen = false;
      if (cx && this.treeOpen() && !isAbsolutePath(targetPath)) this.expandParents(targetPath, cx);
      if (line) {
        if (isMd && this.mdMode() !== "code") {
          this.applyPendingPreviewLineJump(cx);
        }
        if (this.code) {
          this.applyPendingLineJump();
        } else if (!isMd || this.mdMode() !== "preview") {
          this.rebuildEditor();
        }
      }
      cx?.notify?.();
      return;
    }
    this.show(targetPath, cx);
  }

  targetCreateFolder() {
    if (this.selectedTreePath !== null && this.selectedTreePath !== undefined) {
      return this.selectedTreeDir ? this.selectedTreePath : parentDirOf(this.selectedTreePath);
    }
    if (this.file && !isAbsolutePath(this.file)) {
      return parentDirOf(this.file);
    }
    return "";
  }

  targetRevealInfo() {
    if (this.selectedTreePath) {
      return { relPath: this.selectedTreePath, isDir: Boolean(this.selectedTreeDir) };
    }
    if (this.selectedTreePath === "" && this.selectedTreeDir) {
      return { relPath: "", isDir: true };
    }
    if (this.file) {
      return { relPath: this.file, isDir: false };
    }
    return { relPath: "", isDir: true };
  }

  revealPath(relPath = "") {
    if ((!this.root && !isAbsolutePath(relPath)) || this.on) return;
    const raw = String(relPath ?? "");
    const diskPath = raw ? resolveDiskPath(raw, this.root) : this.root;
    if (!diskPath) return;
    run("files.reveal", { path: diskPath, ...(this.root ? { cwd: this.root } : {}) });
  }

  expandFolderChain(folderPath, cx) {
    const clean = String(folderPath ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (!clean || !this.context) return;
    const parts = clean.split("/").filter(Boolean);
    let prefix = "";
    const context = this.context;
    for (const part of parts) {
      prefix = prefix ? `${prefix}/${part}` : part;
      this.folders.add(prefix);
      if (!this.entries.has(prefix) && !this.pending.has(prefix) && cx) {
        const dirPath = prefix;
        this.pending.add(dirPath);
        cx.spawn(async cx => {
          try { await this.loadFolder(dirPath, context); }
          catch {}
          finally { if (this.context === context) this.pending.delete(dirPath); cx.notify(); }
        });
      }
    }
  }

  hasPendingCreateRequest() {
    let req = null;
    try { req = shared("files.create_request"); } catch {}
    if (!req || typeof req !== "object") return false;
    const seq = Number(req.seq ?? 0);
    return Boolean(seq && seq > this.lastHandledCreateSeq);
  }

  consumeCreateRequest(cx) {
    let req = null;
    try { req = shared("files.create_request"); } catch {}
    if (!req || typeof req !== "object") return;
    const seq = Number(req.seq ?? 0);
    if (!seq || seq <= this.lastHandledCreateSeq) return;
    this.lastHandledCreateSeq = seq;
    this.openCreateRequest(req, cx);
  }

  openCreateRequest(req, cx) {
    const kind = req?.kind === "folder" ? "folder" : "file";
    const reqCwd = req?.cwd ? String(req.cwd) : null;
    if (!this.root && reqCwd) this.root = reqCwd;
    if (!this.root) return;
    let parentRel;
    if (req?.parent !== null && req?.parent !== undefined) {
      const rawParent = String(req.parent).trim();
      const rel = isAbsolutePath(rawParent) ? relativizeToRoot(rawParent, this.root) : rawParent;
      parentRel = isAbsolutePath(rel) ? "" : rel.replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    } else {
      parentRel = this.targetCreateFolder();
    }
    const explicitName = typeof req?.name === "string" ? req.name.trim() : "";
    if (explicitName) {
      this.createEntry(kind, parentRel, explicitName, cx);
      return;
    }
    this.startCreate(kind, parentRel, cx);
  }

  cancelCreate(cx = null) {
    this.createInput?.release();
    this.createInput = null;
    this.creating = null;
    if (cx) cx.notify();
  }

  startCreate(kind, parentRel = this.targetCreateFolder(), cx) {
    if (!this.root || !cx) return;
    const cleanKind = kind === "folder" ? "folder" : "file";
    const cleanParent = String(parentRel ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (this.file && !this.treeOpen()) {
      this.setTreeOpen(true, cx);
    }
    this.createInput?.release();
    this.createInput = null;
    if (cleanParent) {
      this.expandFolderChain(cleanParent, cx);
    }
    const input = InputState.new({
      value: "",
      placeholder: cleanKind === "folder" ? tr("folder-name", "输入文件夹名") : tr("file-name.txt", "输入文件名"),
    });
    this.creating = { kind: cleanKind, parentRel: cleanParent, busy: false, error: null };
    this.createInput = input;
    input.on("change", (_event, cx) => {
      if (this.createInput !== input || !this.creating) return;
      if (this.creating.error) {
        this.creating.error = null;
        cx.notify();
      }
    });
    input.on("submit", (_event, cx) => {
      if (this.createInput !== input) return;
      this.commitCreate(cx);
    });
    input.focus();
    if (!checking()) {
      cx.timer.after(40, () => {
        if (this.createInput === input) input.focus();
      });
    }
    cx.notify();
  }

  commitCreate(cx) {
    if (!this.creating || this.creating.busy || !this.createInput) return;
    const rawName = this.createInput.value();
    this.createEntry(this.creating.kind, this.creating.parentRel, rawName, cx);
  }

  createEntry(kind, parentRel, rawName, cx) {
    if (!this.root) return;
    const cleanKind = kind === "folder" ? "folder" : "file";
    const cleanParent = String(parentRel ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    const cleanName = normalizeCreateInputName(rawName);
    if (!cleanName) {
      if (this.creating) {
        this.creating.error = String(rawName ?? "").trim()
          ? tr("Invalid name", "名称不合法")
          : tr("Name cannot be empty", "名称不能为空");
        this.createInput?.focus?.();
        cx?.notify?.();
      }
      return;
    }
    const relPath = cleanParent ? `${cleanParent}/${cleanName}` : cleanName;
    const directSeg = cleanName.includes("/") ? null : cleanName;
    if (directSeg && (this.entries.get(cleanParent) ?? []).some(e => e.name === directSeg)) {
      const msg = tr("A file or folder with that name already exists", "同名文件或文件夹已存在");
      if (this.creating) {
        this.creating.error = msg;
        this.createInput?.focus?.();
        cx?.notify?.();
      } else {
        notify({ title: tr("Could not create item", "创建失败"), body: msg, level: "error" });
      }
      return;
    }
    const diskPath = formatAbsolutePath(this.root, relPath);
    const context = this.context;
    const on = this.on;
    if (this.creating) {
      this.creating.busy = true;
      this.creating.error = null;
      cx?.notify?.();
    }
    if (checking()) return;
    cx.spawn(async cx => {
      try {
        if (cleanKind === "folder") {
          await createDirectory(diskPath, on);
        } else {
          await writeTextFile(diskPath, "", null, { on });
        }
        if (!this.current(context)) return;
        this.cancelCreate();
        this.expandParents(relPath, cx);
        const reloadParent = parentDirOf(relPath);
        await this.loadFolder(reloadParent, context).catch(() => {});
        if (!this.current(context)) return;
        if (cleanKind === "folder") {
          this.folders.add(relPath);
          if (!this.entries.has(relPath)) this.entries.set(relPath, []);
          this.selectedTreePath = relPath;
          this.selectedTreeDir = true;
          this.refresh(cx);
          cx.notify();
        } else {
          this.selectedTreePath = relPath;
          this.selectedTreeDir = false;
          this.fileOnOverride = null;
          this.show(relPath, cx);
          this.refresh(cx);
        }
      } catch (e) {
        if (!this.current(context)) return;
        const msg = formatCreateError(e);
        if (this.creating) {
          this.creating.busy = false;
          this.creating.error = msg;
          this.createInput?.focus?.();
          cx.notify();
        } else {
          notify({ title: tr("Could not create item", "创建失败"), body: msg, level: "error" });
        }
      }
    });
  }

  hasPendingRenameRequest() {
    let req = null;
    try { req = shared("files.rename_request"); } catch {}
    if (!req || typeof req !== "object") return false;
    const seq = Number(req.seq ?? 0);
    return Boolean(seq && seq > this.lastHandledRenameSeq);
  }

  consumeRenameRequest(cx) {
    let req = null;
    try { req = shared("files.rename_request"); } catch {}
    if (!req || typeof req !== "object") return;
    const seq = Number(req.seq ?? 0);
    if (!seq || seq <= this.lastHandledRenameSeq) return;
    this.lastHandledRenameSeq = seq;
    this.openRenameRequest(req, cx);
  }

  cycleRenameSelection() {
    if (!this.renaming || !this.renameInput) return;
    const val = String(this.renameInput.value?.() ?? "");
    const dot = !this.renaming.isDir ? val.lastIndexOf(".") : -1;
    const stemEnd = dot > 0 ? dot : val.length;
    let nextEnd = stemEnd;
    try {
      const sel = this.renameInput.selected_range?.();
      if (sel && sel.start === 0 && sel.end === stemEnd && stemEnd < val.length) {
        nextEnd = val.length;
      }
      this.renameInput.focus();
      this.renameInput.set_selected_range({ start: 0, end: nextEnd });
    } catch {}
  }

  openRenameRequest(req, cx) {
    const reqCwd = req?.cwd ? String(req.cwd) : null;
    if (!this.root && reqCwd) this.root = reqCwd;
    if (!this.root) return;
    const rawPath = String(req?.path ?? "").trim();
    if (!rawPath && this.renaming && this.renameInput) {
      this.cycleRenameSelection();
      cx?.notify?.();
      return;
    }
    if (!rawPath && this.creating) return;
    const targetRel = rawPath
      ? (isAbsolutePath(rawPath) ? relativizeToRoot(rawPath, this.root) : rawPath).replace(/\\/g, "/").replace(/^\/+|\/+$/g, "")
      : (this.selectedTreePath || (this.file && !isAbsolutePath(this.file) ? this.file : ""));
    if (!targetRel || isAbsolutePath(targetRel)) return;
    const explicitName = typeof req?.name === "string" ? req.name.trim() : "";
    if (explicitName) {
      this.renameEntry(targetRel, explicitName, cx);
      return;
    }
    const parent = parentDirOf(targetRel);
    const leaf = targetRel.split("/").pop() ?? targetRel;
    const entry = (this.entries.get(parent) ?? []).find(e => e.name === leaf);
    const isDir = Boolean(entry?.dir ?? (this.selectedTreePath === targetRel && this.selectedTreeDir));
    this.selectedTreePath = targetRel;
    this.selectedTreeDir = isDir;
    this.startRename(targetRel, isDir, cx);
  }

  cancelRename(cx = null, restoreTreeFocus = false) {
    this.renameInput?.release();
    this.renameInput = null;
    this.renaming = null;
    if (restoreTreeFocus && !checking()) {
      try { this.treeHandle.focus(); } catch {}
    }
    if (cx) cx.notify();
  }

  startRename(relPath, isDir = false, cx) {
    const cleanRel = String(relPath ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (!this.root || !cleanRel || !cx) return;
    if (this.file && !this.treeOpen()) this.setTreeOpen(true, cx);
    this.cancelCreate();
    this.renameInput?.release();
    this.renameInput = null;
    const parentRel = parentDirOf(cleanRel);
    const oldName = cleanRel.split("/").pop() ?? cleanRel;
    this.selectedTreePath = cleanRel;
    this.selectedTreeDir = Boolean(isDir);
    if (parentRel) this.expandFolderChain(parentRel, cx);
    const input = InputState.new({
      value: oldName,
      placeholder: tr("New name", "输入新名称"),
    });
    const dot = !isDir ? oldName.lastIndexOf(".") : -1;
    const selEnd = dot > 0 ? dot : oldName.length;
    this.renaming = { path: cleanRel, isDir: Boolean(isDir), parentRel, oldName, busy: false, error: null };
    this.renameInput = input;
    input.on("change", (_event, cx) => {
      if (this.renameInput !== input || !this.renaming) return;
      if (this.renaming.error) {
        this.renaming.error = null;
        cx.notify();
      }
    });
    input.on("submit", (_event, cx) => {
      if (this.renameInput !== input) return;
      this.commitRename(cx);
    });
    input.focus();
    try { input.set_selected_range({ start: 0, end: selEnd }); } catch {}
    if (!checking()) {
      cx.timer.after(40, () => {
        if (this.renameInput === input) {
          input.focus();
          if (input.value() === oldName) {
            try { input.set_selected_range({ start: 0, end: selEnd }); } catch {}
          }
        }
      });
    }
    cx.notify();
  }

  commitRename(cx) {
    if (!this.renaming || this.renaming.busy || !this.renameInput) return;
    this.renameEntry(this.renaming.path, this.renameInput.value(), cx);
  }

  renameEntry(oldRelRaw, rawNewName, cx) {
    if (!this.root) return;
    const oldRel = String(oldRelRaw ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (!oldRel) return;
    const parentRel = parentDirOf(oldRel);
    const oldName = oldRel.split("/").pop() ?? oldRel;
    const cleanNew = normalizeCreateInputName(rawNewName);
    if (!cleanNew) {
      if (this.renaming) {
        this.renaming.error = String(rawNewName ?? "").trim()
          ? tr("Invalid name", "名称不合法")
          : tr("Name cannot be empty", "名称不能为空");
        this.renameInput?.focus?.();
        cx?.notify?.();
      }
      return;
    }
    const newRel = parentRel ? `${parentRel}/${cleanNew}` : cleanNew;
    if (newRel === oldRel) {
      this.cancelRename(cx);
      return;
    }
    if (newRel.startsWith(`${oldRel}/`)) {
      const msg = tr("Cannot move a folder into itself", "不能将文件夹移动到自身内部");
      if (this.renaming) {
        this.renaming.error = msg;
        this.renameInput?.focus?.();
        cx?.notify?.();
      }
      return;
    }
    const directSeg = cleanNew.includes("/") ? null : cleanNew;
    if (directSeg && (this.entries.get(parentRel) ?? []).some(e => e.name === directSeg)) {
      const msg = tr("A file or folder with that name already exists", "同名文件或文件夹已存在");
      if (this.renaming) {
        this.renaming.error = msg;
        this.renameInput?.focus?.();
        cx?.notify?.();
      } else {
        notify({ title: tr("Could not rename", "重命名失败"), body: msg, level: "error" });
      }
      return;
    }
    const oldDiskPath = formatAbsolutePath(this.root, oldRel);
    const newDiskPath = formatAbsolutePath(this.root, newRel);
    const context = this.context;
    const on = this.on;
    if (this.renaming) {
      this.renaming.busy = true;
      this.renaming.error = null;
      cx?.notify?.();
    }
    if (checking()) return;
    const wasOpenAffected = Boolean(this.file && (this.file === oldRel || this.file.startsWith(`${oldRel}/`)));
    const nextOpenFile = wasOpenAffected
      ? (this.file === oldRel ? newRel : `${newRel}${this.file.slice(oldRel.length)}`)
      : this.file;
    cx.spawn(async cx => {
      try {
        await renamePathOnDisk(oldDiskPath, newDiskPath, on);
        if (!this.current(context)) return;
        this.cancelRename(null, true);
        // Rebase expanded folders and cache entries.
        const nextFolders = new Set();
        for (const f of this.folders) {
          if (f === oldRel || f.startsWith(`${oldRel}/`)) {
            nextFolders.add(`${newRel}${f.slice(oldRel.length)}`);
          } else {
            nextFolders.add(f);
          }
        }
        this.folders = nextFolders;
        const prefixOld = `${this.activeFileOn() ?? ""}\0${resolveDiskPath(oldRel, this.root)}`;
        for (const ck of [...this.fileCache.keys()]) {
          if (ck === prefixOld || ck.startsWith(`${prefixOld}/`)) {
            this.fileCache.delete(ck);
          }
        }
        if (this.selectedTreePath === oldRel || this.selectedTreePath?.startsWith(`${oldRel}/`)) {
          this.selectedTreePath = `${newRel}${this.selectedTreePath.slice(oldRel.length)}`;
        }
        if (wasOpenAffected) {
          const prevKind = detectFileKind(this.file);
          const nextKind = detectFileKind(nextOpenFile);
          this.file = nextOpenFile;
          this.selectedFile = nextOpenFile;
          if (prevKind.language !== nextKind.language || prevKind.isMarkdown !== nextKind.isMarkdown) {
            this.editorSig = null;
            if (nextKind.isMarkdown) this.doc = parseMarkdownBlocks(this.liveText);
            this.rebuildEditor();
          }
        }
        this.expandParents(newRel, cx);
        await this.loadFolder(parentRel, context).catch(() => {});
        const newParent = parentDirOf(newRel);
        if (newParent !== parentRel) {
          await this.loadFolder(newParent, context).catch(() => {});
        }
        if (!this.current(context)) return;
        this.refresh(cx);
        cx.notify();
      } catch (e) {
        if (!this.current(context)) return;
        const msg = formatCreateError(e);
        if (this.renaming) {
          this.renaming.busy = false;
          this.renaming.error = msg;
          this.renameInput?.focus?.();
          cx.notify();
        } else {
          notify({ title: tr("Could not rename", "重命名失败"), body: msg, level: "error" });
        }
      }
    });
  }

  hasPendingDeleteRequest() {
    let req = null;
    try { req = shared("files.delete_request"); } catch {}
    if (!req || typeof req !== "object") return false;
    const seq = Number(req.seq ?? 0);
    return Boolean(seq && seq > this.lastHandledDeleteSeq && typeof req.path === "string" && req.path.trim());
  }

  consumeDeleteRequest(cx) {
    let req = null;
    try { req = shared("files.delete_request"); } catch {}
    if (!req || typeof req !== "object") return;
    const seq = Number(req.seq ?? 0);
    if (!seq || seq <= this.lastHandledDeleteSeq) return;
    if (typeof req.path !== "string" || !req.path.trim()) return;
    this.lastHandledDeleteSeq = seq;
    this.openDeleteRequest(req, cx);
  }

  openDeleteRequest(req, cx) {
    const reqCwd = req?.cwd ? String(req.cwd) : null;
    if (!this.root && reqCwd) this.root = reqCwd;
    if (!this.root) return;
    const rawPath = String(req?.path ?? "").trim();
    if (!rawPath) return;
    const rel = (isAbsolutePath(rawPath) ? relativizeToRoot(rawPath, this.root) : rawPath)
      .replace(/\\/g, "/")
      .replace(/^\/+|\/+$/g, "");
    if (!rel || isAbsolutePath(rel)) return;
    this.deleteEntry(rel, cx);
  }

  confirmDeletePath(relPath, isDir = false) {
    const cleanRel = String(relPath ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (!this.root || !cleanRel) return;
    const baseName = cleanRel.split("/").pop() ?? cleanRel;
    const hasUnsaved = Boolean(
      this.dirty &&
      this.file &&
      (this.file === cleanRel || this.file.startsWith(`${cleanRel}/`)),
    );
    const title = isDir
      ? tr(`Delete folder "${baseName}"?`, `删除文件夹「${baseName}」？`)
      : tr(`Delete file "${baseName}"?`, `删除文件「${baseName}」？`);
    const detail = isDir
      ? tr(
          `This will permanently delete the folder and all of its contents. This cannot be undone:\n${cleanRel}${hasUnsaved ? "\n\nWarning: Contains unsaved changes." : ""}`,
          `将永久删除该文件夹及其中的所有内容，此操作无法撤销：\n${cleanRel}${hasUnsaved ? "\n\n注意：包含尚未保存的修改。" : ""}`,
        )
      : tr(
          `This will permanently delete the file. This cannot be undone:\n${cleanRel}${hasUnsaved ? "\n\nWarning: This file has unsaved changes." : ""}`,
          `将永久删除该文件，此操作无法撤销：\n${cleanRel}${hasUnsaved ? "\n\n注意：该文件有尚未保存的修改。" : ""}`,
        );
    openOverlay({
      mod: "confirm",
      kind: "dialog",
      width: 440,
      props: {
        title,
        detail,
        confirmLabel: tr("Delete", "确认删除"),
        confirmDanger: true,
        command: {
          name: "files.delete",
          args: {
            path: cleanRel,
            dir: Boolean(isDir),
            confirmed: true,
            ...(this.on ? { on: this.on } : {}),
            ...(this.root ? { cwd: this.root } : {}),
          },
        },
      },
    });
  }

  deleteEntry(relPathRaw, cx) {
    if (!this.root) return;
    const cleanRel = String(relPathRaw ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (!cleanRel || cleanRel === "." || cleanRel === ".." || isAbsolutePath(cleanRel)) return;
    const diskPath = formatAbsolutePath(this.root, cleanRel);
    if (!diskPath || normalizePathSlashes(diskPath) === normalizePathSlashes(this.root)) return;
    const context = this.context;
    const on = this.on;
    if (checking()) return;
    cx.spawn(async cx => {
      try {
        await deletePathOnDisk(diskPath, on);
        if (!this.current(context)) return;
        for (const f of [...this.folders]) {
          if (f === cleanRel || f.startsWith(`${cleanRel}/`)) {
            this.folders.delete(f);
            this.entries.delete(f);
          }
        }
        const prefixDisk = `${this.activeFileOn() ?? ""}\0${resolveDiskPath(cleanRel, this.root)}`;
        for (const ck of [...this.fileCache.keys()]) {
          if (ck === prefixDisk || ck.startsWith(`${prefixDisk}/`)) {
            this.fileCache.delete(ck);
          }
        }
        if (this.file && (this.file === cleanRel || this.file.startsWith(`${cleanRel}/`))) {
          this.show(null);
        }
        const parentRel = parentDirOf(cleanRel);
        if (this.selectedTreePath === cleanRel || this.selectedTreePath?.startsWith(`${cleanRel}/`)) {
          this.selectedTreePath = parentRel || null;
          this.selectedTreeDir = Boolean(parentRel);
        }
        if (this.renaming && (this.renaming.path === cleanRel || this.renaming.path.startsWith(`${cleanRel}/`))) {
          this.cancelRename();
        }
        await this.loadFolder(parentRel, context).catch(() => {});
        if (!this.current(context)) return;
        this.refresh(cx);
        cx.notify();
      } catch (e) {
        notify({ title: tr("Could not delete item", "删除失败"), body: String(e?.message ?? e), level: "error" });
      }
    });
  }

  visibleTreeEntries(prefix = "", out = []) {
    if (out.length >= TOTAL) return out;
    for (const entry of this.entries.get(prefix) ?? []) {
      const path = prefix ? `${prefix}/${entry.name}` : entry.name;
      out.push({ path, dir: Boolean(entry.dir), parent: prefix, name: entry.name });
      if (entry.dir && this.folders.has(path)) {
        this.visibleTreeEntries(path, out);
      }
    }
    return out;
  }

  stepTreeSelection(delta, cx) {
    const items = this.visibleTreeEntries();
    if (!items.length) return;
    const curPath = this.selectedTreePath || (!this.selectedTreeDir ? this.file : null);
    let idx = curPath ? items.findIndex(it => it.path === curPath) : -1;
    if (idx < 0) idx = delta > 0 ? 0 : items.length - 1;
    else idx = Math.max(0, Math.min(items.length - 1, idx + delta));
    const next = items[idx];
    if (!next) return;
    this.selectedTreePath = next.path;
    this.selectedTreeDir = next.dir;
    cx.notify();
  }

  treeLeft(cx) {
    const cur = this.selectedTreePath;
    if (!cur) return;
    if (this.selectedTreeDir && this.folders.has(cur)) {
      this.toggle(cur, cx);
      return;
    }
    const parent = parentDirOf(cur);
    if (parent) {
      this.selectedTreePath = parent;
      this.selectedTreeDir = true;
      cx.notify();
    }
  }

  treeRight(cx) {
    const cur = this.selectedTreePath;
    if (!cur) {
      this.stepTreeSelection(1, cx);
      return;
    }
    if (this.selectedTreeDir) {
      if (!this.folders.has(cur)) {
        this.toggle(cur, cx);
        return;
      }
      const children = this.entries.get(cur) ?? [];
      if (children.length > 0) {
        const first = children[0];
        this.selectedTreePath = `${cur}/${first.name}`;
        this.selectedTreeDir = Boolean(first.dir);
        cx.notify();
      }
      return;
    }
    this.fileOnOverride = null;
    this.show(cur, cx);
  }

  treeActivate(cx) {
    const cur = this.selectedTreePath;
    if (!cur) return;
    if (this.selectedTreeDir) {
      this.toggle(cur, cx);
    } else {
      this.fileOnOverride = null;
      this.show(cur, cx);
      if (this.code) {
        try { this.code.focus(); } catch {}
      }
    }
  }

  renameSelected(cx) {
    if (this.renaming && this.renameInput) {
      this.cycleRenameSelection();
      cx?.notify?.();
      return;
    }
    if (this.creating) return;
    const target = this.selectedTreePath || (this.file && !isAbsolutePath(this.file) ? this.file : "");
    if (!target) return;
    const isDir = this.selectedTreePath === target ? Boolean(this.selectedTreeDir) : false;
    this.startRename(target, isDir, cx);
  }

  deleteSelected() {
    if (!this.selectedTreePath) return;
    this.confirmDeletePath(this.selectedTreePath, this.selectedTreeDir);
  }

  openFind(replaceMode = false, cx) {
    if (!this.file || this.fileError || this.loadingFile || detectFileKind(this.file).isImage) return;
    this.closeGotoLine();
    if (detectFileKind(this.file).isMarkdown && this.mdMode() === "preview") {
      this.setMdMode("code", cx);
    }
    let initialQuery = this.findQuery;
    if (this.code) {
      try {
        const sel = this.code.selected_range();
        if (sel && sel.end > sel.start && sel.end - sel.start <= 200) {
          const picked = this.liveText.slice(sel.start, sel.end);
          if (picked && !picked.includes("\n")) initialQuery = picked;
        }
      } catch {}
    }
    this.findOpen = true;
    this.replaceOpen = Boolean(replaceMode && !this.truncated);
    this.findQuery = initialQuery;
    if (!this.findInput) {
      const input = InputState.new({
        value: initialQuery,
        placeholder: tr("Find", "查找"),
      });
      this.findInput = input;
      input.on("change", (_e, cx) => {
        if (this.findInput !== input) return;
        this.findQuery = input.value();
        this.recomputeFindMatches(true);
        cx.notify();
      });
      input.on("submit", (e, cx) => {
        if (this.findInput !== input) return;
        this.stepFindMatch(e?.shift ? -1 : 1, cx);
      });
    } else if (initialQuery && this.findInput.value() !== initialQuery) {
      this.findInput.set_value(initialQuery);
    }
    if (this.replaceOpen && !this.replaceInput) {
      const rep = InputState.new({
        value: "",
        placeholder: tr("Replace", "替换为"),
      });
      this.replaceInput = rep;
      rep.on("submit", (_e, cx) => {
        if (this.replaceInput !== rep) return;
        this.replaceCurrentMatch(cx);
      });
    }
    if (initialQuery) {
      try { this.findInput.set_selected_range({ start: 0, end: initialQuery.length }); } catch {}
    }
    this.recomputeFindMatches(true);
    this.findInput.focus();
    cx.notify();
  }

  closeFind(cx = null) {
    const wasOpen = this.findOpen;
    this.findOpen = false;
    this.replaceOpen = false;
    this.findMatches = [];
    this.findMatchIndex = -1;
    this.findInput?.release();
    this.findInput = null;
    this.replaceInput?.release();
    this.replaceInput = null;
    if (wasOpen && cx) {
      try { this.code?.focus(); } catch {}
      cx.notify();
    }
  }

  recomputeFindMatches(selectNearest = false) {
    this.findMatches = findAllMatches(this.liveText, this.findQuery, this.findCaseSensitive);
    if (!this.findMatches.length) {
      this.findMatchIndex = -1;
      return;
    }
    if (selectNearest && this.code) {
      let cursor = 0;
      try { cursor = this.code.selected_range()?.start ?? 0; } catch {}
      const idx = this.findMatches.findIndex(m => m.start >= cursor);
      this.findMatchIndex = idx >= 0 ? idx : 0;
      const m = this.findMatches[this.findMatchIndex];
      try { this.code.set_selected_range({ start: m.start, end: m.end }); } catch {}
    } else if (this.findMatchIndex < 0 || this.findMatchIndex >= this.findMatches.length) {
      this.findMatchIndex = 0;
    }
  }

  stepFindMatch(delta, cx) {
    if (!this.findMatches.length) {
      this.recomputeFindMatches(true);
      cx.notify();
      return;
    }
    const len = this.findMatches.length;
    const cur = this.findMatchIndex < 0 ? 0 : this.findMatchIndex;
    this.findMatchIndex = (cur + delta + len) % len;
    const m = this.findMatches[this.findMatchIndex];
    if (m && this.code) {
      try { this.code.set_selected_range({ start: m.start, end: m.end }); } catch {}
    }
    cx.notify();
  }

  replaceCurrentMatch(cx) {
    if (!this.code || this.truncated || !this.findMatches.length) return;
    if (this.findMatchIndex < 0 || this.findMatchIndex >= this.findMatches.length) {
      this.findMatchIndex = 0;
    }
    const m = this.findMatches[this.findMatchIndex];
    if (!m) return;
    const replacement = String(this.replaceInput?.value?.() ?? "");
    try {
      this.code.set_selected_range({ start: m.start, end: m.end });
      this.code.replace(replacement);
    } catch {}
    this.recomputeFindMatches(true);
    cx.notify();
  }

  replaceAllMatches(cx) {
    if (!this.code || this.truncated || !this.findQuery) return;
    const matches = findAllMatches(this.liveText, this.findQuery, this.findCaseSensitive);
    if (!matches.length) return;
    const replacement = String(this.replaceInput?.value?.() ?? "");
    let out = "";
    let last = 0;
    for (const m of matches) {
      out += this.liveText.slice(last, m.start) + replacement;
      last = m.end;
    }
    out += this.liveText.slice(last);
    try {
      this.code.set_selected_range({ start: 0, end: this.liveText.length });
      this.code.replace(out);
    } catch {}
    this.recomputeFindMatches(false);
    cx.notify();
  }

  openGotoLine(cx) {
    if (!this.file || this.fileError || this.loadingFile || detectFileKind(this.file).isImage) return;
    this.closeFind();
    if (detectFileKind(this.file).isMarkdown && this.mdMode() === "preview") {
      this.setMdMode("code", cx);
    }
    this.gotoOpen = true;
    const totalLines = Math.max(1, this.liveText ? this.liveText.split("\n").length : 1);
    if (!this.gotoInput) {
      const input = InputState.new({
        value: "",
        placeholder: tr(`Line (1–${totalLines}) or line:col`, `输入行号 (1–${totalLines}) 或 行:列`),
      });
      this.gotoInput = input;
      input.on("submit", (_e, cx) => {
        if (this.gotoInput !== input) return;
        this.commitGotoLine(cx);
      });
    } else {
      this.gotoInput.set_value("");
    }
    this.gotoInput.focus();
    cx.notify();
  }

  closeGotoLine(cx = null) {
    const wasOpen = this.gotoOpen;
    this.gotoOpen = false;
    this.gotoInput?.release();
    this.gotoInput = null;
    if (wasOpen && cx) {
      try { this.code?.focus(); } catch {}
      cx.notify();
    }
  }

  commitGotoLine(cx) {
    if (!this.gotoInput) return;
    const raw = String(this.gotoInput.value() ?? "").trim();
    if (!raw) {
      this.closeGotoLine(cx);
      return;
    }
    const [lStr, cStr] = raw.split(":");
    const line = Math.max(1, Number(lStr) || 1);
    const col = Math.max(1, Number(cStr) || 1);
    const offset = lineColToOffset(this.liveText, line, col);
    this.closeGotoLine();
    if (this.code) {
      try {
        this.code.set_selected_range({ start: offset, end: offset });
        this.code.focus();
      } catch {}
    }
    cx.notify();
  }

  cursorLocationInfo() {
    if (!this.code) return null;
    try {
      const sel = this.code.selected_range();
      if (!sel) return null;
      const start = Math.max(0, Number(sel.start) || 0);
      const end = Math.max(start, Number(sel.end) || start);
      const pos = offsetToLineCol(this.liveText, end);
      const selChars = end > start ? end - start : 0;
      const selLines = selChars > 0 ? this.liveText.slice(start, end).split("\n").length : 0;
      return { line: pos.line, col: pos.col, selChars, selLines };
    } catch {
      return null;
    }
  }

  setBlockCursor(state, text, placement = "end") {
    const pos = placement === "start" ? 0 : String(text ?? "").length;
    try { state.set_selected_range({ start: pos, end: pos }); } catch {}
    state.focus();
  }

  startBlockEdit(index, cx, placement = "end") {
    if (!this.file || this.fileError || this.loadingFile || this.truncated) return;
    if (this.editingBlock === index && this.editingMode === "block" && this.blockEditor) {
      this.blockEditor.focus();
      return;
    }
    this.commitActiveInlineEdit(cx, false);
    const block = this.doc?.blocks?.[index];
    if (!block) return;

    try { this.sansFont = cx.theme()?.typography?.sans ?? this.sansFont; } catch {}
    const mdTheme = resolveMdTheme(this.mdThemeId(), theme());
    const typo = blockTypography(block, this.sansFont, settings()?.font_family);
    const state = EditorState.new({
      language: "md",
      readonly: false,
      line_numbers: false,
      folding: false,
      soft_wrap: true,
      value: block.raw,
      font_family: typo.fontFamily ?? settings()?.font_family,
      font_size: typo.fontSize,
      colors: blockEditorColors(mdTheme),
      syntax: mdTheme.textView.syntax,
    });
    this.editingBlock = index;
    this.editingMode = "block";
    this.editingCodeFence = null;
    this.blockEditor = state;
    this.blockEditorCols = typo.wrapCols;
    this.blockEditorRows = estimateEditorRows(block.raw, typo.wrapCols);
    if (index >= (this.mdRenderLimit ?? 0)) this.mdRenderLimit = index + 16;
    state.on("change", (_event, cx) => {
      if (this.blockEditor !== state || this.editingBlock !== index || this.editingMode !== "block") return;
      const target = this.doc?.blocks?.[index];
      if (!target) return;
      const value = state.value();
      target.raw = value;
      target.headingLevel = detectHeadingLevel(value);
      this.blockEditorRows = estimateEditorRows(value, typo.wrapCols);
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.markDirty(cx);
      cx.notify();
    });
    this.setBlockCursor(state, block.raw, placement);
    cx.notify();
  }

  startCodeBlockEdit(index, cx, placement = "end") {
    if (!this.file || this.fileError || this.loadingFile || this.truncated) return;
    if (this.editingBlock === index && this.editingMode === "code" && this.blockEditor) {
      this.blockEditor.focus();
      return;
    }
    const block = this.doc?.blocks?.[index];
    if (!block) return;
    const fence = parseCodeFence(block.raw);
    if (!fence) {
      this.startBlockEdit(index, cx, placement);
      return;
    }
    this.commitActiveInlineEdit(cx, false);
    const freshBlock = this.doc?.blocks?.[index] ?? block;
    const freshFence = parseCodeFence(freshBlock.raw) ?? fence;
    const mdTheme = resolveMdTheme(this.mdThemeId(), theme());
    const codeTheme = this.activeEditorStyle(detectFileKind(this.file), theme());
    const state = EditorState.new({
      language: resolveFenceLanguage(freshFence.lang),
      readonly: false,
      line_numbers: false,
      folding: false,
      soft_wrap: true,
      value: freshFence.body,
      font_family: settings()?.font_family,
      font_size: 12.5,
      colors: codeBlockEditorColors(mdTheme),
      syntax: codeTheme.syntax,
    });
    this.editingBlock = index;
    this.editingMode = "code";
    this.editingCodeFence = freshFence;
    this.blockEditor = state;
    this.blockEditorCols = 64;
    this.blockEditorRows = estimateEditorRows(freshFence.body, 64);
    if (index >= (this.mdRenderLimit ?? 0)) this.mdRenderLimit = index + 16;
    state.on("change", (_event, cx) => {
      if (this.blockEditor !== state || this.editingBlock !== index || this.editingMode !== "code") return;
      const target = this.doc?.blocks?.[index];
      if (!target) return;
      const nextBody = state.value();
      target.raw = serializeCodeFence(freshFence, nextBody);
      this.blockEditorRows = estimateEditorRows(nextBody, 64);
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.markDirty(cx);
      cx.notify();
    });
    this.setBlockCursor(state, freshFence.body, placement);
    cx.notify();
  }

  startCodeLangEdit(index, cx) {
    if (!this.file || this.fileError || this.loadingFile || this.truncated) return;
    if (this.editingCodeLang?.blockIndex === index && this.codeLangInput) {
      this.codeLangInput.focus();
      return;
    }
    const block = this.doc?.blocks?.[index];
    if (!block) return;
    const fence = parseCodeFence(block.raw);
    if (!fence) return;
    this.commitActiveInlineEdit(cx, false);
    const input = InputState.new({ value: fence.lang, placeholder: "plain" });
    this.editingCodeLang = { blockIndex: index, fence };
    this.codeLangInput = input;
    input.on("change", (_event, cx) => {
      if (this.codeLangInput !== input || this.editingCodeLang?.blockIndex !== index) return;
      const target = this.doc?.blocks?.[index];
      if (!target) return;
      const nextLang = input.value();
      target.raw = serializeCodeFence(fence, fence.body, nextLang);
      target.lang = nextLang.trim();
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.markDirty(cx);
      cx.notify();
    });
    input.on("submit", (_event, cx) => this.commitCodeLangEdit(cx));
    try { input.set_selected_range({ start: 0, end: fence.lang.length }); } catch {}
    input.focus();
    cx.notify();
  }

  commitCodeLangEdit(cx, notifyView = true) {
    if (!this.editingCodeLang && !this.codeLangInput) return;
    const { blockIndex, fence } = this.editingCodeLang ?? {};
    if (this.codeLangInput && blockIndex !== undefined && this.doc?.blocks?.[blockIndex]) {
      const nextLang = this.codeLangInput.value();
      this.doc.blocks[blockIndex].raw = serializeCodeFence(fence, fence.body, nextLang);
    }
    this.codeLangInput?.release();
    this.codeLangInput = null;
    this.editingCodeLang = null;
    this.liveText = serializeMarkdownBlocks(this.doc);
    this.syncCodeFromLiveText();
    this.markDirty(cx);
    this.doc = parseMarkdownBlocks(this.liveText);
    if (notifyView) cx.notify();
  }

  startNewBlockEdit(cx) {
    if (!this.file || this.fileError || this.loadingFile || this.truncated) return;
    this.commitActiveInlineEdit(cx, false);
    const blocks = this.doc?.blocks ?? [];
    if (blocks.length === 0) {
      this.doc = { leading: this.doc?.leading ?? "", blocks: [{ raw: "", gapAfter: "", kind: "paragraph", lang: "", headingLevel: 0, tasks: [] }], defs: "" };
    } else {
      const last = blocks[blocks.length - 1];
      if (!last.gapAfter) last.gapAfter = "\n\n";
      else if (last.gapAfter === "\n") last.gapAfter = "\n\n";
      else if (last.gapAfter === "\r\n") last.gapAfter = "\r\n\r\n";
      blocks.push({ raw: "", gapAfter: "\n", kind: "paragraph", lang: "", headingLevel: 0, tasks: [] });
    }
    this.liveText = serializeMarkdownBlocks(this.doc);
    this.markDirty(cx);
    this.startBlockEdit(this.doc.blocks.length - 1, cx);
  }

  commitBlockEdit(cx, notifyView = true) {
    if (this.editingBlock === null && !this.blockEditor) return;
    const editedIdx = this.editingBlock;
    const wasCode = this.editingMode === "code";
    const fence = this.editingCodeFence;
    const prevCount = this.doc?.blocks?.length ?? 0;
    if (this.blockEditor && editedIdx !== null && this.doc?.blocks?.[editedIdx]) {
      const val = this.blockEditor.value();
      this.doc.blocks[editedIdx].raw = wasCode && fence ? serializeCodeFence(fence, val) : val;
    }
    this.blockEditor?.release();
    this.blockEditor = null;
    this.editingBlock = null;
    this.editingMode = null;
    this.editingCodeFence = null;
    if (!wasCode && editedIdx !== null && this.doc?.blocks?.[editedIdx]?.raw === "" && this.doc.blocks.length > 1) {
      this.doc.blocks.splice(editedIdx, 1);
      if (editedIdx === this.doc.blocks.length && this.doc.blocks.length > 0 && !this.doc.blocks[this.doc.blocks.length - 1].gapAfter) {
        this.doc.blocks[this.doc.blocks.length - 1].gapAfter = "\n";
      }
    }
    this.liveText = serializeMarkdownBlocks(this.doc);
    this.syncCodeFromLiveText();
    this.markDirty(cx);
    this.doc = parseMarkdownBlocks(this.liveText);
    const nextCount = this.doc?.blocks?.length ?? 0;
    const delta = nextCount - prevCount;
    if (this.blockPress && editedIdx !== null && this.blockPress.index > editedIdx) {
      this.blockPress.index += delta;
    }
    if (this.codeBlockPress && editedIdx !== null && this.codeBlockPress.index > editedIdx) {
      this.codeBlockPress.index += delta;
    }
    this.committedOut = editedIdx !== null ? { editedIdx, delta } : null;
    if (this.on) this.prefetchRemoteImages(cx);
    if (notifyView) cx.notify();
  }

  startTableCellEdit(blockIndex, row, col, cx) {
    if (!this.file || this.fileError || this.loadingFile || this.truncated) return;
    if (
      this.editingCell?.blockIndex === blockIndex &&
      this.editingCell.row === row &&
      this.editingCell.col === col &&
      this.cellInput
    ) {
      this.cellInput.focus();
      return;
    }
    this.commitActiveInlineEdit(cx, false);
    const block = this.doc?.blocks?.[blockIndex];
    if (!block) return;
    const table = parseMarkdownTable(block.raw);
    if (!table) {
      this.startBlockEdit(blockIndex, cx);
      return;
    }
    const maxRow = table.rows.length - 1;
    const clampedRow = Math.max(-1, Math.min(maxRow, row));
    const clampedCol = Math.max(0, Math.min(table.headers.length - 1, col));
    const val = clampedRow < 0 ? (table.headers[clampedCol] ?? "") : (table.rows[clampedRow]?.[clampedCol] ?? "");
    const input = InputState.new({ value: val });
    this.editingCell = { blockIndex, row: clampedRow, col: clampedCol, table };
    this.cellInput = input;
    if (blockIndex >= (this.mdRenderLimit ?? 0)) this.mdRenderLimit = blockIndex + 16;
    input.on("change", (_event, cx) => {
      if (this.cellInput !== input || this.editingCell?.blockIndex !== blockIndex) return;
      const target = this.doc?.blocks?.[blockIndex];
      if (!target) return;
      const nextVal = input.value();
      if (clampedRow < 0) table.headers[clampedCol] = nextVal;
      else if (table.rows[clampedRow]) table.rows[clampedRow][clampedCol] = nextVal;
      target.raw = serializeMarkdownTable(table);
      this.liveText = serializeMarkdownBlocks(this.doc);
      this.markDirty(cx);
      cx.notify();
    });
    try { input.set_selected_range({ start: val.length, end: val.length }); } catch {}
    input.focus();
    cx.notify();
  }

  commitTableCellEdit(cx, notifyView = true) {
    if (!this.editingCell && !this.cellInput) return;
    const { blockIndex, row, col, table } = this.editingCell ?? {};
    if (this.cellInput && blockIndex !== undefined && table && this.doc?.blocks?.[blockIndex]) {
      const val = this.cellInput.value();
      if (row < 0) table.headers[col] = val;
      else if (table.rows[row]) table.rows[row][col] = val;
      this.doc.blocks[blockIndex].raw = serializeMarkdownTable(table);
    }
    this.cellInput?.release();
    this.cellInput = null;
    this.editingCell = null;
    this.liveText = serializeMarkdownBlocks(this.doc);
    this.syncCodeFromLiveText();
    this.markDirty(cx);
    this.doc = parseMarkdownBlocks(this.liveText);
    if (this.activeFileOn()) this.prefetchRemoteImages(cx);
    if (notifyView) cx.notify();
  }

  stepTableCell(delta, cx) {
    if (!this.editingCell) return;
    const { blockIndex, row, col, table } = this.editingCell;
    const colCount = Math.max(1, table.headers.length);
    const totalRows = table.rows.length;
    const linear = (row + 1) * colCount + col + delta;
    if (linear < 0) {
      this.focusAdjacentBlock(blockIndex, -1, cx);
      return;
    }
    if (linear >= (totalRows + 1) * colCount) {
      if (delta > 0) {
        this.commitTableCellEdit(cx, false);
        this.mutateTable(blockIndex, t => {
          t.rows.push(Array(t.headers.length).fill(""));
          return { row: t.rows.length - 1, col: 0 };
        }, cx);
      } else {
        this.focusAdjacentBlock(blockIndex, 1, cx);
      }
      return;
    }
    const nextRow = Math.floor(linear / colCount) - 1;
    const nextCol = linear % colCount;
    this.startTableCellEdit(blockIndex, nextRow, nextCol, cx);
  }

  stepTableRow(dir, cx) {
    if (!this.editingCell) return;
    const { blockIndex, row, col, table } = this.editingCell;
    if (dir < 0 && row <= -1) {
      this.focusAdjacentBlock(blockIndex, -1, cx);
      return;
    }
    if (dir > 0 && row >= table.rows.length - 1) {
      this.focusAdjacentBlock(blockIndex, 1, cx);
      return;
    }
    this.startTableCellEdit(blockIndex, row + dir, col, cx);
  }

  mutateTable(blockIndex, mutateFn, cx) {
    if (!this.file || this.truncated) return;
    this.commitActiveInlineEdit(cx, false);
    const block = this.doc?.blocks?.[blockIndex];
    if (!block) return;
    const table = parseMarkdownTable(block.raw);
    if (!table) return;
    const nextFocus = mutateFn(table);
    block.raw = serializeMarkdownTable(table);
    this.liveText = serializeMarkdownBlocks(this.doc);
    this.syncCodeFromLiveText();
    this.markDirty(cx);
    this.doc = parseMarkdownBlocks(this.liveText);
    if (nextFocus) {
      this.startTableCellEdit(blockIndex, nextFocus.row, nextFocus.col, cx);
    } else {
      cx.notify();
    }
  }

  focusAdjacentBlock(fromIndex, dir, cx) {
    const blocks = this.doc?.blocks ?? [];
    if (dir < 0 && fromIndex <= 0) return;
    if (dir > 0 && fromIndex >= blocks.length - 1) return;
    this.commitActiveInlineEdit(cx, false);
    const commitInfo = this.committedOut;
    this.committedOut = null;
    const nextBlocks = this.doc?.blocks ?? [];
    let targetIndex = fromIndex + dir;
    if (commitInfo && dir > 0 && fromIndex >= commitInfo.editedIdx) {
      targetIndex += commitInfo.delta;
    }
    if (targetIndex < 0 || targetIndex >= nextBlocks.length) return;
    const target = nextBlocks[targetIndex];
    if (target.kind === "table") {
      const table = parseMarkdownTable(target.raw);
      if (table) {
        const row = dir > 0 ? -1 : table.rows.length - 1;
        const col = dir > 0 ? 0 : Math.max(0, table.headers.length - 1);
        this.startTableCellEdit(targetIndex, row, col, cx);
        return;
      }
    }
    if (target.kind === "code" && parseCodeFence(target.raw)) {
      this.startCodeBlockEdit(targetIndex, cx, dir > 0 ? "start" : "end");
      return;
    }
    this.startBlockEdit(targetIndex, cx, dir > 0 ? "start" : "end");
  }

  toggleTask(blockIndex, lineIndex, cx) {
    if (!this.file || this.truncated) return;
    this.lastTaskClickAt = Date.now();
    this.commitActiveInlineEdit(cx, false);
    const block = this.doc?.blocks?.[blockIndex];
    if (!block) return;
    block.raw = toggleMarkdownTask(block.raw, lineIndex);
    this.liveText = serializeMarkdownBlocks(this.doc);
    this.syncCodeFromLiveText();
    this.markDirty(cx);
    this.doc = parseMarkdownBlocks(this.liveText);
    if (this.mdRenderLimit != null && blockIndex >= this.mdRenderLimit) {
      this.mdRenderLimit = Math.min(this.doc.blocks.length, blockIndex + 1);
    }
    cx.notify();
  }

  prefetchRemoteImages(cx) {
    const on = this.activeFileOn();
    if (!on || !this.file || (!this.root && !isAbsolutePath(this.file))) return;
    const kind = detectFileKind(this.file);
    if (!kind.isMarkdown) return;
    const urls = extractMarkdownImageUrls(this.liveText);
    const context = this.context, path = this.file, root = this.root;
    for (const rawUrl of urls) {
      const rel = resolveRelativeAssetPath(path, rawUrl);
      if (!rel || this.remoteImages.has(rel) || this.remoteAttempted.has(rel)) continue;
      this.remoteAttempted.add(rel);
      const rawTrim = String(rawUrl ?? "").trim().replace(/^<|>$/g, "");
      const imgDiskPath = rawTrim.startsWith("/")
        ? `/${rel}`
        : isAbsolutePath(path)
          ? (/^[A-Za-z]:\//.test(rel) ? rel : `/${rel}`)
          : resolveDiskPath(rel, root);
      cx.spawn(async cx => {
        try {
          const dataUrl = await readImageDataUrl(imgDiskPath, { on });
          if (dataUrl && this.file === path && this.current(context)) {
            this.remoteImages.set(rel, dataUrl);
            this.remoteImageRev++;
            const cached = this.cacheGet(path, on);
            if (cached && cached.kind === "text") {
              cached.remoteImages = new Map(this.remoteImages);
            }
            cx.notify();
          }
        } catch {}
      });
    }
  }

  isEditingInline() {
    return this.editingBlock !== null || this.editingCell !== null || this.editingCodeLang !== null;
  }

  resetFileViewState(path, { loading = false, keepCode = false } = {}) {
    this.releaseInlineEditors();
    if (!keepCode) {
      this.code?.release();
      this.code = null;
      this.editorSig = null;
    }
    this.file = path;
    this.resetSplitScrollSync();
    if (this.previewJumpRange && this.previewJumpRange.file !== path) {
      this.previewJumpRange = null;
    }
    this.fileError = null;
    this.diskText = "";
    this.liveText = "";
    this.dirty = false;
    this.truncated = false;
    this.savedUntil = 0;
    this.doc = parseMarkdownBlocks("");
    this.mdRenderLimit = 0;
    this.mermaidSourceBlocks.clear();
    this.mermaidZoom.clear();
    this.releaseMermaidScrollHandles();
    this.imageDataUrl = null;
    this.remoteImages = new Map();
    this.remoteAttempted = new Set();
    this.loadingFile = loading;
  }

  applyLoadedText(path, kind, bounded, truncated, cx, { rebuild = true } = {}) {
    this.diskText = bounded;
    this.liveText = bounded;
    this.truncated = Boolean(truncated);
    this.fileError = null;
    if (kind.isMarkdown) {
      this.applyMarkdownDoc(bounded, cx);
      if (this.pendingPreviewJumpLine && this.mdMode() !== "code") {
        this.applyPendingPreviewLineJump(cx);
      }
      if (this.activeFileOn()) this.prefetchRemoteImages(cx);
    } else {
      this.cancelMdPump();
      this.doc = parseMarkdownBlocks("");
      this.mdRenderLimit = 0;
    }
    this.cachePutText(
      path,
      bounded,
      this.truncated,
      kind.isMarkdown ? this.doc : null,
      kind.isMarkdown ? this.remoteImages : null
    );
    if (rebuild) this.rebuildEditor();
    if (this.findOpen && this.findQuery) this.recomputeFindMatches(false);
  }

  applyCachedEntry(path, kind, entry, cx) {
    this.releaseInlineEditors();
    this.file = path;
    this.resetSplitScrollSync();
    if (this.previewJumpRange && this.previewJumpRange.file !== path) {
      this.previewJumpRange = null;
    }
    this.fileError = null;
    this.loadingFile = false;
    this.dirty = false;
    this.savedUntil = 0;
    if (entry.kind === "image") {
      this.code?.release();
      this.code = null;
      this.editorSig = null;
      this.diskText = "";
      this.liveText = "";
      this.truncated = false;
      this.doc = parseMarkdownBlocks("");
      this.mdRenderLimit = 0;
      this.imageDataUrl = entry.imageDataUrl;
      this.remoteImages = new Map();
      this.remoteAttempted = new Set();
    } else {
      this.imageDataUrl = null;
      this.truncated = entry.truncated;
      this.diskText = entry.diskText;
      this.liveText = entry.diskText;
      this.remoteImages = entry.remoteImages ? new Map(entry.remoteImages) : new Map();
      this.remoteAttempted = new Set(this.remoteImages.keys());
      if (this.remoteImages.size > 0) this.remoteImageRev++;
      if (kind.isMarkdown) {
        this.applyMarkdownDoc(entry.diskText, cx, entry.doc);
        if (this.pendingPreviewJumpLine && this.mdMode() !== "code") {
          this.applyPendingPreviewLineJump(cx);
        }
        if (this.activeFileOn()) this.prefetchRemoteImages(cx);
      } else {
        this.doc = parseMarkdownBlocks("");
        this.mdRenderLimit = 0;
      }
      this.rebuildEditor();
      if (this.findOpen && this.findQuery) this.recomputeFindMatches(false);
    }
    cx.notify();
  }

  revalidateCachedFile(path, kind, seq, cx) {
    if (checking() || (!this.root && !isAbsolutePath(path))) return;
    const context = this.context, root = this.root, on = this.activeFileOn();
    const diskPath = resolveDiskPath(path, root);
    cx.spawn(async cx => {
      try {
        if (kind.isImage) {
          const dataUrl = await readImageDataUrl(diskPath, { on });
          if (this.showSeq !== seq || this.file !== path || !this.current(context)) return;
          if (dataUrl === null) {
            this.cacheDelete(path, on);
            this.fileError = tr("This file is no longer available", "文件已不存在");
            this.imageDataUrl = null;
            cx.notify();
            return;
          }
          if (dataUrl !== this.imageDataUrl) {
            this.imageDataUrl = dataUrl;
            this.cachePutImage(path, dataUrl, on);
            cx.notify();
          }
          return;
        }
        const text = await readTextFile(diskPath, { on, maxBytes: PREVIEW_MAX_BYTES });
        if (this.showSeq !== seq || this.file !== path || !this.current(context) || this.dirty || this.isEditingInline()) return;
        if (text === null) {
          this.cacheDelete(path, on);
          this.fileError = tr("This file is no longer available", "文件已不存在");
          this.code?.release(); this.code = null; this.editorSig = null;
          cx.notify();
          return;
        }
        if (text.includes("\0")) {
          this.cacheDelete(path, on);
          this.fileError = tr("Binary file · no text preview", "二进制文件 · 无法文本预览");
          this.code?.release(); this.code = null; this.editorSig = null;
          cx.notify();
          return;
        }
        const { bounded, truncated } = unpackPreviewText(text);
        if (bounded === this.diskText && !this.fileError) return;
        this.applyLoadedText(path, kind, bounded, truncated, cx);
        cx.notify();
      } catch {}
    });
  }

  pollOpenFile(cx) {
    const path = this.file;
    if (!path || this.loadingFile || this.reloadingFile || this.saving || this.dirty || this.isEditingInline()) return;
    const context = this.context, root = this.root, on = this.activeFileOn();
    const diskPath = resolveDiskPath(path, root);
    const kind = detectFileKind(path);
    this.reloadingFile = true;
    cx.spawn(async cx => {
      try {
        if (kind.isImage) {
          const dataUrl = await readImageDataUrl(diskPath, { on });
          if (this.file !== path || !this.current(context)) return;
          if (dataUrl === null) {
            this.cacheDelete(path, on);
            this.fileError = tr("This file is no longer available", "文件已不存在");
            this.imageDataUrl = null;
            cx.notify();
            return;
          }
          if (dataUrl !== this.imageDataUrl || this.fileError) {
            this.imageDataUrl = dataUrl;
            this.fileError = null;
            this.cachePutImage(path, dataUrl, on);
            cx.notify();
          }
          return;
        }
        const text = await readTextFile(diskPath, { on, maxBytes: PREVIEW_MAX_BYTES });
        if (this.file !== path || !this.current(context) || this.dirty || this.isEditingInline()) return;
        if (text === null) {
          this.cacheDelete(path, on);
          this.fileError = tr("This file is no longer available", "文件已不存在");
          this.code?.release(); this.code = null; this.editorSig = null;
          cx.notify();
          return;
        }
        if (text.includes("\0")) return;
        const { bounded, truncated } = unpackPreviewText(text);
        if (bounded === this.diskText && !this.fileError) return;
        this.applyLoadedText(path, kind, bounded, truncated, cx, { rebuild: false });
        if (this.code) {
          this.suppressCodeChange = true;
          try { this.code.set_value(bounded); }
          catch { this.rebuildEditor(); }
          finally { this.suppressCodeChange = false; }
        } else {
          this.rebuildEditor();
        }
        cx.notify();
      } catch {}
      finally { this.reloadingFile = false; }
    });
  }

  show(path, cx) {
    if (!path) {
      this.showSeq++;
      this.cancelAutoSave();
      this.cancelLoadingTimer();
      this.cancelMdPump();
      this.selectedFile = null;
      if (!this.selectedTreeDir) this.selectedTreePath = null;
      this.themeMenuOpen = false;
      this.reviewComposer = null;
      this.reviewAnchorRowIdx = null;
      this.reviewAnchorBlockIdx = null;
      this.resetFileViewState(null);
      return;
    }
    if (path === this.file && !this.fileError && !this.loadingFile) {
      this.themeMenuOpen = false;
      if (cx && this.treeOpen()) this.expandParents(path, cx);
      return;
    }
    this.reviewComposer = null;
    this.reviewAnchorRowIdx = null;
    this.reviewAnchorBlockIdx = null;
    this.cancelAutoSave();
    this.flushActiveInlineToDoc();
    if (
      cx &&
      !checking() &&
      this.file &&
      this.file !== path &&
      this.dirty &&
      !this.saving &&
      !this.truncated &&
      (this.root || isAbsolutePath(this.file)) &&
      !detectFileKind(this.file).isImage
    ) {
      const prevPath = this.file;
      const prevLive = this.liveText;
      const prevExpected = this.diskText;
      const prevDiskPath = resolveDiskPath(prevPath, this.root);
      const prevOn = this.activeFileOn();
      this.cachePutText(
        prevPath,
        prevLive,
        false,
        detectFileKind(prevPath).isMarkdown ? parseMarkdownBlocks(prevLive) : null,
        this.remoteImages,
        prevOn,
      );
      cx.spawn(async () => {
        try {
          await writeTextFile(prevDiskPath, prevLive, prevExpected, { on: prevOn });
        } catch (e) {
          this.cacheDelete(prevPath, prevOn);
          notify({ title: tr("Could not save file", "保存文件失败"), body: String(e), level: "error" });
        }
      });
    }
    if (!cx) {
      this.selectedFile = path;
      this.themeMenuOpen = false;
      this.resetFileViewState(path, { loading: true });
      return;
    }
    const seq = ++this.showSeq;
    this.cancelLoadingTimer();
    this.cancelMdPump();
    this.selectedFile = path;
    if (!isAbsolutePath(path)) {
      this.selectedTreePath = path;
      this.selectedTreeDir = false;
    }
    this.themeMenuOpen = false;
    this.closeGotoLine();
    const wasShowingFile = Boolean(this.file);
    if (!wasShowingFile && this.treeOpen() && !checking()) this.ensurePanelRoom();

    const on = this.activeFileOn();
    const kind = detectFileKind(path);
    const cached = this.cacheGet(path, on);
    if (cached && ((cached.kind === "image") === kind.isImage)) {
      this.applyCachedEntry(path, kind, cached, cx);
      this.revalidateCachedFile(path, kind, seq, cx);
      if (this.treeOpen()) this.expandParents(path, cx);
      return;
    }

    if (!wasShowingFile) {
      this.resetFileViewState(path, { loading: true });
      try { cx.notify(); } catch {}
    } else if (!checking()) {
      const waitContext = this.context;
      this.loadingTimer = cx.timer.after(80, cx => {
        this.loadingTimer = null;
        if (this.showSeq !== seq || !this.current(waitContext) || this.file === path) return;
        this.resetFileViewState(path, { loading: true });
        cx.notify();
      });
    }

    const context = this.context, root = this.root;
    const diskPath = resolveDiskPath(path, root);
    cx.spawn(async cx => {
      try {
        if (kind.isImage) {
          const dataUrl = await readImageDataUrl(diskPath, { on });
          if (this.showSeq !== seq || !this.current(context)) return;
          this.cancelLoadingTimer();
          this.resetFileViewState(path);
          if (dataUrl === null) {
            this.cacheDelete(path, on);
            this.fileError = tr("This file is no longer available", "文件已不存在");
            return;
          }
          this.imageDataUrl = dataUrl;
          this.cachePutImage(path, dataUrl, on);
          if (this.treeOpen()) this.expandParents(path, cx);
          return;
        }
        let text;
        try {
          text = await readTextFile(diskPath, { on, maxBytes: PREVIEW_MAX_BYTES });
        } catch (readErr) {
          if (this.showSeq === seq && this.current(context)) {
            this.cancelLoadingTimer();
            this.resetFileViewState(path);
            const reason = String(readErr ?? "").trim();
            this.fileError = reason
              ? tr(`Cannot preview this file: ${reason}`, `无法预览此文件：${reason}`)
              : tr("Cannot preview this file (binary, too large, or unreadable)", "无法预览此文件（二进制、过大或不可读）");
          }
          return;
        }
        if (this.showSeq !== seq || !this.current(context)) return;
        this.cancelLoadingTimer();
        if (text === null) {
          this.resetFileViewState(path);
          this.cacheDelete(path, on);
          this.fileError = tr("This file is no longer available", "文件已不存在");
          return;
        }
        if (text.includes("\0")) {
          this.resetFileViewState(path);
          this.cacheDelete(path, on);
          this.fileError = tr("Binary file · no text preview", "二进制文件 · 无法文本预览");
          return;
        }
        this.resetFileViewState(path, { keepCode: true });
        const { bounded, truncated } = unpackPreviewText(text);
        this.applyLoadedText(path, kind, bounded, truncated, cx);
        if (this.treeOpen()) this.expandParents(path, cx);
      } catch (e) {
        if (this.showSeq === seq && this.current(context)) {
          this.cancelLoadingTimer();
          this.resetFileViewState(path);
          const detail = String(e ?? "").trim();
          this.fileError = kind.isImage
            ? tr("Cannot preview this image (too large, unsupported format, or unreadable)", "无法预览此图片（过大、格式不支持或不可读）")
            : detail
              ? tr(`Cannot preview this file: ${detail}`, `无法预览此文件：${detail}`)
              : tr("Cannot preview this file (binary, too large, or unreadable)", "无法预览此文件（二进制、过大或不可读）");
        }
      } finally {
        if (this.showSeq === seq && this.current(context)) cx.notify();
      }
    });
  }

  saveFile(cx, { keepEditor = false } = {}) {
    this.cancelAutoSave();
    if (keepEditor) {
      this.flushActiveInlineToDoc();
    } else {
      this.commitActiveInlineEdit(cx, false);
    }
    const path = this.file;
    if (!path || !this.dirty || this.saving || this.truncated || detectFileKind(path).isImage) return;
    const nextText = this.liveText, expected = this.diskText, diskPath = resolveDiskPath(path, this.root), on = this.activeFileOn();
    this.saving = true;
    cx.notify();
    cx.spawn(async cx => {
      try {
        await writeTextFile(diskPath, nextText, expected, { on });
        if (this.file === path) {
          this.diskText = nextText;
          this.dirty = this.liveText !== nextText;
          if (!this.dirty) {
            const isMd = detectFileKind(path).isMarkdown;
            this.cachePutText(path, nextText, this.truncated, isMd ? this.doc : null, isMd ? this.remoteImages : null);
            this.savedUntil = Date.now() + 1800;
            cx.timer.after(1850, cx => {
              if (Date.now() >= this.savedUntil) cx.notify();
            });
          } else {
            this.scheduleAutoSave(cx);
          }
          this.refresh(cx);
        } else {
          const isMd = detectFileKind(path).isMarkdown;
          this.cachePutText(path, nextText, false, isMd ? parseMarkdownBlocks(nextText) : null, null);
        }
      } catch (e) {
        notify({ title: tr("Could not save file", "保存文件失败"), body: String(e), level: "error" });
      } finally {
        this.saving = false;
        cx.notify();
      }
    });
  }

  openLink(url, cx) {
    this.lastLinkClickAt = Date.now();
    const rel = resolveRelativeFileLink(this.file, url);
    if (rel) {
      this.show(rel, cx);
      cx.notify();
      return;
    }
    if (/^https?:\/\//i.test(url)) {
      try { cx.open_url(url); } catch {}
    }
  }

  reviewScopeRoot() {
    return this.repoRoot || this.root || null;
  }

  reviewScopeKey() {
    const scope = this.reviewScopeRoot();
    return scope ? makeDraftScopeKey(this.on, scope) : null;
  }

  repoPathFor(relFile = this.file) {
    if (!relFile) return "";
    return resolveRepoRelativePath(this.root, this.repoRoot, relFile);
  }

  reviewDrafts() {
    const sk = this.reviewScopeKey();
    if (!sk) return [];
    return readScopeDrafts(shared("diff_review.drafts"), sk);
  }

  setReviewDrafts(nextList) {
    const sk = this.reviewScopeKey();
    if (!sk) return;
    const updated = writeScopeDrafts(shared("diff_review.drafts"), sk, nextList);
    setShared("diff_review.drafts", updated);
  }

  syncLastReviewResult() {
    const res = shared("diff_review.last_result");
    if (!res || typeof res !== "object") return;
    const rid = res.request_id;
    if (!rid || rid === this.lastHandledReviewResultId) return;
    if (this.reviewSendingReqId && rid === this.reviewSendingReqId) {
      this.lastHandledReviewResultId = rid;
      this.reviewSendingReqId = null;
      if (res.ok) {
        const sentSet = new Set(this.reviewSendingIds ?? []);
        const remaining = this.reviewDrafts().filter((c) => !sentSet.has(c.id));
        this.setReviewDrafts(remaining);
        this.reviewSendingIds = [];
        this.reviewError = null;
      } else {
        this.reviewSendingIds = [];
        this.reviewError = String(res.error || tr("Failed to send line notes", "发送行级消息失败"));
      }
    }
  }

  getFileRows() {
    const repoPath = this.repoPathFor(this.file);
    if (this._reviewRowsText === this.liveText && this._reviewRowsPath === repoPath && Array.isArray(this._reviewRows)) {
      return this._reviewRows;
    }
    this._reviewRowsText = this.liveText;
    this._reviewRowsPath = repoPath;
    this._reviewRows = buildFileRows(this.liveText, repoPath);
    return this._reviewRows;
  }

  openCommentForLineRange(startLine, endLine, cx, { anchorLine = null } = {}) {
    if (!this.file || this.loadingFile || this.fileError) return;
    const fileRows = this.getFileRows();
    if (!fileRows.length) return;
    const startIdx = Math.max(0, Math.min(fileRows.length - 1, (Number(startLine) || 1) - 1));
    const endIdx = Math.max(startIdx, Math.min(fileRows.length - 1, (Number(endLine) || startLine || 1) - 1));
    const range = buildFileSelectionRange(fileRows, startIdx, endIdx);
    if (!range) return;
    this.reviewAnchorRowIdx = anchorLine != null
      ? Math.max(0, Math.min(fileRows.length - 1, anchorLine - 1))
      : startIdx;
    this.reviewAnchorBlockIdx = null;
    this.reviewComposer = {
      ...range,
      blockIndex: null,
      editingId: null,
      existingSnippet: null,
    };
    this.reviewError = null;
    this.commentInput.set_value("");
    this.commentInput.focus();
    cx.notify();
  }

  openCommentForSelection(cx) {
    if (!this.file || this.loadingFile || this.fileError) return;
    const kind = detectFileKind(this.file);
    if (kind.isImage) return;

    if (this.code) {
      let selectedLines = { startLine: 1, endLine: 1 };
      try {
        const range = this.code.selected_range();
        if (range) selectedLines = selectionToLines(this.liveText, range);
      } catch {}
      this.openCommentForLineRange(selectedLines.startLine, selectedLines.endLine, cx);
      return;
    }

    if (kind.isMarkdown) {
      this.commitActiveInlineEdit(cx, false);
      const ranges = computeMarkdownBlockRanges(this.doc);
      const targetIdx = this.hoveredMdBlock ?? this.editingBlock ?? 0;
      const target = ranges[targetIdx] ?? ranges[0];
      if (target) {
        this.openCommentForMarkdownBlock(target.index ?? 0, target.startLine, target.endLine, null, cx);
      }
    }
  }

  handleEditorGutterClick(event, cx) {
    if (!this.file || this.loadingFile || this.fileError) return;
    const fileRows = this.getFileRows();
    if (!fileRows.length) return;
    const clickedLine = Math.max(1, Math.min(fileRows.length, Number(event?.line) || 1));
    const clickedIdx = clickedLine - 1;
    const shift = Boolean(event?.shift);
    const repoPath = this.repoPathFor(this.file);

    if (shift && this.reviewAnchorRowIdx != null) {
      const range = buildFileSelectionRange(fileRows, this.reviewAnchorRowIdx, clickedIdx);
      if (!range) return;
      const preserveText = Boolean(this.reviewComposer);
      this.reviewComposer = {
        ...range,
        blockIndex: null,
        editingId: preserveText ? (this.reviewComposer?.editingId ?? null) : null,
        existingSnippet: preserveText ? (this.reviewComposer?.existingSnippet ?? null) : null,
      };
      if (!preserveText) this.commentInput.set_value("");
      this.reviewError = null;
      this.commentInput.focus();
      cx.notify();
      return;
    }

    // If user dragged a multi-line selection in the editor and clicked `+` inside it, annotate that selection.
    if (this.code) {
      try {
        const sel = this.code.selected_range();
        if (sel && Math.abs((sel.end ?? 0) - (sel.start ?? 0)) > 0) {
          const selLines = selectionToLines(this.liveText, sel);
          if (
            selLines.endLine > selLines.startLine &&
            clickedLine >= selLines.startLine &&
            clickedLine <= selLines.endLine
          ) {
            this.openCommentForLineRange(selLines.startLine, selLines.endLine, cx, { anchorLine: selLines.startLine });
            return;
          }
        }
      } catch {}
    }

    // Clicking `●` on an already-commented line opens/toggles that saved comment.
    const existing = this.reviewDrafts().find((c) => {
      if (c.path !== repoPath) return false;
      const s = Number(c.start_line) || 1;
      const e = Math.max(s, Number(c.end_line) || s);
      return clickedLine >= s && clickedLine <= e;
    });
    if (existing) {
      if (
        this.reviewComposer?.editingId === existing.id &&
        String(this.commentInput.value() ?? "").trim() === String(existing.body ?? "").trim()
      ) {
        this.closeReviewComposer(cx);
      } else {
        this.editReviewComment(existing, null, cx);
      }
      return;
    }

    const range = buildFileSelectionRange(fileRows, clickedIdx, clickedIdx);
    if (!range) return;
    if (
      this.reviewComposer &&
      !this.reviewComposer.editingId &&
      this.reviewComposer.startRowIdx === range.startRowIdx &&
      this.reviewComposer.endRowIdx === range.endRowIdx &&
      !String(this.commentInput.value() ?? "").trim()
    ) {
      this.closeReviewComposer(cx);
      return;
    }

    this.reviewAnchorRowIdx = clickedIdx;
    this.reviewAnchorBlockIdx = null;
    this.reviewComposer = {
      ...range,
      blockIndex: null,
      editingId: null,
      existingSnippet: null,
    };
    this.commentInput.set_value("");
    this.reviewError = null;
    this.commentInput.focus();
    cx.notify();
  }

  openCommentForMarkdownBlock(blockIndex, startLine, endLine, e, cx) {
    if (!this.file) return;
    const shift = Boolean(e?.modifiers?.shift || e?.shift || this.lastShift);
    const ranges = computeMarkdownBlockRanges(this.doc);
    let selStartLine = startLine;
    let selEndLine = endLine;
    let selBlockIdx = blockIndex;
    if (shift && this.reviewAnchorBlockIdx != null && ranges[this.reviewAnchorBlockIdx] && ranges[blockIndex]) {
      const lo = Math.min(this.reviewAnchorBlockIdx, blockIndex);
      const hi = Math.max(this.reviewAnchorBlockIdx, blockIndex);
      selStartLine = ranges[lo].startLine;
      selEndLine = ranges[hi].endLine;
      selBlockIdx = hi;
    } else if (
      !shift &&
      this.reviewComposer &&
      !this.reviewComposer.editingId &&
      this.reviewComposer.startLine === startLine &&
      this.reviewComposer.endLine === endLine &&
      !String(this.commentInput.value() ?? "").trim()
    ) {
      this.closeReviewComposer(cx);
      return;
    } else {
      this.reviewAnchorBlockIdx = blockIndex;
    }

    const preserveText = Boolean(shift && this.reviewComposer);
    this.reviewComposer = {
      path: this.repoPathFor(this.file),
      startRowIdx: Math.max(0, selStartLine - 1),
      endRowIdx: Math.max(0, selEndLine - 1),
      startLine: selStartLine,
      endLine: selEndLine,
      blockIndex: selBlockIdx,
      editingId: preserveText ? (this.reviewComposer?.editingId ?? null) : null,
      existingSnippet: preserveText ? (this.reviewComposer?.existingSnippet ?? null) : null,
    };
    if (!preserveText) this.commentInput.set_value("");
    this.reviewError = null;
    this.commentInput.focus();
    cx.notify();
  }

  editReviewComment(comment, blockIndex, cx) {
    const startLine = Number(comment.start_line) || 1;
    const endLine = Math.max(startLine, Number(comment.end_line) || startLine);
    const startRowIdx = Math.max(0, startLine - 1);
    const endRowIdx = Math.max(startRowIdx, endLine - 1);
    this.reviewAnchorRowIdx = endRowIdx;
    this.reviewAnchorBlockIdx = blockIndex ?? null;
    this.reviewComposer = {
      path: comment.path,
      startRowIdx,
      endRowIdx,
      startLine,
      endLine,
      blockIndex: blockIndex ?? null,
      editingId: comment.id,
      existingSnippet: comment.snippet || null,
    };
    this.reviewError = null;
    if (this.code && comment.path === this.repoPathFor(this.file)) {
      try {
        const range = linesToSelectionRange(this.liveText, startLine, endLine);
        this.code.set_selected_range(range);
      } catch {}
    }
    this.commentInput.set_value(comment.body || "");
    this.commentInput.focus();
    cx.notify();
  }

  deleteReviewComment(id, cx) {
    const next = this.reviewDrafts().filter((c) => c.id !== id);
    this.setReviewDrafts(next);
    if (this.reviewComposer?.editingId === id) {
      this.closeReviewComposer(cx);
      return;
    }
    cx.notify();
  }

  closeReviewComposer(cx) {
    this.reviewComposer = null;
    this.reviewAnchorRowIdx = null;
    this.reviewAnchorBlockIdx = null;
    this.commentTyping = false;
    this.commentInput.set_value("");
    this.handle.focus();
    cx.notify();
  }

  jumpToReviewComment(comment, cx) {
    if (!this.code || !comment) return;
    try {
      const range = linesToSelectionRange(this.liveText, comment.start_line, comment.end_line || comment.start_line);
      this.code.set_selected_range(range);
      this.code.focus();
    } catch {}
    cx.notify();
  }

  saveReviewComposer(cx, sendImmediately = false) {
    if (!this.reviewComposer) return;
    const body = String(this.commentInput.value() ?? "").trim();
    if (!body) return;

    const c = this.reviewComposer;
    const snippet = c.editingId && c.existingSnippet
      ? c.existingSnippet
      : extractFileSnippet(this.liveText, c.startLine, c.endLine);
    const item = {
      id: c.editingId || `rc-file-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      path: c.path,
      side: "file",
      start_line: c.startLine,
      end_line: c.endLine > c.startLine ? c.endLine : undefined,
      snippet: snippet || undefined,
      body,
    };

    const current = this.reviewDrafts();
    const next = c.editingId
      ? current.map((x) => (x.id === c.editingId ? item : x))
      : [...current, item];
    this.setReviewDrafts(next);
    this.reviewComposer = null;
    this.reviewAnchorRowIdx = null;
    this.reviewAnchorBlockIdx = null;
    this.commentTyping = false;
    this.commentInput.set_value("");
    this.reviewError = null;

    if (sendImmediately) {
      this.sendFileReview(cx, next);
    } else {
      cx.notify();
    }
  }

  reviewTargetInfo() {
    const { candidates, defaultTarget } = resolveTargetCandidates({
      panesList: panes(),
      agentsList: agents(),
      terminalsList: terminals(),
      machine: this.on ?? null,
      focusedInfo: focused(),
      repoRoot: this.reviewScopeRoot(),
      preferredAddr: this.reviewTargetOverride,
    });
    const chosen = candidates.find((c) => c.address === this.reviewTargetOverride) ?? candidates.find((c) => c.address === defaultTarget) ?? null;
    return { candidates, chosen };
  }

  sendFileReview(cx, explicitList = null) {
    if (this.reviewSendingReqId) return;
    const list = explicitList ?? this.reviewDrafts();
    if (!list.length) return;
    const { chosen } = this.reviewTargetInfo();
    if (!chosen?.address) {
      this.reviewError = tr("No live agent or terminal on this machine", "当前机器暂无运行中的 Agent 或终端");
      cx.notify();
      return;
    }
    const reqId = `rev-file-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    this.reviewSendingReqId = reqId;
    this.reviewSendingIds = list.map((c) => c.id);
    this.reviewError = null;
    this.reviewTargetPopupOpen = false;
    const comments = list.map((c) => ({
      path: c.path,
      side: c.side || "file",
      start_line: Number(c.start_line) || 1,
      ...(c.end_line && Number(c.end_line) > Number(c.start_line) ? { end_line: Number(c.end_line) } : {}),
      ...(c.hunk_header ? { hunk_header: c.hunk_header } : {}),
      ...(c.snippet ? { snippet: c.snippet } : {}),
      body: c.body,
    }));
    const hasDiffItems = list.some((c) => c.side && c.side !== "file");
    run("agent.send_review", {
      request_id: reqId,
      target: chosen.address,
      source: hasDiffItems ? "changes" : "files",
      ...(this.reviewScopeRoot() ? { repo_root: this.reviewScopeRoot() } : {}),
      comments,
      steer: Boolean(this.reviewSteerMode && chosen.kind === "acp" && chosen.status === "working"),
      focus: false,
    });
    cx.notify();
  }

  renderSavedComment(item, t) {
    const { comment, outdated, editing } = item;
    const accent = t.accent ?? "#3b82f6";
    return div()
      .w_full()
      .min_w(0)
      .px(10)
      .py(4)
      .flex_none()
      .cursor_pointer()
      .child(
        v_flex()
          .w_full()
          .min_w(0)
          .max_w(580)
          .p(8)
          .gap(4)
          .rounded(8)
          .bg(editing ? (withAlpha(accent, "1c") ?? t.selected) : t.raised)
          .border_1()
          .border_color(editing ? accent : outdated ? t.blocked : (withAlpha(accent, "66") ?? t.border))
          .font_family("sans-serif")
          .child(
            h_flex()
              .w_full()
              .items_center()
              .gap(6)
              .child(
                div()
                  .px(5)
                  .py(1)
                  .rounded(4)
                  .bg(withAlpha(accent, "1f") ?? t.background)
                  .text_size(10)
                  .font_semibold()
                  .text_color(accent)
                  .child(`${comment.path} · ${formatLineTag(comment)}`),
              )
              .when(Boolean(outdated), (e) =>
                e.child(
                  div()
                    .px(5)
                    .py(1)
                    .rounded(4)
                    .bg(withAlpha(t.blocked, "22") ?? t.background)
                    .text_size(10)
                    .text_color(t.blocked)
                    .child(tr("Line moved", "行已变动")),
                ),
              )
              .child(div().flex_1())
              .child(
                div()
                  .text_size(10)
                  .text_color(editing ? accent : t.dim)
                  .child(editing ? tr("Editing below…", "正在下方编辑…") : tr("Click to edit / delete", "点击编辑或删除")),
              ),
          )
          .child(
            div()
              .w_full()
              .text_size(12)
              .line_height("16px")
              .text_color(t.foreground)
              .whitespace_normal()
              .child(comment.body),
          ),
      );
  }

  renderReviewCommentCard(comment, blockIndex, t) {
    const editing = Boolean(this.reviewComposer?.editingId && this.reviewComposer.editingId === comment.id);
    return div()
      .id(`files-rc-${comment.id}`)
      .w_full()
      .cursor_pointer()
      .on_mouse_down("left", stopMouse)
      .on_click((_e, cx) => {
        cx.stop_propagation();
        this.editReviewComment(comment, blockIndex, cx);
      })
      .child(this.renderSavedComment({ comment, outdated: false, editing }, t));
  }

  renderReviewComposerCard(composer, t) {
    const accent = t.accent ?? "#3b82f6";
    const hasText = Boolean(String(this.commentInput.value() ?? "").trim());
    const rangeTag = formatLineTag({ start_line: composer.startLine, end_line: composer.endLine, side: "file" });

    return v_flex()
      .id("files-review-composer")
      .flex_none()
      .w_full()
      .p(10)
      .gap(6)
      .bg(t.popover ?? t.raised)
      .border_t(1)
      .border_color(this.commentTyping ? accent : t.border)
      .on_mouse_down("left", stopMouse)
      .child(
        h_flex()
          .w_full()
          .items_center()
          .gap(6)
          .child(
            div()
              .px(5)
              .py(1)
              .rounded(4)
              .bg(withAlpha(accent, "22") ?? t.raised)
              .text_size(10)
              .font_semibold()
              .text_color(accent)
              .child(`${composer.path} · ${rangeTag}`),
          )
          .child(div().flex_1())
          .child(
            div()
              .text_size(10)
              .text_color(t.dim)
              .child(
                composer.blockIndex != null
                  ? tr("Shift+Click a block to extend range", "Shift+点击段落可扩展区间")
                  : tr("Shift+Click gutter line to extend range", "Shift+点击行号栏可扩展行区间"),
              ),
          ),
      )
      .child(
        div()
          .w_full()
          .h(54)
          .px(8)
          .py(4)
          .rounded(6)
          .bg(t.background)
          .border_1()
          .border_color(this.commentTyping ? accent : t.border)
          .cursor_text()
          .child(Textarea.new(this.commentInput).size_full().text_size(12).text_color(t.foreground)),
      )
      .child(
        h_flex()
          .w_full()
          .items_center()
          .gap(6)
          .when(Boolean(composer.editingId), (e) =>
            e.child(
              div()
                .id("files-rc-comp-del")
                .px(8)
                .py(3)
                .rounded(5)
                .text_size(11)
                .text_color(t.ansi1)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover))
                .on_click((_e, cx) => this.deleteReviewComment(composer.editingId, cx))
                .child(tr("Delete", "删除")),
            ),
          )
          .child(div().flex_1())
          .child(
            div()
              .id("files-rc-comp-cancel")
              .px(8)
              .py(3)
              .rounded(5)
              .text_size(11)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, cx) => this.closeReviewComposer(cx))
              .child(tr("Cancel", "取消")),
          )
          .child(
            div()
              .id("files-rc-comp-save")
              .px(9)
              .py(3)
              .rounded(5)
              .border_1()
              .border_color(hasText ? accent : t.border)
              .bg(hasText ? (withAlpha(accent, "1f") ?? t.raised) : t.raised)
              .text_size(11)
              .text_color(hasText ? t.foreground : t.dim)
              .when(hasText, (e) => e.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.saveReviewComposer(cx, false)))
              .child(composer.editingId ? tr("Update", "更新") : tr("Add", "添加")),
          )
          .child(
            div()
              .id("files-rc-comp-send")
              .px(9)
              .py(3)
              .rounded(5)
              .bg(hasText && !this.reviewSendingReqId ? t.solid : t.raised)
              .text_size(11)
              .text_color(hasText && !this.reviewSendingReqId ? t.solid_foreground : t.dim)
              .when(hasText && !this.reviewSendingReqId, (e) => e.cursor_pointer().on_click((_e, cx) => this.saveReviewComposer(cx, true)))
              .child(tr("Send now", "立即发送")),
          ),
      );
  }

  renderReviewBar(t, allDrafts) {
    const { candidates, chosen } = this.reviewTargetInfo();
    const fileSet = new Set(allDrafts.map((c) => c.path));
    const accent = t.accent ?? "#3b82f6";
    const isWorkingAcp = Boolean(chosen && chosen.kind === "acp" && chosen.status === "working");
    const canSend = Boolean(allDrafts.length > 0 && chosen && !this.reviewSendingReqId);
    const statusColor = (st) => (st === "working" ? t.working : st === "blocked" ? t.blocked : st === "done" ? t.done : t.dim);

    const trigger = h_flex()
      .id("files-review-target-btn")
      .h(26)
      .max_w(210)
      .px(8)
      .gap(5)
      .items_center()
      .rounded(6)
      .bg(t.background)
      .border_1()
      .border_color(t.border)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_mouse_down("left", stopMouse)
      .on_click((_e, cx) => {
        this.reviewTargetPopupOpen = !this.reviewTargetPopupOpen;
        cx.notify();
      })
      .when(Boolean(chosen), (e) => e.child(div().w(6).h(6).flex_none().rounded(3).bg(statusColor(chosen.status))))
      .child(
        div()
          .min_w(0)
          .truncate()
          .text_size(11)
          .text_color(chosen ? t.foreground : t.dim)
          .child(chosen ? chosen.label : tr("No live agent", "无存活 Agent")),
      )
      .child(div().flex_none().text_size(9).text_color(t.dim).child("▾"));

    return v_flex()
      .id("files-review-bar")
      .flex_none()
      .px(10)
      .py(8)
      .gap(6)
      .border_t(1)
      .border_color(withAlpha(accent, "55") ?? t.border)
      .bg(t.raised)
      .when(Boolean(this.reviewError), (e) =>
        e.child(div().text_size(11).text_color(t.ansi1).whitespace_normal().child(this.reviewError)),
      )
      .child(
        h_flex()
          .w_full()
          .gap(6)
          .items_center()
          .flex_wrap()
          .child(
            div()
              .px(6)
              .py(2)
              .rounded(5)
              .bg(withAlpha(accent, "20") ?? t.background)
              .text_size(11)
              .font_semibold()
              .text_color(accent)
              .child(
                tr(
                  `${allDrafts.length} note${allDrafts.length === 1 ? "" : "s"} (${fileSet.size}f)`,
                  `${allDrafts.length} 条批注（${fileSet.size} 文件）`,
                ),
              ),
          )
          .child(
            div()
              .id("files-review-clear")
              .px(6)
              .py(2)
              .rounded(5)
              .text_size(11)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, cx) => {
                this.setReviewDrafts([]);
                this.reviewError = null;
                cx.notify();
              })
              .child(tr("Clear", "清空")),
          )
          .child(div().flex_1())
          .child(
            Popup.new("files-review-target-popup", trigger)
              .anchor("top_left")
              .when(this.reviewTargetPopupOpen, (el) =>
                el.content(
                  v_flex()
                    .w(240)
                    .max_h(220)
                    .p(4)
                    .gap(2)
                    .rounded(8)
                    .bg(t.popover ?? t.background)
                    .border_1()
                    .border_color(t.border)
                    .overflow_y_scroll()
                    .on_mouse_down("left", stopMouse)
                    .children(
                      candidates.length
                        ? candidates.map((c) => {
                            const active = chosen?.address === c.address;
                            return h_flex()
                              .id(`files-target-${c.address}`)
                              .h(26)
                              .px(8)
                              .gap(6)
                              .items_center()
                              .rounded(6)
                              .cursor_pointer()
                              .when(active, (x) => x.bg(t.selected))
                              .hover((s) => s.bg(t.hover))
                              .on_click((_e, cx) => {
                                this.reviewTargetOverride = c.address;
                                this.reviewTargetPopupOpen = false;
                                cx.notify();
                              })
                              .child(div().w(6).h(6).flex_none().rounded(3).bg(statusColor(c.status)))
                              .child(div().flex_1().min_w(0).truncate().text_size(11.5).text_color(t.foreground).child(c.label))
                              .child(
                                div()
                                  .flex_none()
                                  .px(4)
                                  .py(1)
                                  .rounded(4)
                                  .bg(t.raised)
                                  .text_size(9.5)
                                  .text_color(t.dim)
                                  .child(c.kind === "acp" ? "ACP" : "CLI"),
                              );
                          })
                        : [div().p(8).text_size(11).text_color(t.dim).child(tr("No live sessions", "暂无存活会话"))],
                    ),
                ),
              ),
          )
          .when(isWorkingAcp, (e) =>
            e.child(
              div()
                .id("files-review-steer")
                .h(26)
                .px(7)
                .flex()
                .items_center()
                .rounded(6)
                .border_1()
                .border_color(this.reviewSteerMode ? t.blocked : t.border)
                .bg(this.reviewSteerMode ? (withAlpha(t.blocked, "22") ?? t.background) : t.background)
                .text_size(10.5)
                .text_color(this.reviewSteerMode ? t.blocked : t.muted)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover))
                .on_click((_e, cx) => {
                  this.reviewSteerMode = !this.reviewSteerMode;
                  cx.notify();
                })
                .child(this.reviewSteerMode ? tr("Steer", "抢占") : tr("Queue", "排队")),
            ),
          )
          .child(
            div()
              .id("files-review-send")
              .h(26)
              .px(11)
              .flex()
              .items_center()
              .rounded(6)
              .bg(canSend ? t.solid : t.background)
              .text_size(11.5)
              .font_medium()
              .text_color(canSend ? t.solid_foreground : t.dim)
              .when(canSend, (e) => e.cursor_pointer().on_click((_e, cx) => this.sendFileReview(cx)))
              .child(this.reviewSendingReqId ? tr("Sending…", "发送中…") : tr("Send to Agent", "发给 Agent")),
          ),
      );
  }

  openPathMenu(relPath, isDir = false, machine = this.on, { inFilesTree = false } = {}) {
    const raw = String(relPath ?? "");
    const absInput = isAbsolutePath(raw) || raw === "~";
    const absolutePath = absInput ? raw : formatAbsolutePath(this.root, raw);
    const relativePath = absInput ? "" : raw.replace(/^[/\\]+/, "");
    if (!absolutePath && !relativePath) return;
    const createParent = isDir ? relativePath : parentDirOf(relativePath);
    openOverlay({
      mod: "menu",
      kind: "popup",
      width: 240,
      props: {
        tab: "file",
        target: {
          path: absolutePath || relativePath,
          absolutePath,
          relativePath,
          dir: Boolean(isDir),
          inFilesTree: Boolean(inFilesTree && this.root),
          createParent,
          on: machine ?? null,
          cwd: this.root || null,
        },
      },
    });
  }

  renderInlineTreeInputRow({ idPrefix, depth, iconPath, inputState, error, busy, confirmTitle, onConfirm, onCancel }, t) {
    if (!inputState) return null;
    const accent = t.accent ?? "#3b82f6";
    return v_flex()
      .id(`${idPrefix}-row`)
      .w_full()
      .flex_none()
      .pl(6 + depth * 15)
      .pr(6)
      .py(2)
      .gap(3)
      .on_mouse_down("left", stopMouse)
      .on_click((_e, cx) => cx.stop_propagation())
      .on_mouse_down_out((_e, cx) => {
        if (busy) return;
        const val = String(inputState?.value?.() ?? "").trim();
        if (idPrefix === "files-rename") {
          if (val && this.renaming && val !== this.renaming.oldName) {
            onConfirm(cx);
          } else {
            onCancel(cx);
          }
        } else if (!val) {
          onCancel(cx);
        }
      })
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          cx.stop_propagation();
          onCancel(cx);
        } else if (e.keystroke === "f2" && idPrefix === "files-rename") {
          cx.stop_propagation();
          this.cycleRenameSelection();
        }
      })
      .child(
        h_flex()
          .h(26)
          .w_full()
          .gap(5)
          .items_center()
          .child(div().w(12).flex_none())
          .child(svg(iconPath).size(13).flex_none().text_color(accent))
          .child(
            div()
              .id(`${idPrefix}-input`)
              .flex_1()
              .min_w(0)
              .h(22)
              .px(6)
              .flex()
              .items_center()
              .rounded(4)
              .bg(t.background)
              .border_1()
              .border_color(error ? (t.ansi1 ?? "#ef4444") : accent)
              .child(
                Input.new(inputState)
                  .w_full()
                  .h(18)
                  .text_size(12)
                  .text_color(t.foreground),
              ),
          )
          .child(
            div()
              .id(`${idPrefix}-confirm`)
              .w(18)
              .h(18)
              .flex_none()
              .flex()
              .items_center()
              .justify_center()
              .rounded(4)
              .cursor_pointer()
              .text_size(11)
              .text_color(t.muted)
              .hover(s => s.bg(t.hover).text_color(t.foreground))
              .tooltip(confirmTitle)
              .on_click((_e, cx) => { cx.stop_propagation(); onConfirm(cx); })
              .child("✓"),
          )
          .child(
            div()
              .id(`${idPrefix}-cancel`)
              .w(18)
              .h(18)
              .flex_none()
              .flex()
              .items_center()
              .justify_center()
              .rounded(4)
              .cursor_pointer()
              .text_size(11)
              .text_color(t.dim)
              .hover(s => s.bg(t.hover).text_color(t.foreground))
              .tooltip(tr("Cancel (Esc)", "取消 (Esc)"))
              .on_click((_e, cx) => { cx.stop_propagation(); onCancel(cx); })
              .child("×"),
          ),
      )
      .when(Boolean(error), el =>
        el.child(
          div()
            .id(`${idPrefix}-error`)
            .pl(17)
            .text_size(10.5)
            .text_color(t.ansi1 ?? "#ef4444")
            .whitespace_normal()
            .child(error),
        ),
      );
  }

  renderCreateRow(depth, t) {
    const c = this.creating;
    if (!c || !this.createInput) return null;
    return this.renderInlineTreeInputRow(
      {
        idPrefix: "files-create",
        depth,
        iconPath: `mods/files/${c.kind === "folder" ? "folder" : "file"}.svg`,
        inputState: this.createInput,
        error: c.error,
        busy: c.busy,
        confirmTitle: tr("Create (Enter)", "确认创建 (Enter)"),
        onConfirm: (cx) => this.commitCreate(cx),
        onCancel: (cx) => this.cancelCreate(cx),
      },
      t,
    );
  }

  renderRenameRow(depth, t) {
    const r = this.renaming;
    if (!r || !this.renameInput) return null;
    return this.renderInlineTreeInputRow(
      {
        idPrefix: "files-rename",
        depth,
        iconPath: `mods/files/${r.isDir ? "folder" : "file"}.svg`,
        inputState: this.renameInput,
        error: r.error,
        busy: r.busy,
        confirmTitle: tr("Rename (Enter)", "确认重命名 (Enter)"),
        onConfirm: (cx) => this.commitRename(cx),
        onCancel: (cx) => this.cancelRename(cx, true),
      },
      t,
    );
  }

  rows(prefix, depth, out, t, commentCountByPath = null) {
    if (out.length >= TOTAL || depth > 40) return out;
    const accent = t.accent ?? "#3b82f6";
    if (this.creating && this.creating.parentRel === prefix) {
      const createRow = this.renderCreateRow(depth, t);
      if (createRow) out.push(createRow);
    }
    for (const entry of this.entries.get(prefix) ?? []) {
      if (out.length >= TOTAL) break;
      const path = prefix ? `${prefix}/${entry.name}` : entry.name;
      const open = this.folders.has(path);
      if (this.renaming && this.renaming.path === path) {
        const renameRow = this.renderRenameRow(depth, t);
        if (renameRow) out.push(renameRow);
        if (entry.dir && open) this.rows(path, depth + 1, out, t, commentCountByPath);
        continue;
      }
      const selected = entry.dir
        ? (this.selectedTreeDir && this.selectedTreePath === path)
        : (this.selectedTreePath === path || (this.selectedTreePath == null && (this.selectedFile ?? this.file) === path));
      const hovered = this.hoveredTreePath === path;
      const mark = this.marks[`${this.root}/${path}`];
      const cCount = !entry.dir && commentCountByPath ? (commentCountByPath.get(this.repoPathFor(path)) ?? 0) : 0;
      out.push(h_flex().id(`file-${path}`).h(26).flex_none().pl(6 + depth * 15).pr(6).gap(6).items_center().rounded(6).cursor_pointer()
        .bg(selected ? (t.selected ?? t.raised) : "#00000000")
        .hover(s => s.bg(selected ? (t.selected ?? t.raised) : t.hover))
        .on_hover((on, cx) => {
          const next = on ? path : (this.hoveredTreePath === path ? null : this.hoveredTreePath);
          if (next !== this.hoveredTreePath) {
            this.hoveredTreePath = next;
            cx.notify();
          }
        })
        .on_mouse_down("right", (e, cx) => {
          stopMouse(e, cx);
          this.selectedTreePath = path;
          this.selectedTreeDir = Boolean(entry.dir);
          this.openPathMenu(path, entry.dir, this.on, { inFilesTree: true });
        })
        .on_click((_e, cx) => {
          cx.stop_propagation();
          this.treeHandle.focus();
          if (entry.dir) {
            this.selectedTreePath = path;
            this.selectedTreeDir = true;
            this.toggle(path, cx);
          } else {
            this.selectedTreePath = path;
            this.selectedTreeDir = false;
            this.fileOnOverride = null;
            this.pendingPreviewJumpLine = null;
            this.pendingPreviewJumpEndLine = null;
            this.previewJumpRange = null;
            this.show(path, cx);
          }
        })
        .child(entry.dir ? svg(`mods/files/chevron-${open ? "down" : "right"}.svg`).size(12).flex_none().text_color(t.dim) : div().w(12).flex_none())
        .child(svg(`mods/files/${entry.dir ? "folder" : "file"}.svg`).size(13).flex_none().text_color(selected ? t.foreground : t.muted))
        .child(div().flex_1().min_w(0).truncate().text_size(12.5).text_color(selected ? t.foreground : t.muted).child(entry.name))
        .when(cCount > 0, el => el.child(div().px(4).py(1).rounded(4).bg(withAlpha(accent, "22") ?? t.raised).text_size(9.5).font_semibold().text_color(accent).child(String(cCount))))
        .when(Boolean(mark), el => el.child(div().text_size(10.5).text_color(mark === "A" ? t.ansi2 : mark === "D" || mark === "U" ? t.ansi1 : t.blocked).child(mark)))
        .when(!this.on && hovered, el =>
          el.child(
            div()
              .id(`file-reveal-${path}`)
              .w(18)
              .h(18)
              .flex_none()
              .flex()
              .items_center()
              .justify_center()
              .rounded(4)
              .cursor_pointer()
              .text_color(t.dim)
              .hover(s => s.bg(t.raised ?? t.hover).text_color(t.foreground))
              .tooltip(entry.dir ? tr("Open in file manager", "在文件管理器中打开") : tr("Reveal in file manager", "在文件管理器中显示"))
              .on_mouse_down("left", stopMouse)
              .on_click((_e, cx) => {
                cx.stop_propagation();
                this.revealPath(path);
              })
              .child(svg("mods/files/folder-open.svg").size(12)),
          ),
        ));
      if (entry.dir && open) this.rows(path, depth + 1, out, t, commentCountByPath);
    }
    return out;
  }

  pillButton(id, label, active, t, onClick) {
    return div()
      .id(id)
      .px(7)
      .py(2)
      .rounded(5)
      .cursor_pointer()
      .text_size(11)
      .font_medium()
      .bg(active ? (t.selected ?? t.raised) : "#00000000")
      .border_1()
      .border_color(active ? (t.accent ?? t.border) : "#00000000")
      .text_color(active ? t.foreground : t.muted)
      .hover(s => s.bg(t.hover).text_color(t.foreground))
      .on_mouse_down("left", stopMouse)
      .on_click(onClick)
      .child(label);
  }

  iconButton(id, iconPath, active, title, t, onClick, compact = false) {
    return div()
      .id(id)
      .w(compact ? 20 : 24)
      .h(compact ? 20 : 24)
      .flex()
      .items_center()
      .justify_center()
      .rounded(5)
      .cursor_pointer()
      .bg(active ? (t.selected ?? t.raised) : "#00000000")
      .text_color(active ? t.foreground : t.muted)
      .hover(s => s.bg(t.hover).text_color(t.foreground))
      .tooltip(title)
      .on_mouse_down("left", stopMouse)
      .on_click(onClick)
      .child(svg(iconPath).size(compact ? 13 : 14));
  }

  renderThemePicker(t, kind, mdMode) {
    const useMd = kind.isMarkdown && mdMode !== "code";
    const list = useMd ? MD_THEMES : CODE_THEMES;
    const currentId = useMd ? this.mdThemeId() : this.codeThemeId();
    const resolved = useMd
      ? list.map(item => resolveMdTheme(item.id, t))
      : list.map(item => resolveCodeTheme(item.id, t));

    return v_flex()
      .id("files-theme-menu")
      .flex_none()
      .px(10)
      .py(8)
      .gap(6)
      .bg(t.surface ?? t.background)
      .border_b(1)
      .border_color(t.border)
      .child(div().text_size(11).font_medium().text_color(t.dim)
        .child(useMd ? tr("Markdown Theme", "Markdown 主题") : tr("Code Highlight Theme", "代码高亮主题")))
      .child(h_flex().flex_wrap().gap(6).children(resolved.map(item => {
        const active = item.id === currentId;
        const label = tr(item.name, item.zhName);
        return h_flex()
          .id(`files-theme-${item.id}`)
          .px(8)
          .py(4)
          .gap(6)
          .items_center()
          .rounded(6)
          .cursor_pointer()
          .bg(active ? (t.selected ?? t.raised) : t.background)
          .border_1()
          .border_color(active ? (t.accent ?? t.foreground) : t.border)
          .hover(s => s.bg(t.hover))
          .on_mouse_down("left", stopMouse)
          .on_click((_e, cx) => {
            setShared(useMd ? "files.mdTheme" : "files.codeTheme", item.id);
            this.themeMenuOpen = false;
            if (!useMd || mdMode === "code" || mdMode === "split") this.rebuildEditor();
            if (useMd && this.editingBlock !== null) {
              const idx = this.editingBlock;
              const wasCode = this.editingMode === "code";
              this.commitActiveInlineEdit(cx, false);
              if (wasCode) this.startCodeBlockEdit(idx, cx);
              else this.startBlockEdit(idx, cx);
              return;
            }
            cx.notify();
          })
          .child(h_flex().size(12).rounded(999).overflow_hidden().border_1().border_color(t.border)
            .child(div().w(6).h(12).bg(item.bgSwatch))
            .child(div().w(6).h(12).bg(item.swatch)))
          .child(div().text_size(11.5).text_color(active ? t.foreground : t.muted).child(label));
      })));
  }

  renderToolbar(t, kind, mdMode, treeOpen) {
    const lines = this.liveText ? this.liveText.split("\n").length : 0;
    const lineText = kind.isImage ? kind.label : tr(`${lines} lines`, `${lines} 行`);
    const useMdTheme = kind.isMarkdown && mdMode !== "code";
    const activeTheme = useMdTheme ? resolveMdTheme(this.mdThemeId(), t) : resolveCodeTheme(this.codeThemeId(), t);
    const themeLabel = tr(activeTheme.name, activeTheme.zhName);
    const copied = Date.now() < this.copiedUntil;
    const recentlySaved = !this.dirty && !this.saving && Date.now() < this.savedUntil;
    const mono = settings()?.font_family;
    const diskPath = this.file ? resolveDiskPath(this.file, this.root) : "";
    const fileMachine = this.activeFileOn();
    const isLocalFile = Boolean(diskPath && !fileMachine);
    const mark = this.file ? this.marks[diskPath] : null;
    const isExternalFile = Boolean(this.file && isAbsolutePath(this.file));
    const fileName = this.file ? this.file.split(/[\\/]/).pop() : "";
    const externalDir = isExternalFile ? this.file.slice(0, Math.max(0, this.file.lastIndexOf("/"))) : "";
    const openFileCommentCount = this.file
      ? this.reviewDrafts().filter((c) => c.path === this.repoPathFor(this.file)).length
      : 0;
    const accent = t.accent ?? "#3b82f6";

    return h_flex()
      .id("files-toolbar")
      .h(36)
      .flex_none()
      .px(8)
      .gap(6)
      .items_center()
      .justify_between()
      .bg(t.raised ?? t.surface)
      .border_b(1)
      .border_color(t.border)
      .child(
        h_flex().gap(6).items_center().min_w(0).flex_1()
          .child(
            div()
              .min_w(0)
              .truncate()
              .font_semibold()
              .text_size(12.5)
              .text_color(t.foreground)
              .when(Boolean(this.file), el =>
                el
                  .tooltip(diskPath)
                  .on_mouse_down("right", (e, cx) => {
                    stopMouse(e, cx);
                    this.openPathMenu(this.file, false, fileMachine);
                  }),
              )
              .child(fileName),
          )
          .when(isExternalFile && Boolean(externalDir), el =>
            el.child(
              div()
                .min_w(0)
                .max_w(180)
                .truncate()
                .px(5)
                .py(1)
                .rounded(4)
                .bg(t.background)
                .border_1()
                .border_color(t.border)
                .text_size(10)
                .text_color(t.dim)
                .tooltip(this.file)
                .child(externalDir),
            ),
          )
          .when(Boolean(mark), el => el.child(div().text_size(10.5).font_semibold().text_color(mark === "A" ? t.ansi2 : mark === "D" || mark === "U" ? t.ansi1 : t.blocked).child(mark)))
          .child(div().px(5).py(1).rounded(4).bg(t.background).border_1().border_color(t.border)
            .when(Boolean(mono), el => el.font_family(mono))
            .text_size(10).text_color(t.muted).child(kind.label))
          .when(!this.loadingFile && !this.fileError && !kind.isImage, el =>
            el.child(div().text_size(11).text_color(t.dim).flex_none().child(lineText)))
          .when(openFileCommentCount > 0, el =>
            el.child(
              div()
                .id("files-toolbar-comment-count")
                .px(5)
                .py(1)
                .rounded(4)
                .bg(withAlpha(accent, "20") ?? t.background)
                .text_size(10)
                .font_semibold()
                .text_color(accent)
                .flex_none()
                .child(tr(`${openFileCommentCount} note${openFileCommentCount === 1 ? "" : "s"}`, `${openFileCommentCount} 批注`)),
            ))
          .when(this.saving || this.dirty || recentlySaved, el =>
            el.child(
              div()
                .id("files-doc-status")
                .text_size(10.5)
                .font_medium()
                .text_color(this.dirty || this.saving ? (t.accent ?? t.working) : t.dim)
                .flex_none()
                .child(
                  this.saving
                    ? tr("Saving…", "保存中…")
                    : this.dirty
                      ? tr("Unsaved", "未保存")
                      : tr("Saved", "已保存")
                )
            ))
      )
      .child(
        h_flex().gap(4).items_center().flex_none()
          .when(kind.isMarkdown, el => el
            .child(this.pillButton("files-md-preview", tr("Preview", "预览"), mdMode === "preview", t, (_e, cx) => this.setMdMode("preview", cx)))
            .child(this.pillButton("files-md-code", tr("Code", "源码"), mdMode === "code", t, (_e, cx) => this.setMdMode("code", cx)))
            .child(this.pillButton("files-md-split", tr("Split", "分栏"), mdMode === "split", t, (_e, cx) => this.setMdMode("split", cx)))
          )
          .when(!kind.isImage && !this.truncated, el =>
            el.child(
              div()
                .id("files-autosave-toggle")
                .px(6)
                .py(2)
                .rounded(5)
                .cursor_pointer()
                .text_size(10.5)
                .font_medium()
                .bg(this.autoSaveEnabled() ? (withAlpha(accent, "1c") ?? t.selected ?? t.raised) : "#00000000")
                .border_1()
                .border_color(this.autoSaveEnabled() ? (withAlpha(accent, "66") ?? t.border) : t.border)
                .text_color(this.autoSaveEnabled() ? (t.accent ?? t.foreground) : t.dim)
                .hover(s => s.bg(t.hover).text_color(t.foreground))
                .tooltip(this.autoSaveEnabled()
                  ? tr("Auto Save is ON (saves on edit pause & blur). Click to turn off.", "默认自动保存已开启（编辑停顿或失焦时自动保存），点击关闭")
                  : tr("Auto Save is OFF. Click to turn on.", "自动保存已关闭，点击开启"))
                .on_mouse_down("left", stopMouse)
                .on_click((_e, cx) => this.toggleAutoSave(cx))
                .child(this.autoSaveEnabled() ? tr("Auto Save", "自动保存") : tr("Manual", "手动保存")),
            ),
          )
          .when(!kind.isImage && this.dirty && !this.truncated, el =>
            el.child(this.pillButton("files-save", this.saving ? tr("Saving…", "保存中…") : tr("Save", "保存"), true, t, (_e, cx) => this.saveFile(cx)))
          )
          .when(!kind.isImage && !this.loadingFile && !this.fileError, el =>
            el.child(this.iconButton(
              "files-find-btn",
              "mods/files/search.svg",
              this.findOpen,
              tr(`Find in file (${modKeyLabel()}F)`, `文件内查找 (${modKeyLabel()}F)`),
              t,
              (_e, cx) => (this.findOpen ? this.closeFind(cx) : this.openFind(false, cx)),
            )),
          )
          .when(!kind.isImage, el => el.child(
            h_flex()
              .id("files-theme-btn")
              .px(7)
              .py(2)
              .gap(5)
              .items_center()
              .rounded(5)
              .cursor_pointer()
              .bg(this.themeMenuOpen ? (t.selected ?? t.background) : t.background)
              .border_1()
              .border_color(this.themeMenuOpen ? (t.accent ?? t.border) : t.border)
              .hover(s => s.bg(t.hover))
              .on_mouse_down("left", stopMouse)
              .on_click((_e, cx) => { this.themeMenuOpen = !this.themeMenuOpen; cx.notify(); })
              .child(div().size(8).rounded(999).bg(activeTheme.swatch))
              .child(div().text_size(11).text_color(t.foreground).child(themeLabel))
              .child(div().text_size(10).text_color(t.dim).child("▾"))
          ))
          .when(!kind.isImage && !this.loadingFile && !this.fileError, el =>
            el.child(this.pillButton("files-copy", copied ? tr("Copied", "已复制") : tr("Copy", "复制"), copied, t, (_e, cx) => {
              try { cx.write_to_clipboard(this.liveText); } catch {}
              this.copiedUntil = Date.now() + 1800;
              cx.notify();
              cx.spawn(async cx => {
                await new Promise(r => setTimeout(r, 1850));
                if (Date.now() >= this.copiedUntil) cx.notify();
              });
            }))
          )
          .when(isLocalFile, el =>
            el
              .child(this.iconButton(
                "files-reveal",
                "mods/workspace-chrome/folder.svg",
                false,
                tr("Reveal in file manager", "在文件管理器中显示"),
                t,
                () => run("files.reveal", { path: diskPath, ...(this.root ? { cwd: this.root } : {}) }),
              ))
              .child(this.iconButton(
                "files-open-external",
                "mods/files/external-link.svg",
                false,
                tr("Open with default app", "用默认应用打开"),
                t,
                () => run("files.open_external", { path: diskPath, ...(this.root ? { cwd: this.root } : {}) }),
              )),
          )
          .child(this.iconButton(
            "files-toggle-tree",
            "mods/files/panel-right.svg",
            treeOpen,
            treeOpen ? tr("Collapse file tree", "收起文件目录") : tr("Expand file tree", "展开文件目录"),
            t,
            (_e, cx) => this.setTreeOpen(!treeOpen, cx)
          ))
      );
  }

  tableCellElement(blockIndex, row, col, rawText, isHeader, t, mdTheme, textViewOptions, blockHover, editable) {
    const rowKey = row < 0 ? "h" : String(row);
    const editingThisCell =
      this.editingCell?.blockIndex === blockIndex &&
      this.editingCell.row === row &&
      this.editingCell.col === col &&
      this.cellInput;
    const displayText = String(rawText ?? "");

    return div()
      .id(`files-md-cell-${blockIndex}-${rowKey}-${col}`)
      .flex_1()
      .min_w(0)
      .min_h(28)
      .px(10)
      .py(4)
      .when(col > 0, el => el.border_l(1).border_color(mdTheme.border))
      .when(editingThisCell, el =>
        el
          .bg(mdTheme.background)
          .border_1()
          .border_color(mdTheme.textView.link ?? t.accent ?? mdTheme.border)
          .child(
            div()
              .id("files-md-table-cell-editor")
              .w_full()
              .child(
                Input.new(this.cellInput)
                  .w_full()
                  .h(20)
                  .text_size(12.5)
                  .when(isHeader, s => s.font_semibold())
                  .text_color(mdTheme.textView.foreground)
              )
          )
      )
      .when(!editingThisCell, el =>
        el
          .when(editable, cell =>
            cell
              .cursor_text()
              .hover(s => s.bg(blockHover))
              .on_mouse_down("left", stopMouse)
              .on_click((_e, cx) => {
                cx.stop_propagation();
                if (Date.now() - this.lastLinkClickAt < 200) return;
                this.startTableCellEdit(blockIndex, row, col, cx);
              })
          )
          .child(
            displayText
              ? (
                INLINE_MD_RE.test(displayText)
                  ? TextView.markdown(
                      `files-md-cell-tv-${this.file}-${blockIndex}-${rowKey}-${col}`,
                      prepareBlockMarkdown(
                        isHeader ? `**${displayText}**` : displayText,
                        this.doc.defs,
                        this.remoteImages,
                        this.file,
                        { math: { color: mdTheme.textView.foreground, fontSize: 12.5, bold: isHeader } }
                      ),
                      textViewOptions
                    )
                      .w_full()
                      .min_w(0)
                      .text_color(mdTheme.textView.foreground)
                      .selectable(false)
                      .scrollable(false)
                      .on_link_click((url, cx) => this.openLink(url, cx))
                  : div()
                      .w_full()
                      .min_h(20)
                      .text_size(12.5)
                      .when(isHeader, s => s.font_semibold())
                      .text_color(mdTheme.textView.foreground)
                      .child(displayText)
              )
              : div().w_full().min_h(20)
          )
      );
  }

  tableActionButton(id, label, t, mdTheme, blockHover, onClick) {
    return div()
      .id(id)
      .px(6)
      .py(1)
      .rounded(4)
      .cursor_pointer()
      .text_size(10.5)
      .text_color(mdTheme.textView.muted)
      .hover(s => s.bg(blockHover).text_color(mdTheme.textView.foreground))
      .on_mouse_down("left", stopMouse)
      .on_click((_e, cx) => {
        cx.stop_propagation();
        onClick(cx);
      })
      .child(label);
  }

  renderTableBlock(i, block, table, t, mdTheme, textViewOptions, blockHover, editable) {
    const isActive = this.editingCell?.blockIndex === i;
    const showControls = editable && (this.hoveredTable === i || isActive);
    const colCount = Math.max(1, table.headers.length);

    return v_flex()
      .id(`files-md-table-${i}`)
      .w_full()
      .min_w(0)
      .my(3)
      .gap(3)
      .key_context("FilesMdTable")
      .on_hover((hovered, cx) => {
        const next = hovered ? i : (this.hoveredTable === i ? null : this.hoveredTable);
        if (next === this.hoveredTable) return;
        this.hoveredTable = next;
        cx.notify();
      })
      .on_mouse_down_out((_e, cx) => {
        if (this.editingCell?.blockIndex === i) {
          this.commitTableCellEdit(cx);
        }
      })
      .on_action("files.tableNext", (_e, cx) => this.stepTableCell(1, cx))
      .on_action("files.tablePrev", (_e, cx) => this.stepTableCell(-1, cx))
      .on_action("files.tableEnter", (_e, cx) => this.stepTableRow(1, cx))
      .on_action("files.tableEscape", (_e, cx) => this.commitTableCellEdit(cx))
      .on_key_down((e, cx) => {
        if (e.key === "up" && !e.modifiers?.shift && !e.modifiers?.control && !e.modifiers?.alt && !e.modifiers?.platform) {
          cx.stop_propagation();
          this.stepTableRow(-1, cx);
        } else if (e.key === "down" && !e.modifiers?.shift && !e.modifiers?.control && !e.modifiers?.alt && !e.modifiers?.platform) {
          cx.stop_propagation();
          this.stepTableRow(1, cx);
        } else if (e.key === "escape") {
          cx.stop_propagation();
          this.commitTableCellEdit(cx);
        } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
          cx.stop_propagation();
          this.saveFile(cx);
        }
      })
      .child(
        v_flex()
          .w_full()
          .rounded(6)
          .overflow_hidden()
          .border_1()
          .border_color(mdTheme.border)
          .bg(mdTheme.background)
          .child(
            h_flex()
              .w_full()
              .items_stretch()
              .bg(mdTheme.textView.code_background ?? mdTheme.surface ?? mdTheme.background)
              .when(table.rows.length > 0, el => el.border_b(1).border_color(mdTheme.border))
              .children(table.headers.map((cell, c) =>
                this.tableCellElement(i, -1, c, cell, true, t, mdTheme, textViewOptions, blockHover, editable)
              ))
          )
          .children(table.rows.map((rowCells, r) =>
            h_flex()
              .w_full()
              .items_stretch()
              .bg(r % 2 === 1 ? (mdTheme.surface ?? mdTheme.background) : mdTheme.background)
              .when(r < table.rows.length - 1, el => el.border_b(1).border_color(mdTheme.border))
              .children(Array.from({ length: colCount }, (_, c) =>
                this.tableCellElement(i, r, c, rowCells?.[c] ?? "", false, t, mdTheme, textViewOptions, blockHover, editable)
              ))
          ))
      )
      .when(showControls, el =>
        el.child(
          h_flex()
            .gap(4)
            .px(2)
            .items_center()
            .child(this.tableActionButton(`files-table-add-row-${i}`, tr("+ Row", "+ 行"), t, mdTheme, blockHover, cx =>
              this.mutateTable(i, tbl => {
                tbl.rows.push(Array(colCount).fill(""));
                return { row: tbl.rows.length - 1, col: 0 };
              }, cx)
            ))
            .child(this.tableActionButton(`files-table-add-col-${i}`, tr("+ Col", "+ 列"), t, mdTheme, blockHover, cx =>
              this.mutateTable(i, tbl => {
                tbl.headers.push("");
                tbl.alignments.push(null);
                for (const r of tbl.rows) r.push("");
                return { row: -1, col: tbl.headers.length - 1 };
              }, cx)
            ))
            .when(table.rows.length > 0, b =>
              b.child(this.tableActionButton(`files-table-del-row-${i}`, tr("- Row", "- 行"), t, mdTheme, blockHover, cx =>
                this.mutateTable(i, tbl => {
                  tbl.rows.pop();
                  return null;
                }, cx)
              ))
            )
            .when(colCount > 1, b =>
              b.child(this.tableActionButton(`files-table-del-col-${i}`, tr("- Col", "- 列"), t, mdTheme, blockHover, cx =>
                this.mutateTable(i, tbl => {
                  tbl.headers.pop();
                  tbl.alignments.pop();
                  for (const r of tbl.rows) r.pop();
                  return null;
                }, cx)
              ))
            )
            .child(this.tableActionButton(`files-table-raw-${i}`, tr("Raw", "源码"), t, mdTheme, blockHover, cx =>
              this.startBlockEdit(i, cx)
            ))
        )
      );
  }

  releaseMermaidScrollHandles() {
    if (this.mermaidScrollHandles) {
      for (const h of this.mermaidScrollHandles.values()) {
        try { h?.release?.(); } catch {}
      }
      this.mermaidScrollHandles.clear();
    }
    this.mermaidViewportWidths?.clear?.();
    this.mermaidPan = null;
    this.mermaidPanAnchor = null;
    this.lastMermaidStageBounds = null;
  }

  ensureMermaidScrollHandle(scrollKey) {
    if (!this.mermaidScrollHandles) this.mermaidScrollHandles = new Map();
    if (this.mermaidScrollHandles.has(scrollKey)) {
      const hit = this.mermaidScrollHandles.get(scrollKey);
      this.mermaidScrollHandles.delete(scrollKey);
      this.mermaidScrollHandles.set(scrollKey, hit);
      return hit;
    }
    while (this.mermaidScrollHandles.size >= 64) {
      const oldestKey = this.mermaidScrollHandles.keys().next().value;
      if (oldestKey === undefined) break;
      const oldest = this.mermaidScrollHandles.get(oldestKey);
      this.mermaidScrollHandles.delete(oldestKey);
      try { oldest?.release?.(); } catch {}
    }
    const created = ScrollHandle.new();
    this.mermaidScrollHandles.set(scrollKey, created);
    return created;
  }

  applyMermaidScrollLeft(scrollKey, nextScrollLeft, viewportWidth, cx) {
    const handle = this.ensureMermaidScrollHandle(scrollKey);
    const clamped = Math.max(0, nextScrollLeft);
    if (typeof handle?.set_offset === "function") {
      this.mermaidPanAnchor = null;
      handle.set_offset(-clamped, 0);
    } else {
      this.mermaidPanAnchor = {
        scrollKey,
        left: Math.max(0, Math.round(clamped)),
        width: Math.max(1, Math.round(viewportWidth || 1)),
      };
      handle.scroll_to_item(1);
    }
    cx?.notify?.();
  }

  updateMermaidPan(e, cx) {
    const pan = this.mermaidPan;
    if (!pan) return;
    if (e?.pressed_button !== undefined && e.pressed_button !== "left") {
      this.finishMermaidPan(e, cx);
      return;
    }
    const posX = e?.position?.x ?? pan.startX;
    const dx = posX - pan.startX;
    if (!pan.dragging && Math.abs(dx) > 4) {
      pan.dragging = true;
      this.codeBlockPress = null;
    }
    if (!pan.dragging) return;
    const nextScrollLeft = Math.max(0, Math.min(pan.maxScroll, pan.startScrollLeft - dx));
    if (Math.abs(nextScrollLeft - pan.currentScrollLeft) >= 0.5) {
      pan.currentScrollLeft = nextScrollLeft;
      this.applyMermaidScrollLeft(pan.scrollKey, nextScrollLeft, pan.viewportWidth, cx);
    }
  }

  finishMermaidPan(_e, cx) {
    const pan = this.mermaidPan;
    if (!pan) return false;
    const wasDragging = Boolean(pan.dragging);
    this.mermaidPan = null;
    this.mermaidPanAnchor = null;
    if (wasDragging) cx?.notify?.();
    return wasDragging;
  }

  renderMermaidBlock(i, block, fence, t, mdTheme, textViewOptions, blockHover, editable) {
    const isEditingBody = this.editingBlock === i && this.editingMode === "code" && this.blockEditor;
    const isEditingLang = this.editingCodeLang?.blockIndex === i && this.codeLangInput;
    const showSource = this.mermaidSourceBlocks.has(i);
    const zoom = this.mermaidZoom.get(i) ?? 1;
    const zoomPct = Math.round(zoom * 100);
    const codeBg = mdTheme.textView.code_background ?? mdTheme.surface ?? mdTheme.background;
    const diagramBg = mdTheme.surface ?? mdTheme.background;
    const mono = settings()?.font_family;
    const editorHeight = Math.max(54, Math.min(420, this.blockEditorRows * 19 + 12));
    const currentSource = isEditingBody ? this.blockEditor.value() : fence.body;
    const rendered = currentSource.trim() ? this.getCachedMermaid(currentSource, mdTheme, zoom) : null;

    const diagramPreview = (idPrefix, { bodyId = null, allowClickEdit = false } = {}) => {
      if (!currentSource.trim()) {
        return div()
          .when(Boolean(bodyId), (el) => el.id(bodyId))
          .px(12)
          .py(14)
          .when(Boolean(mono), s => s.font_family(mono))
          .text_size(12)
          .text_color(mdTheme.textView.muted)
          .child(tr("Empty Mermaid diagram · click to write", "空 Mermaid 图表 · 点击编写"));
      }
      if (!rendered || !rendered.ok) {
        return v_flex()
          .when(Boolean(bodyId), (el) => el.id(bodyId))
          .w_full()
          .gap(6)
          .px(10)
          .py(8)
          .child(
            h_flex()
              .w_full()
              .px(8)
              .py(5)
              .gap(6)
              .items_center()
              .rounded(5)
              .bg(withAlpha(t.blocked ?? "#d97706", "1a") ?? codeBg)
              .border_1()
              .border_color(withAlpha(t.blocked ?? "#d97706", "55") ?? mdTheme.border)
              .child(div().text_size(11).font_semibold().text_color(t.blocked ?? "#d97706").child(tr("Mermaid render fallback", "Mermaid 语法暂不支持或有误")))
              .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(mdTheme.textView.muted).child(rendered?.error || ""))
          )
          .when(!isEditingBody, el =>
            el.child(
              TextView.markdown(`files-md-mermaid-fallback-${this.file}-${i}`, block.raw, textViewOptions)
                .w_full()
                .min_w(0)
                .text_color(mdTheme.textView.foreground)
                .selectable(true)
                .scrollable(false)
            )
          );
      }

      const scrollKey = `${idPrefix}-${i}`;
      const viewportW = this.mermaidViewportWidths?.get(scrollKey) ?? 0;
      const isWide = viewportW > 0 && rendered.width + 24 > viewportW;
      const isDraggingThis = Boolean(this.mermaidPan?.dragging && this.mermaidPan?.scrollKey === scrollKey);
      const scrollHandle = this.mermaidScrollHandles?.get(scrollKey) ?? null;
      const panAnchor = this.mermaidPanAnchor?.scrollKey === scrollKey ? this.mermaidPanAnchor : null;
      const imgMd = `<img src="${rendered.dataUrl}" width="${rendered.width}" height="${rendered.height}" alt="${escapeXml(rendered.label)}" />`;

      const scroller = h_flex()
        .id(`${idPrefix}-scroll-${i}`)
        .w_full()
        .min_w(0)
        .relative()
        .overflow_x_scrollbar()
        .mode("always")
        .when(Boolean(scrollHandle), (sc) => sc.track_scroll(scrollHandle))
        .bg(diagramBg)
        .child(
          h_flex()
            .id(`${idPrefix}-stage-${i}`)
            .min_w_full()
            .px(12)
            .pt(12)
            .pb(isWide ? 20 : 12)
            .justify_center()
            .on_mouse_down("left", (e) => {
              this.lastMermaidStageBounds = { scrollKey, bounds: e?.bounds ?? null };
            })
            .child(
              div()
                .w(rendered.width)
                .flex_none()
                .child(
                  TextView.markdown(`${idPrefix}-tv-${this.file}-${i}-${zoomPct}`, imgMd, textViewOptions)
                    .w(rendered.width)
                    .text_color(mdTheme.textView.foreground)
                    .selectable(false)
                    .scrollable(false)
                )
            )
        )
        .when(Boolean(panAnchor), (sc) =>
          sc.child(
            div()
              .id(`${idPrefix}-pan-anchor-${i}`)
              .absolute()
              .top(0)
              .left(panAnchor.left)
              .w(panAnchor.width)
              .h(1)
          )
        );

      return div()
        .id(bodyId || `${idPrefix}-viewport-${i}`)
        .w_full()
        .min_w(0)
        .on_size_change((size, cx) => {
          const w = Math.round(size?.width ?? 0);
          if (w <= 0) return;
          const prev = this.mermaidViewportWidths.get(scrollKey);
          const wideNow = rendered.width + 24 > w;
          let changed = false;
          if (prev !== w) {
            this.mermaidViewportWidths.set(scrollKey, w);
            changed = true;
          }
          if (wideNow && !this.mermaidScrollHandles.has(scrollKey)) {
            this.ensureMermaidScrollHandle(scrollKey);
            changed = true;
          }
          if (changed) cx.notify();
        })
        .when(isDraggingThis, (el) => el.cursor_grabbing())
        .when(!isDraggingThis && isWide, (el) => el.cursor_grab())
        .when(!isDraggingThis && !isWide && allowClickEdit, (el) => el.cursor_pointer())
        .when(isWide, (el) => el.on_mouse_move((e, cx) => this.updateMermaidPan(e, cx)))
        .on_mouse_down("left", (e, cx) => {
          const vpBounds = e?.bounds ?? null;
          const posX = e?.position?.x ?? 0;
          const posY = e?.position?.y ?? 0;
          if (isWide && vpBounds && posY >= vpBounds.y + vpBounds.height - 16) {
            this.codeBlockPress = null;
            this.mermaidPan = null;
            return;
          }
          const stageBounds = this.lastMermaidStageBounds?.scrollKey === scrollKey ? this.lastMermaidStageBounds.bounds : null;
          const vpW = vpBounds?.width ?? viewportW ?? 0;
          const contentW = Math.max(stageBounds?.width ?? 0, rendered.width + 24);
          const maxScroll = vpW > 0 ? Math.max(0, contentW - vpW) : 0;
          if (maxScroll > 1) {
            const startScrollLeft = stageBounds && vpBounds
              ? Math.max(0, Math.min(maxScroll, vpBounds.x - stageBounds.x))
              : (typeof scrollHandle?.offset === "function" ? Math.max(0, -scrollHandle.offset().x) : 0);
            this.mermaidPan = {
              scrollKey,
              dragging: false,
              startX: posX,
              startY: posY,
              startScrollLeft,
              currentScrollLeft: startScrollLeft,
              maxScroll,
              viewportWidth: vpW,
            };
            cx?.notify?.();
          } else {
            this.mermaidPan = null;
          }
          if (allowClickEdit) {
            this.codeBlockPress = { index: i, x: posX, y: posY };
          }
        })
        .on_mouse_up("left", (e, cx) => {
          const dragged = this.finishMermaidPan(e, cx);
          if (dragged) {
            this.codeBlockPress = null;
            return;
          }
          if (!allowClickEdit) return;
          const press = this.codeBlockPress;
          this.codeBlockPress = null;
          const commitOut = this.committedOut;
          this.committedOut = null;
          if (!press || press.index !== i) return;
          const dx = (e.position?.x ?? press.x) - press.x;
          const dy = (e.position?.y ?? press.y) - press.y;
          if (dx * dx + dy * dy > 64) return;
          const targetIndex = commitOut && i > commitOut.editedIdx ? i + commitOut.delta : i;
          if (this.doc?.blocks?.[targetIndex]) this.startCodeBlockEdit(targetIndex, cx, "end");
        })
        .child(scroller);
    };

    return v_flex()
      .id(`files-md-mermaid-block-${i}`)
      .w_full()
      .min_w(0)
      .my(4)
      .rounded(6)
      .overflow_hidden()
      .bg(codeBg)
      .border_1()
      .border_color(isEditingBody ? (mdTheme.textView.link ?? t.accent ?? mdTheme.border) : mdTheme.border)
      .when(isEditingBody, el =>
        el
          .on_mouse_down("left", stopMouse)
          .on_mouse_down_out((_e, cx) => this.commitBlockEdit(cx))
          .on_key_down((e, cx) => {
            if (e.key === "escape" || e.keystroke === "cmd-enter" || e.keystroke === "ctrl-enter") {
              cx.stop_propagation();
              this.commitBlockEdit(cx);
            } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
              cx.stop_propagation();
              this.saveFile(cx);
            }
          })
      )
      .child(
        h_flex()
          .h(28)
          .px(10)
          .gap(6)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(mdTheme.border)
          .child(
            h_flex()
              .gap(6)
              .items_center()
              .child(
                isEditingLang
                  ? div()
                      .id("files-md-code-lang-input")
                      .w(110)
                      .on_mouse_down("left", stopMouse)
                      .on_mouse_down_out((_e, cx) => this.commitCodeLangEdit(cx))
                      .on_key_down((e, cx) => {
                        if (e.key === "escape") {
                          cx.stop_propagation();
                          this.commitCodeLangEdit(cx);
                        } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
                          cx.stop_propagation();
                          this.saveFile(cx);
                        }
                      })
                      .child(
                        Input.new(this.codeLangInput)
                          .w_full()
                          .h(20)
                          .when(Boolean(mono), s => s.font_family(mono))
                          .text_size(11)
                          .text_color(mdTheme.textView.foreground)
                      )
                  : div()
                      .id(`files-md-code-lang-${i}`)
                      .px(5)
                      .py(1)
                      .rounded(4)
                      .when(Boolean(mono), s => s.font_family(mono))
                      .text_size(11)
                      .font_medium()
                      .text_color(mdTheme.textView.link ?? t.accent ?? mdTheme.textView.foreground)
                      .when(editable, s =>
                        s
                          .cursor_pointer()
                          .hover(h => h.bg(blockHover))
                          .on_mouse_down("left", stopMouse)
                          .on_click((_e, cx) => {
                            cx.stop_propagation();
                            this.startCodeLangEdit(i, cx);
                          })
                      )
                      .child(fence.lang || "mermaid")
              )
              .when(Boolean(rendered?.ok && rendered?.label), el =>
                el.child(
                  div()
                    .px(5)
                    .py(1)
                    .rounded(4)
                    .bg(mdTheme.background)
                    .border_1()
                    .border_color(mdTheme.border)
                    .text_size(10)
                    .text_color(mdTheme.textView.muted)
                    .child(rendered.label)
                )
              )
          )
          .child(
            h_flex()
              .gap(3)
              .items_center()
              .when(!showSource && Boolean(rendered?.ok), el =>
                el
                  .child(
                    this.tableActionButton(`files-md-mermaid-zoom-out-${i}`, "−", t, mdTheme, blockHover, cx => {
                      const next = Math.max(0.5, Math.round((zoom - 0.25) * 100) / 100);
                      this.mermaidZoom.set(i, next);
                      cx.notify();
                    })
                  )
                  .child(
                    this.tableActionButton(`files-md-mermaid-zoom-reset-${i}`, `${zoomPct}%`, t, mdTheme, blockHover, cx => {
                      this.mermaidZoom.set(i, 1);
                      cx.notify();
                    })
                  )
                  .child(
                    this.tableActionButton(`files-md-mermaid-zoom-in-${i}`, "+", t, mdTheme, blockHover, cx => {
                      const next = Math.min(2, Math.round((zoom + 0.25) * 100) / 100);
                      this.mermaidZoom.set(i, next);
                      this.ensureMermaidScrollHandle(`files-md-mermaid-${i}`);
                      cx.notify();
                    })
                  )
              )
              .when(!isEditingBody, el =>
                el.child(
                  this.tableActionButton(
                    `files-md-mermaid-toggle-${i}`,
                    showSource ? tr("Diagram", "图表") : tr("Source", "源码"),
                    t,
                    mdTheme,
                    blockHover,
                    cx => {
                      if (this.mermaidSourceBlocks.has(i)) this.mermaidSourceBlocks.delete(i);
                      else this.mermaidSourceBlocks.add(i);
                      cx.notify();
                    }
                  )
                )
              )
              .when(editable && !isEditingBody, el =>
                el.child(
                  this.tableActionButton(`files-md-mermaid-edit-${i}`, tr("Edit", "编辑"), t, mdTheme, blockHover, cx => {
                    this.startCodeBlockEdit(i, cx, "end");
                  })
                )
              )
              .when(isEditingBody, el =>
                el.child(
                  this.tableActionButton(`files-md-mermaid-done-${i}`, tr("Done", "完成"), t, mdTheme, blockHover, cx => {
                    this.commitBlockEdit(cx);
                  })
                )
              )
              .child(
                this.tableActionButton(`files-md-mermaid-copy-${i}`, tr("Copy", "复制"), t, mdTheme, blockHover, cx => {
                  try { cx.write_to_clipboard(currentSource); } catch {}
                  notify({ title: tr("Copied Mermaid source", "已复制 Mermaid 源码"), level: "info" });
                })
              )
          )
      )
      .when(isEditingBody, el =>
        el
          .child(
            div()
              .id("files-md-code-editor")
              .w_full()
              .h(editorHeight)
              .px(6)
              .py(4)
              .child(Editor.new(this.blockEditor).size_full().bg(codeBg))
          )
          .child(
            v_flex()
              .w_full()
              .border_t(1)
              .border_color(mdTheme.border)
              .child(diagramPreview("files-md-mermaid-live", { bodyId: `files-md-mermaid-live-body-${i}`, allowClickEdit: false }))
          )
      )
      .when(!isEditingBody && showSource, el =>
        el.child(
          div()
            .id(`files-md-mermaid-source-${i}`)
            .w_full()
            .min_w(0)
            .px(10)
            .py(6)
            .when(editable, body =>
              body
                .cursor_text()
                .hover(s => s.bg(blockHover))
                .on_mouse_down("left", e => {
                  this.codeBlockPress = { index: i, x: e.position?.x ?? 0, y: e.position?.y ?? 0 };
                })
                .on_mouse_up("left", (e, cx) => {
                  const press = this.codeBlockPress;
                  this.codeBlockPress = null;
                  const commitOut = this.committedOut;
                  this.committedOut = null;
                  if (!press || press.index !== i) return;
                  const dx = (e.position?.x ?? press.x) - press.x;
                  const dy = (e.position?.y ?? press.y) - press.y;
                  if (dx * dx + dy * dy > 64) return;
                  const targetIndex = commitOut && i > commitOut.editedIdx ? i + commitOut.delta : i;
                  if (this.doc?.blocks?.[targetIndex]) this.startCodeBlockEdit(targetIndex, cx, "end");
                })
            )
            .child(
              TextView.markdown(`files-md-mermaid-src-tv-${this.file}-${i}`, block.raw, textViewOptions)
                .w_full()
                .min_w(0)
                .text_color(mdTheme.textView.foreground)
                .selectable(true)
                .scrollable(false)
            )
        )
      )
      .when(!isEditingBody && !showSource, el =>
        el.child(diagramPreview("files-md-mermaid", { bodyId: `files-md-mermaid-body-${i}`, allowClickEdit: editable }))
      );
  }

  renderMathBlock(i, block, latex, isFenced, fence, t, mdTheme, textViewOptions, blockHover, editable) {
    const isEditing =
      this.editingBlock === i &&
      this.blockEditor &&
      ((isFenced && this.editingMode === "code") || (!isFenced && this.editingMode === "block"));
    const codeBg = mdTheme.textView.code_background ?? mdTheme.surface ?? mdTheme.background;
    const mono = settings()?.font_family;
    const liveLatex = isEditing
      ? (isFenced ? this.blockEditor.value().trim() : (parseMathBlock(this.blockEditor.value())?.body ?? this.blockEditor.value().trim()))
      : String(latex ?? "").trim();
    const rendered = liveLatex ? this.getCachedDisplayMath(liveLatex, mdTheme) : null;
    const editorHeight = Math.max(44, Math.min(360, this.blockEditorRows * 20 + 12));

    const formulaView = (idPrefix) => {
      if (!liveLatex) {
        return div()
          .px(12)
          .py(10)
          .text_size(12)
          .text_color(mdTheme.textView.muted)
          .child(tr("Empty formula · click to write LaTeX", "空公式 · 点击输入 LaTeX"));
      }
      if (!rendered || !rendered.ok) {
        return v_flex()
          .w_full()
          .px(12)
          .py(8)
          .gap(4)
          .child(div().text_size(11).text_color(t.blocked ?? "#d97706").child(rendered?.error || tr("Formula error", "公式解析错误")))
          .child(
            div()
              .when(Boolean(mono), s => s.font_family(mono))
              .text_size(12)
              .text_color(mdTheme.textView.foreground)
              .whitespace_normal()
              .child(liveLatex)
          );
      }
      const imgMd = `<img src="${rendered.dataUrl}" width="${rendered.width}" height="${rendered.height}" alt="${escapeXml(liveLatex.slice(0, 80))}" />`;
      return h_flex()
        .id(`${idPrefix}-scroll-${i}`)
        .w_full()
        .min_w(0)
        .overflow_x_scrollbar()
        .mode("always")
        .child(
          h_flex()
            .min_w_full()
            .px(12)
            .pt(10)
            .pb(16)
            .justify_center()
            .child(
              div()
                .w(rendered.width)
                .flex_none()
                .child(
                  TextView.markdown(`${idPrefix}-tv-${this.file}-${i}`, imgMd, textViewOptions)
                    .w(rendered.width)
                    .text_color(mdTheme.textView.foreground)
                    .selectable(false)
                    .scrollable(false)
                )
            )
        );
    };

    if (isEditing) {
      return v_flex()
        .id(isFenced ? "files-md-code-editor" : "files-md-block-editor")
        .w_full()
        .min_w(0)
        .my(4)
        .rounded(6)
        .overflow_hidden()
        .bg(codeBg)
        .border_1()
        .border_color(mdTheme.textView.link ?? t.accent ?? mdTheme.border)
        .on_mouse_down("left", stopMouse)
        .on_mouse_down_out((_e, cx) => this.commitBlockEdit(cx))
        .on_key_down((e, cx) => {
          if (e.key === "escape" || e.keystroke === "cmd-enter" || e.keystroke === "ctrl-enter") {
            cx.stop_propagation();
            this.commitBlockEdit(cx);
          } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
            cx.stop_propagation();
            this.saveFile(cx);
          }
        })
        .child(
          h_flex()
            .h(24)
            .px(10)
            .items_center()
            .justify_between()
            .border_b(1)
            .border_color(mdTheme.border)
            .child(div().when(Boolean(mono), s => s.font_family(mono)).text_size(10.5).text_color(mdTheme.textView.muted).child(isFenced ? (fence?.lang || "math") : "LaTeX Math"))
            .child(this.tableActionButton(`files-md-math-done-${i}`, tr("Done", "完成"), t, mdTheme, blockHover, cx => this.commitBlockEdit(cx)))
        )
        .child(
          div()
            .w_full()
            .h(editorHeight)
            .px(6)
            .py(4)
            .child(Editor.new(this.blockEditor).size_full().bg(codeBg))
        )
        .child(
          div()
            .w_full()
            .bg(mdTheme.background)
            .border_t(1)
            .border_color(mdTheme.border)
            .child(formulaView("files-md-math-live"))
        );
    }

    return v_flex()
      .id(`files-md-math-block-${i}`)
      .w_full()
      .min_w(0)
      .my(4)
      .rounded(6)
      .bg(mdTheme.surface ?? mdTheme.background)
      .border_1()
      .border_color(mdTheme.border)
      .when(editable, el =>
        el
          .cursor_text()
          .hover(s => s.bg(blockHover))
          .on_mouse_down("left", e => {
            if (isFenced) this.codeBlockPress = { index: i, x: e.position?.x ?? 0, y: e.position?.y ?? 0 };
            else this.blockPress = { index: i, x: e.position?.x ?? 0, y: e.position?.y ?? 0 };
          })
          .on_mouse_up("left", (e, cx) => {
            const press = isFenced ? this.codeBlockPress : this.blockPress;
            if (isFenced) this.codeBlockPress = null;
            else this.blockPress = null;
            const commitOut = this.committedOut;
            this.committedOut = null;
            if (!press || press.index !== i) return;
            const dx = (e.position?.x ?? press.x) - press.x;
            const dy = (e.position?.y ?? press.y) - press.y;
            if (dx * dx + dy * dy > 64) return;
            const targetIndex = commitOut && i > commitOut.editedIdx ? i + commitOut.delta : i;
            if (this.doc?.blocks?.[targetIndex]) {
              if (isFenced) this.startCodeBlockEdit(targetIndex, cx, "end");
              else this.startBlockEdit(targetIndex, cx, "end");
            }
          })
      )
      .child(
        div()
          .id(`files-md-math-body-${i}`)
          .w_full()
          .min_w(0)
          .child(formulaView("files-md-math"))
      );
  }

  renderCodeFenceBlock(i, block, fence, t, mdTheme, textViewOptions, blockHover, editable) {
    const isEditingBody = this.editingBlock === i && this.editingMode === "code" && this.blockEditor;
    const isEditingLang = this.editingCodeLang?.blockIndex === i && this.codeLangInput;
    const codeBg = mdTheme.textView.code_background ?? mdTheme.surface ?? mdTheme.background;
    const mono = settings()?.font_family;
    const editorHeight = Math.max(40, Math.min(540, this.blockEditorRows * 19 + 12));

    return v_flex()
      .id(`files-md-code-block-${i}`)
      .w_full()
      .min_w(0)
      .my(3)
      .rounded(6)
      .overflow_hidden()
      .bg(codeBg)
      .border_1()
      .border_color(isEditingBody ? (mdTheme.textView.link ?? t.accent ?? mdTheme.border) : mdTheme.border)
      .when(isEditingBody, el =>
        el
          .on_mouse_down("left", stopMouse)
          .on_mouse_down_out((_e, cx) => this.commitBlockEdit(cx))
          .on_key_down((e, cx) => {
            if (e.key === "escape" || e.keystroke === "cmd-enter" || e.keystroke === "ctrl-enter") {
              cx.stop_propagation();
              this.commitBlockEdit(cx);
            } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
              cx.stop_propagation();
              this.saveFile(cx);
            } else if ((e.key === "up" || e.key === "left") && !e.modifiers?.shift && !e.modifiers?.control && !e.modifiers?.alt && !e.modifiers?.platform) {
              cx.stop_propagation();
              this.focusAdjacentBlock(i, -1, cx);
            } else if ((e.key === "down" || e.key === "right") && !e.modifiers?.shift && !e.modifiers?.control && !e.modifiers?.alt && !e.modifiers?.platform) {
              cx.stop_propagation();
              this.focusAdjacentBlock(i, 1, cx);
            }
          })
      )
      .child(
        h_flex()
          .h(26)
          .px(10)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(mdTheme.border)
          .child(
            isEditingLang
              ? div()
                  .id("files-md-code-lang-input")
                  .w(110)
                  .on_mouse_down("left", stopMouse)
                  .on_mouse_down_out((_e, cx) => this.commitCodeLangEdit(cx))
                  .on_key_down((e, cx) => {
                    if (e.key === "escape") {
                      cx.stop_propagation();
                      this.commitCodeLangEdit(cx);
                    } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
                      cx.stop_propagation();
                      this.saveFile(cx);
                    }
                  })
                  .child(
                    Input.new(this.codeLangInput)
                      .w_full()
                      .h(20)
                      .when(Boolean(mono), s => s.font_family(mono))
                      .text_size(11)
                      .text_color(mdTheme.textView.foreground)
                  )
              : div()
                  .id(`files-md-code-lang-${i}`)
                  .px(5)
                  .py(1)
                  .rounded(4)
                  .when(Boolean(mono), s => s.font_family(mono))
                  .text_size(11)
                  .text_color(mdTheme.textView.muted)
                  .when(editable, s =>
                    s
                      .cursor_pointer()
                      .hover(h => h.bg(blockHover).text_color(mdTheme.textView.foreground))
                      .on_mouse_down("left", stopMouse)
                      .on_click((_e, cx) => {
                        cx.stop_propagation();
                        this.startCodeLangEdit(i, cx);
                      })
                  )
                  .child(fence.lang || tr("plain", "文本"))
          )
          .child(
            this.tableActionButton(`files-md-code-copy-${i}`, tr("Copy", "复制"), t, mdTheme, blockHover, cx => {
              try { cx.write_to_clipboard(fence.body); } catch {}
              notify({ title: tr("Copied code block", "已复制代码块"), level: "info" });
            })
          )
      )
      .child(
        isEditingBody
          ? div()
              .id("files-md-code-editor")
              .w_full()
              .h(editorHeight)
              .px(6)
              .py(4)
              .child(Editor.new(this.blockEditor).size_full().bg(codeBg))
          : div()
              .id(`files-md-code-body-${i}`)
              .w_full()
              .min_w(0)
              .px(10)
              .py(6)
              .when(editable, el =>
                el
                  .cursor_text()
                  .hover(s => s.bg(blockHover))
                  .on_mouse_down("left", e => {
                    this.codeBlockPress = { index: i, x: e.position?.x ?? 0, y: e.position?.y ?? 0 };
                  })
                  .on_mouse_up("left", (e, cx) => {
                    const press = this.codeBlockPress;
                    this.codeBlockPress = null;
                    const commitOut = this.committedOut;
                    this.committedOut = null;
                    if (!press || press.index !== i) return;
                    const dx = (e.position?.x ?? press.x) - press.x;
                    const dy = (e.position?.y ?? press.y) - press.y;
                    if (dx * dx + dy * dy > 64) return;
                    const targetIndex = commitOut && i > commitOut.editedIdx ? i + commitOut.delta : i;
                    if (this.doc?.blocks?.[targetIndex]) {
                      this.startCodeBlockEdit(targetIndex, cx, "end");
                    }
                  })
              )
              .child(
                fence.body
                  ? TextView.markdown(`files-md-code-tv-${this.file}-${i}`, block.raw, textViewOptions)
                      .w_full()
                      .min_w(0)
                      .text_color(mdTheme.textView.foreground)
                      .selectable(true)
                      .scrollable(false)
                  : div()
                      .when(Boolean(mono), s => s.font_family(mono))
                      .text_size(12)
                      .text_color(mdTheme.textView.muted)
                      .child(tr("Empty code block · click to write", "空代码块 · 点击编写代码"))
              )
      );
  }

  renderMarkdownPreview(t, mdTheme, { inSplit = false } = {}) {
    const fullDiskFile = resolveDiskPath(this.file, this.root);
    const baseDir = fullDiskFile.includes("/")
      ? fullDiskFile.slice(0, fullDiskFile.lastIndexOf("/"))
      : this.root;
    const activeOn = this.activeFileOn();
    const textViewOptions = {
      ...mdTheme.textView,
      base_dir: activeOn ? undefined : baseDir,
      root_dir: activeOn ? undefined : (isAbsolutePath(this.file) ? baseDir : this.root),
      allow_data_images: true,
    };
    const canMutate = !this.truncated;
    const editable = canMutate && !inSplit;
    const blocks = this.doc?.blocks ?? [];
    const blockHover = mdTheme.light ? "#00000008" : "#ffffff0a";
    const editorBg = mdTheme.background;
    const monoFont = settings()?.font_family;

    const limit = Math.min(blocks.length, this.mdRenderLimit ?? blocks.length);
    const repoPath = this.repoPathFor(this.file);
    const openFileComments = this.reviewDrafts().filter((c) => c.path === repoPath);
    const blockRanges = computeMarkdownBlockRanges(this.doc);
    const { byBlock: commentsByBlock, unmatched: unmatchedComments } = mapCommentsToMarkdownBlocks(blockRanges, openFileComments);
    const accent = t.accent ?? "#3b82f6";

    const pushBlockWithAnnotations = (idx, el, cmtTop = 2) => {
      const range = blockRanges[idx] ?? { startLine: 1, endLine: 1 };
      const blockComments = commentsByBlock.get(idx) ?? [];
      const composerHere = Boolean(
        this.reviewComposer &&
        this.reviewComposer.path === repoPath &&
        (this.reviewComposer.blockIndex === idx ||
          (this.reviewComposer.blockIndex == null &&
            this.reviewComposer.startLine <= range.endLine &&
            this.reviewComposer.endLine >= range.startLine)),
      );
      const isHovered = this.hoveredMdBlock === idx;
      const showBtn = isHovered || composerHere || blockComments.length > 0;
      const lineLabel = range.endLine > range.startLine ? `L${range.startLine}–L${range.endLine}` : `L${range.startLine}`;

      const isJumpHit = Boolean(
        this.previewJumpRange &&
        this.previewJumpRange.file === this.file &&
        range.endLine >= this.previewJumpRange.startLine &&
        range.startLine <= this.previewJumpRange.endLine,
      );

      items.push(
        v_flex()
          .id(`files-md-wrap-${idx}`)
          .w_full()
          .min_w(0)
          .relative()
          .when(isJumpHit, (wrap) =>
            wrap
              .rounded(6)
              .border_l(2)
              .border_color(accent)
              .bg(withAlpha(accent, "12") ?? blockHover),
          )
          .on_hover((hovered, cx) => {
            if (hovered && this.hoveredMdBlock !== idx) { this.hoveredMdBlock = idx; cx.notify(); }
            else if (!hovered && this.hoveredMdBlock === idx) { this.hoveredMdBlock = null; cx.notify(); }
          })
          .child(el)
          .when(showBtn && this.editingBlock !== idx, (wrap) =>
            wrap.child(
              h_flex()
                .id(`files-md-cmt-btn-${idx}`)
                .absolute()
                .top(cmtTop)
                .right(4)
                .px(6)
                .py(1)
                .gap(4)
                .items_center()
                .rounded(5)
                .bg(composerHere ? (withAlpha(accent, "24") ?? t.selected) : (t.popover ?? t.raised))
                .border_1()
                .border_color(composerHere || blockComments.length > 0 ? accent : t.border)
                .text_size(10)
                .text_color(composerHere || blockComments.length > 0 ? accent : t.muted)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .on_mouse_down("left", (e, cx) => {
                  this.lastShift = Boolean(e?.modifiers?.shift);
                  stopMouse(e, cx);
                })
                .on_click((e, cx) => {
                  cx.stop_propagation();
                  this.openCommentForMarkdownBlock(idx, range.startLine, range.endLine, e, cx);
                })
                .child(blockComments.length > 0 ? tr(`+${blockComments.length} · ${lineLabel}`, `+ 批注 (${blockComments.length})`) : tr(`+ Note`, `+ 批注`)),
            ),
          ),
      );

      for (const comment of blockComments) {
        items.push(div().w_full().py(1).child(this.renderReviewCommentCard(comment, idx, t)));
      }
    };

    const items = [];
    for (let i = 0; i < limit; i++) {
      const block = blocks[i];
      if (block.kind === "math") {
        const parsedMath = this.getBlockMath(block);
        if (parsedMath) {
          pushBlockWithAnnotations(i, this.renderMathBlock(i, block, parsedMath.body, false, null, t, mdTheme, textViewOptions, blockHover, editable));
          continue;
        }
      }

      if (this.editingBlock === i && this.editingMode === "block" && this.blockEditor) {
        const typo = blockTypography(block, this.sansFont, monoFont);
        const editorHeight = Math.max(typo.lineHeight + 8, Math.min(540, this.blockEditorRows * typo.lineHeight + 8));
        pushBlockWithAnnotations(
          i,
          v_flex()
            .id("files-md-block-editor")
            .w_full()
            .min_w(0)
            .px(8)
            .py(2)
            .bg(editorBg)
            .border_l(2)
            .border_color(block.kind === "blockquote" ? mdTheme.border : (mdTheme.textView.link ?? t.accent ?? mdTheme.border))
            .on_mouse_down("left", stopMouse)
            .on_mouse_down_out((_e, cx) => {
              this.commitBlockEdit(cx);
            })
            .on_key_down((e, cx) => {
              if (e.key === "escape" || e.keystroke === "cmd-enter" || e.keystroke === "ctrl-enter") {
                cx.stop_propagation();
                this.commitBlockEdit(cx);
              } else if (e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") {
                cx.stop_propagation();
                this.saveFile(cx);
              } else if ((e.key === "up" || e.key === "left") && !e.modifiers?.shift && !e.modifiers?.control && !e.modifiers?.alt && !e.modifiers?.platform) {
                cx.stop_propagation();
                this.focusAdjacentBlock(i, -1, cx);
              } else if ((e.key === "down" || e.key === "right") && !e.modifiers?.shift && !e.modifiers?.control && !e.modifiers?.alt && !e.modifiers?.platform) {
                cx.stop_propagation();
                this.focusAdjacentBlock(i, 1, cx);
              }
            })
            .child(
              div()
                .w_full()
                .h(editorHeight)
                .child(
                  Editor.new(this.blockEditor)
                    .size_full()
                    .bg(editorBg)
                    .when(typo.bold, el => el.font_semibold())
                )
            )
        );
        continue;
      }

      if (block.kind === "table") {
        const table = this.getBlockTable(block);
        if (table) {
          pushBlockWithAnnotations(i, this.renderTableBlock(i, block, table, t, mdTheme, textViewOptions, blockHover, editable));
          continue;
        }
      }

      if (block.kind === "code") {
        const fence = this.getBlockFence(block);
        if (fence) {
          if (isMermaidLang(fence.lang)) {
            pushBlockWithAnnotations(i, this.renderMermaidBlock(i, block, fence, t, mdTheme, textViewOptions, blockHover, editable), 34);
            continue;
          }
          if (isMathFenceLang(fence.lang)) {
            pushBlockWithAnnotations(i, this.renderMathBlock(i, block, fence.body, true, fence, t, mdTheme, textViewOptions, blockHover, editable));
            continue;
          }
          pushBlockWithAnnotations(i, this.renderCodeFenceBlock(i, block, fence, t, mdTheme, textViewOptions, blockHover, editable));
          continue;
        }
      }

      const rendered = this.getBlockRendered(block, this.doc.defs, mdTheme);
      const blockEl = v_flex()
        .id(`files-md-block-${i}`)
        .w_full()
        .min_w(0)
        .rounded(6)
        .px(8)
        .py(2)
        .when(editable, el => el
          .cursor_text()
          .hover(s => s.bg(blockHover))
          .on_mouse_down("left", (e) => {
            this.blockPress = { index: i, x: e.position?.x ?? 0, y: e.position?.y ?? 0 };
          })
          .on_mouse_up("left", (e, cx) => {
            const press = this.blockPress;
            this.blockPress = null;
            const commitOut = this.committedOut;
            this.committedOut = null;
            if (!press || press.index !== i) return;
            if (Date.now() - this.lastLinkClickAt < 200 || Date.now() - this.lastTaskClickAt < 200) return;
            const dx = (e.position?.x ?? press.x) - press.x;
            const dy = (e.position?.y ?? press.y) - press.y;
            if (dx * dx + dy * dy > 64) return;
            const targetIndex = commitOut && i > commitOut.editedIdx ? i + commitOut.delta : i;
            if (this.doc?.blocks?.[targetIndex]) {
              this.startBlockEdit(targetIndex, cx);
            }
          })
        )
        .child(
          TextView.markdown(`files-md-${this.file}-${i}`, rendered, textViewOptions)
            .w_full()
            .min_w(0)
            .text_color(mdTheme.textView.foreground)
            .selectable(true)
            .scrollable(false)
            .on_link_click((url, cx) => this.openLink(url, cx))
        )
        .when(canMutate && block.tasks.length > 0, el =>
          el.child(
            h_flex()
              .flex_wrap()
              .gap(4)
              .pt(3)
              .pb(2)
              .children(block.tasks.map(task =>
                h_flex()
                  .id(`files-task-${i}-${task.lineIndex}`)
                  .px(6)
                  .py(1)
                  .gap(4)
                  .items_center()
                  .rounded(4)
                  .cursor_pointer()
                  .bg(mdTheme.surface ?? t.raised)
                  .border_1()
                  .border_color(mdTheme.border)
                  .hover(s => s.bg(blockHover))
                  .on_mouse_down("left", stopMouse)
                  .on_click((_e, cx) => {
                    cx.stop_propagation();
                    this.toggleTask(i, task.lineIndex, cx);
                  })
                  .child(div().text_size(11).text_color(task.checked ? (mdTheme.textView.link ?? t.accent) : mdTheme.textView.muted).child(task.checked ? "☑" : "☐"))
                  .child(div().max_w(220).truncate().text_size(11).text_color(mdTheme.textView.muted).child(task.label || tr("Task", "任务")))
              ))
          )
        );
      pushBlockWithAnnotations(i, blockEl);
    }

    for (const comment of unmatchedComments) {
      items.push(div().w_full().py(1).child(this.renderReviewCommentCard(comment, null, t)));
    }

    return v_flex()
      .id("files-md-view")
      .flex_1()
      .min_h(0)
      .w_full()
      .overflow_y_scrollbar()
      .when(Boolean(this.mdScrollHandle), (el) => el.track_scroll(this.mdScrollHandle))
      .bg(mdTheme.background)
      .text_color(mdTheme.textView.foreground)
      .px(14)
      .py(12)
      .gap(4)
      .when(items.length === 0, el => el.child(
        div()
          .id("files-md-empty")
          .px(10)
          .py(12)
          .rounded(6)
          .text_size(12.5)
          .text_color(mdTheme.textView.muted)
          .when(editable, e => e
            .cursor_text()
            .hover(s => s.bg(blockHover))
            .on_mouse_down("left", stopMouse)
            .on_click((_e, cx) => this.startNewBlockEdit(cx))
          )
          .child(editable ? tr("Empty Markdown file · click to write", "空 Markdown 文件 · 点击开始编写") : tr("Empty file", "空文件"))
      ))
      .children(items)
      .when(limit < blocks.length, el => el.child(
        div()
          .px(8)
          .py(6)
          .text_size(11.5)
          .text_color(mdTheme.textView.muted)
          .child(tr(`Rendering ${limit}/${blocks.length} blocks…`, `正在渲染 ${limit}/${blocks.length} 段…`))
      ))
      .when(limit === blocks.length && editable && items.length > 0 && !this.isEditingInline(), el => el.child(
        div()
          .id("files-md-tail")
          .w_full()
          .min_h(72)
          .flex_1()
          .rounded(6)
          .cursor_text()
          .on_mouse_down("left", stopMouse)
          .on_click((_e, cx) => this.startNewBlockEdit(cx))
      ));
  }

  renderCodePane(t, codeTheme) {
    const repoPath = this.repoPathFor(this.file);
    const openComments = this.reviewDrafts().filter((c) => c.path === repoPath);
    const activeComposer = this.reviewComposer && this.reviewComposer.path === repoPath
      ? this.reviewComposer
      : null;
    const accent = t.accent ?? "#3b82f6";
    const totalLines = Math.max(1, this.liveText ? this.liveText.split("\n").length : 1);

    let selectionLines = null;
    if (this.code) {
      try {
        const sel = this.code.selected_range();
        if (sel && Math.abs((sel.end ?? 0) - (sel.start ?? 0)) > 0) {
          selectionLines = selectionToLines(this.liveText, sel);
        }
      } catch {}
    }
    const selectionMatchesComposer = Boolean(
      selectionLines &&
      activeComposer &&
      !activeComposer.editingId &&
      activeComposer.startLine === selectionLines.startLine &&
      activeComposer.endLine === selectionLines.endLine,
    );
    const selLabel = selectionLines
      ? (selectionLines.endLine > selectionLines.startLine
          ? `L${selectionLines.startLine}–L${selectionLines.endLine}`
          : `L${selectionLines.startLine}`)
      : "";

    const editorElement = this.code
      ? Editor.new(this.code, {
          line_annotations: {
            enabled: true,
            commented_ranges: openComments.map((c) => {
              const s = Math.max(1, Number(c.start_line) || 1);
              const e = Math.max(s, Number(c.end_line) || s);
              return [s, e];
            }),
            active_range: activeComposer
              ? [
                  Math.max(1, Number(activeComposer.startLine) || 1),
                  Math.max(
                    Math.max(1, Number(activeComposer.startLine) || 1),
                    Number(activeComposer.endLine) || 1,
                  ),
                ]
              : null,
            accent,
            inline_comments: openComments.map((comment) => {
              const start = Math.max(1, Number(comment.start_line) || 1);
              const end = Math.max(start, Number(comment.end_line) || start);
              const editing = Boolean(activeComposer?.editingId && activeComposer.editingId === comment.id);
              const outdated = end > totalLines;
              return {
                id: String(comment.id),
                line: Math.min(totalLines, end),
                header: `${comment.path} · ${formatLineTag(comment)}`,
                hint: editing
                  ? tr("Editing below…", "正在下方编辑…")
                  : tr("Click to edit / delete", "点击编辑或删除"),
                body: String(comment.body ?? ""),
                editing,
                outdated,
                outdated_label: tr("Line moved", "行已变动"),
              };
            }),
          },
        })
          .size_full()
          .bg(codeTheme.colors.background)
      : div().p(12).text_color(t.dim).child(tr("Preparing editor…", "正在准备编辑器…"));

    return v_flex()
      .id("files-code-view")
      .flex_1()
      .w_full()
      .min_w(0)
      .min_h(0)
      .overflow_hidden()
      .bg(codeTheme.colors.background)
      .on_mouse_up("left", (_e, cx) => cx.notify())
      .on_key_up((_e, cx) => cx.notify())
      .child(
        div()
          .flex_1()
          .w_full()
          .min_w(0)
          .min_h(0)
          .relative()
          .overflow_hidden()
          .child(editorElement)
          .when(Boolean(selectionLines && !selectionMatchesComposer), (wrap) =>
            wrap.child(
              h_flex()
                .id("files-code-sel-cmt-btn")
                .absolute()
                .top(8)
                .right(18)
                .px(8)
                .py(3)
                .gap(4)
                .items_center()
                .rounded(6)
                .bg(t.popover ?? t.raised)
                .border_1()
                .border_color(accent)
                .text_size(11)
                .font_medium()
                .text_color(accent)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .on_mouse_down("left", stopMouse)
                .on_click((_e, cx) => {
                  cx.stop_propagation();
                  this.openCommentForSelection(cx);
                })
                .child(tr(`+ Note · ${selLabel}`, `+ 批注 · ${selLabel}`)),
            ),
          ),
      );
  }

  renderFileBody(t, kind, mdMode) {
    if (this.loadingFile || this.fileError) {
      return div().flex_1().min_h(0).p(14).text_color(t.dim)
        .child(this.fileError || tr("Loading file…", "正在加载文件…"));
    }
    const mdTheme = resolveMdTheme(this.mdThemeId(), t);
    const codeTheme = this.activeEditorStyle(kind, t);

    if (kind.isImage) {
      return v_flex()
        .id("files-image-view")
        .flex_1()
        .min_h(0)
        .overflow_y_scrollbar()
        .p(16)
        .bg(t.surface ?? t.background)
        .child(
          this.imageDataUrl
            ? TextView.markdown(`files-img-${this.file}`, `![${this.file}](${this.imageDataUrl})`, { ...mdTheme.textView, allow_data_images: true })
                .w_full()
                .min_w(0)
                .scrollable(false)
            : div().text_color(t.dim).child(tr("Loading image…", "正在加载图片…"))
        );
    }

    if (kind.isMarkdown && mdMode === "preview") {
      return this.renderMarkdownPreview(t, mdTheme, { inSplit: false });
    }

    if (kind.isMarkdown && mdMode === "split") {
      return h_resizable("files-md-split-pane")
        .flex_1()
        .min_h(0)
        .w_full()
        .child(
          resizable_panel()
            .size_range(180, 2400)
            .child(
              v_flex()
                .id("files-md-split-left")
                .size_full()
                .min_w(0)
                .min_h(0)
                .border_r(1)
                .border_color(t.border)
                .child(this.renderCodePane(t, codeTheme)),
            ),
        )
        .child(
          resizable_panel()
            .size_range(180, 2400)
            .child(
              v_flex()
                .id("files-md-split-right")
                .size_full()
                .min_w(0)
                .min_h(0)
                .child(this.renderMarkdownPreview(t, mdTheme, { inSplit: true })),
            ),
        );
    }

    return this.renderCodePane(t, codeTheme);
  }

  renderFindBar(t) {
    if (!this.findOpen || !this.findInput) return null;
    const accent = t.accent ?? "#3b82f6";
    const total = this.findMatches.length;
    const countLabel = !this.findQuery
      ? ""
      : total === 0
        ? tr("No results", "无结果")
        : `${Math.max(1, this.findMatchIndex + 1)} / ${total}`;
    const btn = (id, label, active, title, onClick) =>
      div()
        .id(id)
        .h(22)
        .px(6)
        .flex()
        .items_center()
        .justify_center()
        .rounded(4)
        .cursor_pointer()
        .text_size(11)
        .bg(active ? (t.selected ?? t.raised) : "#00000000")
        .border_1()
        .border_color(active ? accent : "#00000000")
        .text_color(active ? t.foreground : t.muted)
        .hover(s => s.bg(t.hover).text_color(t.foreground))
        .tooltip(title)
        .on_mouse_down("left", stopMouse)
        .on_click(onClick)
        .child(label);

    return v_flex()
      .id("files-find-bar")
      .flex_none()
      .px(10)
      .py(6)
      .gap(5)
      .bg(t.surface ?? t.raised)
      .border_b(1)
      .border_color(t.border)
      .on_mouse_down("left", stopMouse)
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          cx.stop_propagation();
          this.closeFind(cx);
        }
      })
      .child(
        h_flex()
          .gap(5)
          .items_center()
          .when(!this.truncated, el => el.child(
            btn(
              "files-find-toggle-replace",
              this.replaceOpen ? "▾" : "▸",
              this.replaceOpen,
              tr("Toggle Replace", "展开/收起替换"),
              (_e, cx) => {
                if (!this.replaceOpen) this.openFind(true, cx);
                else { this.replaceOpen = false; cx.notify(); }
              },
            ),
          ))
          .child(
            div()
              .id("files-find-input")
              .flex_1()
              .min_w(120)
              .h(24)
              .px(7)
              .flex()
              .items_center()
              .rounded(5)
              .bg(t.background)
              .border_1()
              .border_color(this.findQuery && total === 0 ? (t.ansi1 ?? "#ef4444") : accent)
              .child(Input.new(this.findInput).w_full().h(18).text_size(12).text_color(t.foreground)),
          )
          .when(Boolean(countLabel), el =>
            el.child(div().flex_none().px(4).text_size(11).text_color(total === 0 ? (t.ansi1 ?? t.dim) : t.dim).child(countLabel)),
          )
          .child(btn("files-find-case", "Aa", this.findCaseSensitive, tr("Match Case", "区分大小写"), (_e, cx) => {
            this.findCaseSensitive = !this.findCaseSensitive;
            this.recomputeFindMatches(true);
            cx.notify();
          }))
          .child(btn("files-find-prev", "↑", false, tr("Previous Match (Shift+Enter)", "上一个匹配 (Shift+Enter)"), (_e, cx) => this.stepFindMatch(-1, cx)))
          .child(btn("files-find-next", "↓", false, tr("Next Match (Enter)", "下一个匹配 (Enter)"), (_e, cx) => this.stepFindMatch(1, cx)))
          .child(btn("files-find-close", "×", false, tr("Close (Esc)", "关闭 (Esc)"), (_e, cx) => this.closeFind(cx))),
      )
      .when(this.replaceOpen && Boolean(this.replaceInput) && !this.truncated, el =>
        el.child(
          h_flex()
            .gap(5)
            .items_center()
            .pl(27)
            .child(
              div()
                .id("files-replace-input")
                .flex_1()
                .min_w(120)
                .h(24)
                .px(7)
                .flex()
                .items_center()
                .rounded(5)
                .bg(t.background)
                .border_1()
                .border_color(t.border)
                .child(Input.new(this.replaceInput).w_full().h(18).text_size(12).text_color(t.foreground)),
            )
            .child(btn("files-replace-one", tr("Replace", "替换"), false, tr("Replace Current Match", "替换当前匹配"), (_e, cx) => this.replaceCurrentMatch(cx)))
            .child(btn("files-replace-all", tr("All", "全部替换"), false, tr("Replace All Matches", "替换全部匹配"), (_e, cx) => this.replaceAllMatches(cx))),
        ),
      );
  }

  renderGotoBar(t) {
    if (!this.gotoOpen || !this.gotoInput) return null;
    const accent = t.accent ?? "#3b82f6";
    return h_flex()
      .id("files-goto-bar")
      .flex_none()
      .px(10)
      .py(6)
      .gap(6)
      .items_center()
      .bg(t.surface ?? t.raised)
      .border_b(1)
      .border_color(t.border)
      .on_mouse_down("left", stopMouse)
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          cx.stop_propagation();
          this.closeGotoLine(cx);
        }
      })
      .child(div().text_size(11.5).font_medium().text_color(t.muted).child(tr("Go to Line", "跳转到行")))
      .child(
        div()
          .id("files-goto-input")
          .flex_1()
          .min_w(100)
          .max_w(260)
          .h(24)
          .px(7)
          .flex()
          .items_center()
          .rounded(5)
          .bg(t.background)
          .border_1()
          .border_color(accent)
          .child(Input.new(this.gotoInput).w_full().h(18).text_size(12).text_color(t.foreground)),
      )
      .child(
        div()
          .id("files-goto-confirm")
          .px(8)
          .py(3)
          .rounded(5)
          .bg(t.solid)
          .text_size(11)
          .font_medium()
          .text_color(t.solid_foreground)
          .cursor_pointer()
          .on_click((_e, cx) => this.commitGotoLine(cx))
          .child(tr("Go", "跳转")),
      )
      .child(
        div()
          .id("files-goto-close")
          .px(5)
          .py(2)
          .rounded(4)
          .cursor_pointer()
          .text_size(11)
          .text_color(t.dim)
          .hover(s => s.bg(t.hover).text_color(t.foreground))
          .on_click((_e, cx) => this.closeGotoLine(cx))
          .child("×"),
      );
  }

  renderShortcutsPanel(t) {
    const mod = modKeyLabel();
    const pairs = [
      [`${mod}S`, tr("Save", "保存")],
      [`${mod}F`, tr("Find", "查找")],
      [isMac() ? "⌘⌥F" : "Ctrl+H", tr("Replace", "替换")],
      [`${mod}G`, tr("Go to Line", "跳转行")],
      ["Alt+Z", tr("Word Wrap", "自动换行")],
      [`${mod}\\`, tr("Toggle Tree", "显隐目录")],
      [`${mod}N`, tr("New File", "新建文件")],
      ["Alt+N", tr("New Folder", "新建文件夹")],
      ["F2", tr("Rename (Tree)", "重命名 (目录)")],
      [isMac() ? "Del / ⌘⌫" : "Del", tr("Delete (Tree)", "删除 (目录)")],
    ];
    return h_flex()
      .id("files-shortcuts-panel")
      .flex_none()
      .flex_wrap()
      .px(10)
      .py(6)
      .gap(8)
      .bg(t.surface ?? t.background)
      .border_t(1)
      .border_color(t.border)
      .children(
        pairs.map(([k, label]) =>
          h_flex()
            .gap(4)
            .items_center()
            .child(
              div()
                .px(4)
                .py(1)
                .rounded(4)
                .bg(t.raised ?? t.background)
                .border_1()
                .border_color(t.border)
                .text_size(10)
                .font_medium()
                .text_color(t.foreground)
                .child(k),
            )
            .child(div().text_size(10.5).text_color(t.muted).child(label)),
        ),
      );
  }

  renderStatusBar(t, kind, mdMode) {
    if (!this.file || kind.isImage || this.loadingFile || this.fileError) return null;
    const cursor = this.cursorLocationInfo();
    const wrap = kind.isMarkdown ? true : this.softWrap();
    const autoSave = this.autoSaveEnabled();
    const mod = modKeyLabel();
    const statusChip = (id, label, title, onClick, active = false) =>
      div()
        .id(id)
        .px(5)
        .py(1)
        .rounded(4)
        .cursor_pointer()
        .text_size(10.5)
        .text_color(active ? t.foreground : t.muted)
        .hover(s => s.bg(t.hover).text_color(t.foreground))
        .tooltip(title)
        .on_mouse_down("left", stopMouse)
        .on_click(onClick)
        .child(label);

    return h_flex()
      .id("files-status-bar")
      .h(24)
      .flex_none()
      .px(8)
      .gap(8)
      .items_center()
      .justify_between()
      .bg(t.raised ?? t.surface)
      .border_t(1)
      .border_color(t.border)
      .child(
        h_flex()
          .gap(8)
          .items_center()
          .min_w(0)
          .child(
            div()
              .text_size(10.5)
              .text_color(this.dirty ? (t.accent ?? t.working) : t.dim)
              .child(
                this.truncated
                  ? tr("Read-only (truncated)", "只读（已截断）")
                  : autoSave
                    ? tr("Auto Save: On", "自动保存: 开")
                    : tr("Auto Save: Off", "自动保存: 关"),
              ),
          )
          .child(div().text_size(10.5).text_color(t.dim).child("UTF-8")),
      )
      .child(
        h_flex()
          .gap(6)
          .items_center()
          .flex_none()
          .when(Boolean(cursor), el =>
            el.child(
              statusChip(
                "files-status-cursor",
                cursor.selChars > 0
                  ? tr(`Ln ${cursor.line}, Col ${cursor.col} (${cursor.selChars} selected)`, `第 ${cursor.line} 行，第 ${cursor.col} 列（已选 ${cursor.selChars} 字）`)
                  : tr(`Ln ${cursor.line}, Col ${cursor.col}`, `第 ${cursor.line} 行，第 ${cursor.col} 列`),
                tr(`Go to Line (${mod}G)`, `跳转到行 (${mod}G)`),
                (_e, cx) => this.openGotoLine(cx),
              ),
            ),
          )
          .when(!kind.isMarkdown || mdMode !== "preview", el =>
            el.child(
              statusChip(
                "files-status-wrap",
                wrap ? tr("Wrap: On", "换行: 开") : tr("Wrap: Off", "换行: 关"),
                tr("Toggle Word Wrap (Alt+Z)", "切换自动换行 (Alt+Z)"),
                (_e, cx) => this.toggleSoftWrap(cx),
                wrap,
              ),
            ),
          )
          .child(
            statusChip(
              "files-status-shortcuts",
              tr("Shortcuts", "快捷键"),
              tr("Show / hide keyboard shortcuts", "显示/隐藏快捷键说明"),
              (_e, cx) => {
                this.shortcutsOpen = !this.shortcutsOpen;
                cx.notify();
              },
              this.shortcutsOpen,
            ),
          ),
      );
  }

  render(cx) {
    if (key() !== this.context?.key) this.refresh(cx);
    if (this.hasPendingOpenRequest() && !this.pendingOpenTask) {
      this.pendingOpenTask = true;
      cx.spawn(async cx => {
        await Promise.resolve();
        this.pendingOpenTask = false;
        this.consumeOpenRequest(cx);
      });
    }
    if (this.hasPendingCreateRequest() && !this.pendingCreateTask) {
      this.pendingCreateTask = true;
      cx.spawn(async cx => {
        await Promise.resolve();
        this.pendingCreateTask = false;
        this.consumeCreateRequest(cx);
      });
    }
    if (this.hasPendingRenameRequest() && !this.pendingRenameTask) {
      this.pendingRenameTask = true;
      cx.spawn(async cx => {
        await Promise.resolve();
        this.pendingRenameTask = false;
        this.consumeRenameRequest(cx);
      });
    }
    if (this.hasPendingDeleteRequest() && !this.pendingDeleteTask) {
      this.pendingDeleteTask = true;
      cx.spawn(async cx => {
        await Promise.resolve();
        this.pendingDeleteTask = false;
        this.consumeDeleteRequest(cx);
      });
    }
    this.syncLastReviewResult();
    const t = theme();
    const allDrafts = this.reviewDrafts();
    const commentCountByPath = new Map();
    for (const d of allDrafts) {
      commentCountByPath.set(d.path, (commentCountByPath.get(d.path) ?? 0) + 1);
    }
    const kind = this.file ? detectFileKind(this.file) : null;
    const mdMode = this.mdMode();
    if (
      this.file &&
      !this.fileError &&
      !this.loadingFile &&
      !kind.isImage &&
      (!kind.isMarkdown || mdMode === "code" || mdMode === "split")
    ) {
      const codeTheme = this.activeEditorStyle(kind, t);
      const readonly = Boolean(this.truncated);
      const softWrap = kind.isMarkdown ? true : this.softWrap();
      const sig = editorSignature(kind.language, readonly, softWrap, settings()?.font_family, codeTheme);
      if (this.editorSig !== sig && !this.pendingRebuild) {
        this.pendingRebuild = true;
        cx.spawn(async cx => {
          await Promise.resolve();
          this.pendingRebuild = false;
          this.rebuildEditor();
          cx.notify();
        });
      }
    }

    const treeOpen = this.treeOpen();
    const treeVisible = !this.file || treeOpen;
    const rootName = this.root?.split(/[\\/]/).filter(Boolean).pop() ?? tr("Files", "文件");
    const revealTarget = this.targetRevealInfo();

    const treeSidebar = treeVisible ? v_flex()
      .size_full()
      .min_h(0)
      .bg(t.surface ?? t.background)
      .border_l(1)
      .border_color(t.border)
      .child(
        h_flex()
          .h(36)
          .flex_none()
          .px(8)
          .gap(4)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(t.border)
          .child(
            h_flex().id("files-root-header").gap(5).items_center().min_w(0).flex_1()
              .when(Boolean(this.root), el =>
                el
                  .cursor_pointer()
                  .on_click((_e, cx) => {
                    this.treeHandle.focus();
                    this.selectedTreePath = "";
                    this.selectedTreeDir = true;
                    cx.notify();
                  })
                  .on_mouse_down("right", (e, cx) => {
                    stopMouse(e, cx);
                    this.selectedTreePath = "";
                    this.selectedTreeDir = true;
                    this.openPathMenu("", true, this.on, { inFilesTree: true });
                  }),
              )
              .child(svg("mods/files/folder.svg").size(13).flex_none().text_color(t.muted))
              .child(div().min_w(0).truncate().font_semibold().text_size(12).text_color(t.foreground).child(rootName))
          )
          .child(
            h_flex().gap(1).items_center().flex_none()
              .when(Boolean(this.root), el => el
                .child(this.iconButton("files-new-file", "mods/files/file-plus.svg", Boolean(this.creating?.kind === "file"), tr(`New file (${modKeyLabel()}N)`, `新建文件 (${modKeyLabel()}N)`), t, (_e, cx) => this.startCreate("file", this.targetCreateFolder(), cx), true))
                .child(this.iconButton("files-new-folder", "mods/files/folder-plus.svg", Boolean(this.creating?.kind === "folder"), tr("New folder (Alt+N)", "新建文件夹 (Alt+N)"), t, (_e, cx) => this.startCreate("folder", this.targetCreateFolder(), cx), true))
                .child(this.iconButton("files-refresh-tree", "mods/files/refresh-cw.svg", false, tr("Refresh directory", "刷新目录"), t, (_e, cx) => this.refresh(cx), true))
                .when(!this.on, btn => btn.child(
                  this.iconButton(
                    "files-tree-reveal",
                    "mods/files/folder-open.svg",
                    false,
                    revealTarget.isDir ? tr("Open folder in file manager", "在文件管理器中打开文件夹") : tr("Reveal file in file manager", "在文件管理器中显示文件"),
                    t,
                    () => this.revealPath(revealTarget.relPath),
                    true,
                  ),
                ))
              )
              .when(Boolean(this.file), el => el.child(
                this.iconButton("files-collapse-tree", "mods/files/panel-right.svg", false, tr("Collapse file tree", "收起文件目录"), t, (_e, cx) => this.setTreeOpen(false, cx), true)
              )),
          )
      )
      .child(
        v_flex()
          .id("files-tree")
          .key_context("FilesTree")
          .track_focus(this.treeHandle)
          .on_action("files.renameSelected", (_e, cx) => this.renameSelected(cx))
          .on_action("files.deleteSelected", () => this.deleteSelected())
          .on_action("files.treeUp", (_e, cx) => this.stepTreeSelection(-1, cx))
          .on_action("files.treeDown", (_e, cx) => this.stepTreeSelection(1, cx))
          .on_action("files.treeLeft", (_e, cx) => this.treeLeft(cx))
          .on_action("files.treeRight", (_e, cx) => this.treeRight(cx))
          .on_action("files.treeOpen", (_e, cx) => this.treeActivate(cx))
          .on_key_down((e, cx) => {
            if (e.keystroke === "f2" && !this.creating) {
              cx.stop_propagation();
              this.renameSelected(cx);
            }
          })
          .flex_1()
          .min_h(0)
          .overflow_y_scrollbar()
          .p(6)
          .when(Boolean(this.root), el => el
            .on_click((_e, cx) => {
              this.treeHandle.focus();
              this.selectedTreePath = "";
              this.selectedTreeDir = true;
              cx.notify();
            })
            .on_mouse_down("right", (e, cx) => {
              stopMouse(e, cx);
              this.selectedTreePath = "";
              this.selectedTreeDir = true;
              this.openPathMenu("", true, this.on, { inFilesTree: true });
            }),
          )
          .children(this.rows("", 0, [], t, commentCountByPath))
          .when(Boolean(this.error) || (!this.entries.get("")?.length && !this.creating), el => el.child(div().p(8).text_size(12).text_color(t.dim).child(this.error || (this.loading ? tr("Loading files…", "正在加载文件…") : this.root ? tr("No files", "暂无文件") : tr("No folder", "无工作目录")))))
          .when(this.limited, el => el.child(div().p(8).text_size(11).text_color(t.dim).child(tr("File list limited to 500 entries per folder and 5,000 total", "文件列表限制为每目录最多 500 项，总计 5,000 项"))))
      ) : null;

    const openRepoPath = this.file ? this.repoPathFor(this.file) : "";
    const activeDockedComposer = this.file && this.reviewComposer && this.reviewComposer.path === openRepoPath
      ? this.reviewComposer
      : null;

    const detailPane = this.file
      ? v_flex()
          .size_full()
          .min_w(0)
          .min_h(0)
          .child(this.renderToolbar(t, kind, mdMode, treeOpen))
          .when(this.themeMenuOpen && !kind.isImage, panel => panel.child(this.renderThemePicker(t, kind, mdMode)))
          .when(this.findOpen && !kind.isImage, panel => panel.child(this.renderFindBar(t)))
          .when(this.gotoOpen && !kind.isImage, panel => panel.child(this.renderGotoBar(t)))
          .child(this.renderFileBody(t, kind, mdMode))
          .when(Boolean(activeDockedComposer), panel => panel.child(this.renderReviewComposerCard(activeDockedComposer, t)))
          .when(allDrafts.length > 0 || Boolean(this.reviewError), panel => panel.child(this.renderReviewBar(t, allDrafts)))
          .when(this.shortcutsOpen, panel => panel.child(this.renderShortcutsPanel(t)))
          .when(!kind.isImage && !this.loadingFile && !this.fileError, panel => panel.child(this.renderStatusBar(t, kind, mdMode)))
      : v_flex()
          .size_full()
          .min_w(0)
          .min_h(0)
          .child(
            v_flex()
              .flex_1()
              .min_h(0)
              .items_center()
              .justify_center()
              .p(20)
              .text_size(12.5)
              .text_color(t.dim)
              .child(tr("Select a file from the directory on the right to view or edit", "从右侧目录选择文件以预览或编辑")),
          )
          .when(allDrafts.length > 0 || Boolean(this.reviewError), panel => panel.child(this.renderReviewBar(t, allDrafts)));

    return v_flex()
      .id("files")
      .key_context("FilesPanel")
      .size_full()
      .min_h(0)
      .rounded(10)
      .overflow_hidden()
      .bg(t.background)
      .border_1()
      .border_color(t.border)
      .text_color(t.foreground)
      .text_size(13)
      .track_focus(this.handle)
      .on_action("files.save", (_e, cx) => {
        if (this.file && !detectFileKind(this.file).isImage && !this.truncated) this.saveFile(cx);
      })
      .on_action("files.find", (_e, cx) => this.openFind(false, cx))
      .on_action("files.replace", (_e, cx) => this.openFind(true, cx))
      .on_action("files.gotoLine", (_e, cx) => this.openGotoLine(cx))
      .on_action("files.toggleWrap", (_e, cx) => this.toggleSoftWrap(cx))
      .on_action("files.toggleTree", (_e, cx) => this.setTreeOpen(!this.treeOpen(), cx))
      .on_action("files.newFileKey", (_e, cx) => this.startCreate("file", this.targetCreateFolder(), cx))
      .on_action("files.newFolderKey", (_e, cx) => this.startCreate("folder", this.targetCreateFolder(), cx))
      .on_action("files.renameSelected", (_e, cx) => this.renameSelected(cx))
      .when(Boolean(this.mermaidPan), (el) =>
        el
          .on_mouse_move((e, cx) => this.updateMermaidPan(e, cx))
          .on_mouse_up("left", (e, cx) => { this.finishMermaidPan(e, cx); })
      )
      .on_key_down((e, cx) => {
        if ((e.keystroke === "cmd-s" || e.keystroke === "ctrl-s") && this.file && !detectFileKind(this.file).isImage && !this.truncated) {
          cx.stop_propagation();
          this.saveFile(cx);
        } else if ((e.keystroke === "cmd-shift-m" || e.keystroke === "ctrl-shift-m") && this.file && !detectFileKind(this.file).isImage) {
          cx.stop_propagation();
          this.openCommentForSelection(cx);
        } else if (e.key === "escape") {
          if (this.renaming) {
            this.cancelRename(cx, true);
            cx.stop_propagation();
          } else if (this.creating) {
            this.cancelCreate(cx);
            cx.stop_propagation();
          } else if (this.gotoOpen) {
            this.closeGotoLine(cx);
            cx.stop_propagation();
          } else if (this.findOpen) {
            this.closeFind(cx);
            cx.stop_propagation();
          } else if (this.shortcutsOpen) {
            this.shortcutsOpen = false;
            cx.stop_propagation();
            cx.notify();
          } else if (this.themeMenuOpen) {
            this.themeMenuOpen = false;
            cx.stop_propagation();
            cx.notify();
          } else if (this.reviewTargetPopupOpen) {
            this.reviewTargetPopupOpen = false;
            cx.stop_propagation();
            cx.notify();
          } else if (this.reviewComposer) {
            this.closeReviewComposer(cx);
            cx.stop_propagation();
          }
        }
      })
      .child(
        h_resizable("files-split")
          .flex_1()
          .min_h(0)
          .w_full()
          .child(
            resizable_panel()
              .child(detailPane)
          )
          .child(
            resizable_panel()
              .size(210)
              .size_range(140, 380)
              .visible(treeVisible)
              .when(Boolean(treeSidebar), p => p.child(treeSidebar))
          )
      );
  }
}
