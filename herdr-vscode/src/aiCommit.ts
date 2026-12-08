import * as vscode from "vscode";
import { H2Client } from "./h2Client";
import { getUiLanguage, tr } from "./i18n";
import { Herdr2WorkspaceStore } from "./treeView";

interface GitExtensionApi {
  repositories: GitRepository[];
}

interface GitRepository {
  rootUri: vscode.Uri;
  inputBox: { value: string };
}

async function resolveGitRepository(scmArg?: vscode.SourceControl): Promise<GitRepository | null> {
  const gitExt = vscode.extensions.getExtension<{ getAPI(version: 1): GitExtensionApi }>("vscode.git");
  if (!gitExt) {
    return null;
  }
  const exports = gitExt.isActive ? gitExt.exports : await gitExt.activate();
  const api = exports?.getAPI?.(1);
  if (!api || !Array.isArray(api.repositories) || api.repositories.length === 0) {
    return null;
  }

  if (scmArg?.rootUri) {
    const hit = api.repositories.find((r) => r.rootUri.fsPath === scmArg.rootUri?.fsPath);
    if (hit) {
      return hit;
    }
  }
  if (api.repositories.length === 1) {
    return api.repositories[0];
  }

  const picked = await vscode.window.showQuickPick(
    api.repositories.map((r) => ({
      label: vscode.workspace.asRelativePath(r.rootUri, false) || r.rootUri.fsPath,
      description: r.rootUri.fsPath,
      repo: r,
    })),
    {
      placeHolder: tr("Select repository to generate commit message for", "选择要生成提交说明的 Git 仓库"),
    },
  );
  return picked?.repo ?? null;
}

export async function generateCoreAiCommitMessage(
  client: H2Client,
  store: Herdr2WorkspaceStore,
  scmArg?: vscode.SourceControl,
): Promise<void> {
  const repo = await resolveGitRepository(scmArg);
  const cwd = repo?.rootUri.fsPath || store.getEffectiveRepoRoot();
  if (!cwd) {
    void vscode.window.showWarningMessage(
      tr("No Git repository found in current workspace.", "当前工作区未检测到 Git 仓库。"),
    );
    return;
  }

  try {
    const res = await vscode.window.withProgress(
      {
        location: vscode.ProgressLocation.SourceControl,
        title: tr("Herdr2 Core AI: Generating commit message…", "Herdr2 Core AI 正在生成提交说明…"),
      },
      () =>
        client.generateCommitMessage({
          cwd,
          language: getUiLanguage(),
          includeAi: true,
        }),
    );

    const msg = (res?.message || "").trim();
    if (!msg) {
      void vscode.window.showWarningMessage(
        tr("No uncommitted changes detected to summarize.", "未检测到可生成提交说明的工作区变更。"),
      );
      return;
    }

    if (repo) {
      repo.inputBox.value = msg;
      await vscode.commands.executeCommand("workbench.view.scm");
    } else {
      await vscode.env.clipboard.writeText(msg);
      void vscode.window.showInformationMessage(
        tr(`Copied commit message to clipboard: ${msg}`, `已复制生成的提交说明到剪贴板：${msg}`),
      );
    }
  } catch (err) {
    void vscode.window.showErrorMessage(
      tr(`Core AI commit message failed: ${String(err)}`, `Core AI 生成提交说明失败：${String(err)}`),
    );
  }
}
