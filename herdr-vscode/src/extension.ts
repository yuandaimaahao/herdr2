import * as vscode from "vscode";
import { generateCoreAiCommitMessage } from "./aiCommit";
import { CheckpointContentProvider, DiffAndCheckpointCommands } from "./diffCommands";
import { CKPT_URI_SCHEME } from "./gitContent";
import { H2Client } from "./h2Client";
import { setUiLanguage, tr } from "./i18n";
import { Herdr2ReviewController } from "./reviewController";
import { Herdr2TreeProvider, Herdr2WorkspaceStore, HerdrTreeNode } from "./treeView";
import { Herdr2UriHandler } from "./uriHandler";

export function activate(context: vscode.ExtensionContext): void {
  setUiLanguage(vscode.env.language);

  const readClientOptions = () => {
    const cfg = vscode.workspace.getConfiguration("herdr2");
    return {
      h2Path: cfg.get<string>("h2Path", "").trim() || undefined,
      session: cfg.get<string>("session", "").trim() || undefined,
    };
  };

  const client = new H2Client(readClientOptions());
  const store = new Herdr2WorkspaceStore(client);
  const treeProvider = new Herdr2TreeProvider(store);
  const contentProvider = new CheckpointContentProvider();
  const diffCmds = new DiffAndCheckpointCommands(store);
  const reviewCtrl = new Herdr2ReviewController(store);
  const uriHandler = new Herdr2UriHandler(store, diffCmds);

  const treeView = vscode.window.createTreeView("herdr2.checkpointsView", {
    treeDataProvider: treeProvider,
    showCollapseAll: true,
  });

  // Status Bar Items: active target & unsent review drafts
  const targetStatusItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 95);
  targetStatusItem.command = "herdr2.selectTarget";

  const draftStatusItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 94);
  draftStatusItem.command = "herdr2.sendAllReviews";

  const updateStatusBar = () => {
    const cand = store.getCurrentCandidate();
    if (cand) {
      const maxTurn = store.checkpoints.reduce((m, c) => Math.max(m, Number(c.turn) || 0), 0);
      const icon = cand.status === "working" ? "$(sync~spin)" : cand.status === "blocked" ? "$(warning)" : "$(history)";
      targetStatusItem.text = `${icon} Herdr2: ${cand.address} (T${maxTurn})`;
      targetStatusItem.tooltip = tr(
        `${cand.label} — Click to switch Herdr2 target session`,
        `${cand.label} — 点击切换 Herdr2 目标会话`,
      );
      targetStatusItem.show();
    } else if (store.workspacePath) {
      targetStatusItem.text = "$(history) Herdr2";
      targetStatusItem.tooltip = tr("Click to select a Herdr2 session", "点击选择 Herdr2 会话");
      targetStatusItem.show();
    } else {
      targetStatusItem.hide();
    }

    const draftCount = store.draftSummaries.length;
    if (draftCount > 0) {
      const modeTag = store.steerMode ? tr("Steer", "抢占") : tr("Queue", "排队");
      const targetTag = cand ? ` → ${cand.address}` : "";
      draftStatusItem.text = tr(
        `$(comment-discussion) Herdr2: Send ${draftCount} Note(s)${targetTag} [${modeTag}]`,
        `$(comment-discussion) Herdr2: 发送 ${draftCount} 条批注${targetTag} [${modeTag}]`,
      );
      draftStatusItem.backgroundColor = new vscode.ThemeColor("statusBarItem.prominentBackground");
      draftStatusItem.tooltip = tr(
        cand
          ? `Click to deliver all draft line-level review notes to ${cand.label}`
          : "Click to deliver all draft line-level review notes to a Herdr2 Agent",
        cand
          ? `点击将所有待发行级批注投递给 ${cand.label}`
          : "点击将所有待发行级批注投递给 Herdr2 Agent",
      );
      draftStatusItem.show();
    } else {
      draftStatusItem.hide();
    }
  };

  store.onDidChange.event(updateStatusBar);

  // Debounced live refresh from `events.subscribe`
  let eventDebounce: NodeJS.Timeout | null = null;
  const relevantKinds = new Set([
    "checkpoint",
    "turn",
    "status",
    "created",
    "restarted",
    "finished",
    "removed",
    "labels",
    "missed",
  ]);

  client.on("event", (ev: any) => {
    const kind = String(ev?.kind ?? ev?.event ?? "");
    if (!kind || relevantKinds.has(kind)) {
      if (eventDebounce) {
        clearTimeout(eventDebounce);
      }
      eventDebounce = setTimeout(() => {
        eventDebounce = null;
        void store.refresh();
      }, 150);
    }
  });

  client.on("connected", () => {
    void store.refresh();
  });

  context.subscriptions.push(
    treeView,
    targetStatusItem,
    draftStatusItem,
    reviewCtrl,
    vscode.workspace.registerTextDocumentContentProvider(CKPT_URI_SCHEME, contentProvider),
    vscode.window.registerUriHandler(uriHandler),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("herdr2.h2Path") || e.affectsConfiguration("herdr2.session")) {
        client.updateOptions(readClientOptions());
        void store.refresh();
      }
    }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      void store.refresh();
    }),

    // Commands
    vscode.commands.registerCommand("herdr2.refresh", async () => {
      store.diffCache.clear();
      await store.refresh();
    }),

    vscode.commands.registerCommand("herdr2.selectTarget", async () => {
      await store.refresh();
      if (store.candidates.length === 0) {
        void vscode.window.showInformationMessage(
          tr("No Herdr2 sessions found in h2 daemon.", "当前 h2 守护进程中暂无任何智能体或终端会话。"),
        );
        return;
      }
      const picked = await vscode.window.showQuickPick(
        store.candidates.map((c) => ({
          label: c.address === store.selectedTarget ? `$(check) ${c.label}` : c.label,
          description: c.description,
          detail: c.cwd || undefined,
          address: c.address,
        })),
        {
          title: tr("Select Herdr2 Session", "切换 Herdr2 目标会话"),
          placeHolder: tr("Choose an ACP agent (a*) or CLI terminal (t*) to inspect checkpoints", "选择一个 ACP 智能体 (a*) 或 CLI 终端 (t*) 查看快照时间轴"),
        },
      );
      if (picked) {
        await store.selectTarget(picked.address, true);
      }
    }),

    vscode.commands.registerCommand("herdr2.snapQuick", () => diffCmds.snap(false)),
    vscode.commands.registerCommand("herdr2.snapLabeled", () => diffCmds.snap(true)),
    vscode.commands.registerCommand("herdr2.openTurnDiff", (arg?: HerdrTreeNode | number) => diffCmds.openTurnDiff(arg)),
    vscode.commands.registerCommand("herdr2.openFileDiff", (arg?: HerdrTreeNode) => diffCmds.openFileDiff(arg)),
    vscode.commands.registerCommand("herdr2.compareRange", () => diffCmds.compareRange()),
    vscode.commands.registerCommand("herdr2.compareWithWorkingTree", (arg?: HerdrTreeNode) =>
      diffCmds.compareWithWorkingTree(arg),
    ),
    vscode.commands.registerCommand("herdr2.restoreTurn", (arg?: HerdrTreeNode | number) => diffCmds.restoreTurn(arg)),
    vscode.commands.registerCommand("herdr2.restoreSingleFile", (arg?: HerdrTreeNode) =>
      diffCmds.restoreSingleFile(arg),
    ),
    vscode.commands.registerCommand("herdr2.bisect", () => diffCmds.runBisect()),
    vscode.commands.registerCommand("herdr2.clearBisect", () => store.setBisectResult(null)),
    vscode.commands.registerCommand("herdr2.openPairDiff", (arg?: HerdrTreeNode) => diffCmds.openPairDiff(arg)),
    vscode.commands.registerCommand("herdr2.rollbackPairDispatch", (arg?: HerdrTreeNode) =>
      diffCmds.rollbackPairDispatch(arg),
    ),

    // Line-level Review Commands
    vscode.commands.registerCommand("herdr2.addReviewComment", (reply: vscode.CommentReply) => {
      reviewCtrl.addComment(reply);
    }),
    vscode.commands.registerCommand("herdr2.sendSingleCommentNow", (reply: vscode.CommentReply) =>
      reviewCtrl.sendSingleCommentNow(reply),
    ),
    vscode.commands.registerCommand("herdr2.sendAllReviewsFromReply", (reply?: vscode.CommentReply) =>
      reviewCtrl.sendAllReviewsFromReply(reply),
    ),
    vscode.commands.registerCommand("herdr2.sendThreadReview", (thread?: vscode.CommentThread) =>
      reviewCtrl.sendThreadReview(thread),
    ),
    vscode.commands.registerCommand("herdr2.editReviewComment", (comment: vscode.Comment) => {
      reviewCtrl.editComment(comment);
    }),
    vscode.commands.registerCommand("herdr2.saveEditedComment", (comment: vscode.Comment) => {
      reviewCtrl.saveEditedComment(comment);
    }),
    vscode.commands.registerCommand("herdr2.cancelEditComment", (comment: vscode.Comment) => {
      reviewCtrl.cancelEditComment(comment);
    }),
    vscode.commands.registerCommand("herdr2.deleteReviewThread", (thread: vscode.CommentThread) => {
      reviewCtrl.deleteThread(thread);
    }),
    vscode.commands.registerCommand("herdr2.sendAllReviews", () => reviewCtrl.sendAllReviews()),
    vscode.commands.registerCommand("herdr2.clearAllReviews", () => reviewCtrl.clearAll()),
    vscode.commands.registerCommand("herdr2.toggleSteerMode", () => {
      const steer = store.toggleSteerMode();
      void vscode.window.showInformationMessage(
        steer
          ? tr(
              "ACP review delivery switched to Steer (preempts working turn immediately).",
              "已切换为「抢占 (Steer)」模式：发送批注时将立即打断运行中的 ACP 回合并优先执行。",
            )
          : tr(
              "ACP review delivery switched to Queue (waits cleanly in serial inbox).",
              "已切换为「排队 (Queue)」模式：发送批注时将排入 ACP 会话收件箱依次执行。",
            ),
      );
    }),

    // Core AI SCM Commit Message
    vscode.commands.registerCommand("herdr2.generateCommitMessage", (scmArg?: vscode.SourceControl) =>
      generateCoreAiCommitMessage(client, store, scmArg),
    ),

    {
      dispose: () => {
        if (eventDebounce) {
          clearTimeout(eventDebounce);
        }
        client.dispose();
      },
    },
  );

  // Kick off initial background connection & discovery
  void store.refresh();
}

export function deactivate(): void {
  // Cleaned up via context.subscriptions
}
