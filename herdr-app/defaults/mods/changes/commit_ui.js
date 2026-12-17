import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { settings } from "herdr";
import { withAlpha } from "@herdr/shared/review_model.js";

export function renderGitInfo(view, t, tr) {
  const branch = view.gitBranch;
  const st = view.gitStatus;
  if (!view.root || (!branch && !st)) return null;
  const accent = t.accent ?? "#3b82f6";
  const mono = settings().font_family ?? "JetBrains Mono";
  const branchLabel = branch
    ? branch.detached
      ? tr("Detached HEAD", "游离 HEAD")
      : branch.name || tr("HEAD", "HEAD")
    : tr("Repository", "仓库");
  const branchTooltip = [
    branch?.detached
      ? tr(`Detached HEAD at ${branch.headShort || "unknown"}`, `游离 HEAD：${branch.headShort || "未知"}`)
      : tr(`Branch: ${branchLabel}`, `当前分支：${branchLabel}`),
    branch?.headOid ? `HEAD: ${branch.headOid}` : tr("No commits yet", "尚无提交"),
    branch?.upstream
      ? tr(
          `Upstream: ${branch.upstream}${branch.upstreamGone ? " (gone)" : ""}`,
          `上游分支：${branch.upstream}${branch.upstreamGone ? "（已删除）" : ""}`,
        )
      : tr("No upstream tracking branch", "未关联上游分支"),
    branch?.ahead > 0 ? tr(`Ahead by ${branch.ahead} commit(s)`, `领先上游 ${branch.ahead} 个提交`) : "",
    branch?.behind > 0 ? tr(`Behind by ${branch.behind} commit(s)`, `落后上游 ${branch.behind} 个提交`) : "",
    view.stashCount > 0 ? tr(`Stashes: ${view.stashCount}`, `贮藏 (stash)：${view.stashCount} 项`) : "",
  ]
    .filter(Boolean)
    .join("\n");

  const statusPill = (label, color, bgAlpha = "1e") =>
    div()
      .px(5)
      .py(1)
      .rounded(4)
      .bg(withAlpha(color, bgAlpha) ?? t.background)
      .text_size(10)
      .font_medium()
      .text_color(color)
      .child(label);

  return v_flex()
    .id("chg-git-info")
    .flex_none()
    .px(12)
    .py(7)
    .gap(5)
    .bg(t.raised)
    .border_b(1)
    .border_color(t.border)
    .child(
      h_flex()
        .w_full()
        .gap(6)
        .items_center()
        .tooltip(branchTooltip)
        .child(svg("mods/workspace-chrome/git-branch.svg").size(12).flex_none().text_color(branch?.detached ? t.blocked : accent))
        .child(
          div()
            .min_w(0)
            .max_w(160)
            .truncate()
            .text_size(11.5)
            .font_semibold()
            .text_color(branch?.detached ? t.blocked : t.foreground)
            .child(branchLabel),
        )
        .when(Boolean(branch?.headShort), (e) =>
          e.child(
            div()
              .flex_none()
              .px(4)
              .py(1)
              .rounded(4)
              .bg(t.background)
              .border_1()
              .border_color(t.border)
              .font_family(mono)
              .text_size(10)
              .text_color(t.muted)
              .child(branch.headShort),
          ),
        )
        .when(Boolean(branch && !branch.hasHead), (e) =>
          e.child(statusPill(tr("unborn", "无提交"), t.dim, "20")),
        )
        .when(Boolean(branch?.upstream), (e) =>
          e.child(
            div()
              .min_w(0)
              .flex_1()
              .truncate()
              .text_size(10.5)
              .text_color(branch.upstreamGone ? t.ansi1 : t.dim)
              .child(`→ ${branch.upstream}${branch.upstreamGone ? tr(" (gone)", " (已失联)") : ""}`),
          ),
        )
        .when(!branch?.upstream, (e) => e.child(div().flex_1()))
        .when(Boolean(branch?.ahead > 0), (e) => e.child(statusPill(`↑${branch.ahead}`, t.ansi2)))
        .when(Boolean(branch?.behind > 0), (e) => e.child(statusPill(`↓${branch.behind}`, t.blocked)))
        .when(view.stashCount > 0, (e) =>
          e.child(statusPill(tr(`stash ${view.stashCount}`, `贮藏 ${view.stashCount}`), t.muted, "22")),
        )
        .child(
          div()
            .id("chg-git-refresh")
            .flex_none()
            .px(5)
            .py(1)
            .rounded(4)
            .text_size(11)
            .text_color(view.loading ? t.dim : t.muted)
            .cursor_pointer()
            .hover((s) => s.bg(t.hover).text_color(t.foreground))
            .tooltip(tr("Refresh Git status & log", "刷新 Git 状态与提交记录"))
            .on_click((_e, clickCx) => view.refresh(clickCx, true))
            .child("↻"),
        ),
    )
    .when(Boolean(st), (el) =>
      el.child(
        h_flex()
          .id("chg-git-status-bar")
          .w_full()
          .gap(5)
          .items_center()
          .flex_wrap()
          .child(
            div()
              .flex_none()
              .font_family(mono)
              .text_size(10)
              .text_color(t.dim)
              .child("status"),
          )
          .when(st.clean, (e) =>
            e.child(
              h_flex()
                .px(6)
                .py(1)
                .gap(4)
                .items_center()
                .rounded(4)
                .bg(withAlpha(t.ansi2, "1c") ?? t.background)
                .text_size(10)
                .font_medium()
                .text_color(t.ansi2)
                .child(svg("mods/workspace-chrome/check.svg").size(10).flex_none().text_color(t.ansi2))
                .child(tr("Clean working tree", "工作区干净")),
            ),
          )
          .when(!st.clean && st.conflicts > 0, (e) =>
            e.child(statusPill(tr(`${st.conflicts} conflict${st.conflicts === 1 ? "" : "s"}`, `冲突 ${st.conflicts}`), t.ansi1, "24")),
          )
          .when(!st.clean && st.staged > 0, (e) =>
            e.child(statusPill(tr(`${st.staged} staged`, `已暂存 ${st.staged}`), t.ansi2)),
          )
          .when(!st.clean && st.unstaged > 0, (e) =>
            e.child(statusPill(tr(`${st.unstaged} modified`, `未暂存 ${st.unstaged}`), t.blocked)),
          )
          .when(!st.clean && st.untracked > 0, (e) =>
            e.child(statusPill(tr(`${st.untracked} untracked`, `未跟踪 ${st.untracked}`), accent)),
          ),
      ),
    );
}

