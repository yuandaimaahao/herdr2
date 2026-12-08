import * as path from "node:path";
import * as vscode from "vscode";
import {
  CKPT_URI_SCHEME,
  CheckpointUriMeta,
  decodeCheckpointQuery,
  encodeCheckpointQuery,
  readGitBlobText,
  restoreSingleFileFromRef,
} from "./gitContent";
import { getUiLanguage, tr } from "./i18n";
import { formatCheckpointDisplay } from "./targetMatcher";
import { Herdr2WorkspaceStore, HerdrTreeNode } from "./treeView";
import { CheckpointDiff, CheckpointFileStat } from "./types";

export function buildCkptUri(meta: CheckpointUriMeta): vscode.Uri {
  const cleanRel = meta.relPath.replace(/\\/g, "/").replace(/^\/+/, "");
  return vscode.Uri.from({
    scheme: CKPT_URI_SCHEME,
    path: `/${cleanRel}`,
    query: encodeCheckpointQuery(meta),
  });
}

export class CheckpointContentProvider implements vscode.TextDocumentContentProvider {
  private readonly _onDidChange = new vscode.EventEmitter<vscode.Uri>();
  public readonly onDidChange = this._onDidChange.event;

  public async provideTextDocumentContent(uri: vscode.Uri): Promise<string> {
    const meta = decodeCheckpointQuery(uri.query);
    if (!meta) {
      return "";
    }
    return readGitBlobText(meta.repoRoot, meta.gitRef, meta.relPath, Boolean(meta.empty));
  }
}

export class DiffAndCheckpointCommands {
  constructor(private readonly store: Herdr2WorkspaceStore) {}

  private ensureTarget(): string | null {
    if (!this.store.selectedTarget) {
      void vscode.window.showWarningMessage(
        tr("Select a Herdr2 session first.", "请先选择一个 Herdr2 目标会话。"),
      );
      return null;
    }
    return this.store.selectedTarget;
  }

  private async fetchDiff(target: string, fromTurn: number | undefined, toTurn: number): Promise<CheckpointDiff> {
    const key = this.store.cacheKey(target, fromTurn, toTurn);
    const cached = this.store.diffCache.get(key);
    if (cached) {
      return cached;
    }
    const diff = await this.store.client.checkpointDiff(target, {
      ...(typeof fromTurn === "number" ? { from: fromTurn } : {}),
      to: toTurn,
    });
    this.store.diffCache.set(key, diff);
    return diff;
  }

  public async openDiffResources(
    title: string,
    repoRoot: string,
    target: string,
    fromRef: string,
    toRef: string,
    files: CheckpointFileStat[],
    toTurn?: number,
    rightIsWorkingTree = false,
  ): Promise<void> {
    if (!files.length) {
      void vscode.window.showInformationMessage(
        tr(`${title}: no authored file changes.`, `${title}：该轮无文件改动。`),
      );
      return;
    }

    const resources: [vscode.Uri, vscode.Uri | undefined, vscode.Uri | undefined][] = files.map((f) => {
      const status = (f.status || "").toUpperCase();
      const isAdded = status === "A";
      const isDeleted = status === "D";

      const baseUri = vscode.Uri.file(path.join(repoRoot, f.path));
      const leftUri = buildCkptUri({
        repoRoot,
        gitRef: fromRef,
        relPath: f.path,
        turn: toTurn,
        side: "old",
        target,
        empty: isAdded || !fromRef,
      });
      const rightUri = rightIsWorkingTree
        ? baseUri
        : buildCkptUri({
            repoRoot,
            gitRef: toRef,
            relPath: f.path,
            turn: toTurn,
            side: "new",
            target,
            empty: isDeleted || !toRef,
          });

      return [baseUri, leftUri, rightUri];
    });

    if (resources.length === 1) {
      const [, left, right] = resources[0];
      await vscode.commands.executeCommand("vscode.diff", left, right, `${title} · ${files[0].path}`);
      return;
    }

    try {
      await vscode.commands.executeCommand("vscode.changes", title, resources);
    } catch {
      // Fallback for older VS Code builds without Multi-Diff Editor
      const [, left, right] = resources[0];
      await vscode.commands.executeCommand("vscode.diff", left, right, `${title} · ${files[0].path}`);
    }
  }

