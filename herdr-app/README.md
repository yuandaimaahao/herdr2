# Herdr2 Desktop App (`herdr2`)

Herdr2 (`herdr2`) is the native GPU-accelerated desktop workbench for AI-assisted software engineering, built with GPUI and `libghostty-vt` on top of the persistent [`herdr2-core` (`h2`)](../herdr-core/README.md) daemon.

Website: [https://herdr2.work](https://herdr2.work) · GitHub: [https://github.com/yuandaimaahao/herdr2](https://github.com/yuandaimaahao/herdr2) · Releases: [GitHub Releases](https://github.com/yuandaimaahao/herdr2/releases/latest)

Closing the window, hot-reloading UI mods, or applying a ~200ms live UI OTA update never interrupts your running terminals or coding agents — everything stays alive in `h2` core across local workspaces and SSH machines.

## Install

### Linux and macOS

```sh
curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.sh | sh
```

- **macOS (Apple Silicon):** installs `~/Applications/Herdr2.app` (embedding a signed `Contents/Helpers/h2` runtime) and links `herdr2` into `~/.local/bin`. You can also download the `.dmg` installer directly from [GitHub Releases](https://github.com/yuandaimaahao/herdr2/releases/latest). Intel Mac users can [build from source](#build-from-source).
- **Linux (x86-64 and ARM64):** requires a desktop session and a working Vulkan driver. Installs the app bundle into `~/.local/share/herdr2`, adds `herdr2` (and `herdr2-core` / `h2` if missing) to `~/.local/bin`, and registers desktop launcher icons. Debian/Ubuntu `.deb` packages are also available on [GitHub Releases](https://github.com/yuandaimaahao/herdr2/releases/latest).

### Windows (x64)

Run in PowerShell on Windows 10 1803 or newer (with `curl.exe` and `tar.exe` available), or run `Herdr2-Setup-<ver>-windows-x86_64.exe` from [GitHub Releases](https://github.com/yuandaimaahao/herdr2/releases/latest):

```powershell
irm https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.ps1 | iex
```

Herdr2 adds a Start menu shortcut, installs the desktop executable into `%LOCALAPPDATA%\Programs\herdr2` (`herdr2.exe`), and installs the `h2` core daemon/CLI into `%LOCALAPPDATA%\Programs\h2` (`h2.exe` + `herdr2-core.exe`) on your user `PATH` without requiring administrator rights.

Read the [shell installer](distribution/install.sh) or [PowerShell installer](distribution/install.ps1) if you want to inspect what runs.

## Highlights

### Dual-plane terminals & structured ACP sessions

- **Native Ghostty GPU terminals (`t1`, `t2`, ...):** full TUI fidelity, Kitty keyboard/graphics support, and automatic status tracking (`Working`, `Blocked`, `Done`, `Idle`) for native CLI coding agents (`claude`, `codex`, `agy`, `grok`, `opencode`, `kimi`, `qwen`, `pi`, `hermes`, `zcode`, `trae`, ...). Switch any CLI terminal pane between its raw terminal grid and structured conversation `peek` view (`terminal.view`).
- **Headless ACP sessions (`a1`, `a2`, ...):** pure stdio NDJSON sessions with zero PTY overhead, serial prompt inboxes, `--steer` turn preemption, four permission policies (`approve-reads`, `ask`, `approve-all`, `deny-all`), interactive form elicitations, live model/effort switching, and child sub-agent peeks.
- **Spaces, tabs, and splits:** organize local and remote SSH repositories into **spaces**, **tabs**, and draggable **panes**. Ctrl-click (Cmd-click on macOS) a live `t7` or `vps/a3` address to peek at it immediately.

### Core AI, Prompt Polish, Prediction & Pair Mode

- **Core AI Prompt Polish (`Ctrl+Alt+P` / `Cmd+Alt+P`):** turns rough notes into structured engineering instructions using workspace and recent turn context — both in ACP chat / Flash Notes and **directly in-place inside live CLI terminal input boxes** (undo instantly with `Ctrl+Alt+U` / `Cmd+Alt+U`).
- **Contextual Prompt Prediction (`Ctrl+Alt+G` / `Cmd+Alt+G`):** suggests next-step follow-up prompts or inline draft completions from recent conversation state (`prompt.predict`).
- **1-to-1 Pair Mode (`+ Pair`):** bind a dedicated headless ACP sub-agent to any main CLI or ACP session right from the pane header, with automatic hidden Git Ref checkpoints, worker-reported checks, diff review, direct integration after takeover, and one-click rollback.
- **Context Handoff, Fork, Side-chat & Merge Back:** transfer or fork context across providers (optionally inside an isolated Git worktree), open a non-intrusive `side-chat`, or forward context to another live session (`agent.handoff`).

### Workspace panels, layouts, mods & settings

- **Right-side workspace stack:** toggle per-space **Files** (tree, syntax-highlighted viewer/editor, external file jump), **Changes** (live working-tree Git diffs, commit history graph, line-level review comments via `agent.send_review`, AI commit messages), **Checkpoints** (zero-pollution `refs/herdr2/...` snapshots & dual rollback), **Sessions** (historical workspace CLI sessions & one-click resume), and **Tasks** (`h2 cron` scheduled and manual jobs), plus **Side-chat**.
- **3 shipped layouts & 29 hot-reloadable JS Mods:** switch between **Herdr2** (`main`), **Terminals** (`terminals`), and **Herdr 98** (`win98`) with `Ctrl+Shift+L`. Every panel, menu, dialog, and toolbar is powered by 29 built-in JavaScript mods in `~/.config/herdr2-app` (`HERDR2_APP_HOME` overrides) that hot-reload on save without restarting terminals (`Ctrl+Alt+Shift+Esc` resets broken layout/key edits).
- **10 Settings tabs:** **Look**, **Shortcuts**, **Machines**, **AI**, **Agents & ACP**, **Drove**, **IM Bots**, **Skills**, and **Alerts**, plus **Updates**.

[Layouts and mods](docs/mods.md) · [Shared labels](docs/labels.md) · [Commands](docs/commands.md)

## Updates and privacy

- **Live UI OTA hot updates (~200ms) & background app/core updates:** installed releases check GitHub Releases `ota-latest` manifests (or your custom `releases_url` / `HERDR2_RELEASES_URL`), verify SHA-256 checksums, hot-apply pure UI/mod updates in ~200ms without restarting the window (`ui_hot_update`: `"prompt"`, `"auto"`, or `"off"`), and stage full app/core binary updates while keeping every terminal running in `h2`. Source builds do not auto-update unless configured.
- **Zero telemetry:** upstream usage telemetry, `Settings → Privacy`, and background telemetry/feedback endpoints have been completely removed in Herdr2. No usage data is sent to external servers.
- Mods are trusted local JavaScript, not sandboxed browser extensions. Read [security and privacy](docs/security.md) before installing third-party mods.

## Drive the window from agents & CLI

```sh
herdr2 --skill
```

Use `h2` (`h2 --skill`) to spawn, message, and wait on headless ACP agents and background tasks; use `herdr2` to inspect or drive the open desktop window:

```sh
herdr2 ls
herdr2 status
herdr2 commands
herdr2 do space.new --name api --folder /path/to/api --argv '["claude"]'
herdr2 do pane.split --direction right
herdr2 check ~/.config/herdr2-app/mods/my-panel
herdr2 shot /tmp/window.png
```

`herdr2 ls` and `herdr2 status` inspect the running window; `herdr2 commands` works even without an open window. See the [command reference](docs/commands.md) for every action and argument.

## Build from source

Clone the monorepo and build with Rust (workspace edition 2024), Zig 0.16.0, [just](https://github.com/casey/just), and [Bun](https://bun.sh):

```sh
git clone https://github.com/yuandaimaahao/herdr2.git
cd herdr2/herdr-app
just build
just test
just install
```

Documentation checks use Bun: `just docs-check` validates generated command docs and CLI examples; `just docs-generate` refreshes `docs/commands.md`.

To compare rendering workloads across builds:

```sh
python scripts/bench.py --bin <app executable> --set spinners --seconds 20
```

The benchmark runner uses an isolated core session (`h2` / `herdr2-core`) and prints an artifact directory with frame and CPU metrics before cleaning up its private window and session. Benchmark unit tests: `python -m unittest discover -s scripts -p test_bench.py`.
