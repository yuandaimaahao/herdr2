# Herdr2

[简体中文](./README.md) | **English** · 🌐 **Website: [herdr2.work](https://herdr2.work)** · 📦 [GitHub Releases](https://github.com/yuandaimaahao/herdr2/releases/latest) · 📖 [User Guide (中文)](./docs/user-guide/README.md) · 📄 [Apache-2.0](./herdr-core/LICENSE)

**A Dual-Plane Workbench and Multi-Agent Orchestration Runtime for AI-Assisted Software Engineering**

Traditional terminal multiplexers (like tmux) keep shells alive, but trap AI coding conversations, code diffs, and permission approvals inside raw ANSI streams. Mainstream IDEs and desktop AI apps look friendly and persist chat history across restarts, yet still bind live local terminals and in-flight agents to the window lifecycle—closing or updating the window interrupts active processes, and you cannot seamlessly inspect or steer them from CLI, SSH, or mobile IM.

**Herdr2** cleanly decouples a GPU-accelerated native desktop app (`herdr2`, built on GPUI + `libghostty-vt`) from a persistent background daemon (`h2`). In one window, you get the **100% native CLI Agent TUI experience** (Claude Code, Codex, Antigravity, ZCode, etc.), **headless structured ACP agents**, **1-to-1 `/pair` master/sub-agent collaboration**, a **global Core AI hub with in-place Prompt Polish & Contextual Prompt Prediction**, and **Drove multi-agent DAG orchestration** driven by a single `/drove` command. Close the window, hot-update the UI, or drop SSH—every terminal and agent keeps running uninterrupted in the background.

![Herdr2 Workspace Overview](./docs/user-guide/images/02-workspace-overview.png)

---

## Core Capabilities

### 1. Native CLI Experience + Headless ACP Dual-Plane Runtime + `/pair` Sub-Agent Mode

![Herdr2 Dual-Plane Architecture](./docs/user-guide/images/diagram-dual-plane-architecture.svg)

- **Native CLI Agent Plane (`t1, t2...`)**: Powered by `libghostty-vt` GPU rendering, **preserving 100% of Claude Code / Codex / Antigravity (`agy`) / Grok / ZCode / TRAE CLI's native TUI, slash commands, and keybindings**—while layering automatic sidebar status tracking (`working` / `blocked` / `done` / `idle`) and **5+1 right-side workspace panels (`Files` · `Changes` · `Checkpoints` · `Sessions` · `Tasks` + `Side Chat`)** around it.
- **Headless ACP Agent Plane (`a1, a2...`)**: Pure stdio NDJSON over ACP v1 (zero PTY / zero `TERM*` pollution), with **14 built-in agent presets** (`claude`, `codex`, `agy`, `grok`, `opencode`, `copilot`, `kimi`, `qwen`, `pi`, `hermes`, `dsh`, `glm`, `zcode`, `trae`), managed ACP adapter installation/updates (`h2 adapter`), and a Warm Standby Pool (`WarmPool`) for slow-starting adapters; features a serialized Inbox, `--steer` live preemption, 4 permission modes, interactive question cards (`h2 answer`), live model/reasoning-effort switching, and a **11-tool built-in MCP server (`h2 mcp`)** for parent-child agent trees.
- **Pair Mode (`1v1` Master/Sub-Agent Collaboration, `/pair` / `h2 pair` / `+ Pair` pane bar button)**: Bind any main CLI (`claude`, `codex`, `antigravity`, `zcode`, `dsh-tui`) or ACP session to a dedicated headless ACP sub-agent (`a*`, nested under main in the left `Agents` sidebar). Your main agent stays focused on architecture and diff review while delegating implementation and test-fix loops (`dispatch`)—with automatic pre/post hidden Git Ref checkpoints, independent `--verify <cmd>` gates, a **2-round rework circuit breaker**, surgical `rollback`, idle hibernation (`1800s`), and sub-agent token/USD tracking.
- **Unified GUI & CLI Control**: Every desktop action (108 window commands) maps to standard `herdr2 do` / `h2` RPC calls (130 OpenRPC methods). Outside the desktop window, `h2 ls / read / attach / send / approve / answer` operates directly on the exact same live sessions.

<table>
  <tr>
    <td width="50%">
      <img src="./docs/user-guide/images/01-cli-agent-dev.png" alt="Native Claude Code CLI with Live Git Changes Panel" />
      <p align="center"><b>Native CLI Agent Workflow</b>: Authentic terminal TUI + automatic sidebar tracking + live Git Diff panel</p>
    </td>
    <td width="50%">
      <img src="./docs/user-guide/images/01-acp-agent-chat.png" alt="Headless Claude ACP Structured Chat View" />
      <p align="center"><b>Headless ACP Structured Chat</b>: Clean Markdown + fork from any turn + live model &amp; permission switcher</p>
    </td>
  </tr>
</table>

### 2. Global Core AI Hub: In-Place "Prompt Polish" & "Contextual Prompt Prediction"

> [!IMPORTANT]
> **Core AI is the nerve center of Herdr2—strongly recommended to configure during the first-launch Welcome wizard!**
> Works with **DeepSeek Official API** (recommended: `https://api.deepseek.com/v1` + `deepseek-chat`), any OpenAI-compatible gateway, or fully local **Ollama / vLLM**. API keys are stored separately in `ai.key` (`0600`), with automatic secret redaction before outbound calls.

- **✨ AI Prompt Polish (`Ctrl+Alt+P` / macOS `Cmd+Alt+P`)**: Reads live session context (working directory, recent turns, tool outputs, and CLI terminal tail) to rewrite rough spoken notes into structured, unambiguous engineering prompts—working **not only in ACP chat and Flash Notes, but directly in-place inside native CLI terminal input boxes** (supporting multi-line drafts, edit-conflict protection, instant undo via **`Ctrl+Alt+U`** / `Cmd+Alt+U`, and automatic global hotkey conflict fallback).
- **Contextual Prompt Prediction (`Ctrl+Alt+G` / macOS `Cmd+Alt+G` / Pane Bar `Predict`)**: Suggests **Next prompts** when the input is empty and **Completes drafts** when typing. Renders inline ghost text inside ACP chat (`Tab` to accept, `Esc` to dismiss) and opens a zero-key-leakage `Prompt Predictions` popup over CLI PTY panes (`↑`/`↓` or `1`–`3`, `Tab`/`Enter` inserts into the CLI input box without auto-sending, `R` refreshes).
- **Low-Latency Intelligence Everywhere**: Powers **AI-first `blocked` vs `done` terminal state arbitration (with `BlockedHold`)**, one-click **AI Commit Message generation**, **AI schedule optimization for Tasks**, **smart Handoff recommendations & summaries**, **semantic agent titles**, **Catch-up briefings (`agent.briefing`)**, **checkpoint failure bisecting**, and **one-click Drove role auto-setup**.

### 3. Context Flow, Zero-Pollution Git Checkpoints & 5+1 Workspace Panels

- **Four Context-Transfer Modes + Merge Back**:
  - **Handoff**: Distills recent progress and workspace changes into a compact handoff bundle for any other agent or model;
  - **Fork**: Branches off from the current or any historical turn, optionally creating an isolated **Git Worktree**;
  - **Side-chat**: Opens a read-only side panel to ask questions without polluting the main session;
  - **Send Context**: Delivers recent context directly into **another already-running live CLI or ACP agent** (even across workspaces) without spawning a new session;
  - Findings from Forks and Side-chats can be cleanly **Merged Back** into the parent session.
- **Hidden Git Ref Checkpoints**: Stored under `refs/herdr2/...` with **zero temporary commits and zero Git history pollution**—giving you pure per-turn diffs, dual conversation + workspace rollback (`h2 checkpoint rollback --to <turn> --confirm`), and natural-language `h2 checkpoint bisect`.
- **Right-Side 5+1 Panels & Flash Notes**:
  - **Files**: `gpui-kit` syntax-highlighted editor with inline expanded review annotation cards & gutter markers (`agent.send_review`), file tree create/rename/delete actions, **side-by-side Markdown split view with bidirectional vertical scroll sync**, and math + **interactive Mermaid diagrams** (zoom, preview/source toggle, horizontal scroll & drag-to-pan—also available inside ACP & structured CLI `Peek` via `Ctrl+Shift+M`).
  - **Changes**: Live workspace Git Diff, AI Commit Message generator, and **full paginated Git Log history** with untruncated multi-line commit messages and upward drag-resize.
  - **Sessions**: Aggregates historical workspace sessions across all installed CLI agents (`h2 session ls`), with structured transcript preview and one-click resume in the current or a new pane.
  - **Tasks (`h2 cron` / `h2_cron` MCP)**: Manual tasks plus natural-language (`'every monday 9am'`, `'每天早上9点'`) and 5-field cron schedules for ACP & CLI agents, with `#1` task numbers, AI schedule optimization, auto-closing idle spawned sessions, and a run history recycle bin. **Flash Notes** also support **Flash Note Groups**, a recycle bin, and **one-click conversion into manual Tasks**.

### 4. Drove Multi-Agent DAG Orchestration: Plan First, Then `/drove`

No hand-authored `plan.yaml` or memorizing orchestration flags. After a 30-second one-click team setup in **Settings → Drove** (**Refresh Agents** + **AI Auto-Configure**):
1. **Plan with your main agent first**, aligning on module boundaries and verification commands;
2. Send **`/drove`**—your main agent becomes the Coordinator, turns the plan into a dependency-aware DAG, and dispatches specialized headless ACP sub-agents (`coder` / `tester` / `writer` / `illustrator` / `reviewer` / `researcher`);
3. Need follow-up work mid-run or after completion? Send **`/drove-add`** to hot-append tasks reusing warm idle workers.

Backed by battle-tested guardrails: **minimal 3-tool `drove-worker` MCP**, **`forkFrom` warm context fork**, **in-place 429 model failover (`h2 drove route --in-place`)**, **two-layer pre-tool role scope guard + OS-level role sandboxing** (Linux `bwrap` / macOS `sandbox-exec` / Windows Restricted Token), **`#ref` pointer-first context & `#contract` board**, **Git Worktree preflight & merge isolation**, **`static | breaker | hybrid` adversarial review with a 3-stage Review Circuit-Breaker**, and a grounded **`RunBriefing` narrator**.

Includes the built-in **7-Tab Drove Web Workbench** (`http://127.0.0.1:7799`, try `?mock=1` for instant interactive demo data): **DAG Graph** · **Coordinator** · **Tasks** · **Workers** · **Reviews** · **Daemon Control Plane** · **Roles Matrix**.

![Drove Web Live DAG Orchestration Canvas](./docs/user-guide/images/15-drove-web-dag.png)

### 5. Multi-Machine Federation, Feishu / IM Bots, Hot-Reload UI & Unified Updates

- **Feishu / Lark & IM Bots Bridge (`Settings → IM Bots` / `h2 im`)**: Scan a QR code for 1-click Feishu app creation (`h2 im login`) over official Feishu WS long connections (**zero public IP or webhook tunnel required**)—complete with Card 2.0 interactive permission approvals & question cards, streaming replies, inline image decoding, first-sender auto-allowlist, and `/sessions`, `/use`, `@a1 <msg>`, `/new`, `/diff`, `/stop` commands from your phone (Core `h2 im` also supports `feishu`, `wechat`, `qq`, and `telegram`).
- **SSH Multi-Machine Federation**: Manage local, WSL, and remote Linux/macOS servers inside one window; `Ctrl+V` automatically syncs pasted screenshots to remote terminals, and Drove Web aggregates remote `<machine>/<run_id>` runs over SSE.
- **Everything in the UI Is a Hot-Reloadable Local File**: Ships with `Herdr2`, `Terminals`, and `Herdr 98` layouts, 29 JS Mods, and 3 Frame screens; edits to `layouts/*.json`, `mods/*`, `keys.json`, and `themes/*.json` reload live without interrupting terminals (unoverridable escape hatch: `Ctrl+Alt+Shift+Esc`).
- **Unified Local + SSH Updates & Zero-Conflict Coexistence**: One-click parallel local + remote SSH upgrades (`h2 update` / top-right Update / **AI Update**) with automatic `h2 skill sync` and ~200ms zero-restart UI bundle hot updates; isolated binaries (`h2` / `herdr2`) and config paths coexist cleanly alongside upstream `hc` / `herdr-app`.

---

## Quick Installation

Visit **[herdr2.work](https://herdr2.work)** or get up and running in under a minute:

### Option A (Recommended): One-Stop Install via Your AI Coding Assistant

Send this prompt to your AI agent (Antigravity, Claude Code, Codex, Grok, OpenCode, TRAE CLI, ZCode, etc.) to run the bundled [`herdr2-install` Skill](./skills/herdr2-install/SKILL.md):

```text
Please read https://raw.githubusercontent.com/yuandaimaahao/herdr2/main/skills/herdr2-install/SKILL.md and follow the steps to install and configure Herdr2 on this machine.
```

### Option B: Manual Platform Installers

| Platform | Command / Installer |
| --- | --- |
| **macOS (Apple Silicon & Intel)** | `curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.sh \| sh` (or `macos-aarch64` / `macos-x86_64` `.dmg` from [Releases](https://github.com/yuandaimaahao/herdr2/releases/latest)) |
| **Linux (Debian / Ubuntu)** | Download `herdr2_<ver>_amd64.deb` from [Releases](https://github.com/yuandaimaahao/herdr2/releases/latest) and run `sudo apt-get install -y ./herdr2_<ver>_amd64.deb` |
| **Linux (Any Distro / No sudo)** | `curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.sh \| sh` |
| **Headless Linux Server / Inside WSL** | `curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/core-install.sh \| sh` (`h2` daemon & CLI only) |
| **Windows (x64)** | In PowerShell: `irm https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.ps1 \| iex` (installs App into `%LOCALAPPDATA%\Programs\herdr2` and `h2` into `%LOCALAPPDATA%\Programs\h2`, no admin rights needed) |

Verify your installation and inject the **5 bundled companion skills** (`herdr2`, `drove`, `drove-add`, `drove-setup`, `pair`—automatically kept up to date on future `h2 update` / OTA upgrades via `h2 skill sync`):

```bash
h2 --version && herdr2 --version
h2 server start && h2 server status
h2 skill install --all
```

Launch `Herdr2` and **complete the Global Core AI setup in the Welcome wizard** to unlock Prompt Polish, Contextual Prediction, and the full intelligent workflow!

---

## Documentation

### User Guide (Recommended Starting Point)

The full illustrated handbook (currently in Chinese, verified in an isolated QA sandbox with 20+ real screenshots and diagrams) lives at **[docs/user-guide/README.md](./docs/user-guide/README.md)**:

1. **[01. Installation, Quick Start & UI Tour](./docs/user-guide/01-getting-started.md)** — Multi-platform install, dual-plane architecture, essential Core AI welcome wizard, annotated 5 UI zones, live Claude Code CLI + Prompt Polish/Prediction + ACP walkthrough
2. **[02. Workspaces, Terminals & Engineering Panels](./docs/user-guide/02-workspaces-and-terminals.md)** — Spaces/Tabs/Panes, shortcut cheat sheet, Ghostty PTY + `h2`, 5 right-side panels (`Files` with Markdown split & Mermaid, `Changes` with Git Log, `Checkpoints`, `Sessions`, `Tasks`) & Flash Note Groups
3. **[03. Headless ACP Agents, Permissions & Pair Mode](./docs/user-guide/03-headless-acp-agents.md)** — 14 presets & managed adapters, structured chat & question cards, serialized Inbox & `--steer`, 4-level permissions, **`/pair` 1-to-1 sub-agent mode**, 11-tool built-in MCP
4. **[04. Global Core AI, Polish & Prediction, Handoff & Checkpoints](./docs/user-guide/04-handoff-checkpoints-and-ai.md)** — **Essential Core AI hub**, **AI Prompt Polish (`Ctrl+Alt+P`) & Contextual Prediction (`Ctrl+Alt+G`)**, Handoff / Fork / Side-chat / Send Context, hidden Git Ref checkpoints
5. **[05. Drove Multi-Agent DAG Orchestration](./docs/user-guide/05-drove-orchestration.md)** — One-click role setup, **Plan → `/drove` → `/drove-add` workflow**, `static | breaker | hybrid` review & Circuit-Breaker, full tour of all 7 Drove Web workbench tabs
6. **[06. Remote Hosts, Feishu IM Bots, Customization & Automated QA](./docs/user-guide/06-remote-customization-and-qa.md)** — SSH multi-machine federation & unified updates, **1-click Feishu/Lark QR bridge**, 3 layouts & 29 hot-reloading Mods, `herdr2 do / shot` automation & isolated sandbox QA

### Architecture & References

- [Herdr2 Architecture & Principles](./docs/herdr2-architecture-and-principles.md) · [Usage & Coexistence Guide](./docs/herdr2-usage-guide.md) · [Drove Architecture](./docs/drove-architecture.md)
- [Core Runtime](./herdr-core/README.md) · [Desktop App](./herdr-app/README.md) · [Drove Web](./drove-web/README.md) · [Living QA Catalog (20 features / 98 cases)](./qa/CATALOG.md)

---

## Repository Structure

```text
herdr2/
├── herdr-core/       # Rust background daemon & CLI (h2 / herdr2-core): ACP, Pair, Cron, IM, Checkpoints, Core AI, Drove engine
├── herdr-app/        # GPUI + libghostty-vt native desktop app, hot-reloading Layouts / 29 Mods / 3 Frame screens & OTA updater
├── drove-web/        # 7-tab Drove visual orchestration workbench frontend (Vite + TypeScript)
├── skills/           # Bundled Agent Skills (herdr2-install / drove / drove-add / drove-setup / pair / herdr2-qa / herdr2-release)
├── docs/             # User Guide (docs/user-guide/) and architecture documentation
├── qa/               # Living feature inventory (features.yaml), tiered cases, and generated CATALOG.md (20 features / 98 cases)
└── scripts/          # Local dev hot-sync (dev.sh / dev.ps1), release packaging, and isolated sandbox QA runner (scripts/qa/)
```

---

## Building from Source & Development

Prerequisites: Rust (workspace edition 2024), Zig (for building `ghostty-sys` in `herdr-app`), [just](https://github.com/casey/just), and Node.js / [Bun](https://bun.sh).

```bash
# 1. Build background daemon & CLI (herdr-core)
cd herdr-core && cargo build --locked -p herdr2

# 2. Build Drove Web static assets
cd ../drove-web && npm install && npm run build

# 3. Build native desktop app (herdr-app)
cd ../herdr-app && cargo build --locked
```

The root [justfile](./justfile) provides incremental dev, hot-reload, and zero-pollution sandbox QA commands:

```bash
just dev-ui                     # Zero-compile hot-reload for JS Mods / Layouts / Themes
just dev-web                    # Live watch build for Drove Web
just dev-core                   # Incremental build of herdr-core with zero-downtime h2 server restart
just dev-app                    # Incremental build of herdr-app & window relaunch (terminals stay alive)
just hot-sync all               # One-command WSL + Windows hot-sync build & deploy
just test                       # Full test suite across scripts, herdr-core, and herdr-app
just qa-drift                   # Verify 0-drift sync between code contracts and QA catalog
just qa-run --tier L0,L1,L2,L3  # Run tiered automated QA regression & screenshots in an isolated sandbox
```

---

## Acknowledgments

Herdr2 stands on the shoulders of giants. Heartfelt thanks to the following open-source projects and communities:

### Special Thanks: Upstream **Herdr**

Deep gratitude to the author and contributors of the original **Herdr** project ([`herdrdev/herdr-app`](https://github.com/herdrdev/herdr-app) & [`herdrdev/herdr-core`](https://github.com/herdrdev/herdr-core))!

Herdr laid an extraordinarily clean and solid foundation for Herdr2, including:
- The **decoupled desktop UI + persistent core daemon** architecture—so closing a window never interrupts your work;
- The **GPUI + `libghostty-vt`** native cross-platform terminal experience and **Space / Tab / Pane** workspace model;
- The **"everything in the UI is a hot-reloadable local file"** customization philosophy (Layouts, Mods, Keys, Themes) and clean **SSH multi-machine federation**.

Herdr2 builds upon this foundation to explore headless ACP v1 agents, `/pair` 1-to-1 master/sub-agent collaboration, inline permission & interactive question arbitration, a global Core AI hub (in-place Prompt Polish & Contextual Prompt Prediction), cross-model context flows (Handoff / Fork / Side-chat / Send Context), hidden Git Ref checkpoints, scheduled Tasks & Feishu IM mobile bridging, native Drove multi-agent DAG orchestration, and a 7-tab live observability Web workbench—while deliberately keeping all binaries, config paths, and runtime sessions isolated from upstream Herdr so both can coexist seamlessly. If you enjoy Herdr2's native desktop and terminal design, please check out and support the original **[Herdr](https://github.com/herdrdev/herdr-app)** project!

### Other Key Open-Source Projects

- **[GPUI](https://www.gpui.rs/)** & **[gpui-kit](https://gpui-kit.com/)** — High-performance Rust GPU UI framework and scriptable shell
- **[Ghostty](https://ghostty.org/)** (`libghostty-vt`) — Fast, modern, spec-compliant terminal emulation core
- **[Agent Client Protocol (ACP)](https://agentclientprotocol.com/)** — Open protocol for structured coding-agent communication

---

## License

Licensed under the [Apache-2.0](./herdr-core/LICENSE) License.
