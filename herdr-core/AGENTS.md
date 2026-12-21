# herdr2

If AGENTS.local.md exists, read it too: the maintainer's local rules.

`herdr2` (CLI command `h2`) is a persistent background daemon and
multi-agent orchestration runtime built around **native CLI agents**:
- **CLI + Skill plane**: native CLI agents run inside persistent `holder`/`pty_reg`
  terminals (`t*`). Core keeps the durable communication protocol (`h2 message`,
  `h2 task`, `h2 artifact`), Pair CLI workers, checkpoints, handoff, cron, IM,
  Core AI and Drove; Agents learn the workflow from the bundled Skills and call
  `h2` CLI commands.
- **Two views, one session**: every CLI session has a native **terminal view**
  (full TUI, keyboard, slash commands, copy/paste) and a structured
  **conversation view** (Core event stream projected into message/task/question/
  receipt/artifact cards). Both views share the same Core input queue and
  history. If the event stream is empty or cannot be parsed, the conversation
  view falls back to the transcript/raw output and offers a Terminal view jump.

2.1.0 removed ACP and MCP from the product surface. Runtime code never injects an
MCP server into agents or terminals, and `h2 mcp` returns the stable `removed`
error. Legacy ACP modules remain only for compatibility, migration and read-only
history export; do not add new ACP or MCP product paths. `h2 migration` archives
old ACP sessions read-only and cleans only Herdr2-generated MCP config entries
after explicit confirmation; third-party MCP configuration is never touched.

Read the code. This file only holds what reading won't tell you: the rules,
the traps, and the handful of decisions that look arbitrary until you know
why.

`h2 --skill` prints the manual in `crates/herdr2/src/SKILL.md`. The
installable skill is the short stub in `skills/herdr2/SKILL.md`: it says
when to use h2 and points to `h2 --skill`, so it rarely changes. Skill files
declare `skill_version` and `min_core_version`; `h2 skill status` reports
outdated or missing versions while base commands remain usable. Keep the manual
current when changing agent-facing behavior.

## Core communication and session rules

- CLI is the only agent execution path: one session, one CLI process, one
  terminal address, one durable event record.
- Core is the source of truth. Commands and events are separate; every write
  has a message/task/event ID, sender, recipient, kind, body and idempotency
  key. Conversation view state comes from `h2 message read --session <addr>
  --after <seq> --json`, never from scraping a terminal screen.
- Stable error kinds: `invalid_params`, `not_found`, `permission_denied`,
  `session_unavailable`, `stale_version`, `duplicate_request`,
  `delivery_unknown`, `task_blocked`, `verification_failed`, `merge_conflict`
  and `recovery_required`. Keep exit codes and JSON error shapes consistent
  across CLI, RPC and views.
- Pair workers are CLI workers. Bindings, dispatch, wait/reply/resume, worker
  mailbox messages and receipts all go through `h2 pair` CLI commands and the
  shared Core queue; sub-agents cannot recurse or wait on the main synchronously.
- Never trust free-text completion claims: delivery, verification, review and
  merge use structured receipts.

## Rules that aren't in the code

- Coexists cleanly alongside legacy `herdr-core` (`hc`): distinct binary (`herdr2`/`h2`),
  env vars (`H2_*`, `HERDR2_*`), config (`~/.config/herdr2`), state (`~/.local/state/herdr2`),
  and runtime sockets (`$XDG_RUNTIME_DIR/herdr2`).
- Every action reports what was observed, never what was assumed.
- One API; the CLI is one call per command. The schema is generated from one
  method table, so params and results in `api/types.rs` are also CLI args and
  the published schema. Change them and regenerate:
  `H2_UPDATE_SCHEMA=1 cargo test -p herdr2 --test m0`.
- Lean, KISS, always. Fewer lines, fewer files, fewer dependencies.
- Deciding code stays separate from IO, so it tests without processes.
- Gate per OS only where the OS really behaves differently, and keep it in
  `platform/` (`unix.rs`, `windows.rs`) behind one interface: shared code
  calls `platform::…` and has no `#[cfg]` of its own.
- Aim for source files under ~32 KB, hard cap 48 KB because read tools stop
  near 50. Split along a real seam when you next touch one that's over.

## Traps

- Tests and smokes run in isolated sessions (`H2_SESSION`) with scratch XDG
  paths under `/var/tmp`. Never touch the machine's real `herdr-core` (`hc`)
  or its running sessions. Clean up scratch data.
- `just install` replaces the installed binary and restarts core. Keeping `--keep`
  agents resumes them via ACP `session/load` (legacy compatibility path).
- A dependency change needs `just notices`; a test fails if a crate is missing
  from the notices.
- `rustfmt.toml` width 120 is the format and CI checks it: `just fmt`.
  `just lint` is fmt, clippy, and clippy for Windows from Linux. `just check`
  is lint plus the whole suite.

## Contributing & releases

You can work directly on `main`. Feature branches and pull requests are optional.
CI (`just check` + doc/schema checks) must pass before merging. Use clear
lowercase conventional commit messages (`feat:`, `fix:`, `docs:`, `chore:`).

Release notes live in the repository root `../CHANGELOG.md` using bilingual
`## vX.Y.Z (YYYY-MM-DD)` sections covering user-facing changes across Core,
Desktop App, Drove, and Skills. Follow the end-to-end release checklist in
`../skills/herdr2-release/SKILL.md` when cutting a `vX.Y.Z` tag and publishing
GitHub Releases + `ota-latest` manifests.
