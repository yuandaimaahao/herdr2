import { execFile } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";

export const CKPT_URI_SCHEME = "herdr2-ckpt";

export interface GitRepoProbe {
  toplevel: string;
  commonDir: string;
  isWorktree: boolean;
}

export interface CheckpointUriMeta {
  repoRoot: string;
  gitRef: string;
  relPath: string;
  turn?: number;
  side?: "old" | "new";
  target?: string;
  empty?: boolean;
}

function runGitRaw(cwd: string, args: string[], maxBuffer = 16 * 1024 * 1024): Promise<{ code: number; stdout: Buffer; stderr: string }> {
  return new Promise((resolve) => {
    execFile(
      "git",
      args,
      {
        cwd,
        encoding: "buffer",
        maxBuffer,
        windowsHide: true,
      },
      (err, stdout, stderr) => {
        const outBuf = Buffer.isBuffer(stdout) ? stdout : Buffer.from(stdout ?? "");
        const errStr = Buffer.isBuffer(stderr) ? stderr.toString("utf8") : String(stderr ?? "");
        if (!err) {
          resolve({ code: 0, stdout: outBuf, stderr: errStr });
          return;
        }
        const exitCode = typeof (err as any).code === "number" ? (err as any).code : 1;
        resolve({ code: exitCode, stdout: outBuf, stderr: errStr });
      },
    );
  });
}

export function normalizeFsPath(p: string): string {
  if (!p) {
    return "";
  }
  try {
    return fs.realpathSync.native(p);
  } catch {
    return path.resolve(p);
  }
}

export async function probeGitRepo(folderPath: string): Promise<GitRepoProbe | null> {
  if (!folderPath || !fs.existsSync(folderPath)) {
    return null;
  }
  const res = await runGitRaw(folderPath, [
    "rev-parse",
    "--path-format=absolute",
    "--show-toplevel",
    "--git-common-dir",
  ]);
  if (res.code !== 0) {
    return null;
  }
  const lines = res.stdout
    .toString("utf8")
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean);
  if (lines.length < 2) {
    return null;
  }
  const toplevel = normalizeFsPath(lines[0]);
  const commonDir = normalizeFsPath(lines[1]);
  const defaultDotGit = normalizeFsPath(path.join(toplevel, ".git"));
  return {
    toplevel,
    commonDir,
    isWorktree: commonDir !== defaultDotGit,
  };
}

export function encodeCheckpointQuery(meta: CheckpointUriMeta): string {
  const params = new URLSearchParams();
  params.set("repo", meta.repoRoot);
  params.set("ref", meta.gitRef);
  params.set("path", meta.relPath.replace(/\\/g, "/"));
  if (typeof meta.turn === "number") {
    params.set("turn", String(meta.turn));
  }
  if (meta.side) {
    params.set("side", meta.side);
  }
  if (meta.target) {
    params.set("target", meta.target);
  }
  if (meta.empty) {
    params.set("empty", "1");
  }
  return params.toString();
}

export function decodeCheckpointQuery(query: string): CheckpointUriMeta | null {
  const params = new URLSearchParams(query);
  const repoRoot = params.get("repo") ?? "";
  const gitRef = params.get("ref") ?? "";
  const relPath = params.get("path") ?? "";
  if (!repoRoot || !relPath) {
    return null;
  }
  const turnRaw = params.get("turn");
  const turn = turnRaw !== null && turnRaw !== "" && Number.isFinite(Number(turnRaw)) ? Number(turnRaw) : undefined;
  const sideRaw = params.get("side");
  const side = sideRaw === "old" || sideRaw === "new" ? sideRaw : undefined;
  const target = params.get("target") || undefined;
  const empty = params.get("empty") === "1";
  return {
    repoRoot,
    gitRef,
    relPath,
    turn,
    side,
    target,
    empty,
  };
}

const blobCache = new Map<string, string>();
const MAX_BLOB_CACHE = 128;

export async function readGitBlobText(repoRoot: string, gitRef: string, relPath: string, empty = false): Promise<string> {
  if (empty || !gitRef) {
    return "";
  }
  const cleanRel = relPath.replace(/\\/g, "/").replace(/^\/+/, "");
  const revRes = await runGitRaw(repoRoot, ["rev-parse", "--verify", "-q", `${gitRef}^{commit}`]);
  const resolvedOid = revRes.code === 0 ? revRes.stdout.toString("utf8").trim() : gitRef;
  const cacheKey = `${repoRoot}\0${resolvedOid}\0${cleanRel}`;
  const hit = blobCache.get(cacheKey);
  if (hit !== undefined) {
    return hit;
  }

  const showRes = await runGitRaw(repoRoot, ["show", `${resolvedOid}:${cleanRel}`]);
  if (showRes.code !== 0) {
    // Added or deleted file on one side of the diff does not exist in that ref
    return "";
  }
  const text = showRes.stdout.toString("utf8");
  if (text.length <= 512 * 1024) {
    if (blobCache.size >= MAX_BLOB_CACHE) {
      const oldest = blobCache.keys().next().value;
      if (oldest) {
        blobCache.delete(oldest);
      }
    }
    blobCache.set(cacheKey, text);
  }
  return text;
}

