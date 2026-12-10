import * as path from "node:path";
import * as vscode from "vscode";
import {
  CKPT_URI_SCHEME,
  decodeCheckpointQuery,
  extractSnippetFromUnifiedPatch,
  extractWorkingTreeContext,
  normalizeFsPath,
} from "./gitContent";
import { getUiLanguage, tr } from "./i18n";
import { DraftNoteSummary, Herdr2WorkspaceStore } from "./treeView";
import { ReviewCommentPayload } from "./types";

class HerdrReviewNote implements vscode.Comment {
  public readonly id: string;
  public savedBody: string;
  public body: string | vscode.MarkdownString;
  public mode: vscode.CommentMode;
  public author: vscode.CommentAuthorInformation;
  public label?: string;

  constructor(
    bodyText: string,
    public readonly parentThread: vscode.CommentThread,
    label?: string,
  ) {
    this.id = `rc-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    this.savedBody = bodyText;
    this.body = new vscode.MarkdownString(bodyText);
    this.mode = vscode.CommentMode.Preview;
    this.author = { name: tr("Herdr2 Review Draft", "Herdr2 评审草稿") };
    this.label = label;
  }
}

interface ThreadMeta {
  id: string;
  thread: vscode.CommentThread;
  repoRoot: string;
  relPath: string;
  side: "old" | "new";
  startLine: number;
  endLine: number;
  source: "checkpoints" | "changes";
  checkpointTurn?: number;
  targetHint?: string;
}

export class Herdr2ReviewController implements vscode.Disposable {
  private readonly controller: vscode.CommentController;
  private readonly threads = new Map<vscode.CommentThread, ThreadMeta>();
  private readonly storeSubscription: vscode.Disposable;

  constructor(private readonly store: Herdr2WorkspaceStore) {
    this.controller = vscode.comments.createCommentController(
      "herdr2-review",
      tr("Herdr2 Line Review → Agent", "Herdr2 行级批注 → 发给 Agent"),
    );
    this.syncControllerOptions();
    this.storeSubscription = this.store.onDidChange.event(() => {
      this.syncControllerOptions();
    });

    this.controller.commentingRangeProvider = {
      provideCommentingRanges: (document: vscode.TextDocument): vscode.Range[] => {
        if (document.lineCount <= 0) {
          return [];
        }
        const scheme = document.uri.scheme;
        if (scheme === CKPT_URI_SCHEME) {
          const meta = decodeCheckpointQuery(document.uri.query);
          if (meta?.empty) {
            return [];
          }
          return [new vscode.Range(0, 0, Math.max(0, document.lineCount - 1), 0)];
        }

        const enableWt = vscode.workspace
          .getConfiguration("herdr2")
          .get<boolean>("enableWorkingTreeComments", true);
        if (!enableWt) {
          return [];
        }

        if (scheme === "file" || scheme === "git") {
          const repoRoot = this.store.getEffectiveRepoRoot();
          if (!repoRoot) {
            return [];
          }
          const fsPath = normalizeFsPath(document.uri.fsPath);
          const normRoot = normalizeFsPath(repoRoot);
          if (fsPath && normRoot && (fsPath === normRoot || fsPath.startsWith(normRoot + path.sep))) {
            return [new vscode.Range(0, 0, Math.max(0, document.lineCount - 1), 0)];
          }
        }
        return [];
      },
    };
  }

  private syncControllerOptions(): void {
    const current = this.store.getCurrentCandidate();
    if (current) {
      this.controller.options = {
        prompt: tr(
          `Target Agent: ${current.label} — Write line-level feedback or request…`,
          `当前目标 Agent: ${current.label} — 输入针对选中行的评审意见或修改要求…`,
        ),
        placeHolder: tr(
          `Describe what ${current.address} should change or explain on these lines…`,
          `说明希望 ${current.address} 在此处如何修改或解释…`,
        ),
      };
      return;
    }
    this.controller.options = {
      prompt: tr(
        "Write line-level feedback or modification request for Herdr2 Agent…",
        "针对选中行输入提问、评审意见或修改要求（可攒多处后一键发给 Agent）…",
      ),
      placeHolder: tr(
        "Describe what the Agent should change or explain on these lines…",
        "说明希望 Agent 在此处如何修改或解释…",
      ),
    };
  }

  public dispose(): void {
    this.storeSubscription.dispose();
    this.controller.dispose();
    this.threads.clear();
  }

  private resolveUriContext(uri: vscode.Uri, range: vscode.Range): Omit<ThreadMeta, "id" | "thread"> | null {
    const startLine = Math.max(1, range.start.line + 1);
    const endLine = Math.max(startLine, range.end.line + 1);

    if (uri.scheme === CKPT_URI_SCHEME) {
      const parsed = decodeCheckpointQuery(uri.query);
      if (!parsed) {
        return null;
      }
      return {
        repoRoot: parsed.repoRoot,
        relPath: parsed.relPath,
        side: parsed.side === "old" ? "old" : "new",
        startLine,
        endLine,
        source: "checkpoints",
        checkpointTurn: parsed.turn,
        targetHint: parsed.target,
      };
    }

    const repoRoot = this.store.getEffectiveRepoRoot();
    if (!repoRoot) {
      return null;
    }
    const normRoot = normalizeFsPath(repoRoot);
    const normFile = normalizeFsPath(uri.fsPath);
    const relPath = path.relative(normRoot, normFile).replace(/\\/g, "/");
    if (!relPath || relPath.startsWith("..")) {
      return null;
    }

    let side: "old" | "new" = "new";
    if (uri.scheme === "git") {
      try {
        const gitParams = JSON.parse(uri.query || "{}");
        if (gitParams?.ref && gitParams.ref !== "~") {
          side = "old";
        }
      } catch {
        side = "old";
      }
    }

    return {
      repoRoot: normRoot,
      relPath,
      side,
      startLine,
      endLine,
      source: "changes",
    };
  }

  private formatLineLabel(meta: Pick<ThreadMeta, "startLine" | "endLine" | "side">): string {
    const base = meta.endLine > meta.startLine ? `L${meta.startLine}-L${meta.endLine}` : `L${meta.startLine}`;
    return meta.side === "old" ? `${base} (-)` : base;
  }

  private syncStoreSummaries(): void {
    const summaries: DraftNoteSummary[] = [];
    for (const [, meta] of this.threads) {
      const bodyText = meta.thread.comments
        .map((c) => (c instanceof HerdrReviewNote ? c.savedBody : typeof c.body === "string" ? c.body : c.body.value))
        .join("\n")
        .trim();
      if (!bodyText) {
        continue;
      }
      summaries.push({
        id: meta.id,
        path: meta.relPath,
        lineLabel: this.formatLineLabel(meta),
        body: bodyText,
        source: meta.source,
        checkpointTurn: meta.checkpointTurn,
        uri: meta.thread.uri,
        range: meta.thread.range ?? new vscode.Range(meta.startLine - 1, 0, meta.endLine - 1, 0),
      });
    }
    this.store.setDraftSummaries(summaries);
  }

  public addComment(reply: vscode.CommentReply): ThreadMeta | null {
    const text = reply.text.trim();
    if (!text) {
      return null;
    }
    const thread = reply.thread;
    const range = thread.range ?? new vscode.Range(0, 0, 0, 0);
    let meta = this.threads.get(thread);
    if (!meta) {
      const ctx = this.resolveUriContext(thread.uri, range);
      if (!ctx) {
        void vscode.window.showWarningMessage(
          tr("Cannot attach Herdr2 review note outside repository files.", "无法在仓库目录之外的文件上添加 Herdr2 行级批注。"),
        );
        return null;
      }
      meta = {
        id: `th-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
        thread,
        ...ctx,
      };
      this.threads.set(thread, meta);
    }

    const srcBadge =
      meta.checkpointTurn !== undefined
        ? `T${meta.checkpointTurn} · ${this.formatLineLabel(meta)}`
        : `${tr("Changes", "工作区变更")} · ${this.formatLineLabel(meta)}`;
    const note = new HerdrReviewNote(text, thread, srcBadge);
    thread.comments = [...thread.comments, note];
    thread.canReply = false;
    thread.collapsibleState = vscode.CommentThreadCollapsibleState.Expanded;
    thread.label = `${meta.relPath} · ${srcBadge}`;

    this.syncStoreSummaries();
    return meta;
  }

  public async sendSingleCommentNow(reply: vscode.CommentReply): Promise<void> {
    if (!reply.text.trim()) {
      void vscode.window.showInformationMessage(
        tr("Please enter a review note before sending.", "请先输入标注内容再发送。"),
      );
      return;
    }
    const meta = this.addComment(reply);
    if (!meta) {
      return;
    }
    await this.deliverThreads([meta]);
  }

  public async sendAllReviewsFromReply(reply?: vscode.CommentReply): Promise<void> {
    if (reply) {
      if (reply.text.trim()) {
        const added = this.addComment(reply);
        if (!added) {
          return;
        }
      } else if (reply.thread && (!reply.thread.comments || reply.thread.comments.length === 0)) {
        // Close the empty composer thread if user chose "Send All Notes" for existing drafts
        if (this.threads.size > 0) {
          reply.thread.dispose();
        }
      }
    }
    await this.sendAllReviews();
  }

  public async sendThreadReview(thread?: vscode.CommentThread): Promise<void> {
    if (!thread) {
      return;
    }
    const meta = this.threads.get(thread);
    if (!meta) {
      void vscode.window.showInformationMessage(
        tr("No saved review note on this thread yet.", "当前批注尚未保存内容。"),
      );
      return;
    }
    await this.deliverThreads([meta], false);
  }

  public editComment(comment: vscode.Comment): void {
    if (!(comment instanceof HerdrReviewNote)) {
      return;
    }
    const thread = comment.parentThread;
    comment.body = comment.savedBody;
    comment.mode = vscode.CommentMode.Editing;
    thread.comments = [...thread.comments];
  }

  public saveEditedComment(comment: vscode.Comment): void {
    if (!(comment instanceof HerdrReviewNote)) {
      return;
    }
    const thread = comment.parentThread;
    const nextText = (typeof comment.body === "string" ? comment.body : comment.body.value).trim();
    if (!nextText) {
      this.deleteThread(thread);
      return;
    }
    comment.savedBody = nextText;
    comment.body = new vscode.MarkdownString(nextText);
    comment.mode = vscode.CommentMode.Preview;
    thread.comments = [...thread.comments];
    this.syncStoreSummaries();
  }

  public cancelEditComment(comment: vscode.Comment): void {
    if (!(comment instanceof HerdrReviewNote)) {
      return;
    }
    const thread = comment.parentThread;
    comment.body = new vscode.MarkdownString(comment.savedBody);
    comment.mode = vscode.CommentMode.Preview;
    thread.comments = [...thread.comments];
  }

  public deleteThread(thread?: vscode.CommentThread): void {
    if (!thread) {
      return;
    }
    this.threads.delete(thread);
    thread.dispose();
    this.syncStoreSummaries();
  }

  public clearAll(): void {
    for (const [thread] of this.threads) {
      thread.dispose();
    }
    this.threads.clear();
    this.syncStoreSummaries();
  }

  public async sendAllReviews(): Promise<void> {
    const all = [...this.threads.values()];
    if (all.length === 0) {
      void vscode.window.showInformationMessage(
        tr(
          "No draft line notes yet — click '+' on any line gutter in a Checkpoint Diff or workspace file first.",
          "暂无待发送的行级批注 — 请先在快照 Diff 或工作区文件的行号旁点击「+」添加批注。",
        ),
      );
      return;
    }
    await this.deliverThreads(all, true);
  }

  private async pickLiveTarget(preferred?: string): Promise<{ address: string; kind: "acp" | "cli"; status: string } | null> {
    await this.store.refresh();
    const liveCandidates = this.store.candidates.filter((c) => c.live);
    if (liveCandidates.length === 0) {
      void vscode.window.showErrorMessage(
        tr(
          "No live Herdr2 Agent or Terminal session is running to receive review notes.",
          "当前没有运行中的 Herdr2 智能体或终端会话可接收评审意见。",
        ),
      );
      return null;
    }

    // 1. Default directly to the currently selected Agent/Session if it is live
    //    so users are not prompted to re-pick on every send.
    const selectedLive = this.store.selectedTarget
      ? liveCandidates.find((c) => c.address === this.store.selectedTarget)
      : undefined;
    if (selectedLive) {
      return { address: selectedLive.address, kind: selectedLive.kind, status: selectedLive.status };
    }

    // 2. Fall back to a live checkpoint target hint if present.
    const preferredLive = preferred
      ? liveCandidates.find((c) => c.address === preferred)
      : undefined;
    if (preferredLive) {
      return { address: preferredLive.address, kind: preferredLive.kind, status: preferredLive.status };
    }

    // 3. If only one live candidate exists, use it without prompting.
    if (liveCandidates.length === 1) {
      const only = liveCandidates[0];
      return { address: only.address, kind: only.kind, status: only.status };
    }

    // 4. Prompt only when no selected/hinted live target is active and multiple live targets exist,
    //    then pin the chosen target for subsequent sends.
    const defaultAddr = liveCandidates[0].address;
    const picked = await vscode.window.showQuickPick(
      liveCandidates.map((c) => ({
        label: c.address === defaultAddr ? `$(check) ${c.label}` : c.label,
        description: c.description,
        candidate: c,
      })),
      {
        title: tr("Select Target Herdr2 Agent / Terminal", "选择接收行级批注的 Herdr2 智能体 / 终端"),
        placeHolder: tr("Choose which live session should receive these line notes", "选择要投喂修改意见的目标在线会话"),
      },
    );
    if (!picked) {
      return null;
    }
    await this.store.selectTarget(picked.candidate.address, true);
    return {
      address: picked.candidate.address,
      kind: picked.candidate.kind,
      status: picked.candidate.status,
    };
  }

  private async buildPayloadForMeta(target: string, meta: ThreadMeta): Promise<ReviewCommentPayload | null> {
    const body = meta.thread.comments
      .map((c) => (c instanceof HerdrReviewNote ? c.savedBody : typeof c.body === "string" ? c.body : c.body.value))
      .join("\n")
      .trim();
    if (!body) {
      return null;
    }

    let hunkHeader: string | undefined;
    let snippet: string | undefined;

    if (meta.source === "checkpoints" && typeof meta.checkpointTurn === "number" && meta.checkpointTurn > 0) {
      const key = this.store.cacheKey(meta.targetHint || target, undefined, meta.checkpointTurn);
      let diff = this.store.diffCache.get(key);
      if (!diff) {
        diff = await this.store.client
          .checkpointDiff(meta.targetHint || target, { to: meta.checkpointTurn })
          .catch(() => undefined);
        if (diff) {
          this.store.diffCache.set(key, diff);
        }
      }
      if (diff?.patch) {
        const ctx = extractSnippetFromUnifiedPatch(diff.patch, meta.relPath, meta.side, meta.startLine, meta.endLine);
        hunkHeader = ctx.hunkHeader;
        snippet = ctx.snippet;
      }
    } else {
      const ctx = await extractWorkingTreeContext(meta.repoRoot, meta.relPath, meta.side, meta.startLine, meta.endLine);
      hunkHeader = ctx.hunkHeader;
      snippet = ctx.snippet;
    }

    return {
      path: meta.relPath,
      side: meta.side,
      start_line: meta.startLine,
      ...(meta.endLine > meta.startLine ? { end_line: meta.endLine } : {}),
      ...(hunkHeader ? { hunk_header: hunkHeader } : {}),
      ...(snippet ? { snippet } : {}),
      body,
    };
  }

  private async deliverThreads(items: ThreadMeta[], askOverallNote = false): Promise<void> {
    const preferredTarget = items.find((i) => i.targetHint)?.targetHint || this.store.selectedTarget || undefined;
    const chosen = await this.pickLiveTarget(preferredTarget);
    if (!chosen) {
      return;
    }

    let overallNote: string | undefined;
    if (askOverallNote && items.length > 1) {
      const noteInput = await vscode.window.showInputBox({
        title: tr(`Send ${items.length} Line Notes to ${chosen.address}`, `发送 ${items.length} 条行级批注至 ${chosen.address}`),
        prompt: tr(
          "Optional overall instruction accompanying these line notes (press Enter to skip)",
          "可选：补充总体修改说明（直接按回车跳过并立即发送）",
        ),
        placeHolder: tr("e.g. Please address all comments above and run unit tests", "例如：请按以上批注逐项修复并补跑单测"),
      });
      if (noteInput === undefined) {
        return;
      }
      overallNote = noteInput.trim() || undefined;
    }

    const payloads: ReviewCommentPayload[] = [];
    for (const meta of items) {
      const built = await this.buildPayloadForMeta(chosen.address, meta);
      if (built) {
        payloads.push(built);
      }
    }
    if (payloads.length === 0) {
      return;
    }

    const allCkptTurns = new Set(items.map((i) => i.checkpointTurn).filter((t): t is number => typeof t === "number"));
    const singleTurn = allCkptTurns.size === 1 ? [...allCkptTurns][0] : undefined;
    const source: "checkpoints" | "changes" = items.every((i) => i.source === "checkpoints") ? "checkpoints" : "changes";
    const steer = Boolean(this.store.steerMode && chosen.kind === "acp" && chosen.status === "working");

    try {
      const res = await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: tr(`Sending ${payloads.length} review note(s) to ${chosen.address}…`, `正在向 ${chosen.address} 发送 ${payloads.length} 条行级批注…`),
        },
        () =>
          this.store.client.sendReview({
            target: chosen.address,
            source,
            ...(singleTurn !== undefined ? { checkpoint_turn: singleTurn } : {}),
            repo_root: this.store.getEffectiveRepoRoot() || undefined,
            ...(overallNote ? { note: overallNote } : {}),
            comments: payloads,
            steer,
            language: getUiLanguage(),
          }),
      );

      for (const meta of items) {
        this.threads.delete(meta.thread);
        meta.thread.dispose();
      }
      this.syncStoreSummaries();

      void vscode.window.showInformationMessage(
        tr(
          `Delivered ${res.comment_count} line note(s) across ${res.file_count} file(s) to ${res.target}.`,
          `已将 ${res.comment_count} 条行级批注（涉及 ${res.file_count} 个文件）投递给 ${res.target}。`,
        ),
      );
    } catch (err) {
      void vscode.window.showErrorMessage(
        tr(`Failed to send review notes: ${String(err)}`, `发送行级批注失败：${String(err)}`),
      );
    }
  }
}