export function commitFileStatusColor(status, t) {
  if (status === "A") return t.ansi2;
  if (status === "D" || status === "U") return t.ansi1;
  if (status === "R" || status === "C") return t.accent ?? "#3b82f6";
  return t.blocked;
}

export function renderCommitBanner(view, t, diffMode, tr) {
  const c = view.selectedCommit;
  if (!c) return null;
  const accent = t.accent ?? "#3b82f6";
  const mono = settings().font_family ?? "JetBrains Mono";
  return h_flex()
    .id("chg-commit-banner")
    .flex_none()
    .w_full()
    .min_w(0)
    .px(10)
    .py(6)
    .gap(6)
    .items_center()
    .bg(withAlpha(accent, "14") ?? t.raised)
    .border_b(1)
    .border_color(withAlpha(accent, "44") ?? t.border)
    .child(
      div()
        .flex_none()
        .px(5)
        .py(1)
        .rounded(4)
        .bg(withAlpha(accent, "24") ?? t.background)
        .font_family(mono)
        .text_size(10)
        .font_semibold()
        .text_color(accent)
        .child(c.shortHash),
    )
    .child(
      div()
        .flex_1()
        .min_w(0)
        .truncate()
        .text_size(11.5)
        .font_medium()
        .text_color(t.foreground)
        .child(c.subject || tr("(no subject)", "(无提交说明)")),
    )
    .when(Boolean(c.author || c.relTime), (e) =>
      e.child(
        div()
          .flex_none()
          .max_w(120)
          .truncate()
          .text_size(10)
          .text_color(t.dim)
          .child([c.author, c.relTime].filter(Boolean).join(" · ")),
      ),
    )
    .child(view.renderDiffModeToggle(t, diffMode))
    .child(
      div()
        .id("chg-commit-close")
        .flex_none()
        .px(6)
        .py(2)
        .rounded(4)
        .bg(t.background)
        .border_1()
        .border_color(t.border)
        .text_size(10)
        .text_color(t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click((_e, cx) => view.closeCommitPreview(cx))
        .child(tr("Back to changes", "返回变更")),
    );
}

export function renderCommitFileBar(view, t, tr) {
  if (!view.selectedCommit || !view.selectedCommitFile) return null;
  const files = Array.isArray(view.commitFiles) ? view.commitFiles : [];
  const file = files.find((f) => f.path === view.selectedCommitFile) ?? {
    path: view.selectedCommitFile,
    oldPath: null,
    status: "M",
    add: 0,
    del: 0,
    binary: false,
  };
  const label = file.oldPath && file.oldPath !== file.path ? `${file.oldPath} → ${file.path}` : file.path;
  return h_flex()
    .id("chg-commit-file-bar")
    .h(28)
    .flex_none()
    .w_full()
    .min_w(0)
    .px(10)
    .gap(6)
    .items_center()
    .bg(t.raised)
    .border_b(1)
    .border_color(t.border)
    .child(
      div()
        .w(14)
        .flex_none()
        .text_size(11)
        .font_semibold()
        .text_color(commitFileStatusColor(file.status, t))
        .child(file.status || "M"),
    )
    .child(
      div()
        .flex_1()
        .min_w(0)
        .truncate()
        .text_size(11)
        .font_medium()
        .text_color(t.foreground)
        .tooltip(label)
        .child(label),
    )
    .when(Boolean(file.binary), (e) =>
      e.child(
        div()
          .flex_none()
          .px(4)
          .py(1)
          .rounded(4)
          .bg(t.background)
          .text_size(9.5)
          .text_color(t.dim)
          .child("BIN"),
      ),
    )
    .when(!file.binary && file.add > 0, (e) =>
      e.child(div().flex_none().text_size(10.5).text_color(t.ansi2).child(`+${file.add}`)),
    )
    .when(!file.binary && file.del > 0, (e) =>
      e.child(div().flex_none().text_size(10.5).text_color(t.ansi1).child(`−${file.del}`)),
    )
    .child(
      div()
        .id("chg-commit-all-btn")
        .flex_none()
        .px(6)
        .py(1)
        .rounded(4)
        .bg(t.background)
        .border_1()
        .border_color(t.border)
        .text_size(10)
        .text_color(t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click((_e, cx) => view.pickCommitFile(null, cx))
        .child(tr("All files", "全部变更")),
    );
}

export function renderCommitFilesHeader(view, t, tr) {
  const c = view.selectedCommit;
  if (!c) return null;
  const accent = t.accent ?? "#3b82f6";
  const mono = settings().font_family ?? "JetBrains Mono";
  const files = Array.isArray(view.commitFiles) ? view.commitFiles : [];
  const totalCount = Math.max(files.length, Number(view.commitFilesTotal) || 0);
  const add = files.reduce((n, f) => n + (Number(f.add) || 0), 0);
  const del = files.reduce((n, f) => n + (Number(f.del) || 0), 0);
  const countLabel = view.commitFilesLoading && !files.length
    ? tr("Loading…", "加载中…")
    : tr(`${totalCount} file${totalCount === 1 ? "" : "s"}`, `${totalCount} 个文件`);

  return h_flex()
    .id("changes-commit-files-header")
    .h(32)
    .flex_none()
    .w_full()
    .min_w(0)
    .px(8)
    .gap(5)
    .items_center()
    .bg(withAlpha(accent, "10") ?? t.raised)
    .border_b(1)
    .border_color(t.border)
    .child(
      div()
        .flex_none()
        .px(4)
        .py(1)
        .rounded(4)
        .bg(withAlpha(accent, "22") ?? t.background)
        .font_family(mono)
        .text_size(9.5)
        .font_semibold()
        .text_color(accent)
        .child(c.shortHash),
    )
    .child(
      div()
        .flex_1()
        .min_w(0)
        .truncate()
        .text_size(10.5)
        .font_medium()
        .text_color(t.muted)
        .child(countLabel),
    )
    .when(add > 0, (e) => e.child(div().flex_none().text_size(10).text_color(t.ansi2).child(`+${add}`)))
    .when(del > 0, (e) => e.child(div().flex_none().text_size(10).text_color(t.ansi1).child(`−${del}`)))
    .child(
      div()
        .id("changes-commit-back")
        .flex_none()
        .px(4)
        .py(1)
        .rounded(4)
        .text_size(10)
        .text_color(t.dim)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .tooltip(tr("Back to uncommitted changes", "返回未提交变更"))
        .on_click((_e, cx) => view.closeCommitPreview(cx))
        .child("×"),
    );
}

export function renderCommitFileRows(view, t, tr) {
  const files = Array.isArray(view.commitFiles) ? view.commitFiles : [];
  if (view.commitFilesLoading && !files.length) {
    return [
      div()
        .p(8)
        .text_size(11.5)
        .text_color(t.dim)
        .whitespace_normal()
        .child(tr("Loading commit files…", "正在加载提交文件…")),
    ];
  }
  if (view.commitFilesError && !files.length) {
    return [
      div()
        .p(8)
        .text_size(11.5)
        .text_color(t.ansi1)
        .whitespace_normal()
        .child(view.commitFilesError),
    ];
  }
  if (!files.length) {
    return [
      div()
        .p(8)
        .text_size(11.5)
        .text_color(t.dim)
        .whitespace_normal()
        .child(tr("No changed files in this commit", "此次提交无文件变更")),
    ];
  }

  const accent = t.accent ?? "#3b82f6";
  const allActive = !view.selectedCommitFile;
  const allRow = h_flex()
    .id("change-commit-all")
    .h(28)
    .flex_none()
    .px(8)
    .gap(6)
    .items_center()
    .rounded(7)
    .cursor_pointer()
    .when(allActive, (e) => e.bg(t.selected))
    .hover((s) => s.bg(t.hover))
    .on_click((_e, cx) => view.pickCommitFile(null, cx))
    .child(
      div()
        .w(14)
        .flex_none()
        .text_size(11)
        .font_semibold()
        .text_color(accent)
        .child("*"),
    )
    .child(
      div()
        .flex_1()
        .min_w(0)
        .truncate()
        .text_size(12)
        .font_medium()
        .child(tr("All changes", "全部变更")),
    )
    .child(
      div()
        .flex_none()
        .px(5)
        .py(1)
        .rounded(4)
        .bg(t.raised)
        .text_size(10)
        .text_color(t.dim)
        .child(String(files.length)),
    );

  const fileRows = files.map((f) => {
    const parts = String(f.path ?? "").split("/");
    const name = parts.pop() || f.path;
    const active = view.selectedCommitFile === f.path;
    const tip = f.oldPath && f.oldPath !== f.path ? `${f.oldPath} → ${f.path}` : f.path;
    return h_flex()
      .id(`change-commit-${f.path}`)
      .h(28)
      .flex_none()
      .px(8)
      .gap(6)
      .items_center()
      .rounded(7)
      .cursor_pointer()
      .tooltip(tip)
      .when(active, (e) => e.bg(t.selected))
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => view.pickCommitFile(f.path, cx))
      .child(
        div()
          .w(14)
          .flex_none()
          .text_size(11)
          .text_color(commitFileStatusColor(f.status, t))
          .child(f.status || "M"),
      )
      .child(
        h_flex()
          .flex_1()
          .min_w(0)
          .when(parts.length > 0, (e) =>
            e.child(div().min_w(0).truncate().text_color(t.dim).child(parts.join("/") + "/")),
          )
          .child(div().min_w(0).truncate().child(name)),
      )
      .when(Boolean(f.binary), (e) =>
        e.child(div().flex_none().text_size(10).text_color(t.dim).child("BIN")),
      )
      .when(!f.binary && f.add > 0, (e) =>
        e.child(div().flex_none().text_size(11).text_color(t.ansi2).child(`+${f.add}`)),
      )
      .when(!f.binary && f.del > 0, (e) =>
        e.child(div().flex_none().text_size(11).text_color(t.ansi1).child(`−${f.del}`)),
      );
  });

  return [
    allRow,
    v_flex().w_full().min_w(0).mt(4).pt(4).border_t(1).border_color(t.border).children(fileRows),
  ];
}
