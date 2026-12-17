// One-click merge-back for daemon-owned session worktrees (`lineage.kind === "session"`).
// Calls `h2 worktree merge <target>` and turns the JSON result into a bilingual toast message.

export function isSessionWorktree(term) {
  return term?.lineage?.kind === "session" && Boolean(term?.lineage?.worktree_path);
}

const shortSha = (sha) => String(sha || "").trim().slice(0, 12);

function filesText(files, tr) {
  const list = (Array.isArray(files) ? files : []).map((f) => String(f || "").trim()).filter(Boolean);
  return list.length ? list.join(", ") : tr("(no files listed)", "（未列出文件）");
}

function parseJson(text) {
  const raw = String(text || "").trim();
  if (!raw) return null;
  try {
    const value = JSON.parse(raw);
    return value && typeof value === "object" ? value : null;
  } catch {
    return null;
  }
}

function cliErrorDetail(res, parsed, tr) {
  if (parsed?.error?.message) return String(parsed.error.message);
  if (typeof parsed?.error === "string") return parsed.error;
  if (parsed?.message) return String(parsed.message);
  const fromStderr = parseJson(res?.stderr);
  if (fromStderr?.error?.message) return String(fromStderr.error.message);
  if (typeof fromStderr?.error === "string") return fromStderr.error;
  const text = String(res?.stderr || res?.stdout || "").trim();
  return text || tr("Unknown error", "未知错误");
}

function statusMessage(tr, status, data) {
  const branch = data.targetBranch || tr("origin", "主分支");
  const files = filesText(data.files, tr);
  const hasFiles = Array.isArray(data.files) && data.files.filter(Boolean).length > 0;
  if (status === "merged") {
    let msg = tr(`Merged session worktree into ${branch}`, `已将会话 worktree 合回 ${branch}`);
    const landed = shortSha(data.landedCommit);
    if (landed) msg += ` · ${landed}`;
    if (data.rebased) msg += tr(" · auto-rebased onto the latest tip", " · 已自动变基到最新提交");
    if (data.cleanupDeferred) msg += tr(" · cleanup deferred: worktree cleans up when the session closes", " · 清理延后：关闭会话时自动清理 worktree");
    else if (data.worktreeCleaned) msg += tr(" · worktree removed", " · 已移除 worktree");
    if (data.recoveryRef) msg += tr(` · recovery ref ${data.recoveryRef}`, ` · 恢复引用 ${data.recoveryRef}`);
    return msg;
  }
  if (status === "up_to_date") {
    let msg = tr("Session worktree is already contained in origin; nothing to merge.", "会话 worktree 已在主分支中，无需合并。");
    if (data.cleanupDeferred) msg += tr(" Worktree cleans up when the session closes.", " 关闭会话时将自动清理 worktree。");
    return msg;
  }
  if (status === "dirty_worktree") {
    return tr("Session worktree has uncommitted changes; commit them first: ", "会话 worktree 有未提交改动，请先提交：") + files;
  }
  if (status === "manual_required") {
    return tr("Manual integration required", "需手动处理") + (data.reason ? tr(`: ${data.reason}`, `：${data.reason}`) : "") +
      (hasFiles ? tr(` · blocking files: ${files}`, ` · 阻塞文件：${files}`) : "");
  }
  if (status === "conflict_delegated") {
    let msg = tr("Conflicts handed to the live session; merge again when it finishes", "冲突已交给当前会话处理；完成后请再次合回");
    if (hasFiles) msg += tr(` · conflicted: ${files}`, ` · 冲突文件：${files}`);
    if (data.promptSent === false) msg += tr(" · conflict prompt was not delivered", " · 冲突提示未送达");
    if (data.recoveryRef) msg += tr(` · recovery ref ${data.recoveryRef}`, ` · 恢复引用 ${data.recoveryRef}`);
    return msg;
  }
  if (status === "conflict") {
    let msg = tr("Merge conflicts; worktree left untouched: ", "合并冲突，worktree 保持原样：") + files;
    if (data.recoveryRef) msg += tr(` · recovery ref ${data.recoveryRef}`, ` · 恢复引用 ${data.recoveryRef}`);
    return msg;
  }
  return tr(`Session worktree merge status: ${status}`, `会话 worktree 合并状态：${status}`);
}

export async function mergeSessionWorktree({ address, machine, h2, run, tr }) {
  const translate = typeof tr === "function" ? tr : (en) => en;
  let res;
  const raw = String(address || "").trim();
  const slash = raw.indexOf("/");
  const localAddr = slash > 0 ? raw.slice(slash + 1) : raw;
  const targetMachine = machine || (slash > 0 ? raw.slice(0, slash) : null);
  const args = ["worktree", "merge", localAddr, ...(targetMachine ? ["--on", targetMachine] : [])];
  try {
    res = await h2(args);
  } catch (e) {
    const detail = String(e?.message || e || translate("Unknown error", "未知错误"));
    return {
      ok: false,
      status: "error",
      message: translate(`Could not merge session worktree: ${detail}`, `无法合回会话 worktree：${detail}`),
      detail: { error: { message: detail } },
    };
  }
  const parsedStdout = parseJson(res?.stdout);
  const parsed = parsedStdout || parseJson(res?.stderr);
  if (res?.code !== 0) {
    const detail = cliErrorDetail(res, parsed, translate);
    return {
      ok: false,
      status: "error",
      message: translate(`Could not merge session worktree: ${detail}`, `无法合回会话 worktree：${detail}`),
      detail: parsed || { code: res?.code ?? -1, stdout: res?.stdout ?? "", stderr: res?.stderr ?? "" },
    };
  }
  if (!parsedStdout || typeof parsedStdout.status !== "string") {
    const detail = translate("unexpected output from h2 worktree merge", "h2 worktree merge 输出格式异常");
    return {
      ok: false,
      status: "error",
      message: translate(`Could not merge session worktree: ${detail}`, `无法合回会话 worktree：${detail}`),
      detail: parsed || { code: res?.code ?? 0, stdout: res?.stdout ?? "", stderr: res?.stderr ?? "" },
    };
  }
  const status = parsedStdout.status;
  const message = statusMessage(translate, status, parsedStdout);
  void run;
  return {
    ok: status === "merged" || status === "up_to_date",
    status,
    message,
    detail: parsedStdout,
  };
}
