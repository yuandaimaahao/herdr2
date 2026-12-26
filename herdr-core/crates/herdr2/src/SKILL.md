# h2 CLI and communication manual

<!-- skill-meta
skill_version: "2.1.0"
min_core_version: "2.1.0"
core_capabilities: ["message", "task", "artifact", "pair", "communication", "conversation_view", "terminal_view"]
-->

Herdr2 hosts native CLI agents in persistent workspace terminals. A session has
one terminal, one working directory, one process and one durable communication
history. Use the `h2` CLI and the installed `herdr2` Skill for all coordination.

## Identity and first checks

`$H2_TERMINAL_ID` identifies the current session. Run `h2 ls` and `h2 get t1`
before sending work. The Core is the source of truth. A view, terminal screen or
lost connection never decides whether a message was accepted.

Common lifecycle commands are `ls`, `get`, `run`, `read`, `attach`, `keys`,
`send`, `inbox`, `wait`, `interrupt`, `approve`, `deny`, `answer`, `config`, `kill`,
`rm`, `label`, `keep`, `handoff`, `exec`, `file`, `server`, `machine`, `events`,
`templates`, `skill`, `ai`, `probe`, `checkpoint`, `workspace`, `session`, `cron`,
`im`, `gateway`, `pair`, `worktree`, `message`, `task` and `artifact`.
Use `h2 worktree providers list|add|remove` to inspect or authorize external
workspace provider owner paths (`workspace-providers.json`). Use `put` when a
file must be staged beside a session and `templates` to list available command
templates.

## Durable communication

Every write has a message ID, session ID, sender, recipient, kind, body,
idempotency key and optional task or turn reference. Core records the command
before delivery. Events have a per-session increasing `seq` and can be replayed.

```sh
h2 message send --recipient t2 --kind message.send "inspect the failing test"
h2 message send --recipient t2 --kind message.send --body-file payload.json
printf '{"text":"hello"}\n' | h2 message send --recipient t2 --stdin
h2 message read --session t1 --after 12
h2 message wait --session t1 --id msg_123 --timeout 60
h2 message ack --session t1 --id msg_123 --status delivered
```

Use `--json` for automation and `--compact` for a bounded one-line summary. A
sequence gap is reported by `message read`, then replay with the last known
`--after` value. Repeated idempotency keys return the original message and never
execute a second write. A timeout means that the final receipt was not observed.
It does not mean that the command failed.

Pass `--body-file <PATH>` or `--stdin` to `h2 message send` and `h2 task update`
for unescaped JSON or plain text without shell quoting; `--body`, `--body-file`
and `--stdin` are mutually exclusive. `h2 artifact create` accepts
`--content-file <PATH>` or `--stdin` in place of `--content`.

Messages are delivered to the recipient PTY at a safe input boundary (gated
against bare OS shell drop-outs, startup confirmation dialogs, modal pickers and
editors). A busy recipient keeps them in an ordered inbox and drains them when
idle. A missing or exited `t*` session returns `session_unavailable` unless
`--allow-queue` keeps the message queued. Bodies larger than the inline limit
are stored as an artifact (and oversized PTY deliveries send a compact wakeup
beacon with an optional Core AI intent summary); read them with
`h2 artifact read <id>`. `message cancel` and `message interrupt` return a
durable `command_id`; post-interrupt screen verification confirms settled
cancels when possible, otherwise an interrupt without a reliable receipt is
recorded as `unknown` and freezes the turn. After a Core restart, uncertain
deliveries become `recovery_required`; inspect evidence and resolve explicitly
with `h2 message recover --id <id> --action requeue|confirm|discard`.

Message receipts are `accepted`, `queued`, `delivered`, `started`, `completed`,
`failed`, `cancelled`, `unknown` and `recovery_required`. `unknown` requires
inspection before a potentially destructive retry.

## Legacy ACP/MCP migration

Herdr2 2.1.0 archives legacy ACP sessions read-only and never modifies
third-party MCP configuration. Inspect and migrate with:

```sh
h2 migration status --compact
h2 migration export --id <ID> --format md|json [--out <PATH>]
h2 migration clean-mcp            # dry-run preview of Herdr2-generated entries
h2 migration clean-mcp --confirm  # remove them after writing a backup
h2 migration dismiss              # dismiss the one-time notice
```

Structured error kinds and stable CLI exit codes: `invalid_params` (6),
`not_found` (3), `permission_denied` (12), `session_unavailable` (13),
`stale_version` (14), `duplicate_request` (15), `delivery_unknown` (16),
`task_blocked` (17), `verification_failed` (18), `merge_conflict` (19) and
`recovery_required` (20). Skill files declare `skill_version` and
`min_core_version`; `h2 skill status` reports outdated or missing versions with
an upgrade hint while base commands remain usable.

## Pair tasks

Pair workers are CLI workers. Binding only connects sessions; use `h2 pair` for
dispatch, waiting, review and integration (every subcommand uses `--id`; the
older `--dispatch-id` remains a visible alias). Dispatch includes an objective,
acceptance criteria, constraints, file scope and optional `--verify` prompt
guidance. Across all workspace modes (including WorkspaceProvider), `--verify`
is prompt-level verification guidance, never a Core-executed shell command: the
worker formulates its verification plan dynamically for the actual changes and
reports honestly in `workerCheck`, while Main acts as the final verification
backstop before and after integration.

