# herdr2 (`h2`)

`herdr2` (`h2`) is the persistent **dual-plane background daemon and CLI** for AI-assisted software engineering: it hosts both **headless ACP (Agent Client Protocol) JSON-RPC 2.0 over stdio sub-agents (`a*`)** and **persistent `holder`-backed PTY workspace terminals (`t*`)**, along with hidden Git Ref Checkpoints, shared Core AI, 1-to-1 Pair Mode, scheduled/manual Tasks (`cron`), native IM Bridge (`im`), and Drove multi-agent DAG orchestration.

Headless ACP agents (`a*`) receive no PTY, no terminal window, and no terminal identity environment variables (`TERM`, `COLORTERM`, `TERM_PROGRAM` are omitted). Client capabilities advertise `fs: { readTextFile: false, writeTextFile: false }` and `terminal: false` (plus form `elicitation` outside Drove workers) so child agents execute file/tool operations internally under their own policy and OS sandbox, while interactive workspace terminals (`t*`) stay alive across desktop restarts and SSH disconnects.

## Quick start

```sh
h2 run --bg --name lead --agent claude --prompt "Inspect README.md and summarize"
h2 ls
h2 wait lead
h2 read lead --last
```

Without `--bg`, `h2 run` waits for the first ACP turn to settle (default 180s check-in, exit 124 if still running while leaving the agent live).

Built-in `--agent` presets (15 total): `agy`, `claude`, `codex`, `opencode`, `copilot`, `grok`, `dsh`, `kimi`, `qwen`, `pi`, `hermes`, `glm`, `zcode`, `trae`, `qodercn`, custom `[agents]` tables in `~/.config/herdr2/config.toml`, or explicit command lines (`h2 run --agent "python3 my_acp.py"`).

Interactive workspace PTY terminals (`t*`) and plain non-agent commands:

```sh
h2 attach t1
h2 keys t1 enter
h2 exec cargo test
```

## Permissions & elicitation (`approve-reads` default)

By default (`default_permissions = "approve-reads"`), read-only ACP tool requests (`read`, `search`, `think`, `fetch`, `list`, `glob`, `grep`) are auto-approved. Mutating/execution permission prompts (`pending_permission`) and structured ACP elicitation questions (`pending_question`) pause the agent in state `blocked`:

```sh
h2 get lead
h2 approve lead
h2 deny lead
h2 answer lead --answer "Proceed with option 1"
```

Other permission modes (`--permissions` or config `default_permissions`): `approve-all`, `approve-reads`, `deny-all`, `ask`.

## Inbox & steering

Prompts sent to a working agent enqueue serially into its per-agent inbox:

```sh
h2 send lead "Also inspect src/mcp.rs"
h2 send lead --steer "Abort current work and summarize now"
h2 interrupt lead
```

`--steer` sends `session/cancel` to abort the running ACP turn cleanly and promotes the steered message ahead of queued inbox items.

## Built-in MCP (`h2 mcp`)

By default (`inject_mcp = true`, disable per-run with `--no-mcp`), `herdr2` injects its built-in stdio MCP server (`h2 mcp`) into ACP `session/new` and `session/load` `mcpServers` with `$H2_AGENT_ID` and `$H2_AGENT_SOCKET` set:

- Default profile (`h2 mcp`, 11 tools): `h2_run`, `h2_send`, `h2_wait`, `h2_read`, `h2_handoff`, `h2_ls`, `h2_approve`, `h2_deny`, `h2_answer`, `h2_cron`, and `h2_pair`.
- Drove worker profile (`h2 mcp --profile drove-worker`, 3 tools): `drove_finish`, `drove_ask`, and `drove_context`.

## Core subsystems

```sh
# 1-to-1 Pair Mode (eager ACP sub-agent binding, checkpoints, worker-reported checks)
h2 pair bind --agent codex
h2 pair dispatch "Add parser unit tests" --verify "cargo test"

# Scheduled & manual Tasks (ACP or CLI targets, archived Markdown outputs)
h2 cron create "every weekday at 9am" "Summarize failing CI checks" --agent claude
h2 cron run 1

# Drove role-based multi-agent DAG orchestration & 7-tab Web UI
h2 drove status
h2 drove web

# Zero-pollution hidden Git Ref Checkpoints & cross-provider Context Handoff
h2 checkpoint ls lead
h2 checkpoint rollback lead --to 2
h2 handoff lead --kind fork --worktree --preset codex --prompt "Explore alternative design"

# Workspace CLI session history, managed ACP adapters, and companion skills
h2 session ls t1
h2 adapter status --refresh
h2 skill install --all

# Shared Core AI (prompt polish, contextual prompt prediction, briefings) & IM Bridge
h2 ai status
h2 ai polish-prompt "fix login timeout race"
h2 im status
```

## Templates, remote machines, and reference docs

- [Templates](docs/templates.md): reusable agent specs in `~/.config/herdr2/templates/<name>.md`.
- [Machines](docs/machines.md): orchestrate agents, `exec`, and `file` across SSH or `--via` targets (`box/a3`).
- [Security](docs/security.md): isolated Unix socket / named pipe endpoints, OS sandboxes, sessions (`H2_SESSION`), and state layout.
- [Commands](docs/commands.md): generated CLI help reference.
- [API](schema/README.md): JSON-RPC 2.0 / OpenRPC protocol (`h2 schema`), events, documents, and `h2 connect`.

Give an agent `h2 --skill` to teach it the full orchestration workflow in one read.

## Side-by-side coexistence with `herdr-core` (`hc`)

`herdr2` (`h2`) uses distinct binary/package names (`herdr2`, `h2`), environment variables (`H2_SESSION`, `H2_SOCKET`, `H2_AGENT_ID`, `H2_AGENT_SOCKET`), config/state directories (`~/.config/herdr2/`, `~/.local/state/herdr2/`), and runtime sockets (`$XDG_RUNTIME_DIR/herdr2/`). It runs alongside an active `herdr-core` (`hc`) daemon without conflict.

## Build and test from source

```sh
cargo build --locked -p herdr2
cargo test --locked
```

License: [Apache-2.0](LICENSE). Run `h2 --licenses` for bundled third-party license notices.
