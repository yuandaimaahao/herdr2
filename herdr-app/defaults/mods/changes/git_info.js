// Pure Git metadata parsers for the Changes mod.
// Zero GPUI / host imports so unit tests can import directly.

function afterNthSpace(str, n) {
  let idx = -1;
  for (let count = 0; count < n; count++) {
    idx = str.indexOf(" ", idx + 1);
    if (idx < 0) return "";
  }
  return str.slice(idx + 1);
}

/**
 * Parse `git status --porcelain=v2 --branch -z --no-renames --untracked-files=all`.
 */
export function parseGitStatusV2(stdout, { limit = 1000 } = {}) {
  const tokens = String(stdout ?? "").split("\0");
  let branch = "";
  let detached = false;
  let hasHead = false;
  let headOid = "";
  let headShort = "";
  let upstream = "";
  let hasAb = false;
  let ahead = 0;
  let behind = 0;

  let staged = 0;
  let unstaged = 0;
  let untracked = 0;
  let conflicts = 0;
  let total = 0;
  const files = [];

  for (let i = 0; i < tokens.length; i++) {
    const entry = tokens[i];
    if (!entry) continue;

    if (entry.startsWith("# branch.oid ")) {
      const val = entry.slice("# branch.oid ".length).trim();
      if (val && val !== "(initial)") {
        hasHead = true;
        headOid = val;
        headShort = val.slice(0, 7);
      } else {
        hasHead = false;
        headOid = "";
        headShort = "";
      }
      continue;
    }

    if (entry.startsWith("# branch.head ")) {
      const val = entry.slice("# branch.head ".length).trim();
      if (val === "(detached)") {
        detached = true;
        branch = "";
      } else {
        detached = false;
        branch = val;
      }
      continue;
    }

    if (entry.startsWith("# branch.upstream ")) {
      upstream = entry.slice("# branch.upstream ".length).trim();
      continue;
    }

    if (entry.startsWith("# branch.ab ")) {
      const m = /\+(\d+)\s+-(\d+)/.exec(entry);
      if (m) {
        hasAb = true;
        ahead = Number(m[1]) || 0;
        behind = Number(m[2]) || 0;
      }
      continue;
    }

    if (entry.startsWith("# ")) continue;

    if (entry.startsWith("1 ")) {
      const xy = entry.slice(2, 4);
      const path = afterNthSpace(entry, 8);
      if (!path) continue;
      const x = xy[0] || ".";
      const y = xy[1] || ".";
      const isStaged = x !== ".";
      const isUnstaged = y !== ".";
      if (isStaged) staged += 1;
      if (isUnstaged) unstaged += 1;
      total += 1;
      if (files.length < limit) {
        const status = xy.includes("D") ? "D" : xy.includes("A") ? "A" : "M";
        files.push({ path, status, xy, staged: isStaged, unstaged: isUnstaged, fresh: false, conflict: false });
      }
      continue;
    }

    if (entry.startsWith("2 ")) {
      const xy = entry.slice(2, 4);
      const path = afterNthSpace(entry, 9);
      // Rename/copy entry in -z mode is followed by NUL-delimited origPath.
      i += 1;
      if (!path) continue;
      const x = xy[0] || ".";
      const y = xy[1] || ".";
      const isStaged = x !== ".";
      const isUnstaged = y !== ".";
      if (isStaged) staged += 1;
      if (isUnstaged) unstaged += 1;
      total += 1;
      if (files.length < limit) {
        const status = xy.includes("D") ? "D" : xy.includes("A") ? "A" : "M";
        files.push({ path, status, xy, staged: isStaged, unstaged: isUnstaged, fresh: false, conflict: false });
      }
      continue;
    }

    if (entry.startsWith("u ")) {
      const xy = entry.slice(2, 4);
      const path = afterNthSpace(entry, 10);
      if (!path) continue;
      conflicts += 1;
      total += 1;
      if (files.length < limit) {
        files.push({ path, status: "U", xy, staged: false, unstaged: true, fresh: false, conflict: true });
      }
      continue;
    }

    if (entry.startsWith("? ")) {
      const path = entry.slice(2);
      if (!path) continue;
      untracked += 1;
      total += 1;
      if (files.length < limit) {
        files.push({ path, status: "A", xy: "??", staged: false, unstaged: false, fresh: true, conflict: false });
      }
    }
  }

  return {
    branch: {
      name: branch,
      detached,
      hasHead,
      headOid,
      headShort,
      upstream,
      upstreamGone: Boolean(upstream && !hasAb && hasHead),
      ahead,
      behind,
    },
    status: {
      staged,
      unstaged,
      untracked,
      conflicts,
      total,
      clean: total === 0,
    },
    files,
    limited: total > limit,
  };
}

