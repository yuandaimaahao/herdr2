import * as vscode from "vscode";
import { GitRepoProbe, probeGitRepo } from "./gitContent";
import { H2Client } from "./h2Client";
import { tr } from "./i18n";
import {
  TargetCandidate,
  computePreRepoGapNotice,
  formatCheckpointDisplay,
  isCurrentCheckpoint,
  isManualCheckpointBookmark,
  normalizeVisibleCheckpoints,
  rankWorkspaceTargets,
} from "./targetMatcher";
import {
  CheckpointBisectResult,
  CheckpointDiff,
  CheckpointFileStat,
  CheckpointListResult,
  CheckpointMeta,
  H2TargetRecord,
  PairBindingView,
  PairDispatchSummary,
  WorkspaceIsolation,
} from "./types";

export interface DraftNoteSummary {
  id: string;
  path: string;
  lineLabel: string;
  body: string;
  source: "checkpoints" | "changes";
  checkpointTurn?: number;
  uri: vscode.Uri;
  range: vscode.Range;
}

export type HerdrTreeNode =
  | { kind: "targetHeader"; candidate: TargetCandidate | null; isolation?: WorkspaceIsolation; connected: boolean }
  | { kind: "bisectBanner"; result: CheckpointBisectResult }
  | { kind: "bisectAction"; action: "inspect" | "rollback"; turn: number; label: string }
  | { kind: "reviewHeader"; drafts: DraftNoteSummary[]; steerMode: boolean }
  | { kind: "reviewItem"; draft: DraftNoteSummary }
  | { kind: "notice"; message: string; icon: string }
  | { kind: "turn"; meta: CheckpointMeta; isCurrent: boolean; isSuspect: boolean; isSafe: boolean }
  | { kind: "file"; turn: number; refName: string; stat: CheckpointFileStat; repoRoot: string }
  | { kind: "pairGroup"; binding: PairBindingView; dispatches: PairDispatchSummary[] }
  | { kind: "pairDispatch"; mainAddr: string; dispatch: PairDispatchSummary; repoRoot: string };

export class Herdr2WorkspaceStore {
  public readonly onDidChange = new vscode.EventEmitter<void>();

  public workspacePath = "";
  public repo: GitRepoProbe | null = null;
  public agents: H2TargetRecord[] = [];
  public terminals: H2TargetRecord[] = [];
  public candidates: TargetCandidate[] = [];

  public selectedTarget: string | null = null;
  public targetPinnedByUser = false;

  public listResult: CheckpointListResult | null = null;
  public checkpoints: CheckpointMeta[] = [];
  public pairBinding: PairBindingView | null = null;
  public bisectResult: CheckpointBisectResult | null = null;

  public diffCache = new Map<string, CheckpointDiff>();
  public draftSummaries: DraftNoteSummary[] = [];
  public steerMode = false;
  public loading = false;
  public lastError: string | null = null;

  private refreshInFlight: Promise<void> | null = null;
  private refreshQueued = false;

  constructor(public readonly client: H2Client) {}

  public cacheKey(target: string, fromTurn: number | undefined, toTurn: number): string {
    return `${target}:${fromTurn ?? "prev"}->${toTurn}`;
  }

  public getEffectiveRepoRoot(): string {
    return this.listResult?.repo_root || this.repo?.toplevel || this.workspacePath;
  }

  public getCurrentCandidate(): TargetCandidate | null {
    if (!this.selectedTarget) {
      return null;
    }
    return this.candidates.find((c) => c.address === this.selectedTarget) ?? null;
  }

  public setBisectResult(res: CheckpointBisectResult | null): void {
    this.bisectResult = res;
    void vscode.commands.executeCommand("setContext", "herdr2.hasBisectResult", Boolean(res));
    this.onDidChange.fire();
  }

  public setDraftSummaries(drafts: DraftNoteSummary[]): void {
    this.draftSummaries = drafts;
    this.onDidChange.fire();
  }

  public toggleSteerMode(): boolean {
    this.steerMode = !this.steerMode;
    this.onDidChange.fire();
    return this.steerMode;
  }