  public async openTurnDiff(arg?: HerdrTreeNode | number): Promise<void> {
    const target = this.ensureTarget();
    if (!target) {
      return;
    }
    const turn = typeof arg === "number" ? arg : arg?.kind === "turn" ? Number(arg.meta.turn) : undefined;
    if (turn === undefined || turn <= 0) {
      return;
    }
    try {
      const diff = await this.fetchDiff(target, undefined, turn);
      const repoRoot = this.store.getEffectiveRepoRoot();
      const title = tr(
        `${target} · Turn T${diff.from_turn} → T${diff.to_turn} Pure Diff`,
        `${target} · T${diff.from_turn} → T${diff.to_turn} 纯净变更`,
      );
      await this.openDiffResources(title, repoRoot, target, diff.from_ref, diff.to_ref, diff.files, turn, false);
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Failed to load checkpoint diff: ${String(err)}`, `加载快照差异失败：${String(err)}`),
      );
    }
  }

  public async openFileDiff(arg?: HerdrTreeNode): Promise<void> {
    if (!arg || arg.kind !== "file") {
      return;
    }
    const target = this.ensureTarget();
    if (!target) {
      return;
    }
    try {
      const diff = await this.fetchDiff(target, undefined, arg.turn);
      const stat = diff.files.find((f) => f.path === arg.stat.path) ?? arg.stat;
      const status = (stat.status || "").toUpperCase();
      const leftUri = buildCkptUri({
        repoRoot: arg.repoRoot,
        gitRef: diff.from_ref,
        relPath: stat.path,
        turn: arg.turn,
        side: "old",
        target,
        empty: status === "A" || !diff.from_ref,
      });
      const rightUri = buildCkptUri({
        repoRoot: arg.repoRoot,
        gitRef: diff.to_ref,
        relPath: stat.path,
        turn: arg.turn,
        side: "new",
        target,
        empty: status === "D" || !diff.to_ref,
      });
      const title = `${target} · T${diff.from_turn} → T${diff.to_turn} · ${stat.path}`;
      await vscode.commands.executeCommand("vscode.diff", leftUri, rightUri, title);
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Failed to open file diff: ${String(err)}`, `打开单文件差异失败：${String(err)}`),
      );
    }
  }

  public async compareRange(): Promise<void> {
    const target = this.ensureTarget();
    if (!target) {
      return;
    }
    const valid = this.store.checkpoints.filter((c) => !c.synthetic || c.turn === 0);
    if (valid.length < 2) {
      void vscode.window.showInformationMessage(
        tr("Need at least two checkpoints to compare a range.", "至少需要两个快照节点才能执行区间对比。"),
      );
      return;
    }

    const items = valid.map((c) => {
      const d = formatCheckpointDisplay(c, c.turn);
      return {
        label: `T${c.turn} · ${d.primary}`,
        description: d.secondary ? (d.isAiLabel ? `[AI] ${d.secondary}` : d.secondary) : undefined,
        turn: c.turn,
      };
    });

    const fromPick = await vscode.window.showQuickPick(items, {
      placeHolder: tr("Select starting checkpoint (--from)", "选择起始快照轮次 (--from)"),
    });
    if (!fromPick) {
      return;
    }
    const toCandidates = items.filter((i) => i.turn > fromPick.turn);
    if (toCandidates.length === 0) {
      void vscode.window.showWarningMessage(
        tr("Select an earlier starting turn so an ending turn exists.", "起始轮次已是最新节点，请选择更早的起始轮次。"),
      );
      return;
    }
    const toPick = await vscode.window.showQuickPick(toCandidates, {
      placeHolder: tr(`Select ending checkpoint (--to, after T${fromPick.turn})`, `选择结束快照轮次（晚于 T${fromPick.turn}）`),
    });
    if (!toPick) {
      return;
    }

    try {
      const diff = await this.fetchDiff(target, fromPick.turn, toPick.turn);
      const repoRoot = this.store.getEffectiveRepoRoot();
      const title = tr(
        `${target} · Range T${diff.from_turn} → T${diff.to_turn}`,
        `${target} · 区间对比 T${diff.from_turn} → T${diff.to_turn}`,
      );
      await this.openDiffResources(title, repoRoot, target, diff.from_ref, diff.to_ref, diff.files, toPick.turn, false);
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Range diff failed: ${String(err)}`, `区间对比失败：${String(err)}`),
      );
    }
  }

  public async compareWithWorkingTree(arg?: HerdrTreeNode): Promise<void> {
    const target = this.ensureTarget();
    if (!target || !arg || arg.kind !== "turn") {
      return;
    }
    const meta = arg.meta;
    if (!meta.ref_name) {
      void vscode.window.showWarningMessage(
        tr(
          `Turn T${meta.turn} has no recorded Git file snapshot.`,
          `T${meta.turn} 无已落盘的 Git 文件快照，无法与当前工作区对比。`,
        ),
      );
      return;
    }

    try {
      // Collect union of files changed from T_n to latest checkpoint + working tree git status
      const latestTurn = this.store.checkpoints.reduce((m, c) => Math.max(m, Number(c.turn) || 0), 0);
      const filesMap = new Map<string, CheckpointFileStat>();
      if (latestTurn > meta.turn) {
        const diff = await this.fetchDiff(target, meta.turn, latestTurn);
        for (const f of diff.files) {
          filesMap.set(f.path, f);
        }
      } else if (meta.turn > 0) {
        const diff = await this.fetchDiff(target, undefined, meta.turn);
        for (const f of diff.files) {
          filesMap.set(f.path, f);
        }
      }
      const files = [...filesMap.values()];
      const repoRoot = this.store.getEffectiveRepoRoot();
      const title = tr(
        `${target} · T${meta.turn} ↔ Working Tree`,
        `${target} · T${meta.turn} ↔ 当前工作区实时文件`,
      );
      await this.openDiffResources(title, repoRoot, target, meta.ref_name, "", files, meta.turn, true);
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Compare with working tree failed: ${String(err)}`, `与当前工作区对比失败：${String(err)}`),
      );
    }
  }

  public async snap(withLabel: boolean): Promise<void> {
    const target = this.ensureTarget();
    if (!target) {
      return;
    }
    let label: string | undefined;
    if (withLabel) {
      const input = await vscode.window.showInputBox({
        title: tr("Create Herdr2 Bookmark Snapshot", "创建 Herdr2 书签快照"),
        prompt: tr(
          "Bookmark label (stored in hidden refs/herdr2/... without touching HEAD or git index)",
          "输入书签名称（存于隐藏 refs/herdr2/...，不产生临时 Commit、不污染暂存区）",
        ),
        placeHolder: tr("e.g. Before refactoring discount engine", "例如：重构折扣计算逻辑前"),
      });
      if (input === undefined) {
        return;
      }
      label = input.trim() || undefined;
    }

    try {
      const res = await this.store.client.checkpointCapture(target, label);
      await this.store.refresh();
      void vscode.window.showInformationMessage(
        tr(
          `Captured checkpoint T${res.checkpoint.turn}${res.checkpoint.label ? ` (${res.checkpoint.label})` : ""}.`,
          `已创建快照 T${res.checkpoint.turn}${res.checkpoint.label ? `（${res.checkpoint.label}）` : ""}。`,
        ),
      );
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Snapshot failed: ${String(err)}`, `创建快照失败：${String(err)}`),
      );
    }
  }

  public async restoreTurn(arg?: HerdrTreeNode | number): Promise<void> {
    const target = this.ensureTarget();
    if (!target) {
      return;
    }
    const turn = typeof arg === "number" ? arg : arg?.kind === "turn" ? Number(arg.meta.turn) : undefined;
    if (turn === undefined) {
      return;
    }
    const meta = this.store.checkpoints.find((c) => Number(c.turn) === turn);
    const iso = this.store.listResult?.isolation;
    const filesBlocked = iso?.level === "shared_blocked";
    const noFileSnap = Boolean(meta?.synthetic) || !iso;

    interface RestoreChoice extends vscode.QuickPickItem {
      restoreFiles: boolean;
    }

    const choices: RestoreChoice[] = [];
    let detailPrompt = "";

    if (filesBlocked) {
      const blockers = iso.blockers.map((b) => b.detail || b.addr).join(", ");
      detailPrompt = tr(
        `Shared workspace blocked by active processes (${blockers}) — only session memory rollback is allowed.`,
        `同目录存在其他活跃程序（${blockers}），为防止破坏其他进程改动，仅允许恢复会话记忆。`,
      );
    } else if (noFileSnap) {
      detailPrompt = tr(
        `No Git file snapshot recorded for T${turn} — restore conversation session memory only?`,
        `当前无 T${turn} 文件快照，仅支持恢复会话记忆。`,
      );
    } else {
      const scopeHint =
        iso.level === "isolated_worktree"
          ? tr("Isolated Git worktree", "独立 Git Worktree")
          : tr("Main checkout — reverts workspace edits after this turn", "主检出目录 — 将还原该轮之后的工作区代码修改");
      choices.push({
        label: tr(`$(history) Restore Files & Session to T${turn}`, `$(history) 恢复文件 + 会话到 T${turn}`),
        description: scopeHint,
        detail: tr(
          `Reverts working-tree files and conversation memory back to T${turn}.`,
          `将工作区代码文件与智能体对话记忆同步回滚到 T${turn} 状态。`,
        ),
        restoreFiles: true,
      });
      detailPrompt = tr(
        `Choose how to restore ${target} back to T${turn}`,
        `选择将 ${target} 恢复到 T${turn} 的方式`,
      );
    }

    choices.push({
      label: tr(`$(comment-discussion) Restore Session Memory Only to T${turn}`, `$(comment-discussion) 仅恢复会话记忆到 T${turn}`),
      description: "--no-files",
      detail: tr(
        "Rewinds conversation context while keeping all current workspace files untouched.",
        "仅回退智能体对话记忆，保留当前工作区所有代码文件不动。",
      ),
      restoreFiles: false,
    });

    const picked = await vscode.window.showQuickPick(choices, {
      title: tr(`Herdr2 Rollback → T${turn}`, `Herdr2 快照回滚 → T${turn}`),
      placeHolder: detailPrompt,
      ignoreFocusOut: true,
    });
    if (!picked) {
      return;
    }

    if (picked.restoreFiles && iso?.level === "exclusive_confirm") {
      const confirmBtn = tr("Confirm File & Session Rollback", "确认回滚文件与会话");
      const ans = await vscode.window.showWarningMessage(
        tr(
          `Revert main checkout files and conversation of ${target} back to T${turn}? Edits after T${turn} will be overwritten.`,
          `确认将主检出目录代码文件与 ${target} 的对话恢复到 T${turn}？T${turn} 之后的修改将被覆盖。`,
        ),
        { modal: true },
        confirmBtn,
      );
      if (ans !== confirmBtn) {
        return;
      }
    }

    try {
      const res = await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: tr(`Restoring ${target} to T${turn}…`, `正在将 ${target} 恢复到 T${turn}…`),
        },
        () =>
          this.store.client.checkpointRollback({
            target,
            to: turn,
            restore_files: picked.restoreFiles,
            confirm: picked.restoreFiles,
          }),
      );
      this.store.diffCache.clear();
      await this.store.refresh();
      void vscode.window.showInformationMessage(
        res.restored_files
          ? tr(`Restored files and session of ${target} to T${res.turn}.`, `已将 ${target} 的工作区文件与会话恢复到 T${res.turn}。`)
          : tr(`Rewound session memory of ${target} to T${res.turn} (files kept).`, `已将 ${target} 的会话记忆回退到 T${res.turn}（工作区文件保留）。`),
      );
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Rollback failed: ${String(err)}`, `快照回滚失败：${String(err)}`),
      );
    }
  }

  public async restoreSingleFile(arg?: HerdrTreeNode): Promise<void> {
    if (!arg || arg.kind !== "file") {
      return;
    }
    const iso = this.store.listResult?.isolation;
    if (iso?.level === "shared_blocked") {
      const blockers = iso.blockers.map((b) => b.detail || b.addr).join(", ");
      void vscode.window.showErrorMessage(
        tr(
          `Blocked by active co-located process (${blockers}); cannot overwrite workspace file.`,
          `同目录存在活跃进程（${blockers}），禁止覆盖工作区文件。`,
        ),
      );
      return;
    }

    const confirmBtn = tr("Restore File", "还原此文件");
    const ans = await vscode.window.showWarningMessage(
      tr(
        `Restore "${arg.stat.path}" in working tree from checkpoint T${arg.turn}?`,
        `确认从快照 T${arg.turn} 还原单个文件「${arg.stat.path}」到当前工作区？`,
      ),
      { modal: true },
      confirmBtn,
    );
    if (ans !== confirmBtn) {
      return;
    }

    try {
      const outcome = await restoreSingleFileFromRef(arg.repoRoot, arg.refName, arg.stat.path);
      if (outcome.action === "restored") {
        const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(outcome.absPath));
        await vscode.window.showTextDocument(doc, { preview: false });
      }
      void vscode.window.showInformationMessage(
        outcome.action === "restored"
          ? tr(`Restored ${arg.stat.path} from T${arg.turn}.`, `已从 T${arg.turn} 还原 ${arg.stat.path}。`)
          : tr(`Removed ${arg.stat.path} (did not exist in T${arg.turn}).`, `已移除 ${arg.stat.path}（该文件在 T${arg.turn} 尚未创建）。`),
      );
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Failed to restore file: ${String(err)}`, `单文件还原失败：${String(err)}`),
      );
    }
  }

  public async runBisect(): Promise<void> {
    const target = this.ensureTarget();
    if (!target) {
      return;
    }
    if (!this.store.checkpoints.some((c) => Number(c.turn) > 0)) {
      void vscode.window.showInformationMessage(
        tr("No positive checkpoint turns to bisect yet.", "当前暂无可定位的快照轮次。"),
      );
      return;
    }

    const query = await vscode.window.showInputBox({
      title: tr("Herdr2 AI Bug Bisect", "Herdr2 快照故障引入轮次定位"),
      prompt: tr(
        "Describe the bug, failing test, or regression — Core AI will analyze pure turn diffs to locate the culprit turn",
        "输入异常现象或报错（Core AI 将结合各轮次纯净 Diff 定位引入故障的轮次并推荐安全回滚点）",
      ),
      placeHolder: tr('e.g. "Which turn broke VIP20 discount cap tests?"', "例如：“哪一轮导致鉴权或折扣上限测试失败？”"),
    });
    if (!query || !query.trim()) {
      return;
    }

    try {
      const lang = getUiLanguage() === "zh-CN" ? "zh" : "en";
      const res = await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: tr("Analyzing checkpoint diffs with Core AI…", "Core AI 正在分析各轮快照差异定位故障…"),
        },
        () => this.store.client.checkpointBisect(target, query.trim(), lang),
      );
      this.store.setBisectResult(res);

      const pct = Math.round((Number(res.confidence) || 0) * 100);
      const inspectBtn = tr(`Inspect T${res.suspectTurn} Diff`, `查看 T${res.suspectTurn} 变更`);
      const rbBtn = tr(`Rollback to T${res.recommendedRollbackTurn}…`, `回滚到 T${res.recommendedRollbackTurn}…`);
      const pick = await vscode.window.showInformationMessage(
        tr(
          `Suspect T${res.suspectTurn} (${pct}%), safe anchor T${res.recommendedRollbackTurn}: ${res.reason}`,
          `疑似引入 T${res.suspectTurn} (${pct}%)，推荐回滚 T${res.recommendedRollbackTurn}：${res.reason}`,
        ),
        inspectBtn,
        rbBtn,
      );
      if (pick === inspectBtn) {
        await this.openTurnDiff(res.suspectTurn);
      } else if (pick === rbBtn) {
        await this.restoreTurn(res.recommendedRollbackTurn);
      }
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`AI Bisect failed: ${String(err)}`, `故障轮次定位失败：${String(err)}`),
      );
    }
  }

  public async openPairDiff(arg?: HerdrTreeNode): Promise<void> {
    const main = arg?.kind === "pairDispatch" ? arg.mainAddr : this.ensureTarget();
    if (!main) {
      return;
    }
    const dispatchId = arg?.kind === "pairDispatch" ? arg.dispatch.dispatchId : undefined;
    try {
      const diff = await this.store.client.pairDiff(main, dispatchId);
      const repoRoot = this.store.getEffectiveRepoRoot();
      const title = tr(
        `Pair Dispatch ${diff.dispatchId} (${diff.mainAddr})`,
        `Pair 副手派单变更 ${diff.dispatchId} (${diff.mainAddr})`,
      );
      await this.openDiffResources(title, repoRoot, main, diff.preRef, diff.postRef, diff.files);
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Failed to load Pair dispatch diff: ${String(err)}`, `加载 Pair 派单差异失败：${String(err)}`),
      );
    }
  }

  public async rollbackPairDispatch(arg?: HerdrTreeNode): Promise<void> {
    if (!arg || arg.kind !== "pairDispatch") {
      return;
    }
    const confirmBtn = tr("Surgical Rollback", "执行安全回滚");
    const ans = await vscode.window.showWarningMessage(
      tr(
        `Roll back Pair dispatch ${arg.dispatch.dispatchId} on ${arg.mainAddr}?`,
        `确认回滚 ${arg.mainAddr} 的 Pair 副手派单 ${arg.dispatch.dispatchId}？`,
      ),
      { modal: true },
      confirmBtn,
    );
    if (ans !== confirmBtn) {
      return;
    }

    try {
      const res = await this.store.client.pairRollback(arg.mainAddr, arg.dispatch.dispatchId, false);
      await this.store.refresh();
      void vscode.window.showInformationMessage(
        res.surgical
          ? tr(
              `Surgically reverted dispatch ${res.dispatchId} (unrelated edits preserved).`,
              `已外科手术式回滚派单 ${res.dispatchId}（保留了不相关的后续修改）。`,
            )
          : tr(`Restored workspace to pre-dispatch snapshot for ${res.dispatchId}.`, `已还原到派单 ${res.dispatchId} 前的快照。`),
      );
    } catch (err) {
      const forceBtn = tr("Force Pre-Dispatch Snapshot Overwrite", "强制还原至派单前完整快照");
      const retry = await vscode.window.showWarningMessage(
        tr(
          `Surgical reverse-apply conflicted with newer edits (${String(err)}). Force full pre-dispatch overwrite?`,
          `增量反向补丁与后续修改存在冲突（${String(err)}）。是否强制覆盖还原到派单前快照？`,
        ),
        { modal: true },
        forceBtn,
      );
      if (retry === forceBtn) {
        try {
          const forced = await this.store.client.pairRollback(arg.mainAddr, arg.dispatch.dispatchId, true);
          await this.store.refresh();
          void vscode.window.showInformationMessage(
            tr(`Force-restored pre-dispatch snapshot for ${forced.dispatchId}.`, `已强制还原至派单 ${forced.dispatchId} 前快照。`),
          );
        } catch (err2) {
          void vscode.window.showErrorMessage(String(err2));
        }
      }
    }
  }
}
