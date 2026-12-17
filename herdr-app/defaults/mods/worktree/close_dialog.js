// Child worktree close confirmation dialog: compares the child worktree against its
// parent workspace (ahead commits, file diff stat, uncommitted edits) and offers
// "Merge & Close Workspace" or closing the workspace directly.

import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import {
  run, exec, spaces, agents, terminals, panes,
  openOverlay, closeOverlay, theme, settings, checking,
  window as appWindow,
} from "herdr";
import {
  normalizePath, folderBaseName,
  parsePorcelainFiles, parseAheadCommits, parseDiffStat,
  summarizeChildWorktreeDiff, buildMergeAndCloseOverlaySpec,
} from "./close_model.js";
import { resolveWorktreeAgents, samePath } from "./merge_model.js";
import { isHarnessRepo, pairedStatus, closeDiffInputsFromPaired } from "@herdr/shared/harness_paired.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

function withAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

async function runGit(cwd, args, on, { preserveLeading = false } = {}) {
  if (!cwd) return { ok: false, out: "", err: "" };
  try {
    const r = await exec("git", args, { cwd, on: on || undefined });
    const rawOut = String(r.stdout ?? "");
    const out = preserveLeading ? rawOut.replace(/[\r\n]+$/, "") : rawOut.trim();
    return { ok: r.code === 0, out, err: (r.stderr ?? r.stdout ?? "").trim() };
  } catch (e) {
    return { ok: false, out: "", err: String(e?.message ?? e) };
  }
}

function spaceFolder(sp, allPanes) {
  if (!sp) return "";
  const tabs = new Set((sp.tabs ?? []).map((t) => t.id));
  return normalizePath(allPanes.find((p) => tabs.has(p.tab) && p.cwd)?.cwd || sp.folder || "");
}

export class WorktreeCloseController {
  constructor(initialProps, cx) {
    this._cx = cx;
    this.props = initialProps ?? {};
    this.overlay = this.props.overlay ?? null;
    this.worktreeSpaceId = this.props.worktreeSpaceId ?? this.props.space ?? null;
    this.worktreeName = String(this.props.worktreeName ?? "").trim();
    this.worktreeFolder = normalizePath(this.props.worktreeFolder || this.props.folder || "");
    this.worktreeBranch = String(this.props.worktreeBranch ?? "").trim();
    this.mainSpaceId = this.props.mainSpaceId ?? null;
    this.mainSpaceName = String(this.props.mainSpaceName ?? "").trim();
    this.mainFolder = normalizePath(this.props.mainFolder || "");
    this.machine = typeof this.props.machine === "string" && this.props.machine.trim() ? this.props.machine.trim() : null;
    this.isSessionWorktree = Boolean(this.props.isSessionWorktree);

    const sp = this.worktreeSpaceId ? (spaces().find((s) => s.id === this.worktreeSpaceId) ?? null) : null;
    if (sp) {
      if (!this.machine && typeof sp.machine === "string" && sp.machine.trim()) this.machine = sp.machine.trim();
      if (!this.worktreeName && sp.name) this.worktreeName = sp.name;
      if (!this.worktreeFolder) this.worktreeFolder = spaceFolder(sp, panes());
    }

    this.handle = cx?.focus_handle?.();
    this.handle?.focus?.();
    this.loading = !checking();
    this.error = "";
    this.diff = summarizeChildWorktreeDiff({
      parentBranch: "",
      wtBranch: this.worktreeBranch,
    });

    if (!checking()) {
      this.loadDiff(cx);
    }
  }

  close() {
    if (this.overlay) closeOverlay(this.overlay);
  }

  resolveMainSpace() {
    const all = typeof spaces === "function" ? spaces() : [];
    if (this.mainSpaceId) {
      const hit = all.find((s) => s.id === this.mainSpaceId);
      if (hit) return hit;
    }
    if (this.mainFolder) {
      return all.find((s) => (
        s.id !== this.worktreeSpaceId
        && ((typeof s.machine === "string" && s.machine.trim() ? s.machine.trim() : null) === this.machine)
        && samePath(s.folder, this.mainFolder)
      )) ?? null;
    }
    return null;
  }

  worktreeAgents() {
    return resolveWorktreeAgents({
      worktreeSpaceId: this.worktreeSpaceId,
      worktreeFolder: this.worktreeFolder,
      machine: this.machine,
      agentsList: typeof agents === "function" ? agents() : [],
      terminalsList: typeof terminals === "function" ? terminals() : [],
      panesList: typeof panes === "function" ? panes() : [],
      spacesList: typeof spaces === "function" ? spaces() : [],
    });
  }

