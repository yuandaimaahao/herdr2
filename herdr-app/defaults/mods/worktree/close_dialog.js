// Child worktree / Pair temporary worktree close confirmation dialog:
// compares the worktree against its parent workspace (or main agent's worktree
// for temp worktrees), displays bound agents / sub-agents with synchronous-close
// warnings, disables Merge when already merged with no diff, and safely runs all
// async git/h2 work inside cx.spawn so captured cx never goes stale.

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
import {
  parsePairWorktreeForPath, resolveTempWorktreeContext, countUnmergedCherryCommits,
  parseH2ErrorMessage, isNotBoundPairError, collectTempSubAgents, removeManagedWorktreeDir,
} from "./temp_close_helpers.js";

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

function localAddrPart(addr) {
  const s = String(addr ?? "").trim();
  const slash = s.indexOf("/");
  return slash >= 0 ? s.slice(slash + 1) : s;
}

function agentStatusLabel(status) {
  switch (status) {
    case "working": return tr("Working", "运行中");
    case "blocked": return tr("Needs you", "待确认");
    case "done": return tr("Done", "已完成");
    default: return tr("Idle", "空闲");
  }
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
    this.repoMain = "";
    this.machine = typeof this.props.machine === "string" && this.props.machine.trim() ? this.props.machine.trim() : null;
    this.isSessionWorktree = Boolean(this.props.isSessionWorktree);
    this.isTempWorktree = Boolean(this.props.isTempWorktree) || isManagedWorkerWorktreePath(this.worktreeFolder);
    this.wtHeadCommit = "";
    this.pairEntry = null;
    this.subAgents = Array.isArray(this.props.subAgents) ? this.props.subAgents : [];
    this.mainAgentAddr = String(this.props.mainAgentAddr ?? "").trim() || null;
    this.mainAgentName = String(this.props.mainAgentName ?? "").trim();
    this.hasActivePairBinding = Boolean(this.mainAgentAddr && this.isTempWorktree);

    const sp = this.worktreeSpaceId ? (spaces().find((s) => s.id === this.worktreeSpaceId) ?? null) : null;
    if (sp) {
      if (!this.machine && typeof sp.machine === "string" && sp.machine.trim()) this.machine = sp.machine.trim();
      if (!this.worktreeName && sp.name) this.worktreeName = sp.name;
      if (!this.worktreeFolder) this.worktreeFolder = spaceFolder(sp, panes());
      if (!this.isTempWorktree && isManagedWorkerWorktreePath(this.worktreeFolder)) this.isTempWorktree = true;
    }

    if (this.isTempWorktree) {
      this.syncTempContext(null);
    }

    this.handle = cx?.focus_handle?.();
    this.handle?.focus?.();
    this.loading = !checking();
    this.busy = false;
    this.error = "";
    // Default both deletion toggles ON unless the caller explicitly passed false.
    this.deleteWorktree = this.props.deleteWorktree !== false;
    this.deleteBranch = this.props.deleteBranch !== false;
    this.branchDeletable = false; // real local branch, not detached, not parent checkout's HEAD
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

  syncTempContext(pairEntry) {
    if (pairEntry) this.pairEntry = pairEntry;
    const ctx = resolveTempWorktreeContext({
      worktreeFolder: this.worktreeFolder,
      machine: this.machine,
      pairEntry: this.pairEntry,
      props: this.props,
      agentsList: typeof agents === "function" ? agents() : [],
      terminalsList: typeof terminals === "function" ? terminals() : [],
      panesList: typeof panes === "function" ? panes() : [],
      spacesList: typeof spaces === "function" ? spaces() : [],
    });
    this.subAgents = ctx.subAgents;
    if (ctx.mainAgentAddr) this.mainAgentAddr = ctx.mainAgentAddr;
    if (ctx.mainAgentName) this.mainAgentName = ctx.mainAgentName;
    if (ctx.mainFolder) this.mainFolder = ctx.mainFolder;
    if (ctx.mainSpaceId) this.mainSpaceId = ctx.mainSpaceId;
    if (ctx.mainSpaceName) this.mainSpaceName = ctx.mainSpaceName;
    this.hasActivePairBinding = ctx.hasActivePairBinding;
    if (!this.worktreeName && this.subAgents.length > 0) {
      const p = this.subAgents.find((s) => s.role === "sub") ?? this.subAgents[0];
      this.worktreeName = `${p.displayName} (${p.shortId})`;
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
    if (this.isTempWorktree) return this.subAgents;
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
    const runner = async (tcx) => {
      try {
        if (this.worktreeFolder) {
          const [topRes, commonRes, wtHeadBranchRes, wtStatusRes] = await Promise.all([
            runGit(this.worktreeFolder, ["rev-parse", "--path-format=absolute", "--show-toplevel"], this.machine),
            runGit(this.worktreeFolder, ["rev-parse", "--path-format=absolute", "--git-common-dir"], this.machine),
            runGit(this.worktreeFolder, ["symbolic-ref", "--short", "-q", "HEAD"], this.machine),
            runGit(this.worktreeFolder, ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"], this.machine, { preserveLeading: true }),
          ]);
          if (topRes.ok && topRes.out) this.worktreeFolder = normalizePath(topRes.out);
          if (commonRes.ok && commonRes.out) {
            const c = normalizePath(commonRes.out);
            this.repoMain = c.endsWith("/.git") ? c.slice(0, -5) : c;
            if (!this.mainFolder && !this.isTempWorktree) this.mainFolder = this.repoMain;
          }
          if (wtHeadBranchRes.ok && wtHeadBranchRes.out) this.worktreeBranch = wtHeadBranchRes.out;

          if (this.isTempWorktree && typeof h2 === "function") {
            const needPair = !this.mainFolder || !this.mainAgentAddr || this.subAgents.length === 0;
            if (needPair) {
              try {
                const args = ["pair", "worktrees", ...(this.machine ? ["--on", this.machine] : []), "--json"];
                const pr = await h2(args, { timeout: 10000 });
                if (pr?.code === 0 && pr?.stdout) {
                  const found = parsePairWorktreeForPath(pr.stdout, this.worktreeFolder, this.machine);
                  if (found) this.syncTempContext(found);
                }
              } catch {}
            } else {
              this.syncTempContext(null);
            }
            if (!this.mainFolder && this.repoMain) this.mainFolder = this.repoMain;
          }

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
              if (wtHead) this.wtHeadCommit = wtHead;

              if (parentHead && wtHead && parentHead !== wtHead) {
                const countRes = await runGit(this.mainFolder, ["rev-list", "--count", `${parentHead}..${wtHead}`], this.machine);
                const rawAhead = countRes.ok && /^\d+$/.test(countRes.out) ? Number.parseInt(countRes.out, 10) : 0;
                if (rawAhead > 0) {
                  let effectiveAhead = rawAhead;
                  if (rawAhead <= 50) {
                    const cherryRes = await runGit(this.mainFolder, ["cherry", parentHead, wtHead], this.machine);
                    if (cherryRes.ok) {
                      const cherryCount = countUnmergedCherryCommits(cherryRes.out);
                      if (cherryCount !== null) effectiveAhead = cherryCount;
                    }
                  }
                  if (effectiveAhead > 0) {
                    totalCommits = effectiveAhead;
                    const [logRes, statRes] = await Promise.all([
                      runGit(this.mainFolder, ["log", "--format=%h%x09%s", "-n", "30", `${parentHead}..${wtHead}`], this.machine),
                      runGit(this.mainFolder, ["diff", "--stat=72", `${parentHead}...${wtHead}`], this.machine),
                    ]);
                    if (logRes.ok) commits = parseAheadCommits(logRes.out);
                    if (statRes.ok) {
                      const parsed = parseDiffStat(statRes.out);
                      diffFiles = parsed.files;
                      diffSummary = parsed.summary;
                    }
                  }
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

          const gitRoot = this.repoMain || this.mainFolder;
          if (!this.canDeleteWorktree() || !this.worktreeBranch || !gitRoot) {
            this.branchDeletable = false;
          } else {
            const ref = await git(gitRoot, ["show-ref", "--verify", "--quiet", `refs/heads/${this.worktreeBranch}`], this.machine);
            const parentHead = this.mainFolder
              ? await git(this.mainFolder, ["symbolic-ref", "--quiet", "--short", "HEAD"], this.machine)
              : { ok: false, out: "" };
            this.branchDeletable = ref.ok && (!parentHead.ok || parentHead.out !== this.worktreeBranch);
          }

          // Because deleteWorktree defaults to checked, inspect submodules now so warnings appear on open.
          if (this.deleteWorktree && this.canDeleteWorktree() && !this.subsChecked) {
            this.subsChecked = true;
            try {
              const sub = await submodules(this.worktreeFolder, this.machine);
              this.hasSubmodules = sub.mods.length > 0;
              this.unpushedSubmodules = sub.unpushed;
            } catch {
              this.hasSubmodules = false;
              this.unpushedSubmodules = [];
            }
          }
        }
      } catch (e) {
        this.error = String(e?.message ?? e ?? "");
      }
      if (!this.canDeleteWorktree()) {
        this.deleteWorktree = false;
        this.deleteBranch = false;
      } else if (!this.branchDeletable) {
        this.deleteBranch = false;
      }
      this.loading = false;
      tcx?.notify?.();
    };
    if (typeof cx?.spawn === "function") return cx.spawn(runner);
    return runner(cx);
  }

  // Deleting is offered for linked child worktrees and Pair temporary worktrees,
  // never for the repository's main checkout (or without knowing the repo root).
  canDeleteWorktree() {
    if (!this.worktreeFolder) return false;
    const gitRoot = this.repoMain || this.mainFolder;
    if (this.mainFolder && samePath(this.worktreeFolder, this.mainFolder)) return false;
    if (gitRoot && samePath(this.worktreeFolder, gitRoot)) return false;
    if (this.isTempWorktree && isManagedWorkerWorktreePath(this.worktreeFolder)) return true;
    if (!gitRoot) return false;
    if (this.isTempWorktree) return true;
    return !isManagedWorkerWorktreePath(this.worktreeFolder);
  }

  checkSubmodules(cx) {
    if (this.subsChecked || !this.worktreeFolder) return Promise.resolve();
    this.subsChecked = true;
    const runner = async (tcx) => {
      try {
        const sub = await submodules(this.worktreeFolder, this.machine);
        this.hasSubmodules = sub.mods.length > 0;
        this.unpushedSubmodules = sub.unpushed;
      } catch {
        this.hasSubmodules = false;
        this.unpushedSubmodules = [];
      }
      tcx?.notify?.();
    };
    if (typeof cx?.spawn === "function") return cx.spawn(runner);
    return runner(cx);
  }

  toggleDeleteWorktree(cx) {
    if (this.busy || !this.canDeleteWorktree()) return;
    this.deleteWorktree = !this.deleteWorktree;
    if (!this.deleteWorktree) this.deleteBranch = false;
    else this.checkSubmodules(cx);
    this.error = "";
    cx?.notify?.();
  }

  toggleDeleteBranch(cx) {
    if (this.busy || !this.branchDeletable || !this.canDeleteWorktree()) return;
    this.deleteBranch = !this.deleteBranch;
    if (this.deleteBranch && !this.deleteWorktree) {
      this.deleteWorktree = true;
      this.checkSubmodules(cx);
    }
    this.error = "";
    cx?.notify?.();
  }

  closeOnly(cx) {
    if (this.busy) return Promise.resolve();
    if (!this.deleteWorktree && !this.isTempWorktree) {
      const wtAgents = this.worktreeAgents();
      this.busy = false;
      this.close();
      if (this.worktreeSpaceId) {
        run("space.close", { id: this.worktreeSpaceId, confirmed: true });
        // Also close any bound agents matched via cwd/lineage outside the space id.
        for (const ag of wtAgents) {
          if (ag.spaceId !== this.worktreeSpaceId) run("agent.trash", { terminal: ag.address, confirmed: true });
        }
        return Promise.resolve();
      }
      for (const ag of wtAgents) {
        run("agent.trash", { terminal: ag.address, confirmed: true });
      }
      return Promise.resolve();
    }

    this.busy = true;
    this.error = "";
    cx?.notify?.();
    const runner = async (tcx) => {
      try {
        if (this.isTempWorktree) {
          await this.closeTempWorktreeNow();
        } else {
          await this.deleteWorktreeNow();
        }
        this.busy = false;
        this.close();
      } catch (e) {
        this.error = String(e?.message ?? e ?? tr("Couldn't delete the worktree.", "删除 Worktree 失败。"));
        this.busy = false;
        tcx?.notify?.();
      }
    };
    if (typeof cx?.spawn === "function") return cx.spawn(runner);
    return runner(cx);
  }

  async closeTempWorktreeNow() {
    // 1. Force-unbind via Core when a main agent is known; surface real errors instead of swallowing them.
    if (this.mainAgentAddr && typeof h2 === "function") {
      const localMain = localAddrPart(this.mainAgentAddr);
      const args = ["pair", "unbind", "--main", localMain, "--force", ...(this.machine ? ["--on", this.machine] : [])];
      const unbindRes = await h2(args, { timeout: 15000 });
      if (unbindRes && unbindRes.code !== 0 && !isNotBoundPairError(unbindRes)) {
        throw new Error(parseH2ErrorMessage(unbindRes, tr("Failed to unbind paired sub-agent.", "解绑副手失败。")));
      }
    }

    // 2. Stop any remaining associated sub-agent(s), including `props.subAgentAddr` even if unlisted.
    const subs = collectTempSubAgents(this.subAgents, this.props?.subAgentAddr);
    for (const ag of subs) {
      if (typeof h2 === "function") {
        try { await h2(["kill", ag.address], { timeout: 10000 }); } catch {}
      }
    }

    // 3. Remove ONLY this specific worktree if checked (never run global `pair gc --force`).
    if (this.deleteWorktree) {
      let repo = await repoOf(this.worktreeFolder, this.machine);
      let alreadyRemoved = false;
      const fallbackMain = this.repoMain || this.mainFolder;
      const isManaged = isManagedWorkerWorktreePath(this.worktreeFolder);
      if (!repo || !repo.linked) {
        if (fallbackMain && await isWorktreeAlreadyRemoved(fallbackMain, this.worktreeFolder, this.machine)) {
          alreadyRemoved = true;
          repo = { top: this.worktreeFolder, main: fallbackMain, linked: true };
        }
        if (isManaged) {
          await removeManagedWorktreeDir(exec, this.worktreeFolder, this.machine, fallbackMain, isManagedWorkerWorktreePath, samePath, { emptyOnly: false });
        } else if (!alreadyRemoved) {
          throw new Error(tr("This folder is not a linked git worktree.", "该文件夹不是链接的 git Worktree。"));
        }
      } else {
        if (!alreadyRemoved) {
          const r = await git(repo.main, ["worktree", "remove", "--force", repo.top], this.machine, 600_000);
          if (!r.ok && !(await isWorktreeAlreadyRemoved(repo.main, repo.top, this.machine))) {
            throw new Error(r.err || tr("git worktree remove failed.", "git worktree remove 执行失败。"));
          }
        }
        if (isManaged) {
          await removeManagedWorktreeDir(exec, this.worktreeFolder, this.machine, repo.main || fallbackMain, isManagedWorkerWorktreePath, samePath, { emptyOnly: true });
        }
      }
      if (repo?.main && this.deleteBranch && this.branchDeletable && this.worktreeBranch) {
        const exists = await git(repo.main, ["show-ref", "--verify", "--quiet", `refs/heads/${this.worktreeBranch}`], this.machine);
        if (exists.ok) {
          let del = await git(repo.main, ["branch", "-d", "--", this.worktreeBranch], this.machine);
          if (!del.ok) del = await git(repo.main, ["branch", "-D", "--", this.worktreeBranch], this.machine);
          if (!del.ok) {
            throw new Error(del.err || tr(`Failed to delete branch "${this.worktreeBranch}".`, `删除分支「${this.worktreeBranch}」失败。`));
          }
        }
      }
    }

    for (const ag of subs) {
      const present = (typeof agents === "function" ? agents() : []).some((a) => a?.address === ag.address)
        || (typeof terminals === "function" ? terminals() : []).some((t) => t?.address === ag.address);
      if (present) run("agent.purge", { terminal: ag.address, confirmed: true });
      if (typeof h2 === "function") {
        try { await h2(["rm", ag.address], { timeout: 10000 }); } catch {}
      }
    }
  }

  // Note: NEVER accepts or touches `cx` — callers run this inside `cx.spawn` and close/notify via `tcx`.
  async deleteWorktreeNow() {
    if (!this.canDeleteWorktree()) {
      throw new Error(tr("This checkout is the main workspace or a daemon-managed worktree: it can't be deleted here.", "此检出是主工作区或受守护进程托管的 Worktree，无法在此删除。"));
    }
    let repo = await repoOf(this.worktreeFolder, this.machine);
    let alreadyRemoved = false;
    const fallbackMain = this.repoMain || this.mainFolder;
    if (!repo || !repo.linked) {
      if (fallbackMain && await isWorktreeAlreadyRemoved(fallbackMain, this.worktreeFolder, this.machine)) {
        alreadyRemoved = true;
        repo = { top: this.worktreeFolder, main: fallbackMain, linked: true };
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
    const wtAgents = this.worktreeAgents();
    if (this.worktreeSpaceId && typeof spaces === "function" && spaces().some((sp) => sp.id === this.worktreeSpaceId)) {
      run("space.close", { id: this.worktreeSpaceId, confirmed: true });
    }
    for (const ag of wtAgents) {
      if (typeof h2 === "function") {
        try { await h2(["kill", ag.address], { timeout: 10000 }); } catch {}
      }
    }
    if (!alreadyRemoved) {
      const force = dirty || hasMods;
      const r = await git(repo.main, ["worktree", "remove", ...(force ? ["--force"] : []), repo.top], this.machine, 600_000);
      if (!r.ok && !(await isWorktreeAlreadyRemoved(repo.main, repo.top, this.machine))) {
        throw new Error(r.err || tr("git worktree remove failed.", "git worktree remove 执行失败。"));
      }
    }
    for (const ag of wtAgents) {
      const present = (typeof agents === "function" ? agents() : []).some((a) => a?.address === ag.address)
        || (typeof terminals === "function" ? terminals() : []).some((t) => t?.address === ag.address);
      if (present) run("agent.purge", { terminal: ag.address, confirmed: true });
      if (typeof h2 === "function") {
        try { await h2(["rm", ag.address], { timeout: 10000 }); } catch {}
      }
    }
    if (this.deleteBranch && this.worktreeBranch) {
      const exists = await git(repo.main, ["show-ref", "--verify", "--quiet", `refs/heads/${this.worktreeBranch}`], this.machine);
      if (exists.ok) {
        let del = await git(repo.main, ["branch", "-d", "--", this.worktreeBranch], this.machine);
        if (!del.ok) del = await git(repo.main, ["branch", "-D", "--", this.worktreeBranch], this.machine);
        if (!del.ok) {
          throw new Error(del.err || tr(`Failed to delete branch "${this.worktreeBranch}".`, `删除分支「${this.worktreeBranch}」失败。`));
        }
      }
    }
  }

  mergeAndClose() {
    if (this.busy || this.loading || !this.diff?.hasDiff) return;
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
      isTempWorktree: this.isTempWorktree,
      preferredTargetAgent: this.isTempWorktree ? this.mainAgentAddr : null,
      mainAgentAddr: this.isTempWorktree ? this.mainAgentAddr : null,
      subAgents: this.isTempWorktree ? this.subAgents : [],
      wtHeadCommit: this.wtHeadCommit,
    });
    this.close();
    if (spec) openOverlay(spec);
  }

  renderAgentsList(t, mono, { sectionId, title, warning, list, accentColor }) {
    return v_flex()
      .id(sectionId)
      .w_full()
      .min_w(0)
      .gap(6)
      .child(
        h_flex()
          .w_full()
          .px(10)
          .py(7)
          .gap(8)
          .items_start()
          .rounded(7)
          .bg("#f59e0b12")
          .border_1()
          .border_color("#f59e0b44")
          .child(svg("mods/workspace-chrome/branch.svg").size(12.5).flex_none().text_color("#f59e0b"))
          .child(div().flex_1().min_w(0).whitespace_normal().text_size(11.5).text_color("#f59e0b").child(warning)),
      )
      .child(div().text_size(11).font_medium().text_color(t.dim).child(title))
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
          .children(list.map((ag, idx) => {
            const stateText = ag.live === false
              ? tr("Ended", "已结束")
              : agentStatusLabel(ag.status);
            const kindText = String(ag.kind || "cli").toUpperCase();
            return h_flex()
              .id(`${sectionId}-item-${idx}`)
              .w_full()
              .min_w(0)
              .gap(7)
              .items_center()
              .child(div().flex_1().min_w(0).truncate().text_size(11.5).font_medium().text_color(t.foreground).child(ag.displayName || ag.shortId || ag.address))
              .child(div().flex_none().font_family(mono).text_size(10.5).text_color(accentColor).child(ag.shortId || ag.address))
              .child(div().flex_none().px(4).py(1).rounded(3).bg(t.background).border_1().border_color(t.border).text_size(9.5).text_color(t.muted).child(kindText))
              .child(div().flex_none().text_size(10.5).text_color(ag.live === false ? t.dim : t.muted).child(stateText));
          })),
      );
  }

  render() {
    const t = theme();
    const accent = t.accent ?? "#3b82f6";
    const dangerBg = t.danger ?? "#dc2626";
    const mono = (typeof settings === "function" ? settings()?.font_family : null) ?? "JetBrains Mono";
    const mainSp = this.resolveMainSpace();
    const mainLabel = mainSp?.name || this.mainSpaceName || folderBaseName(this.mainFolder) || tr("Parent workspace", "上级工作区");
    const wtLabel = this.worktreeName || this.worktreeBranch || folderBaseName(this.worktreeFolder) || (this.isTempWorktree ? tr("Temporary worktree", "临时工作树") : tr("Child workspace", "子工作区"));
    const parentBranch = this.diff.parentBranch || "";
    const wtAgents = this.worktreeAgents();
    const d = this.diff;
    const mergeEnabled = !this.loading && !this.busy && Boolean(d.hasDiff);
    const rawWinH = typeof appWindow === "function" ? Number(appWindow()?.height) : 0;
    const maxOverlayH = rawWinH > 200 ? Math.floor(rawWinH * 0.85) : 0;

    const btn = (id, label, bg, fg, borderColor, onClick, disabled = false) =>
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
        .when(disabled, (el) => el.opacity(0.45))
        .when(!disabled, (el) => el.cursor_pointer().hover((s) => s.opacity(0.88)))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          if (!disabled) onClick(cx);
        })
        .child(this.busy && id === "wt-close-only" ? tr("Working…", "执行中…") : label);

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
        .border_color(on ? accent : t.border)
        .bg(on ? (withAlpha(accent, "14") ?? t.raised) : t.raised)
        .opacity(enabled ? 1 : 0.45)
        .cursor_pointer()
        .hover((s) => enabled && s.bg(t.hover))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => { cx.stop_propagation(); if (enabled) onToggle(cx); })
        .child(
          div()
            .mt(1).w(15).h(15).flex_none().rounded(4).border_1()
            .border_color(on ? accent : (t.input ?? t.border))
            .bg(on ? accent : t.background)
            .flex().items_center().justify_center()
            .text_size(10).font_bold().text_color("#ffffff")
            .child(on ? "✓" : ""),
        )
        .child(
          v_flex().flex_1().min_w(0).gap(2)
            .child(div().min_w(0).whitespace_normal().text_size(12).font_semibold().text_color(t.foreground).child(label))
            .when(Boolean(note), (n) => n.child(div().min_w(0).whitespace_normal().text_size(11).text_color(t.muted).child(note))),
        );

    const badge = (text, color, bg) =>
      div().px(6).py(1.5).rounded(4).bg(bg).text_size(10.5).font_semibold().text_color(color).child(text);

    const sectionTitle = (txt) => div().text_size(11).font_medium().text_color(t.dim).child(txt);

    const diffBody = v_flex()
      .w_full()
      .min_w(0)
      .gap(10)
      .when(this.isTempWorktree && wtAgents.length > 0, (el) => el.child(
        this.renderAgentsList(t, mono, {
          sectionId: "wt-close-sub-agents",
          title: tr(`Paired sub-agent(s) (${wtAgents.length})`, `关联副手智能体（${wtAgents.length}）`),
          warning: tr(
            `Closing this temporary worktree will also close ${wtAgents.length} paired sub-agent(s) simultaneously.`,
            `关闭此临时工作树将同步关闭以下 ${wtAgents.length} 个关联副手智能体。`,
          ),
          list: wtAgents,
          accentColor: "#f59e0b",
        }),
      ))
      .when(!this.isTempWorktree && wtAgents.length > 0, (el) => el.child(
        this.renderAgentsList(t, mono, {
          sectionId: "wt-close-agents",
          title: tr(`Bound agents (${wtAgents.length})`, `绑定的智能体（${wtAgents.length}）`),
          warning: tr(
            `Closing this workspace will also close ${wtAgents.length} bound agent(s) synchronously.`,
            `关闭此工作区后，以下 ${wtAgents.length} 个绑定的智能体也会同步关闭。`,
          ),
          list: wtAgents,
          accentColor: accent,
        }),
      ))
      .when(this.isTempWorktree && !this.loading && d.hasDiff, (el) => el.child(
        h_flex()
          .id("wt-close-temp-merge-prompt")
          .w_full()
          .px(11)
          .py(9)
          .gap(8)
          .items_start()
          .rounded(7)
          .bg(withAlpha(accent, "14") ?? t.raised)
          .border_1()
          .border_color(withAlpha(accent, "55") ?? t.border)
          .child(svg("mods/workspace-chrome/branch.svg").size(13).flex_none().text_color(accent))
          .child(div().flex_1().min_w(0).whitespace_normal().text_size(12).text_color(t.foreground).child(
            tr(
              `This temporary worktree has differences from the parent/main agent's worktree (${mainLabel}). Merge these changes into the parent worktree before closing?`,
              `当前临时工作树与上级/主 Agent 所在工作树「${mainLabel}」存在差异，是否先将其合入上级工作树再关闭？`,
            ),
          )),
      ))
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
          .w_full().min_w(0).gap(4)
          .child(sectionTitle(tr(`Unmerged commits (${d.commitCount})`, `领先上级工作区的提交（${d.commitCount}）`)))
          .child(
            v_flex().w_full().px(9).py(7).gap(4).rounded(7).bg(t.raised).border_1().border_color(t.border)
              .children(d.commits.map((c, idx) =>
                h_flex().id(`wt-close-commit-${idx}`).w_full().min_w(0).gap(7).items_center()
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
          .w_full().min_w(0).gap(4)
          .child(
            h_flex().w_full().items_center().justify_between()
              .child(sectionTitle(tr(`Changed files vs parent (${d.diffFiles.length})`, `相对上级工作区的变更文件（${d.diffFiles.length}）`)))
              .when(Boolean(d.diffSummary), (s) => s.child(div().text_size(10.5).text_color(t.dim).child(d.diffSummary))),
          )
          .child(
            v_flex().w_full().px(9).py(7).gap(3).rounded(7).bg(t.raised).border_1().border_color(t.border)
              .children(d.diffFiles.slice(0, 40).map((f, idx) =>
                h_flex().id(`wt-close-file-${idx}`).w_full().min_w(0).gap(8).items_center()
                  .child(div().flex_1().min_w(0).truncate().font_family(mono).text_size(11).text_color(t.foreground).child(f.path))
                  .child(div().flex_none().font_family(mono).text_size(10.5).text_color(t.dim).child(f.changes)),
              )),
          ),
      ))
      .when(!this.loading && d.dirtyFiles.length > 0, (el) => el.child(
        v_flex()
          .id("wt-close-dirty-files")
          .w_full().min_w(0).gap(4)
          .child(sectionTitle(tr(`Uncommitted changes (${d.dirtyCount})`, `当前工作区未提交改动（${d.dirtyCount}）`)))
          .child(
            v_flex().w_full().px(9).py(7).gap(3).rounded(7).bg("#f59e0b10").border_1().border_color("#f59e0b44")
              .children(d.dirtyFiles.slice(0, 40).map((f, idx) =>
                h_flex().id(`wt-close-dirty-${idx}`).w_full().min_w(0).gap(7).items_center()
                  .child(div().w(18).flex_none().font_family(mono).text_size(10.5).font_semibold().text_color("#f59e0b").child(f.code))
                  .child(div().flex_1().min_w(0).truncate().font_family(mono).text_size(11).text_color(t.foreground).child(f.path)),
              )),
          ),
      ))
      .when(Boolean(this.error), (el) => el.child(
        div().w_full().px(9).py(6).rounded(6).bg("#ef44441a").border_1().border_color("#ef444455")
          .text_size(11.5).text_color("#ef4444").child(this.error),
      ));

    const headerTitle = this.isTempWorktree
      ? tr("Close Temporary Worktree", "关闭临时工作树")
      : tr("Close Child Workspace", "关闭子工作区");
    const mergeLabel = this.isTempWorktree
      ? tr("Merge into Parent Worktree & Close", "合入到上级工作树并关闭")
      : tr("Merge & Close Workspace", "合入并关闭工作区");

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
        h_flex().w_full().flex_none().pb(8).gap(8).items_center().justify_between().border_b(1).border_color(t.border)
          .child(
            h_flex().gap(8).items_center()
              .child(svg("mods/workspace-chrome/branch.svg").size(15).flex_none().text_color(d.hasDiff ? "#f59e0b" : accent))
              .child(div().text_size(14.5).font_semibold().text_color(t.foreground).child(headerTitle))
              .when(this.isTempWorktree, (el) => el.child(badge(tr("Temp", "临时"), "#f59e0b", "#f59e0b22"))),
          )
          .child(
            div().id("wt-close-x").size(24).flex().items_center().justify_center().rounded(5).text_color(t.dim)
              .cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click(() => this.close())
              .child(svg("mods/pane/close.svg").size(12)),
          ),
      )
      .child(
        v_flex().id("wt-close-summary").w_full().flex_none().px(11).py(9).gap(6).rounded(8).bg(t.raised).border_1().border_color(t.border)
          .child(
            h_flex().w_full().min_w(0).gap(8).items_center()
              .child(
                h_flex().flex_1().min_w(0).gap(5).items_center()
                  .child(svg("mods/workspace-chrome/branch.svg").size(13).flex_none().text_color(this.isTempWorktree ? "#f59e0b" : accent))
                  .child(div().min_w(0).truncate().text_size(12.5).font_semibold().text_color(t.foreground).child(wtLabel)),
              )
              .child(div().flex_none().text_size(12).text_color(t.dim).child("→"))
              .child(
                h_flex().flex_1().min_w(0).gap(5).items_center()
                  .child(svg("mods/workspace-chrome/folder.svg").size(12.5).flex_none().text_color(t.muted))
                  .child(div().min_w(0).truncate().text_size(12.5).font_semibold().text_color(t.foreground).child(mainLabel))
                  .when(Boolean(parentBranch), (el) => el.child(
                    div().flex_none().px(5).py(1).rounded(4).bg(t.background).border_1().border_color(t.border)
                      .text_size(10).text_color(t.muted).child(parentBranch),
                  )),
              ),
          )
          .child(
            h_flex().gap(6).flex_wrap().items_center()
              .when(!this.loading && d.commitCount > 0, (el) => el.child(badge(tr(`+${d.commitCount} commit(s)`, `领先 ${d.commitCount} 个提交`), accent, withAlpha(accent, "1a") ?? t.background)))
              .when(!this.loading && d.changedFileCount > 0, (el) => el.child(badge(tr(`${d.changedFileCount} changed file(s)`, `${d.changedFileCount} 个变更文件`), t.foreground, t.hover)))
              .when(!this.loading && d.dirtyCount > 0, (el) => el.child(badge(tr(`${d.dirtyCount} uncommitted`, `${d.dirtyCount} 处未提交`), "#f59e0b", "#f59e0b22")))
              .when(!this.loading && !d.hasDiff, (el) => el.child(badge(tr("No diff with parent", "与上级无差异"), "#22c55e", "#22c55e1c")))
              .when(wtAgents.length > 0, (el) => el.child(badge(
                this.isTempWorktree ? tr(`${wtAgents.length} sub-agent(s)`, `${wtAgents.length} 个副手`) : tr(`${wtAgents.length} agent(s)`, `${wtAgents.length} 个智能体`),
                t.muted, t.background,
              ))),
          ),
      )
      .child(
        v_flex().id("wt-close-scroll").flex_1().min_h(0)
          .when(maxOverlayH > 0, (el) => el.max_h(Math.max(180, maxOverlayH - 210)))
          .overflow_y_scrollbar()
          .child(diffBody),
      )
      .when(this.canDeleteWorktree() || this.branchDeletable, (opts) => opts.child(
        v_flex().id("wt-close-options").w_full().flex_none().gap(6)
          .when(risky, (el) => el.child(
            h_flex().id("wt-close-deletion-risk").w_full().px(10).py(7).gap(8).items_start().rounded(7)
              .bg("#f59e0b10").border_1().border_color("#f59e0b44")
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
        h_flex().w_full().flex_none().pt(8).gap(8).items_center().justify_between().border_t(1).border_color(t.border)
          .child(div().text_size(11).text_color(t.dim).child(tr("Esc cancel", "Esc 取消")))
          .child(
            h_flex().gap(8).items_center()
              .child(btn("wt-close-cancel", tr("Cancel", "取消"), t.raised, t.foreground, t.input ?? t.border, () => this.close()))
              .child(btn(
                "wt-close-only",
                closeActionLabel({
                  deleteWorktree: this.deleteWorktree,
                  deleteBranch: this.deleteBranch,
                  hasOpenSpace: Boolean(this.worktreeSpaceId),
                  isSessionWorktree: this.isSessionWorktree,
                  isTempWorktree: this.isTempWorktree,
                  hasDiff: d.hasDiff,
                }, tr),
                this.deleteWorktree || d.hasDiff ? t.raised : (withAlpha(dangerBg, "1a") ?? t.raised),
                this.deleteWorktree ? t.foreground : (d.hasDiff ? t.muted : dangerBg),
                this.deleteWorktree || d.hasDiff ? (t.input ?? t.border) : (withAlpha(dangerBg, "55") ?? t.border),
                (btnCx) => this.closeOnly(btnCx),
                this.busy,
              ))
              .child(btn(
                "wt-close-merge",
                mergeLabel,
                mergeEnabled ? accent : t.raised,
                mergeEnabled ? "#ffffff" : t.dim,
                mergeEnabled ? accent : (t.border ?? t.input),
                () => this.mergeAndClose(),
                !mergeEnabled,
              )),
          ),
      );
  }
}