export const GIT_LOG_FORMAT = "%H%x1f%h%x1f%s%x1f%an%x1f%ar%x1f%D%x1f%ae%x1f%ai%x1f%B%x1e";

function formatAuthorDate(raw) {
  const clean = String(raw ?? "").trim();
  if (!clean) return "";
  return clean.replace(/\s+[+-]\d{4}$/, "");
}

function splitCommitMessage(rawMessage, fallbackSubject) {
  const normalized = String(rawMessage ?? "")
    .replace(/\r\n/g, "\n")
    .replace(/[\s\n]+$/, "");
  const fallback = String(fallbackSubject ?? "").trim();
  const message = normalized || fallback;
  if (!message) {
    return { message: "", title: "", body: "" };
  }
  const nl = message.indexOf("\n");
  if (nl < 0) {
    return { message, title: message.trim(), body: "" };
  }
  const title = message.slice(0, nl).trim() || fallback;
  const body = message
    .slice(nl + 1)
    .replace(/^(?:[ \t]*\n)+/, "")
    .replace(/\s+$/, "");
  return { message, title, body };
}

/**
 * Parse `git log --format=%H%x1f%h%x1f%s%x1f%an%x1f%ar%x1f%D[%x1f%ae%x1f%ai%x1f%B]%x1e`.
 */
export function parseGitLog(stdout) {
  const out = [];
  for (const raw of String(stdout ?? "").split("\x1e")) {
    const rec = raw.replace(/^[\r\n]+/, "");
    if (!rec.trim()) continue;
    const [
      hash = "",
      shortHash = "",
      subject = "",
      author = "",
      relTime = "",
      rawRefs = "",
      authorEmail = "",
      rawAuthorDate = "",
      ...messageRest
    ] = rec.split("\x1f");
    const cleanHash = hash.trim();
    if (!cleanHash) continue;
    const refs = rawRefs
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const cleanSubject = subject.trim();
    const { message, title, body } = splitCommitMessage(messageRest.join("\x1f"), cleanSubject);
    out.push({
      hash: cleanHash,
      shortHash: (shortHash || cleanHash.slice(0, 7)).trim(),
      subject: cleanSubject || title,
      title: title || cleanSubject,
      body,
      message,
      author: author.trim(),
      authorEmail: authorEmail.trim(),
      authorDate: formatAuthorDate(rawAuthorDate),
      relTime: relTime.trim(),
      refs,
    });
  }
  return out;
}

/**
 * Parse `git rev-list --count HEAD` output to total commit count.
 */
export function parseCommitCount(stdout) {
  const n = Number.parseInt(String(stdout ?? "").trim(), 10);
  return Number.isFinite(n) && n >= 0 ? n : 0;
}

/**
 * Format all refs on a commit into structured badge items without dropping secondary refs.
 */
export function formatCommitRefs(refs) {
  if (!Array.isArray(refs) || !refs.length) return [];
  const out = [];
  for (const raw of refs) {
    const r = String(raw ?? "").trim();
    if (!r) continue;
    if (r.startsWith("HEAD -> ")) {
      out.push({ label: `HEAD → ${r.slice("HEAD -> ".length).trim()}`, kind: "head" });
    } else if (r === "HEAD") {
      out.push({ label: "HEAD", kind: "head" });
    } else if (r.startsWith("tag: ")) {
      out.push({ label: r, kind: "tag" });
    } else {
      out.push({ label: r, kind: "branch" });
    }
  }
  return out;
}

/**
 * Parse `git stash list` output to stash count.
 */
export function parseStashCount(stdout) {
  let count = 0;
  for (const line of String(stdout ?? "").split("\n")) {
    if (line.trim()) count += 1;
  }
  return count;
}

/**
 * Compact primary ref badge for a git log row (e.g. "HEAD -> master" -> "HEAD", "tag: v1.0" -> "v1.0").
 */
export function formatPrimaryRef(refs) {
  if (!Array.isArray(refs) || !refs.length) return "";
  const headRef = refs.find((r) => r.startsWith("HEAD -> "));
  if (headRef) return headRef.slice("HEAD -> ".length).trim();
  if (refs.includes("HEAD")) return "HEAD";
  const tagRef = refs.find((r) => r.startsWith("tag: "));
  if (tagRef) return tagRef.slice("tag: ".length).trim();
  return refs[0];
}

/**
 * Parse `git diff-tree --no-commit-id -r --root -m --first-parent -M --name-status -z <hash>`.
 */
