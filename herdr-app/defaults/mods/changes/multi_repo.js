// Multi-repository Changes helpers and rendering extracted from main.js.
// Keeping these pure helpers and view helpers here keeps the main mod under the
// architecture guard's legacy-size ratchet without changing behavior.

// Multi-repo Changes rows carry both repoRoot and relPath. Selection keys use
// the exact pair so two repositories with equal relative paths stay distinct.
export function multiRepoRowKey(row) {
  return JSON.stringify([String(row?.repoRoot ?? ""), String(row?.relPath ?? "")]);
}

export function isSafeRepoRelPath(relPath) {
  const p = String(relPath ?? "");
  if (!p || p.includes("\0")) return false;
  if (p.startsWith("/") || /^[A-Za-z]:/.test(p)) return false;
  const trimmed = p.replace(/[\\/]+$/, "");
  if (!trimmed) return false;
  return trimmed.split(/[\\/]/).every((seg) => seg && seg !== "." && seg !== "..");
}

export function repoNameForRow(row, repoRoot) {
  const fallback = repoRoot.split(/[\\/]/).filter(Boolean).pop() || repoRoot;
  return String(row?.repoName ?? row?.logicalName ?? fallback);
}

export function groupMultiRepoRows(rows) {
  const groups = new Map();
  for (const row of Array.isArray(rows) ? rows : []) {
    const repoRoot = String(row?.repoRoot ?? "").trim();
    if (!repoRoot) continue;
    let group = groups.get(repoRoot);
    if (!group) {
      group = { repoRoot, repoName: repoNameForRow(row, repoRoot), rows: [] };
      groups.set(repoRoot, group);
    }
    group.rows.push(row);
  }
  return Array.from(groups.values());
}

// Builds one explicit, pathspec-limited command group per selected repository.
// A multi-repo commit never uses an unscoped `git add -A` or plain `git commit`.
export function multiRepoCommitPlan(rows, selectedKeys, message) {
  const selected = selectedKeys instanceof Set ? selectedKeys : new Set(Array.isArray(selectedKeys) ? selectedKeys : []);
  const groups = new Map();
  for (const row of Array.isArray(rows) ? rows : []) {
    if (!selected.has(multiRepoRowKey(row))) continue;
    const repoRoot = String(row?.repoRoot ?? "").trim();
    const relPath = String(row?.relPath ?? "");
    if (!repoRoot || !isSafeRepoRelPath(relPath)) continue;
    let group = groups.get(repoRoot);
    if (!group) {
      group = { repoRoot, repoName: repoNameForRow(row, repoRoot), paths: [], seen: new Set() };
      groups.set(repoRoot, group);
    }
    if (group.seen.has(relPath)) continue;
    group.seen.add(relPath);
    group.paths.push(relPath);
  }
  return Array.from(groups.values()).map(({ repoRoot, repoName, paths }) => ({
    repoRoot,
    repoName,
    paths,
    add: ["add", "-A", "--", ...paths],
    commit: ["commit", "-m", String(message ?? ""), "--", ...paths],
  }));
}

export function singleRepoCommitArgs(message) {
  return [["add", "-A"], ["commit", "-m", message]];
}

export async function runMultiRepoCommitPlan(plan, execFn, on) {
  const failures = [];
  let committed = 0;
  for (const group of plan) {
    try {
      for (const args of [group.add, group.commit]) {
        const result = await execFn("git", args, { cwd: group.repoRoot, on });
        if (result?.code !== 0) {
          const detail = String(result?.stderr || result?.stdout || "").trim() || "git command failed";
          throw new Error(detail);
        }
      }
      committed += 1;
    } catch (e) {
      failures.push({
        repoName: group.repoName,
        repoRoot: group.repoRoot,
        error: String(e?.message ?? e).trim() || "commit failed",
      });
    }
  }
  return { committed, failures };
}

export function formatMultiRepoCommitFailures(failures) {
  return (Array.isArray(failures) ? failures : [])
    .map((failure) => `${failure.repoName}: ${failure.error}`)
    .join("; ");
}

export function isMultiRepoRowSelected(view, row) {
  return Boolean(view.selectedChangeKeys?.has(multiRepoRowKey(row)));
}

export function selectedMultiRepoRowCount(view) {
  return view.multiRepo ? view.files.filter((f) => isMultiRepoRowSelected(view, f)).length : 0;
}