export async function restoreSingleFileFromRef(
  repoRoot: string,
  gitRef: string,
  relPath: string,
): Promise<{ action: "restored" | "deleted"; absPath: string }> {
  const cleanRel = relPath.replace(/\\/g, "/").replace(/^\/+/, "");
  const absRoot = path.resolve(repoRoot);
  const absTarget = path.resolve(absRoot, cleanRel);
  if (absTarget !== absRoot && !absTarget.startsWith(absRoot + path.sep)) {
    throw new Error(`Refusing to restore path outside repository root: ${relPath}`);
  }

  const typeRes = await runGitRaw(absRoot, ["cat-file", "-t", `${gitRef}:${cleanRel}`]);
  if (typeRes.code !== 0) {
    // File did not exist at gitRef -> delete from working tree
    if (fs.existsSync(absTarget)) {
      await fs.promises.rm(absTarget, { force: true });
    }
    return { action: "deleted", absPath: absTarget };
  }

  const showRes = await runGitRaw(absRoot, ["show", `${gitRef}:${cleanRel}`]);
  if (showRes.code !== 0) {
    throw new Error(showRes.stderr.trim() || `Failed to read ${cleanRel} from ${gitRef}`);
  }

  await fs.promises.mkdir(path.dirname(absTarget), { recursive: true });
  await fs.promises.writeFile(absTarget, showRes.stdout);
  return { action: "restored", absPath: absTarget };
}

export interface GroundedDiffSnippet {
  hunkHeader?: string;
  snippet?: string;
}

/**
 * Extracts the enclosing `@@ ... @@` hunk header and surrounding diff lines
 * for a 1-based inclusive line range `[startLine, endLine]` on `side` (`"old"` | `"new"`).
 */
export function extractSnippetFromUnifiedPatch(
  patchText: string,
  relPath: string,
  side: "old" | "new" | "context",
  startLine: number,
  endLine: number,
): GroundedDiffSnippet {
  if (!patchText || !patchText.trim()) {
    return {};
  }
  const wantPath = relPath.replace(/\\/g, "/").replace(/^\/+/, "");
  const lines = patchText.replace(/\r\n/g, "\n").split("\n");

  let currentFile: string | null = null;
  let currentHunk = "";
  let oldLine = 0;
  let newLine = 0;
  let inHunk = false;

  interface AnnotatedPatchLine {
    hunk: string;
    raw: string;
    oldNo?: number;
    newNo?: number;
  }

  const fileRows: AnnotatedPatchLine[] = [];

  for (const line of lines) {
    if (line.startsWith("diff --git ")) {
      inHunk = false;
      const bMatch = / b\/(.+)$/.exec(line);
      currentFile = bMatch ? bMatch[1].trim() : null;
      continue;
    }
    if (currentFile !== wantPath) {
      continue;
    }
    const hunkMatch = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@.*$/.exec(line);
    if (hunkMatch) {
      inHunk = true;
      currentHunk = line;
      oldLine = Number(hunkMatch[1]);
      newLine = Number(hunkMatch[2]);
      continue;
    }
    if (!inHunk) {
      continue;
    }
    const prefix = line[0];
    if (prefix === "-") {
      fileRows.push({ hunk: currentHunk, raw: line, oldNo: oldLine++ });
    } else if (prefix === "+") {
      fileRows.push({ hunk: currentHunk, raw: line, newNo: newLine++ });
    } else if (prefix === " ") {
      fileRows.push({ hunk: currentHunk, raw: line, oldNo: oldLine++, newNo: newLine++ });
    }
  }

  if (fileRows.length === 0) {
    return {};
  }

  const lo = Math.min(startLine, endLine);
  const hi = Math.max(startLine, endLine);
  const matchedIndices: number[] = [];
  for (let i = 0; i < fileRows.length; i++) {
    const r = fileRows[i];
    const no = side === "old" ? r.oldNo : r.newNo ?? r.oldNo;
    if (typeof no === "number" && no >= lo && no <= hi) {
      matchedIndices.push(i);
    }
  }

  if (matchedIndices.length === 0) {
    return {};
  }

  const first = Math.max(0, matchedIndices[0] - 2);
  const last = Math.min(fileRows.length - 1, matchedIndices[matchedIndices.length - 1] + 2);
  const hunkHeader = fileRows[matchedIndices[0]].hunk || undefined;
  const snippet = fileRows
    .slice(first, last + 1)
    .map((r) => r.raw)
    .join("\n")
    .slice(0, 2000);

  return { hunkHeader, snippet };
}

export async function extractWorkingTreeContext(
  repoRoot: string,
  relPath: string,
  side: "old" | "new" | "context",
  startLine: number,
  endLine: number,
): Promise<GroundedDiffSnippet> {
  const cleanRel = relPath.replace(/\\/g, "/").replace(/^\/+/, "");
  const diffRes = await runGitRaw(repoRoot, [
    "-c",
    "diff.renames=false",
    "diff",
    "HEAD",
    "--no-color",
    "--no-ext-diff",
    "--",
    cleanRel,
  ]);
  if (diffRes.code === 0 && diffRes.stdout.length > 0) {
    const fromPatch = extractSnippetFromUnifiedPatch(
      diffRes.stdout.toString("utf8"),
      cleanRel,
      side,
      startLine,
      endLine,
    );
    if (fromPatch.snippet) {
      return fromPatch;
    }
  }

  // Fallback for untracked files or context lines outside diff hunks
  const absFile = path.resolve(repoRoot, cleanRel);
  try {
    const raw = await fs.promises.readFile(absFile, "utf8");
    const allLines = raw.replace(/\r\n/g, "\n").split("\n");
    const lo = Math.max(1, Math.min(startLine, endLine));
    const hi = Math.min(allLines.length, Math.max(startLine, endLine));
    if (lo <= hi) {
      const slice = allLines
        .slice(Math.max(0, lo - 2), Math.min(allLines.length, hi + 1))
        .map((l) => ` ${l}`)
        .join("\n")
        .slice(0, 2000);
      return { snippet: slice };
    }
  } catch {
    // ignore unreadable file
  }
  return {};
}