For multi-step or multi-module work, dispatch the first small, independently
verifiable slice (~1-6 files or one cohesive concern that compiles and passes
targeted checks), not the entire plan at once (trivial single-file micro-edits
of `<= 20` changed lines with no pending candidate fast-path directly under
default `confirm_once` guard). Use `h2 pair explore` to map seams
and slice boundaries, split sequentially, and merge each verified slice before
dispatching the next. Core preserves landed exported-symbol contracts across
slices (`[Previous Slice Interface Snapshot]`), auto-compacts or clears high
worker context at task/module boundaries, and tracks exact CLI token, cache and
USD cost ledgers in `h2 pair stats`. State explicit out-of-scope boundaries
(what NOT to touch in this slice); keep coupled changes together only as needed
for the current slice.

```sh
h2 pair status --compact
h2 pair bind --cli <worker>            # only when unbound
h2 pair explore "<question>"
h2 pair dispatch --no-wait --stdin --compact --title "..." \
  --slice 1/N --out-of-scope "..." --acceptance "..." \
  [--verify "<verification expectations>"] <<'EOF'
<task spec>
EOF
h2 pair wait --id <dispatch-id> --until-settled
h2 pair reply --id <dispatch-id> --task-rev <rev> --reply-to <msg-id> -- "<answer>"
h2 pair resume --id <dispatch-id> --task-rev <rev>
h2 pair nudge --id <dispatch-id>       # one-shot receipt prompt if worker omitted pair receipt
h2 pair steer --id <dispatch-id> "<guidance>"
h2 pair result --id <dispatch-id> --section summary|verify|review|files|evidence
h2 pair diff --id <dispatch-id> --stat
h2 pair merge --id <dispatch-id> --candidate <commit-sha>
h2 pair reject --id <dispatch-id>
h2 pair rollback --id <dispatch-id> --dry-run
h2 pair compact --focus "..."
h2 pair clear
```

If status shows `manualCliMain: true`, tell the user to open `+` in the Herdr2
tab bar and add the worker in a new session. `h2 pair wait --id <dispatch-id>
--until-settled` waits up to 600 seconds and wakes on settlement or an open
worker `question`/`proposal`/`blocked` (`--wake-on-progress` also wakes on
routine progress). `h2 pair diff` supports `--stat`, `--path`/`--exclude` and
`--offset`/`--max-bytes` pagination. Use `h2 artifact create` for large diffs,
logs and reports.

The worker receives its dispatch identity and uses the authenticated protocol
on stdin: `"$H2_BIN" --json pair worker` for `task`, `ack`, `progress`, `ask`,
`propose`, `blocked` and `inbox`, and `"$H2_BIN" --json pair receipt` as the
single channel for final completion (never print a duplicate `<pair-result>`
tag in prose). `h2 task update --session "$H2_TERMINAL_ID" --id "$TASK_ID"
--version "$TASK_VERSION" --status acknowledged|progress|blocked` also bridges
live progress and blockers into the active Pair mailbox, while completion
candidates always require `h2 pair receipt`.

Task versions are optimistic locks. A stale version is rejected. Binding and
dispatch are separate operations. An idle worker can still have a task waiting
for review; if it settled without calling `h2 pair receipt`, run
`h2 pair nudge --id <dispatch-id>` (at most once per task revision; Core never
fabricates a receipt). Questions use mailbox messages with a question ID
(including oral terminal questions promoted with `source: "ai_extracted"`); a
reply answers that question only. Interactive PTY approvals (`h2 approve` /
`h2 deny`) enforce whitelisted keystrokes and verify the terminal screen
fingerprint (`stale_version` on drift). Changing the objective creates a new
task version via `pair steer` (or `h2 task steer` for standalone `h2 task`
workflows).

## Recovery and cancellation

Core retains messages, tasks and events across restarts. A new CLI registers the
same session and replays unconfirmed delivery. The safe outcomes are replay,
the original receipt, or `recovery_required`. Never infer success from a quiet
terminal.

Use `message.ack` with `cancelled` before delivery. For an active CLI turn use
the terminal interrupt command, then record `unknown` when the CLI cannot give a
reliable result. Continue work with a new turn ID after inspection.

## Large context and AI

Keep message bodies short. Put large diffs, logs and reports in an Artifact and
send its ID, hash, size and expiry. `h2 ai` can polish input, summarize a
conversation, explain a failure, draft a task and prepare a handoff. AI output
is a proposal. Core and the user still control permissions, state changes,
merges, rollback and deletion.

## Session views

The processing view shows the native CLI terminal and its full keyboard/TUI
interaction. The conversation view projects the same Core events into message,
task, question, receipt and diff cards. They share the same queue and history.
Switching views never creates a second agent. If structured parsing fails, show
the raw terminal output and offer the processing view.

## Skills

Install or update only Herdr2-managed Skills:

```sh
h2 skill status
h2 skill install --all
h2 skill sync
```

Settings and software updates may run the same sync operation. Third-party
configuration is preserved. Herdr2 does not inject hidden options or manage
external tool configuration.

## Stable errors

Automation should branch on `invalid_params`, `not_found`,
`permission_denied`, `session_unavailable`, `stale_version`,
`duplicate_request`, `delivery_unknown`, `task_blocked`,
`verification_failed`, `merge_conflict` and `recovery_required`. Read the
related ID and the suggested next action before retrying.