  public async selectTarget(address: string, pin = true): Promise<void> {
    const changed = this.selectedTarget !== address;
    this.selectedTarget = address;
    if (pin) {
      this.targetPinnedByUser = true;
    }
    if (changed) {
      this.setBisectResult(null);
      this.diffCache.clear();
    }
    await this.refresh();
  }

  public async refresh(): Promise<void> {
    if (this.refreshInFlight) {
      this.refreshQueued = true;
      return this.refreshInFlight;
    }
    this.refreshInFlight = this.doRefresh().finally(() => {
      this.refreshInFlight = null;
      if (this.refreshQueued) {
        this.refreshQueued = false;
        void this.refresh();
      }
    });
    return this.refreshInFlight;
  }

  private async doRefresh(): Promise<void> {
    this.loading = true;
    const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? "";
    this.workspacePath = folder;
    this.repo = folder ? await probeGitRepo(folder) : null;

    try {
      const [agents, terminals] = await Promise.all([
        this.client.listAgents(true),
        this.client.listTerminals(true),
      ]);
      this.agents = agents;
      this.terminals = terminals;
      this.candidates = rankWorkspaceTargets(agents, terminals, folder, this.repo);
      this.lastError = null;

      const stillExists = this.selectedTarget && this.candidates.some((c) => c.address === this.selectedTarget);
      if (!stillExists) {
        this.targetPinnedByUser = false;
      }
      if (!this.selectedTarget || !stillExists || !this.targetPinnedByUser) {
        const bestWorkspaceHit = this.candidates.find((c) => c.matchScope === "workspace") ?? this.candidates[0] ?? null;
        if (!this.targetPinnedByUser || !stillExists) {
          this.selectedTarget = bestWorkspaceHit?.address ?? null;
        }
      }

      if (!this.selectedTarget) {
        this.listResult = null;
        this.checkpoints = [];
        this.pairBinding = null;
        return;
      }

      const target = this.selectedTarget;
      const [ckptRes, pairRes] = await Promise.all([
        this.client.checkpointList(target),
        this.client.pairGet(target).catch(() => null),
      ]);

      this.listResult = ckptRes;
      const hasRepo = Boolean(
        ckptRes.repo_root ||
          ckptRes.isolation ||
          (Array.isArray(ckptRes.checkpoints) && ckptRes.checkpoints.length > 0),
      );
      this.checkpoints = normalizeVisibleCheckpoints(ckptRes.checkpoints, hasRepo);
      this.pairBinding = pairRes?.bound && pairRes.binding ? pairRes.binding : null;
    } catch (err) {
      this.lastError = err instanceof Error ? err.message : String(err);
    } finally {
      this.loading = false;
      this.onDidChange.fire();
    }
  }
}

function formatIsolationLabel(iso?: WorkspaceIsolation): string {
  if (!iso) {
    return "";
  }
  switch (iso.level) {
    case "isolated_worktree":
      return tr("Isolated Worktree", "独立 Worktree");
    case "exclusive_confirm":
      return iso.is_main_checkout ? tr("Main Checkout", "主检出目录") : tr("Exclusive", "独占目录");
    case "shared_blocked":
      return tr(`Shared (${iso.blockers.length} blocker)`, `同目录占用 (${iso.blockers.length})`);
  }
}

export class Herdr2TreeProvider implements vscode.TreeDataProvider<HerdrTreeNode> {
  private readonly _onDidChangeTreeData = new vscode.EventEmitter<HerdrTreeNode | undefined | void>();
  public readonly onDidChangeTreeData = this._onDidChangeTreeData.event;

  constructor(private readonly store: Herdr2WorkspaceStore) {
    this.store.onDidChange.event(() => {
      this._onDidChangeTreeData.fire();
    });
  }

  public refresh(): void {
    this._onDidChangeTreeData.fire();
  }