  loadDiff(cx) {
    cx.spawn(async (tcx) => {
      try {
        if (this.worktreeFolder) {
          const [topRes, commonRes, wtHeadBranchRes, wtStatusRes] = await Promise.all([
            runGit(this.worktreeFolder, ["rev-parse", "--path-format=absolute", "--show-toplevel"], this.machine),
            runGit(this.worktreeFolder, ["rev-parse", "--path-format=absolute", "--git-common-dir"], this.machine),
            runGit(this.worktreeFolder, ["symbolic-ref", "--short", "-q", "HEAD"], this.machine),
            runGit(this.worktreeFolder, ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"], this.machine, { preserveLeading: true }),
          ]);
          if (topRes.ok && topRes.out) this.worktreeFolder = normalizePath(topRes.out);
          if (!this.mainFolder && commonRes.ok && commonRes.out) {
            const c = normalizePath(commonRes.out);
            this.mainFolder = c.endsWith("/.git") ? c.slice(0, -5) : c;
          }
          if (wtHeadBranchRes.ok && wtHeadBranchRes.out) this.worktreeBranch = wtHeadBranchRes.out;

          const mainSp = this.resolveMainSpace();
          if (mainSp) {
            this.mainSpaceId = mainSp.id;
            if (!this.mainSpaceName) this.mainSpaceName = mainSp.name || folderBaseName(mainSp.folder);
            if (!this.mainFolder && mainSp.folder) this.mainFolder = normalizePath(mainSp.folder);
          }
          if (!this.mainSpaceName && this.mainFolder) {
            this.mainSpaceName = folderBaseName(this.mainFolder);
          }

          let pairedHandled = false;
          if (this.mainFolder && typeof isHarnessRepo === "function" && await isHarnessRepo(this.mainFolder, this.machine, exec)) {
            const pRes = await pairedStatus(this.mainFolder, this.worktreeFolder, this.machine, exec);
            const pInputs = pRes.ok && pRes.data ? closeDiffInputsFromPaired(pRes.data, { wtBranch: this.worktreeBranch }) : null;
            if (pInputs) {
              this.diff = summarizeChildWorktreeDiff(pInputs);
              pairedHandled = true;
            }
          }
          if (!pairedHandled) {
            const dirtyFiles = wtStatusRes.ok ? parsePorcelainFiles(wtStatusRes.out) : [];
            let parentBranch = "";
            let commits = [];
            let totalCommits = 0;
            let diffFiles = [];
            let diffSummary = "";

            if (this.mainFolder) {
              const [parentBranchRes, parentHeadRes, wtHeadRes] = await Promise.all([
                runGit(this.mainFolder, ["symbolic-ref", "--short", "-q", "HEAD"], this.machine),
                runGit(this.mainFolder, ["rev-parse", "--verify", "-q", "HEAD"], this.machine),
                runGit(this.worktreeFolder, ["rev-parse", "--verify", "-q", "HEAD"], this.machine),
              ]);
              if (parentBranchRes.ok && parentBranchRes.out) parentBranch = parentBranchRes.out;
              const parentHead = parentHeadRes.ok ? parentHeadRes.out : "";
              const wtHead = wtHeadRes.ok ? wtHeadRes.out : "";
              if (parentHead && wtHead && parentHead !== wtHead) {
                const [countRes, logRes, statRes] = await Promise.all([
                  runGit(this.mainFolder, ["rev-list", "--count", `${parentHead}..${wtHead}`], this.machine),
                  runGit(this.mainFolder, ["log", "--format=%h%x09%s", "-n", "30", `${parentHead}..${wtHead}`], this.machine),
                  runGit(this.mainFolder, ["diff", "--stat=72", `${parentHead}...${wtHead}`], this.machine),
                ]);
                if (countRes.ok && /^\d+$/.test(countRes.out)) totalCommits = Number.parseInt(countRes.out, 10);
                if (logRes.ok) commits = parseAheadCommits(logRes.out);
                if (statRes.ok) {
                  const parsed = parseDiffStat(statRes.out);
                  diffFiles = parsed.files;
                  diffSummary = parsed.summary;
                }
              }
            }

            this.diff = summarizeChildWorktreeDiff({
              commits,
              totalCommits,
              diffFiles,
              diffSummary,
              dirtyFiles,
              parentBranch,
              wtBranch: this.worktreeBranch,
            });
          }
        }
      } catch (e) {
        this.error = String(e?.message ?? e ?? "");
      }
      this.loading = false;
      tcx?.notify?.();
    });
  }

  closeOnly() {
    this.close();
    if (this.worktreeSpaceId) {
      run("space.close", { id: this.worktreeSpaceId, confirmed: true });
      return;
    }
    for (const ag of this.worktreeAgents()) {
      run("agent.trash", { terminal: ag.address });
    }
  }

  mergeAndClose() {
    const mainSp = this.resolveMainSpace();
    const spec = buildMergeAndCloseOverlaySpec({
      worktreeSpaceId: this.worktreeSpaceId,
      worktreeName: this.worktreeName || this.worktreeBranch || folderBaseName(this.worktreeFolder),
      worktreeFolder: this.worktreeFolder,
      worktreeBranch: this.worktreeBranch || this.diff.wtBranch,
      mainSpaceId: mainSp?.id ?? this.mainSpaceId,
      mainSpaceName: mainSp?.name || this.mainSpaceName || folderBaseName(this.mainFolder),
      mainFolder: this.mainFolder || normalizePath(mainSp?.folder),
      machine: this.machine,
      isSessionWorktree: this.isSessionWorktree,
    });
    this.close();
    if (spec) openOverlay(spec);
  }

  render() {
    const t = theme();
    const accent = t.accent ?? "#3b82f6";
    const dangerBg = t.danger ?? "#dc2626";
    const mono = (typeof settings === "function" ? settings()?.font_family : null) ?? "JetBrains Mono";
    const mainSp = this.resolveMainSpace();
    const mainLabel = mainSp?.name || this.mainSpaceName || folderBaseName(this.mainFolder) || tr("Parent workspace", "上级工作区");
    const wtLabel = this.worktreeName || this.worktreeBranch || folderBaseName(this.worktreeFolder) || tr("Child workspace", "子工作区");
    const parentBranch = this.diff.parentBranch || "";
    const wtAgents = this.worktreeAgents();
    const d = this.diff;
    const rawWinH = typeof appWindow === "function" ? Number(appWindow()?.height) : 0;
    const maxOverlayH = rawWinH > 200 ? Math.floor(rawWinH * 0.85) : 0;

    const btn = (id, label, bg, fg, borderColor, onClick) =>
      h_flex()
        .id(id)
        .h(32)
        .px(14)
        .items_center()
        .rounded(8)
        .border_1()
        .border_color(borderColor)
        .bg(bg)
        .text_size(12)
        .font_medium()
        .text_color(fg)
        .cursor_pointer()
        .hover((s) => s.opacity(0.88))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => { cx.stop_propagation(); onClick(); })
        .child(label);

    const badge = (text, color, bg) =>
      div()
        .px(6)
        .py(1.5)
        .rounded(4)
        .bg(bg)
        .text_size(10.5)
        .font_semibold()
        .text_color(color)
        .child(text);

    const sectionTitle = (txt) => div().text_size(11).font_medium().text_color(t.dim).child(txt);

    const diffBody = v_flex()
      .w_full()
      .min_w(0)
      .gap(10)
      .when(this.loading, (el) => el.child(
        div().px(10).py(12).rounded(7).bg(t.raised).border_1().border_color(t.border)
          .text_size(12).text_color(t.muted).child(tr("Comparing with parent workspace…", "正在对比当前工作区与上级工作区的差异…")),
      ))
      .when(!this.loading && !d.hasDiff && !this.error, (el) => el.child(
        h_flex()
          .id("wt-close-no-diff")
          .w_full()
          .px(11)
          .py(10)
          .gap(8)
          .items_center()
          .rounded(7)
          .bg("#22c55e14")
          .border_1()
          .border_color("#22c55e44")
          .child(svg("mods/workspace-chrome/check.svg").size(13).flex_none().text_color("#22c55e"))
          .child(div().flex_1().min_w(0).whitespace_normal().text_size(12).text_color(t.foreground).child(
            tr(
              `No unmerged commits or uncommitted changes compared with ${mainLabel}${parentBranch ? ` (${parentBranch})` : ""}. Safe to close.`,
              `与上级工作区「${mainLabel}」${parentBranch ? `（${parentBranch}）` : ""}相比无未合入提交或未提交改动，可安全关闭。`,
            ),
          )),
      ))
      .when(!this.loading && d.commits.length > 0, (el) => el.child(
        v_flex()
          .id("wt-close-commits")
          .w_full()
          .min_w(0)
          .gap(4)
          .child(sectionTitle(tr(`Unmerged commits (${d.commitCount})`, `领先上级工作区的提交（${d.commitCount}）`)))
          .child(
            v_flex()
              .w_full()
              .px(9)
              .py(7)
              .gap(4)
              .rounded(7)
              .bg(t.raised)
              .border_1()
              .border_color(t.border)
              .children(d.commits.map((c, idx) =>
                h_flex()
                  .id(`wt-close-commit-${idx}`)
                  .w_full()
                  .min_w(0)
                  .gap(7)
                  .items_center()
                  .child(div().flex_none().font_family(mono).text_size(10.5).text_color(accent).child(c.sha))
                  .child(div().flex_1().min_w(0).truncate().text_size(11.5).text_color(t.foreground).child(c.subject)),
              ))
              .when(d.commitCount > d.commits.length, (more) => more.child(
                div().text_size(10.5).text_color(t.dim).child(tr(`… and ${d.commitCount - d.commits.length} more commit(s)`, `… 还有 ${d.commitCount - d.commits.length} 个提交`)),
              )),
          ),
      ))
      .when(!this.loading && d.diffFiles.length > 0, (el) => el.child(
        v_flex()
          .id("wt-close-diff-files")
          .w_full()
          .min_w(0)
          .gap(4)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .child(sectionTitle(tr(`Changed files vs parent (${d.diffFiles.length})`, `相对上级工作区的变更文件（${d.diffFiles.length}）`)))
              .when(Boolean(d.diffSummary), (s) => s.child(div().text_size(10.5).text_color(t.dim).child(d.diffSummary))),
          )
          .child(
            v_flex()
              .w_full()
              .px(9)
              .py(7)
              .gap(3)
              .rounded(7)
              .bg(t.raised)
              .border_1()
              .border_color(t.border)
              .children(d.diffFiles.slice(0, 40).map((f, idx) =>
                h_flex()
                  .id(`wt-close-file-${idx}`)
                  .w_full()
                  .min_w(0)
                  .gap(8)
                  .items_center()
                  .child(div().flex_1().min_w(0).truncate().font_family(mono).text_size(11).text_color(t.foreground).child(f.path))
                  .child(div().flex_none().font_family(mono).text_size(10.5).text_color(t.dim).child(f.changes)),
              )),
          ),
      ))
      .when(!this.loading && d.dirtyFiles.length > 0, (el) => el.child(
        v_flex()
          .id("wt-close-dirty-files")
          .w_full()
          .min_w(0)
          .gap(4)
          .child(sectionTitle(tr(`Uncommitted changes (${d.dirtyCount})`, `当前工作区未提交改动（${d.dirtyCount}）`)))
          .child(
            v_flex()
              .w_full()
              .px(9)
              .py(7)
              .gap(3)
              .rounded(7)
              .bg("#f59e0b10")
              .border_1()
              .border_color("#f59e0b44")
              .children(d.dirtyFiles.slice(0, 40).map((f, idx) =>
                h_flex()
                  .id(`wt-close-dirty-${idx}`)
                  .w_full()
                  .min_w(0)
                  .gap(7)
                  .items_center()
                  .child(div().w(18).flex_none().font_family(mono).text_size(10.5).font_semibold().text_color("#f59e0b").child(f.code))
                  .child(div().flex_1().min_w(0).truncate().font_family(mono).text_size(11).text_color(t.foreground).child(f.path)),
              )),
          ),
      ))
      .when(Boolean(this.error), (el) => el.child(
        div().w_full().px(9).py(6).rounded(6).bg("#ef44441a").border_1().border_color("#ef444455")
          .text_size(11.5).text_color("#ef4444").child(this.error),
      ));