export function toggleMultiRepoRow(view, row, cx) {
  if (!view.multiRepo) return;
  if (!(view.selectedChangeKeys instanceof Set)) view.selectedChangeKeys = new Set();
  const key = multiRepoRowKey(row);
  if (view.selectedChangeKeys.has(key)) view.selectedChangeKeys.delete(key);
  else view.selectedChangeKeys.add(key);
  cx.notify();
}

export function toggleMultiRepoGroup(view, rows, cx) {
  if (!view.multiRepo) return;
  if (!(view.selectedChangeKeys instanceof Set)) view.selectedChangeKeys = new Set();
  const keys = rows.map((row) => multiRepoRowKey(row));
  const allSelected = keys.length > 0 && keys.every((key) => view.selectedChangeKeys.has(key));
  for (const key of keys) {
    if (allSelected) view.selectedChangeKeys.delete(key);
    else view.selectedChangeKeys.add(key);
  }
  cx.notify();
}

export function loadMultiRepoStatus(view, cx, cwd, on, context, { h2, tr }) {
  if (view.multiRepoLoading || on || typeof h2 !== "function") return;
  view.multiRepoLoading = true;
  cx.spawn(async (acx) => {
    try {
      const args = ["workspace", "repos", "--json", "--cwd", cwd];
      const res = await h2(args, { timeout: 15000 });
      if (view.viewKey() !== context || res?.code !== 0) return;
      const parsed = JSON.parse(res.stdout || "{}");
      const rows = [];
      for (const repo of Array.isArray(parsed.repositories) ? parsed.repositories : []) {
        const repoRoot = String(repo.root || "");
        const name = String(repo.logical_name || repoRoot);
        for (const relPath of Array.isArray(repo.changed_paths) ? repo.changed_paths : []) {
          rows.push({
            path: `${name}/${relPath}`,
            relPath,
            repoRoot,
            repoName: name,
            status: "M",
            add: 0,
            del: 0,
            staged: false,
          });
        }
      }
      const selectionScope = `${on ?? ""}\0${cwd}`;
      const rowKeys = new Set(rows.map((row) => multiRepoRowKey(row)));
      if (view.multiRepoSelectionScope !== selectionScope) {
        view.selectedChangeKeys = new Set(rowKeys);
        view.multiRepoSelectionScope = selectionScope;
      } else {
        view.selectedChangeKeys = new Set(Array.from(view.selectedChangeKeys ?? []).filter((key) => rowKeys.has(key)));
      }
      view.multiRepo = true;
      view.root = null;
      view.cwd = cwd;
      view.on = on;
      view.files = rows;
      view.error = rows.length ? null : tr("No uncommitted changes in discovered repositories", "发现的仓库暂无未提交变更");
      view.gitBranch = null;
      view.gitStatus = null;
      view.gitLog = [];
      view.gitCommitTotal = 0;
      view.selectedExternal = null;
      view.open = rows.length ? rows[0].path : null;
      acx.notify();
    } catch (e) {
      if (view.viewKey() === context) view.error = String(e);
    } finally {
      view.multiRepoLoading = false;
      acx.notify();
    }
  });
}

export function commitMultiRepo(view, cx, { exec, tr }) {
  const message = view.message.trim();
  const plan = multiRepoCommitPlan(view.files, view.selectedChangeKeys, message);
  if (!plan.length) {
    view.note = tr("Select at least one changed file to commit", "请先选择至少一个要提交的变更文件");
    cx.notify();
    return;
  }
  const on = view.on, context = view.context;
  view.busy = true;
  view.note = null;
  cx.spawn(async (cx) => {
    try {
      const result = await runMultiRepoCommitPlan(plan, exec, on);
      if (view.viewKey() === context) {
        if (result.failures.length > 0) {
          const detail = formatMultiRepoCommitFailures(result.failures);
          view.note = result.committed > 0
            ? tr(`Partial commit failed: ${detail}`, `部分仓库提交失败：${detail}`)
            : tr(`Commit failed: ${detail}`, `提交失败：${detail}`);
        } else if (result.committed > 0) {
          view.message = "";
          view.aiCommitUsedAi = false;
          view.input.set_value("");
        }
      }
    } catch (e) {
      if (view.viewKey() === context) view.note = tr(`Commit failed: ${e}`, `提交失败：${e}`);
    } finally {
      view.busy = false;
      view.refresh(cx);
      cx.notify();
    }
  });
  cx.notify();
}