  public async getChildren(element?: HerdrTreeNode): Promise<HerdrTreeNode[]> {
    if (!element) {
      return this.getRootNodes();
    }

    if (element.kind === "bisectBanner") {
      const r = element.result;
      return [
        {
          kind: "bisectAction",
          action: "inspect",
          turn: r.suspectTurn,
          label: tr(`Inspect Suspect T${r.suspectTurn} Diff`, `查看疑似引入轮次 T${r.suspectTurn} 变更`),
        },
        {
          kind: "bisectAction",
          action: "rollback",
          turn: r.recommendedRollbackTurn,
          label: tr(
            `Prepare Rollback to Safe Anchor T${r.recommendedRollbackTurn}…`,
            `准备回滚到推荐锚点 T${r.recommendedRollbackTurn}…`,
          ),
        },
      ];
    }

    if (element.kind === "reviewHeader") {
      return element.drafts.map((draft) => ({ kind: "reviewItem", draft }));
    }

    if (element.kind === "turn") {
      const turn = Number(element.meta.turn);
      if (turn <= 0 || !this.store.selectedTarget) {
        return [];
      }
      const repoRoot = this.store.getEffectiveRepoRoot();
      let files = Array.isArray(element.meta.files) ? element.meta.files : [];
      let toRef = element.meta.ref_name;

      if (files.length === 0) {
        try {
          const key = this.store.cacheKey(this.store.selectedTarget, undefined, turn);
          let diff = this.store.diffCache.get(key);
          if (!diff) {
            diff = await this.store.client.checkpointDiff(this.store.selectedTarget, { to: turn });
            this.store.diffCache.set(key, diff);
          }
          files = diff.files ?? [];
          toRef = diff.to_ref || toRef;
        } catch {
          // ignore file expansion errors
        }
      }
      return files.map((stat) => ({
        kind: "file",
        turn,
        refName: toRef,
        stat,
        repoRoot,
      }));
    }

    if (element.kind === "pairGroup") {
      const repoRoot = this.store.getEffectiveRepoRoot();
      return element.dispatches.map((dispatch) => ({
        kind: "pairDispatch",
        mainAddr: element.binding.mainAddr,
        dispatch,
        repoRoot,
      }));
    }

    return [];
  }

  private getRootNodes(): HerdrTreeNode[] {
    const nodes: HerdrTreeNode[] = [];
    const candidate = this.store.getCurrentCandidate();

    if (this.store.lastError && !this.store.client.isConnected()) {
      nodes.push({
        kind: "notice",
        icon: "warning",
        message: tr(`h2 daemon unreachable: ${this.store.lastError}`, `无法连接 h2 守护进程：${this.store.lastError}`),
      });
      return nodes;
    }

    nodes.push({
      kind: "targetHeader",
      candidate,
      isolation: this.store.listResult?.isolation,
      connected: this.store.client.isConnected(),
    });

    if (this.store.draftSummaries.length > 0) {
      nodes.push({
        kind: "reviewHeader",
        drafts: this.store.draftSummaries,
        steerMode: this.store.steerMode,
      });
    }

    if (this.store.bisectResult) {
      nodes.push({
        kind: "bisectBanner",
        result: this.store.bisectResult,
      });
    }

    if (!candidate) {
      nodes.push({
        kind: "notice",
        icon: "info",
        message: tr(
          "No active Herdr2 session in this folder — click above to pick a session",
          "当前目录暂无匹配的 Herdr2 会话 — 点击上方可手动选择会话",
        ),
      });
      return nodes;
    }

    if (this.store.listResult && !this.store.listResult.repo_root && this.store.checkpoints.length === 0) {
      const cwd = this.store.listResult.cwd || candidate.cwd || this.store.workspacePath;
      nodes.push({
        kind: "notice",
        icon: "source-control",
        message: tr(
          `Workspace (${cwd}) is not a Git repository — run "git init" to enable turn snapshots`,
          `当前目录（${cwd}）不是 Git 仓库，无法记录轮次快照（执行 git init 后自动开启）`,
        ),
      });
      return nodes;
    }

    const list = this.store.checkpoints;
    if (list.length === 0) {
      nodes.push({
        kind: "notice",
        icon: "history",
        message: tr(
          "No checkpoints yet — click '+ Snap' above or run an Agent turn",
          "暂无轮次快照 — 点击顶部「+ 存档」或完成一轮对话后自动生成",
        ),
      });
    } else {
      const maxTurn = list.reduce((m, c) => Math.max(m, Number(c.turn) || 0), 0);
      const gapNotice = computePreRepoGapNotice(list);
      const firstPositiveIdx = list.findIndex((c) => Number(c.turn) > 0 && !isManualCheckpointBookmark(c));

      for (let idx = 0; idx < list.length; idx++) {
        if (gapNotice && idx === firstPositiveIdx) {
          nodes.push({
            kind: "notice",
            icon: "ellipsis",
            message: gapNotice,
          });
        }
        const c = list[idx];
        const turn = Number(c.turn);
        const current = isCurrentCheckpoint(c, turn, maxTurn);
        const isSuspect = Boolean(this.store.bisectResult && Number(this.store.bisectResult.suspectTurn) === turn);
        const isSafe = Boolean(
          this.store.bisectResult && Number(this.store.bisectResult.recommendedRollbackTurn) === turn,
        );
        nodes.push({
          kind: "turn",
          meta: c,
          isCurrent: current,
          isSuspect,
          isSafe,
        });
      }
    }

    if (this.store.pairBinding) {
      const dispatches =
        this.store.pairBinding.recentDispatches ??
        this.store.pairBinding.history ??
        [];
      if (dispatches.length > 0 || this.store.pairBinding.subAddr) {
        nodes.push({
          kind: "pairGroup",
          binding: this.store.pairBinding,
          dispatches,
        });
      }
    }

    return nodes;
  }

