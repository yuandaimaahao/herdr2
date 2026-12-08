import * as path from "node:path";
import * as vscode from "vscode";
import { DiffAndCheckpointCommands } from "./diffCommands";
import { Herdr2WorkspaceStore } from "./treeView";

/**
 * Handles deep-links from Herdr2 desktop app:
 * `vscode://herdr2.herdr2-vscode/open?target=t3b&turn=3&file=src/foo.rs&line=42`
 */
export class Herdr2UriHandler implements vscode.UriHandler {
  constructor(
    private readonly store: Herdr2WorkspaceStore,
    private readonly diffCmds: DiffAndCheckpointCommands,
  ) {}

  public async handleUri(uri: vscode.Uri): Promise<void> {
    const params = new URLSearchParams(uri.query);
    const rawTarget = params.get("target")?.trim();
    const target = rawTarget ? rawTarget.split("/").pop() || rawTarget : undefined;
    const turnStr = params.get("turn")?.trim();
    const turn = turnStr && Number.isFinite(Number(turnStr)) ? Number(turnStr) : undefined;
    const file = params.get("file")?.trim();
    const lineStr = params.get("line")?.trim();
    const line = lineStr && Number.isFinite(Number(lineStr)) ? Math.max(1, Number(lineStr)) : undefined;

    if (target) {
      await this.store.selectTarget(target, true);
    } else {
      await this.store.refresh();
    }

    try {
      await vscode.commands.executeCommand("herdr2.checkpointsView.focus");
    } catch {
      // ignore if view container not yet revealed
    }

    if (typeof turn === "number" && turn > 0) {
      await this.diffCmds.openTurnDiff(turn);
      return;
    }

    if (file) {
      const base = this.store.getEffectiveRepoRoot();
      const absPath = path.isAbsolute(file) ? file : path.resolve(base, file);
      const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(absPath));
      const pos = new vscode.Position((line ?? 1) - 1, 0);
      await vscode.window.showTextDocument(doc, {
        selection: new vscode.Range(pos, pos),
        preview: false,
      });
    }
  }
}