    return v_flex()
      .id("wt-close-dialog")
      .when(Boolean(this.handle), (el) => el.track_focus(this.handle))
      .size_full()
      .min_h(0)
      .p(16)
      .gap(12)
      .bg(t.popover)
      .text_size(12.5)
      .on_key_down((e, cx) => {
        if (e?.key === "escape") {
          cx?.stop_propagation?.();
          this.close();
        }
      })
      .child(
        h_flex()
          .w_full()
          .flex_none()
          .pb(8)
          .gap(8)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(t.border)
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .child(svg("mods/workspace-chrome/branch.svg").size(15).flex_none().text_color(d.hasDiff ? "#f59e0b" : accent))
              .child(div().text_size(14.5).font_semibold().text_color(t.foreground).child(tr("Close Child Workspace", "关闭子工作区"))),
          )
          .child(
            div()
              .id("wt-close-x")
              .size(24)
              .flex()
              .items_center()
              .justify_center()
              .rounded(5)
              .text_color(t.dim)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click(() => this.close())
              .child(svg("mods/pane/close.svg").size(12)),
          ),
      )
      .child(
        v_flex()
          .id("wt-close-summary")
          .w_full()
          .flex_none()
          .px(11)
          .py(9)
          .gap(6)
          .rounded(8)
          .bg(t.raised)
          .border_1()
          .border_color(t.border)
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .gap(8)
              .items_center()
              .child(
                h_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(5)
                  .items_center()
                  .child(svg("mods/workspace-chrome/branch.svg").size(13).flex_none().text_color(accent))
                  .child(div().min_w(0).truncate().text_size(12.5).font_semibold().text_color(t.foreground).child(wtLabel)),
              )
              .child(div().flex_none().text_size(12).text_color(t.dim).child("→"))
              .child(
                h_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(5)
                  .items_center()
                  .child(svg("mods/workspace-chrome/folder.svg").size(12.5).flex_none().text_color(t.muted))
                  .child(div().min_w(0).truncate().text_size(12.5).font_semibold().text_color(t.foreground).child(mainLabel))
                  .when(Boolean(parentBranch), (el) => el.child(
                    div().flex_none().px(5).py(1).rounded(4).bg(t.background).border_1().border_color(t.border)
                      .text_size(10).text_color(t.muted).child(parentBranch),
                  )),
              ),
          )
          .child(
            h_flex()
              .gap(6)
              .flex_wrap()
              .items_center()
              .when(!this.loading && d.commitCount > 0, (el) => el.child(badge(tr(`+${d.commitCount} commit(s)`, `领先 ${d.commitCount} 个提交`), accent, withAlpha(accent, "1a") ?? t.background)))
              .when(!this.loading && d.changedFileCount > 0, (el) => el.child(badge(tr(`${d.changedFileCount} changed file(s)`, `${d.changedFileCount} 个变更文件`), t.foreground, t.hover)))
              .when(!this.loading && d.dirtyCount > 0, (el) => el.child(badge(tr(`${d.dirtyCount} uncommitted`, `${d.dirtyCount} 处未提交`), "#f59e0b", "#f59e0b22")))
              .when(!this.loading && !d.hasDiff, (el) => el.child(badge(tr("No diff with parent", "与上级无差异"), "#22c55e", "#22c55e1c")))
              .when(wtAgents.length > 0, (el) => el.child(badge(tr(`${wtAgents.length} agent(s)`, `${wtAgents.length} 个智能体`), t.muted, t.background))),
          ),
      )
      .child(
        v_flex()
          .id("wt-close-scroll")
          .flex_1()
          .min_h(0)
          .when(maxOverlayH > 0, (el) => el.max_h(Math.max(180, maxOverlayH - 210)))
          .overflow_y_scrollbar()
          .child(diffBody),
      )
      .child(
        h_flex()
          .w_full()
          .flex_none()
          .pt(8)
          .gap(8)
          .items_center()
          .justify_between()
          .border_t(1)
          .border_color(t.border)
          .child(div().text_size(11).text_color(t.dim).child(tr("Esc cancel", "Esc 取消")))
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .child(btn("wt-close-cancel", tr("Cancel", "取消"), t.raised, t.foreground, t.input ?? t.border, () => this.close()))
              .child(btn(
                "wt-close-only",
                d.hasDiff ? tr("Close Without Merging", "仅关闭工作区") : tr("Close Workspace", "关闭工作区"),
                d.hasDiff ? t.raised : (withAlpha(dangerBg, "1a") ?? t.raised),
                d.hasDiff ? t.muted : dangerBg,
                d.hasDiff ? (t.input ?? t.border) : (withAlpha(dangerBg, "55") ?? t.border),
                () => this.closeOnly(),
              ))
              .child(btn(
                "wt-close-merge",
                tr("Merge & Close Workspace", "合入并关闭工作区"),
                accent,
                "#ffffff",
                accent,
                () => this.mergeAndClose(),
              )),
          ),
      );
  }
}
