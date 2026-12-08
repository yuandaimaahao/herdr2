# Herdr2 Companion for VS Code (`herdr2-vscode`)

VS Code companion extension for **Herdr2**, running natively across **Local**, **Remote-WSL**, and **Remote-SSH** workspaces (`"extensionKind": ["workspace"]`).

## Features

1. **Zero-Pollution Checkpoints Timeline (`refs/herdr2/...`)**
   - Real-time turn-by-turn snapshot timeline (`T0 -> T1 -> T2…`) synchronized over `h2 connect` (`events.subscribe`).
   - Displays manual bookmarks, original prompts, Core AI semantic milestone labels (`[AI]`), session turn mappings (`#N`), and `+added / -deleted` stats.
   - One-click **Quick `+ Snap`** and **Bookmark `+ Snap`** (`checkpoint.capture`).

2. **Full-File Pure Authored Diffs & Range Comparison**
   - Uses VS Code's native Multi-Diff Editor (`vscode.changes`) and Diff Editor (`vscode.diff`) backed by `herdr2-ckpt:` virtual Git blob provider — syntax-highlighted, collapsible, Unified/Split switchable, and untruncated.
   - Compare any single turn (`Tn-1 → Tn`), arbitrary turn ranges (`--from` / `--to`), or compare a historical turn directly against editable live working-tree files.

3. **3-Tier Isolation Safety Guard & Dual-Track Rollback**
   - Respects Herdr2 `WorkspaceIsolation` (`isolated_worktree`, `exclusive_confirm`, `shared_blocked`).
   - Restore **Files & Session** together, **Session Memory Only (`--no-files`)**, or surgically **restore a single file** from any checkpoint turn.
   - Inspect and surgically roll back **Pair Mode sub-agent dispatches** (`pair.diff` / `pair.rollback`).

4. **Natural-Language Bug Bisect (`checkpoint.bisect`)**
   - Describe a regression or failing test to locate the suspect turn (`T_suspect`) and recommended safe rollback anchor (`T_safe`) with Core AI.

5. **Line-Level Review Notes → Herdr2 Agent & Core AI Commit Messages**
   - Add inline line or range review notes on **both** checkpoint diffs (`source: "checkpoints"`) and uncommitted workspace files / Git SCM diffs (`source: "changes"`), choose `Queue` or `Steer`, and deliver structured feedback straight to any live ACP/CLI Agent (`agent.review`).
   - Click the `$(sparkle)` button in VS Code's Source Control title bar to generate a commit message via Herdr2 Core AI (`ai.commit_message`).

6. **Direct Jump from Herdr2 Desktop Workspace**
   - In Herdr2 desktop app, click the topbar `</>` button or right-click any Space / File and choose **Open in VS Code** (`space.open_vscode` / `files.open_vscode`); supports deep-linking `vscode://herdr2.herdr2-vscode/open?target=<addr>&turn=<n>`.

## Build & Package

```bash
cd herdr-vscode
npm install
npm run compile
npm test
npm run package
```