export function parseCommitNameStatus(stdout, { limit = 1000 } = {}) {
  const tokens = String(stdout ?? "").split("\0");
  const files = [];
  let total = 0;

  for (let i = 0; i < tokens.length; i++) {
    const rawStatus = tokens[i];
    if (!rawStatus) continue;
    const code = rawStatus[0] || "M";
    if (code === "R" || code === "C") {
      const oldPath = tokens[i + 1] ?? "";
      const newPath = tokens[i + 2] ?? "";
      i += 2;
      if (!newPath) continue;
      total += 1;
      if (files.length < limit) {
        files.push({ path: newPath, oldPath: oldPath || null, status: code, rawStatus });
      }
    } else {
      const path = tokens[i + 1] ?? "";
      i += 1;
      if (!path) continue;
      total += 1;
      if (files.length < limit) {
        files.push({ path, oldPath: null, status: code, rawStatus });
      }
    }
  }

  return { files, total, limited: total > limit };
}

/**
 * Parse `git diff-tree --no-commit-id -r --root -m --first-parent -M --numstat -z <hash>`.
 */
export function parseCommitNumstat(stdout) {
  const tokens = String(stdout ?? "").split("\0");
  const stats = new Map();

  for (let i = 0; i < tokens.length; i++) {
    const entry = tokens[i];
    if (!entry) continue;
    const t1 = entry.indexOf("\t");
    if (t1 < 0) continue;
    const t2 = entry.indexOf("\t", t1 + 1);
    if (t2 < 0) continue;

    const aStr = entry.slice(0, t1);
    const dStr = entry.slice(t1 + 1, t2);
    const rest = entry.slice(t2 + 1);
    const binary = aStr === "-" || dStr === "-";
    const add = binary ? 0 : (Number(aStr) || 0);
    const del = binary ? 0 : (Number(dStr) || 0);

    let path = rest;
    if (!path) {
      const oldPath = tokens[i + 1] ?? "";
      const newPath = tokens[i + 2] ?? "";
      i += 2;
      path = newPath || oldPath;
    }
    if (!path) continue;

    const prev = stats.get(path) ?? { add: 0, del: 0, binary: false };
    stats.set(path, {
      add: prev.add + add,
      del: prev.del + del,
      binary: prev.binary || binary,
    });
  }

  return stats;
}

/**
 * Combine commit `--name-status -z` and `--numstat -z` outputs into structured changed-file records.
 */
export function mergeCommitFiles(nameStatusStdout, numstatStdout, { limit = 1000 } = {}) {
  const parsed = parseCommitNameStatus(nameStatusStdout, { limit });
  const stats = parseCommitNumstat(numstatStdout);
  const files = parsed.files.map((f) => {
    const st = stats.get(f.path) ?? { add: 0, del: 0, binary: false };
    return { ...f, add: st.add, del: st.del, binary: st.binary };
  });
  return { files, total: parsed.total, limited: parsed.limited };
}

/**
 * Extract displayable diff lines from single-file `git show --format= -p <hash> -- <path>` output.
 */
export function formatCommitFileDiffLines(stdout, file = null, { tr = (en) => en } = {}) {
  const raw = String(stdout ?? "").replace(/\r\n/g, "\n").replace(/\n$/, "");
  if (raw) {
    const all = raw.split("\n");
    const first = all.findIndex((l) => l.startsWith("@@"));
    if (first >= 0) return all.slice(first);
    if (file?.binary || all.some((l) => l.startsWith("Binary files ") || l === "GIT binary patch")) {
      return [tr("Binary file changed", "二进制文件已变更")];
    }
    if (file?.oldPath && file.oldPath !== file.path) {
      return [tr(`Renamed: ${file.oldPath} → ${file.path} (no content changes)`, `重命名：${file.oldPath} → ${file.path}（内容无变更）`)];
    }
    const meta = all.filter((l) =>
      /^(?:old mode |new mode |new file mode |deleted file mode |rename from |rename to |copy from |copy to |similarity index )/.test(l),
    );
    if (meta.length > 0) return meta;
  }
  if (file?.binary) return [tr("Binary file changed", "二进制文件已变更")];
  if (file?.oldPath && file.oldPath !== file.path) {
    return [tr(`Renamed: ${file.oldPath} → ${file.path} (no content changes)`, `重命名：${file.oldPath} → ${file.path}（内容无变更）`)];
  }
  if (file?.status === "A") return [tr("Empty file added", "新增空文件")];
  if (file?.status === "D") return [tr("Empty file deleted", "删除空文件")];
  return [tr("No text diff available", "无文本差异可展示")];
}
