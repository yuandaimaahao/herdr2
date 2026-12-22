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
Use `put` when a file must be staged beside a session and `templates` to list
available command templates.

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

Messages are delivered to the recipient PTY at a safe input boundary. A busy
recipient keeps them in an ordered inbox and drains them when idle. A missing or
exited `t*` session returns `session_unavailable` unless `--allow-queue` keeps
the message queued. Bodies larger than the inline limit are stored as an
artifact; read them with `h2 artifact read <id>`. `message cancel` and
`message interrupt` return a durable `command_id`; an interrupt without a
reliable receipt is recorded as `unknown` and freezes the turn. After a Core
restart, uncertain deliveries become `recovery_required`; inspect evidence and
resolve explicitly with `h2 message recover --id <id> --action requeue|confirm|discard`.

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

Pair workers are CLI workers. Dispatch includes an objective, acceptance
criteria, constraints, file scope and verification commands. For multi-step or
multi-module work, dispatch the first small, independently verifiable slice
(~1-6 files or one cohesive concern that compiles and passes targeted checks),
not the entire plan at once. Use `h2 pair explore` to map seams and slice
boundaries, split sequentially, and merge each verified slice before dispatching
the next. State explicit out-of-scope boundaries (what NOT to touch in this
slice); keep coupled changes together only as needed for the current slice.

```sh
h2 task dispatch --worker t2 --objective "fix the parser" \
  --accept "cargo test -p herdr2" --verify "cargo test -p herdr2"
h2 task update --session t1 --id task_123 --version 0 --status progress
h2 task update --session t1 --id task_123 --version 0 --status completed --body-file update.json
h2 artifact create --kind diff --path-or-ref patch.diff --content-file patch.diff
```

Task versions are optimistic locks. A stale version is rejected. Use `h2 pair
status`, `h2 pair diff`, `h2 pair result` and `h2 pair merge` to inspect and
accept work. Binding and dispatch are separate operations. An idle worker can
still have a task waiting for review.

Questions use a message with `kind=question` and a `reply_to` question ID. A
reply answers that question only. Changing the objective creates a new task
version with `task.steer`.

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