export function renderRepoGroupHeader(view, group, t, accent, { div, h_flex }) {
  const keys = group.rows.map((row) => multiRepoRowKey(row));
  const selectedCount = keys.filter((key) => view.selectedChangeKeys?.has(key)).length;
  const allSelected = keys.length > 0 && selectedCount === keys.length;
  const someSelected = selectedCount > 0 && selectedCount < keys.length;
  return h_flex()
    .id(`change-repo-${group.repoRoot}`)
    .w_full()
    .min_w(0)
    .h(26)
    .flex_none()
    .px(8)
    .gap(6)
    .items_center()
    .rounded(6)
    .cursor_pointer()
    .tooltip(group.repoRoot)
    .hover((s) => s.bg(t.hover))
    .on_click((_e, cx) => {
      cx.stop_propagation();
      toggleMultiRepoGroup(view, group.rows, cx);
    })
    .child(
      div()
        .w(14)
        .flex_none()
        .text_size(11)
        .text_color(allSelected || someSelected ? accent : t.dim)
        .child(allSelected ? "☑" : someSelected ? "◩" : "☐"),
    )
    .child(div().flex_1().min_w(0).truncate().text_size(11).font_semibold().text_color(t.foreground).child(group.repoName))
    .child(div().flex_none().text_size(10).text_color(t.dim).child(`${selectedCount}/${keys.length}`));
}

export function renderChangeListRow(view, f, t, countByFile, accent, { div, h_flex, withAlpha, tr }) {
  const parts = f.path.split("/"), name = parts.pop();
  const cCount = countByFile.get(f.path) ?? 0;
  const multiSelected = view.multiRepo ? isMultiRepoRowSelected(view, f) : true;
  return h_flex()
    .id(`change-${f.path}`)
    .h(28)
    .flex_none()
    .px(8)
    .gap(6)
    .items_center()
    .rounded(7)
    .cursor_pointer()
    .tooltip(f.path)
    .when(!view.selectedCommit && !view.selectedExternal && view.open === f.path, (e) => e.bg(t.selected))
    .hover((s) => s.bg(t.hover))
    .on_click((_e, cx) => view.pick(f.path, cx))
    .when(view.multiRepo, (e) =>
      e.child(
        div()
          .w(14)
          .flex_none()
          .text_size(11)
          .text_color(multiSelected ? accent : t.dim)
          .tooltip(tr("Include this file in the repository commit", "选择此文件参与所属仓库提交"))
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .on_click((_e, cx) => {
            cx.stop_propagation();
            toggleMultiRepoRow(view, f, cx);
          })
          .child(multiSelected ? "☑" : "☐"),
      ),
    )
    .child(div().w(14).flex_none().text_size(11).text_color(f.status === "A" ? t.ansi2 : f.status === "D" ? t.ansi1 : f.status === "U" ? t.ansi1 : t.blocked).child(f.status))
    .child(
      h_flex()
        .flex_1()
        .min_w(0)
        .when(parts.length > 0, (e) => e.child(div().min_w(0).truncate().text_color(t.dim).child(parts.join("/") + "/")))
        .child(div().min_w(0).truncate().child(name)),
    )
    .when(Boolean(f.staged), (e) =>
      e.child(
        div()
          .flex_none()
          .px(4)
          .py(1)
          .rounded(4)
          .bg(withAlpha(t.ansi2, "1c") ?? t.raised)
          .text_size(9.5)
          .text_color(t.ansi2)
          .tooltip(tr("Staged in index", "已暂存到暂存区"))
          .child(tr("staged", "暂存")),
      ),
    )
    .when(cCount > 0, (e) =>
      e.child(
        div()
          .flex_none()
          .px(5)
          .py(1)
          .rounded(4)
          .bg(withAlpha(accent, "22") ?? t.raised)
          .text_size(10)
          .font_semibold()
          .text_color(accent)
          .child(String(cCount)),
      ),
    )
    .when(f.add > 0, (e) => e.child(div().flex_none().text_size(11).text_color(t.ansi2).child(`+${f.add}`)))
    .when(f.del > 0, (e) => e.child(div().flex_none().text_size(11).text_color(t.ansi1).child(`−${f.del}`)));
}

export function buildChangeRowItems(view, t, countByFile, accent, ui) {
  const repoGroups = view.multiRepo ? groupMultiRepoRows(view.files) : [];
  return view.multiRepo
    ? repoGroups.flatMap((group) => [
        renderRepoGroupHeader(view, group, t, accent, ui),
        ...group.rows.map((f) => renderChangeListRow(view, f, t, countByFile, accent, ui)),
      ])
    : view.files.map((f) => renderChangeListRow(view, f, t, countByFile, accent, ui));
}
