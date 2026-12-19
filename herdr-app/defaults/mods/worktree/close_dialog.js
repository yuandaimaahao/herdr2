// Child worktree close confirmation dialog: compares the child worktree against its
// parent workspace (ahead commits, file diff stat, uncommitted edits) and offers
// "Merge & Close Workspace" or closing the workspace directly.

import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import {
  run, exec, spaces, agents, terminals, panes,
  openOverlay, closeOverlay, theme, settings, checking, h2,
  window as appWindow,
} from "herdr";
import {
  normalizePath, folderBaseName,
  parsePorcelainFiles, parseAheadCommits, parseDiffStat,
  summarizeChildWorktreeDiff, buildMergeAndCloseOverlaySpec, closeActionLabel,
} from "./close_model.js";
import { resolveWorktreeAgents, samePath } from "./merge_model.js";
import { isHarnessRepo, pairedStatus, closeDiffInputsFromPaired } from "@herdr/shared/harness_paired.js";
import { git, isManagedWorkerWorktreePath, isWorktreeAlreadyRemoved, repoOf, submodules } from "./git_helpers.js";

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
    this.busy = false;
    this.error = "";
    // Deletion choices: off by default, so a quick close never destroys files;
    // callers closing a worktree with no open space can pre-check either.
    this.deleteWorktree = Boolean(this.props.deleteWorktree);
    this.deleteBranch = Boolean(this.props.deleteBranch);
    this.branchDeletable = false; // a real local branch, not detached, not the parent's checkout
    this.hasSubmodules = false;
    this.unpushedSubmodules = [];
    this.subsChecked = false;
    this.diff = summarizeChildWorktreeDiff({
      parentBranch: "",
      wtBranch: this.worktreeBranch,
    });

    if (!checking()) {
      this.loadDiff(cx);
    }
  }

  close() {
    // Deletion is running: Esc, the × and Cancel must not abandon it mid-git.
    if (this.busy) return;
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

          // The branch toggle needs a real local branch that neither is detached
          // (no branch at all) nor is the parent checkout's current one: git
          // refuses to delete a branch while a checkout holds it. The main
          // checkout and daemon-managed worktrees never offer it at all.
          if (!this.canDeleteWorktree() || !this.worktreeBranch || !this.mainFolder) {
            this.branchDeletable = false;
          } else {
            const ref = await git(this.mainFolder, ["show-ref", "--verify", "--quiet", `refs/heads/${this.worktreeBranch}`], this.machine);
            const parentHead = await git(this.mainFolder, ["symbolic-ref", "--quiet", "--short", "HEAD"], this.machine);
            this.branchDeletable = ref.ok && (!parentHead.ok || parentHead.out !== this.worktreeBranch);
          }
        }
      } catch (e) {
        this.error = String(e?.message ?? e ?? "");
      }
      // Clamp whatever the caller pre-checked to what this dialog found out.
      if (!this.canDeleteWorktree()) {
        this.deleteWorktree = false;
        this.deleteBranch = false;
      } else if (!this.branchDeletable) {
        this.deleteBranch = false;
      }
      this.loading = false;
      tcx?.notify?.();
    });
  }

  // Deleting is only offered for a real linked child worktree: never for the main
  // checkout, never for daemon-owned Pair/Drove worktrees, and only when both
  // folders are known (so git can tell them apart).
  canDeleteWorktree() {
    return Boolean(this.worktreeFolder)
      && Boolean(this.mainFolder)
      && !samePath(this.worktreeFolder, this.mainFolder)
      && !isManagedWorkerWorktreePath(this.worktreeFolder);
  }

  // The submodule walker is a handful of git calls per submodule: look only once,
  // and only when the person is actually choosing deletion.
  async checkSubmodules(cx) {
    if (this.subsChecked || !this.worktreeFolder) return;
    this.subsChecked = true;
    try {
      const sub = await submodules(this.worktreeFolder, this.machine);
      this.hasSubmodules = sub.mods.length > 0;
      this.unpushedSubmodules = sub.unpushed;
    } catch {
      this.hasSubmodules = false;
      this.unpushedSubmodules = [];
    }
    cx?.notify?.();
  }

  toggleDeleteWorktree(cx) {
    if (this.busy || !this.canDeleteWorktree()) return;
    this.deleteWorktree = !this.deleteWorktree;
    if (!this.deleteWorktree) this.deleteBranch = false; // git can't drop a branch still checked out in the worktree
    else this.checkSubmodules(cx);
    this.error = "";
    cx?.notify?.();
  }

  toggleDeleteBranch(cx) {
    if (this.busy || !this.branchDeletable || !this.canDeleteWorktree()) return;
    this.deleteBranch = !this.deleteBranch;
    // The branch is checked out in this worktree: deleting it requires removing the worktree first.
    if (this.deleteBranch && !this.deleteWorktree) {
      this.deleteWorktree = true;
      this.checkSubmodules(cx);
    }
    this.error = "";
    cx?.notify?.();
  }

  async closeOnly(cx) {
    if (this.busy) return;
    if (!this.deleteWorktree) {
      // Plain close: exactly the old fast path, no git state touched.
      this.close();
      if (this.worktreeSpaceId) {
        run("space.close", { id: this.worktreeSpaceId, confirmed: true });
        return;
      }
      for (const ag of this.worktreeAgents()) {
        run("agent.trash", { terminal: ag.address });
      }
      return;
    }
    this.busy = true;
    this.error = "";
    cx?.notify?.();
    try {
      await this.deleteWorktreeNow(cx);
      this.busy = false;
      this.close();
    } catch (e) {
      this.error = String(e?.message ?? e ?? tr("Couldn't delete the worktree.", "删除 Worktree 失败。"));
      this.busy = false;
      cx?.notify?.();
    }
  }

  // The proven removal order from the remove-worktree dialog: close the space so
  // shells release handles, stop its agents, remove (forcing past dirty state and
  // submodules, since the person confirmed deletion here), then delete the branch.
  async deleteWorktreeNow(cx) {
    if (!this.canDeleteWorktree()) {
      throw new Error(tr("This checkout is the main workspace or a daemon-managed worktree: it can't be deleted here.", "此检出是主工作区或受守护进程托管的 Worktree，无法在此删除。"));
    }
    let repo = await repoOf(this.worktreeFolder, this.machine);
    let alreadyRemoved = false;
    if (!repo || !repo.linked) {
      // The folder may already be gone (deleted externally before the confirm
      // click): the main repo's worktree list is the authority on whether there
      // is anything left. Then only cleanup and the optional branch deletion
      // remain; otherwise this is simply not a linked worktree.
      if (this.mainFolder && await isWorktreeAlreadyRemoved(this.mainFolder, this.worktreeFolder, this.machine)) {
        alreadyRemoved = true;
        repo = { top: this.worktreeFolder, main: this.mainFolder, linked: true };
      } else {
        throw new Error(tr("This folder is not a linked git worktree.", "该文件夹不是链接的 git Worktree。"));
      }
    }
    let dirty = false;
    let hasMods = false;
    if (!alreadyRemoved) {
      const status = await git(repo.top, ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"], this.machine);
      if (!status.ok) {
        if (await isWorktreeAlreadyRemoved(repo.main, repo.top, this.machine)) alreadyRemoved = true;
        else throw new Error(status.err || tr("git status failed.", "git status 执行失败。"));
      } else {
        dirty = status.out !== "";
        const sub = await submodules(repo.top, this.machine);
        hasMods = sub.mods.length > 0;
        this.unpushedSubmodules = sub.unpushed;
      }
    }
    // Close the worktree space first (while it still exists) so shells sitting in
    // the folder release directory handles, then stop its agents for the same reason.
    const wtAgents = this.worktreeAgents();
    if (this.worktreeSpaceId && typeof spaces === "function" && spaces().some((sp) => sp.id === this.worktreeSpaceId)) {
      run("space.close", { id: this.worktreeSpaceId, confirmed: true });
    }
    for (const ag of wtAgents) {
      try { await h2(["kill", ag.address], { timeout: 10000 }); } catch {}
    }
    if (!alreadyRemoved) {
      const force = dirty || hasMods;
      const r = await git(repo.main, ["worktree", "remove", ...(force ? ["--force"] : []), repo.top], this.machine, 600_000);
      if (!r.ok && !(await isWorktreeAlreadyRemoved(repo.main, repo.top, this.machine))) {
        throw new Error(r.err || tr("git worktree remove failed.", "git worktree remove 执行失败。"));
      }
    }
    // Permanently remove the agents so none linger in the sidebar or recycle bin.
    for (const ag of wtAgents) {
      const present = (typeof agents === "function" ? agents() : []).some((a) => a?.address === ag.address)
        || (typeof terminals === "function" ? terminals() : []).some((t) => t?.address === ag.address);
      if (present) run("agent.purge", { terminal: ag.address, confirmed: true });
      try { await h2(["rm", ag.address], { timeout: 10000 }); } catch {}
    }
    if (this.deleteBranch && this.worktreeBranch) {
      const exists = await git(repo.main, ["show-ref", "--verify", "--quiet", `refs/heads/${this.worktreeBranch}`], this.machine);
      if (exists.ok) {
        let del = await git(repo.main, ["branch", "-d", "--", this.worktreeBranch], this.machine);
        if (!del.ok) del = await git(repo.main, ["branch", "-D", "--", this.worktreeBranch], this.machine); // the person explicitly confirmed branch deletion
        if (!del.ok) {
          throw new Error(del.err || tr(`Failed to delete branch "${this.worktreeBranch}".`, `删除分支「${this.worktreeBranch}」失败。`));
        }
      }
    }
    cx?.notify?.();
  }

  mergeAndClose() {
    if (this.busy) return; // deletion is running: don't jump into the merge dialog mid-git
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
        .bg(this.busy && id === "wt-close-only" ? (withAlpha(fg, "14") ?? bg) : bg)
        .text_size(12)
        .font_medium()
        .text_color(fg)
        .cursor_pointer()
        .hover((s) => s.opacity(0.88))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => { cx.stop_propagation(); onClick(cx); })
        .child(this.busy && id === "wt-close-only" ? tr("Working…", "执行中…") : label);

    // Deleting loses whatever was never merged or pushed: say so while the options are on.
    const risky = (this.deleteWorktree || this.deleteBranch)
      && (d.dirtyCount > 0 || d.commitCount > 0 || this.unpushedSubmodules.length > 0);
    const riskText = [
      d.dirtyCount > 0 ? tr(`${d.dirtyCount} uncommitted change(s)`, `${d.dirtyCount} 处未提交改动`) : "",
      d.commitCount > 0 ? tr(`${d.commitCount} unmerged commit(s)`, `${d.commitCount} 个未合入提交`) : "",
      this.unpushedSubmodules.length > 0 ? tr(`unpushed commits in ${this.unpushedSubmodules.join(", ")}`, `子模块 ${this.unpushedSubmodules.join(", ")} 中未推送的提交`) : "",
    ].filter(Boolean).join(tr(", ", "、"));

    const toggle = (id, on, enabled, label, note, onToggle) =>
      h_flex()
        .id(id)
        .w_full()
        .min_w(0)
        .px(10)
        .py(7)
        .gap(10)
        .items_start()
        .rounded(8)
        .border_1()
        .border_color(on ? (t.accent ?? "#3b82f6") : t.border)
        .bg(on ? (withAlpha(t.accent ?? "#3b82f6", "14") ?? t.raised) : t.raised)
        .opacity(enabled ? 1 : 0.45)
        .cursor_pointer()
        .hover((s) => enabled && s.bg(t.hover))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => { cx.stop_propagation(); if (enabled) onToggle(cx); })
        .child(
          div()
            .mt(1)
            .w(15)
            .h(15)
            .flex_none()
            .rounded(4)
            .border_1()
            .border_color(on ? (t.accent ?? "#3b82f6") : (t.input ?? t.border))
            .bg(on ? (t.accent ?? "#3b82f6") : t.background)
            .flex()
            .items_center()
            .justify_center()
            .text_size(10)
            .font_bold()
            .text_color("#ffffff")
            .child(on ? "✓" : ""),
        )
        .child(
          v_flex()
            .flex_1()
            .min_w(0)
            .gap(2)
            .child(div().min_w(0).whitespace_normal().text_size(12).font_semibold().text_color(t.foreground).child(label))
            .when(Boolean(note), (n) => n.child(div().min_w(0).whitespace_normal().text_size(11).text_color(t.muted).child(note))),
        );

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
      .when(this.canDeleteWorktree() || this.branchDeletable, (opts) => opts.child(
        v_flex()
          .id("wt-close-options")
          .w_full()
          .flex_none()
          .gap(6)
          .when(risky, (el) => el.child(
            h_flex()
              .id("wt-close-deletion-risk")
              .w_full()
              .px(10)
              .py(7)
              .gap(8)
              .items_start()
              .rounded(7)
              .bg("#f59e0b10")
              .border_1()
              .border_color("#f59e0b44")
              .child(svg("mods/workspace-chrome/branch.svg").size(13).flex_none().text_color("#f59e0b"))
              .child(div().flex_1().min_w(0).whitespace_normal().text_size(11.5).text_color("#f59e0b").child(
                tr(`Deletion will lose: ${riskText}.`, `删除后将丢失：${riskText}。`),
              )),
          ))
          .when(this.canDeleteWorktree(), (el) => el.child(toggle(
            "wt-close-delete-wt",
            this.deleteWorktree,
            true,
            tr("Delete git worktree", "删除 Worktree"),
            this.deleteWorktree ? tr("The worktree folder and its checkout are removed from disk.", "将从磁盘移除该 Worktree 文件夹及其检出。") : "",
            (cx) => this.toggleDeleteWorktree(cx),
          )))
          .when(this.branchDeletable, (el) => el.child(toggle(
            "wt-close-delete-branch",
            this.deleteBranch,
            true,
            tr(`Delete local branch "${this.worktreeBranch}"`, `删除本地分支「${this.worktreeBranch}」`),
            this.deleteBranch ? tr("Deleting the checked-out branch removes the worktree first; the branch is force-deleted if unmerged.", "删除被检出的分支会先移除 Worktree；未合入时将强制删除分支。") : "",
            (cx) => this.toggleDeleteBranch(cx),
          ))),
      ))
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
                closeActionLabel({
                  deleteWorktree: this.deleteWorktree,
                  deleteBranch: this.deleteBranch,
                  hasOpenSpace: Boolean(this.worktreeSpaceId),
                  isSessionWorktree: this.isSessionWorktree,
                  hasDiff: d.hasDiff,
                }, tr),
                this.deleteWorktree || d.hasDiff ? t.raised : (withAlpha(dangerBg, "1a") ?? t.raised),
                this.deleteWorktree ? t.foreground : (d.hasDiff ? t.muted : dangerBg),
                this.deleteWorktree || d.hasDiff ? (t.input ?? t.border) : (withAlpha(dangerBg, "55") ?? t.border),
                (btnCx) => this.closeOnly(btnCx),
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