  public getTreeItem(node: HerdrTreeNode): vscode.TreeItem {
    switch (node.kind) {
      case "targetHeader": {
        const c = node.candidate;
        if (!c) {
          const item = new vscode.TreeItem(
            tr("Select Herdr2 Target Session…", "选择 Herdr2 目标会话…"),
            vscode.TreeItemCollapsibleState.None,
          );
          item.contextValue = "herdr2.targetHeader";
          item.iconPath = new vscode.ThemeIcon("terminal");
          item.command = { command: "herdr2.selectTarget", title: tr("Select Target", "选择会话") };
          return item;
        }
        const item = new vscode.TreeItem(c.label, vscode.TreeItemCollapsibleState.None);
        item.contextValue = "herdr2.targetHeader";
        const isoLabel = formatIsolationLabel(node.isolation);
        item.description = `[${c.kind.toUpperCase()}] ${c.live ? c.status : tr("ended", "已结束")}${isoLabel ? ` · ${isoLabel}` : ""}`;
        item.iconPath =
          c.status === "working"
            ? new vscode.ThemeIcon("sync~spin")
            : c.status === "blocked"
              ? new vscode.ThemeIcon("warning", new vscode.ThemeColor("charts.red"))
              : c.status === "done"
                ? new vscode.ThemeIcon("pass", new vscode.ThemeColor("charts.blue"))
                : new vscode.ThemeIcon(c.kind === "acp" ? "hubot" : "terminal");
        item.tooltip = new vscode.MarkdownString(
          `**${c.label}**\n\n- ${tr("Kind", "类型")}: \`${c.kind.toUpperCase()}\`\n- ${tr("Status", "状态")}: \`${c.status}\`\n- ${tr("Directory", "目录")}: \`${c.cwd}\`${isoLabel ? `\n- ${tr("Isolation", "隔离级别")}: ${isoLabel}` : ""}`,
        );
        item.command = { command: "herdr2.selectTarget", title: tr("Switch Target", "切换会话") };
        return item;
      }

      case "reviewHeader": {
        const fileCount = new Set(node.drafts.map((d) => d.path)).size;
        const modeTag = node.steerMode ? tr("Steer", "抢占") : tr("Queue", "排队");
        const item = new vscode.TreeItem(
          tr(
            `Draft Line Notes: ${node.drafts.length} (${fileCount}f)`,
            `待发行级批注：${node.drafts.length} 条（${fileCount} 文件）`,
          ),
          vscode.TreeItemCollapsibleState.Expanded,
        );
        item.contextValue = "herdr2.reviewHeader";
        item.description = `[${modeTag}]`;
        item.iconPath = new vscode.ThemeIcon("comment-discussion", new vscode.ThemeColor("charts.blue"));
        return item;
      }

      case "reviewItem": {
        const d = node.draft;
        const srcTag = d.checkpointTurn !== undefined ? `T${d.checkpointTurn}` : tr("Working Tree", "未提交变更");
        const item = new vscode.TreeItem(`${d.path} · ${d.lineLabel}`, vscode.TreeItemCollapsibleState.None);
        item.description = `[${srcTag}] ${d.body}`;
        item.iconPath = new vscode.ThemeIcon("comment");
        item.tooltip = `${srcTag} · ${d.path} (${d.lineLabel})\n\n${d.body}`;
        item.command = {
          command: "vscode.open",
          title: tr("Reveal Comment", "跳转到批注位置"),
          arguments: [d.uri, { selection: d.range, preserveFocus: false }],
        };
        return item;
      }

      case "bisectBanner": {
        const br = node.result;
        const pct = Math.round((Number(br.confidence) || 0) * 100);
        const item = new vscode.TreeItem(
          tr(
            `AI Bisect: Suspect T${br.suspectTurn} (${pct}%) → Safe T${br.recommendedRollbackTurn}`,
            `故障定位：疑似 T${br.suspectTurn} (${pct}%) → 推荐回滚 T${br.recommendedRollbackTurn}`,
          ),
          vscode.TreeItemCollapsibleState.Expanded,
        );
        item.iconPath = new vscode.ThemeIcon("flame", new vscode.ThemeColor("charts.orange"));
        const md = new vscode.MarkdownString();
        md.appendMarkdown(`**${tr("Reason", "分析结论")}**: ${br.reason}\n\n`);
        if (br.evidenceFiles?.length) {
          md.appendMarkdown(`**${tr("Evidence Files", "涉及文件")}**: \`${br.evidenceFiles.join("`, `")}\``);
        }
        item.tooltip = md;
        return item;
      }

      case "bisectAction": {
        const item = new vscode.TreeItem(node.label, vscode.TreeItemCollapsibleState.None);
        item.iconPath = new vscode.ThemeIcon(node.action === "inspect" ? "diff" : "history");
        item.command =
          node.action === "inspect"
            ? { command: "herdr2.openTurnDiff", title: node.label, arguments: [node.turn] }
            : { command: "herdr2.restoreTurn", title: node.label, arguments: [node.turn] };
        return item;
      }

      case "notice": {
        const item = new vscode.TreeItem(node.message, vscode.TreeItemCollapsibleState.None);
        item.iconPath = new vscode.ThemeIcon(node.icon);
        item.tooltip = node.message;
        return item;
      }

      case "turn": {
        const c = node.meta;
        const turn = Number(c.turn);
        const disp = formatCheckpointDisplay(c, turn);
        const files = Array.isArray(c.files) ? c.files : [];
        const added = files.reduce((n, f) => n + (Number(f.added) || 0), 0);
        const deleted = files.reduce((n, f) => n + (Number(f.deleted) || 0), 0);

        const turnTag = disp.sessionTurn && disp.sessionTurn !== turn ? `T${turn} (#${disp.sessionTurn})` : `T${turn}`;
        const collapsible =
          turn > 0
            ? vscode.TreeItemCollapsibleState.Collapsed
            : vscode.TreeItemCollapsibleState.None;
        const item = new vscode.TreeItem(`${turnTag} · ${disp.primary}`, collapsible);

        item.contextValue = turn === 0 ? "herdr2.turnZero" : node.isCurrent ? "herdr2.turnCurrent" : "herdr2.turn";

        const descParts: string[] = [];
        if (disp.secondary) {
          descParts.push(disp.isAiLabel ? `[AI] ${disp.secondary}` : disp.secondary);
        } else if (disp.isAiLabel) {
          descParts.push("[AI]");
        }
        if (added > 0 || deleted > 0) {
          descParts.push(`+${added} −${deleted}`);
        }
        if (node.isSuspect) {
          descParts.push(tr("[Suspect]", "[疑似引入]"));
        }
        if (node.isSafe) {
          descParts.push(tr("[Safe Anchor]", "[推荐回滚]"));
        }
        if (node.isCurrent) {
          descParts.push(tr("[Current]", "[当前]"));
        }
        item.description = descParts.join("  ");

        if (node.isSuspect) {
          item.iconPath = new vscode.ThemeIcon("bug", new vscode.ThemeColor("charts.red"));
        } else if (node.isSafe) {
          item.iconPath = new vscode.ThemeIcon("shield", new vscode.ThemeColor("charts.green"));
        } else if (isManualCheckpointBookmark(c)) {
          item.iconPath = new vscode.ThemeIcon("bookmark", new vscode.ThemeColor("charts.yellow"));
        } else if (turn === 0) {
          item.iconPath = new vscode.ThemeIcon("circle-large-outline");
        } else if (node.isCurrent) {
          item.iconPath = new vscode.ThemeIcon("record", new vscode.ThemeColor("charts.blue"));
        } else {
          item.iconPath = new vscode.ThemeIcon("git-commit");
        }

        const tip = new vscode.MarkdownString();
        tip.appendMarkdown(`**${turnTag}** — ${disp.primary}\n\n`);
        if (disp.secondary) {
          tip.appendMarkdown(
            `- **${disp.isAiLabel ? tr("AI Milestone", "AI 里程碑") : tr("Original Prompt", "原始指令")}**: ${disp.secondary}\n`,
          );
        }
        if (c.commit_oid) {
          tip.appendMarkdown(`- **Snapshot OID**: \`${c.commit_oid.slice(0, 12)}\`\n`);
        }
        if (c.ts_ms > 0) {
          tip.appendMarkdown(`- **${tr("Captured", "存档时间")}**: ${new Date(c.ts_ms).toLocaleString()}\n`);
        }
        if (files.length > 0) {
          tip.appendMarkdown(`- **${tr("Changed Files", "变更文件")}**: ${files.length} (\`+${added} / -${deleted}\`)\n`);
        }
        item.tooltip = tip;

        if (turn > 0) {
          item.command = {
            command: "herdr2.openTurnDiff",
            title: tr("Open Turn Diff", "查看轮次变更"),
            arguments: [node],
          };
        }
        return item;
      }

      case "file": {
        const s = node.stat;
        const item = new vscode.TreeItem(s.path, vscode.TreeItemCollapsibleState.None);
        item.contextValue = "herdr2.file";
        const statusPrefix = s.status ? `[${s.status}] ` : "";
        item.description = `${statusPrefix}+${s.added ?? 0} −${s.deleted ?? 0}`;
        item.resourceUri = vscode.Uri.file(`${node.repoRoot}/${s.path}`);
        item.iconPath = vscode.ThemeIcon.File;
        item.command = {
          command: "herdr2.openFileDiff",
          title: tr("Open File Diff", "查看单文件变更"),
          arguments: [node],
        };
        return item;
      }

      case "pairGroup": {
        const sub = node.binding.subAddr ?? tr("lazy", "待唤醒");
        const item = new vscode.TreeItem(
          tr(`Pair Sub-Agent Dispatches (${sub})`, `Pair 副手派单快照 (${sub})`),
          vscode.TreeItemCollapsibleState.Collapsed,
        );
        item.description = `${node.dispatches.length}`;
        item.iconPath = new vscode.ThemeIcon("organization");
        return item;
      }

      case "pairDispatch": {
        const d = node.dispatch;
        const title = d.title?.trim() || d.summary?.trim() || d.task?.trim()?.slice(0, 48) || d.dispatchId;
        const item = new vscode.TreeItem(`${d.dispatchId} · ${title}`, vscode.TreeItemCollapsibleState.None);
        item.contextValue = "herdr2.pairDispatch";
        const files = Array.isArray(d.files) ? d.files : [];
        const add = files.reduce((n, f) => n + (Number(f.added) || 0), 0);
        const del = files.reduce((n, f) => n + (Number(f.deleted) || 0), 0);
        item.description = `[${d.status}]${add || del ? ` +${add} −${del}` : ""}`;
        item.iconPath =
          d.status === "done"
            ? new vscode.ThemeIcon("check", new vscode.ThemeColor("charts.green"))
            : d.status === "verify_failed" || d.status === "error"
              ? new vscode.ThemeIcon("error", new vscode.ThemeColor("charts.red"))
              : new vscode.ThemeIcon("git-pull-request");
        item.command = {
          command: "herdr2.openPairDiff",
          title: tr("Inspect Pair Dispatch Diff", "查看派单变更"),
          arguments: [node],
        };
        return item;
      }
    }
  }
}
