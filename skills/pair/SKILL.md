---
name: pair
description: "Use Herdr2 Pair for versioned CLI worker tasks with durable receipts, review and delivery."
---

<!-- skill-meta
skill_version: "2.1.0"
min_core_version: "2.1.0"
core_capabilities: ["message", "task", "artifact", "pair", "communication", "conversation_view", "terminal_view"]
-->

# Pair CLI Skill

Pair has one Main CLI session and one Worker CLI session. Both use `h2 pair` and
`h2 task`. Binding only connects sessions. Dispatch creates a task and a durable
message. A worker never writes into another session's stdin or PTY. Every
`h2 pair` subcommand takes `--id <dispatch-id>` as the primary flag; the older
`--dispatch-id` spelling remains a visible alias.

## Main workflow

```sh
h2 pair status --compact
h2 pair bind --cli <worker>          # only when unbound
h2 pair explore "<question>"         # read-only seam discovery before multi-slice plans
h2 pair dispatch --no-wait --stdin --compact \
  --title "..." --slice 1/N --out-of-scope "..." --acceptance "..." \
  [--verify "<verification expectations>"] <<'EOF'
<task spec>
EOF
h2 pair wait --id <dispatch-id> --until-settled
h2 pair result --id <dispatch-id> --section summary
h2 pair diff --id <dispatch-id> --stat
h2 pair diff --id <dispatch-id> [--path "<glob>"] [--exclude "<glob>"] \
  [--offset <bytes> --max-bytes <bytes>]
h2 pair merge --id <dispatch-id> --candidate <commit-sha>
```

For WorkspaceProvider v1 projects (such as AOSP Harness), `--verify` still
passes prompt-level verification guidance to the worker (just like Git
workspaces); when structured provider evidence gates are also needed, pass
`--verify-target <target> --verify-required build[,deploy,device-check,feature-check]`.

If `h2 pair status --compact` reports `manualCliMain: true`, this shell-launched
main cannot bind or start a worker. Tell the user to open `+` (New agent or
terminal) in the Herdr2 tab bar, choose an agent, and add the worker in that new
session. Otherwise `h2 pair bind --cli <worker>` connects an unbound worker;
binding does not dispatch work.

Write the objective, acceptance criteria, file scope, constraints and out-of-scope
boundaries before dispatch. Use `h2 pair explore "<question>"` for read-only seam
discovery before multi-slice plans. Inspect `workerCheck`, the cumulative diff,
latest-round diff, review findings, evidence and candidate before merge. A merge
is allowed only after the current task version passes acceptance.

### Verification model

Across **all** workspace modes (Git, multi-repository and WorkspaceProvider),
`--verify` is optional **prompt-level verification guidance**: natural-language
verification expectations or suggested checks passed to the worker prompt. It is
never a mandatory single shell command and Core never executes it. Real-world
changes rarely reduce to one fixed command — let the worker formulate and run a
verification plan tailored to its actual edits and report honestly in
`workerCheck` what it ran, its results, or why checks were skipped. Main acts as
the final verification backstop before and after integration; missing or skipped
checks are not passes.

### Slices, waiting, decisions and steering

Do not dump an entire multi-module plan into one dispatch. For multi-step or
multi-module work, dispatch the first small, independently verifiable slice
(about 1-6 files or one cohesive concern that compiles and passes targeted
checks) before editing locally. Use `h2 pair explore` to map module seams and
slice boundaries, then split sequentially (for example types/schema -> core
logic -> CLI/API/UI wiring -> integration tests/docs) and merge each verified
slice before dispatching the next. State interface contracts, invariants and
explicit out-of-scope boundaries (what NOT to touch in this slice) so the worker
stays focused. Keep coupled changes together only as needed for the current
slice to compile and pass tests.

`h2 pair wait --id <dispatch-id> --until-settled` waits up to 600 seconds and
wakes on settlement or an open worker `question`, `proposal` or `blocked`
message; pass `--wake-on-progress` to also wake on routine progress. Answer a
worker question or proposal and explicitly resume the paused task:

```sh
h2 pair reply --id <dispatch-id> --task-rev <rev> --reply-to <msg-id> \
  [--selected "<opt>"] -- "<answer>"
h2 pair resume --id <dispatch-id> --task-rev <rev>
h2 pair nudge --id <dispatch-id>       # one-shot receipt collection if worker omitted pair receipt
h2 pair steer --id <dispatch-id> "<guidance>"
```

### Review, integration and context

```sh
h2 pair result --id <dispatch-id> --section summary|verify|review|files|evidence
h2 pair diff --id <dispatch-id> --stat
h2 pair diff --id <dispatch-id> [--path "<glob>"] [--exclude "<glob>"] \
  [--offset <bytes> --max-bytes <bytes>]
h2 pair merge --id <dispatch-id> --candidate <commit-sha>
h2 pair reject --id <dispatch-id>
h2 pair rollback --id <dispatch-id> --dry-run
h2 pair compact --focus "..."
h2 pair clear
```

`h2 pair reject` returns the candidate to the worker for edits without discarding
it. `h2 pair rollback --dry-run` previews impact before any confirmed rollback.
Core automatically compacts or clears worker context when context occupancy
reaches 65% after merge or before cross-module / `--new-task` dispatches, and
carries a bounded `[Previous Slice Interface Snapshot]` of landed exported
symbols into subsequent slices. You can also run `h2 pair compact --focus "..."`
or `h2 pair clear` manually, and inspect token/cache/cost ledgers (`costUsd`,
`estimatedCostUsd`, `effectiveCostUsd`, `cacheHitRatio`) with `h2 pair stats`.
Under default `confirm_once` guard mode, localized single-file micro-edits
(`<= 20` changed lines with no pending candidate) may be applied directly on
Main, whereas multi-file, new-file or larger edits delegate via `h2 pair dispatch`.

## Worker workflow

The worker uses the authenticated CLI Pair worker protocol on stdin for
assignment, progress and questions:

```sh
"$H2_BIN" --json pair worker <<'EOF'
{"dispatchId":"...","taskId":"...","taskRev":0,"bindingEpoch":1,"action":"task"}
EOF
```

Worker actions are `task`, `ack`, `progress` (optional `stage`), `ask`,
`propose`, `blocked` and `inbox`. Final completion is a single-channel report
submitted only via `h2 pair receipt` on stdin; never print a duplicate
`<pair-result>` trailer in prose:

```sh
"$H2_BIN" --json pair receipt <<'EOF'
{"dispatchId":"...","taskId":"...","taskRev":0,"bindingEpoch":1,"version":1,"complete":true,"changed":true,"repos":[],"targets":[],"head":"<full task-branch HEAD sha>","workerCheck":{"status":"passed","summary":"..."}}
EOF
```

`h2 task update --session "$H2_TERMINAL_ID" --id "$TASK_ID" --version "$TASK_VERSION" --status acknowledged|progress|blocked`
also bridges live acknowledgements, progress and blockers into the active Pair
dispatch mailbox so Main can observe them through `h2 pair inbox` or
`h2 pair wait`. Completion candidates always require `h2 pair receipt`.

Never claim a check that was not run. Use `blocked` when the task cannot
continue. Use a question message with `reply_to` when a decision is needed.
Replying answers that question only. A changed objective is a versioned steer.

## Delivery safety

Messages use at-least-once delivery with idempotency keys. Duplicate commands
return the original receipt. Events are ordered per session and can be replayed
with `h2 message read --after`. A stale task version is rejected. A timeout is
not a failure. Inspect the message or task ID before retrying.

Worker process state and task state are separate. An idle or exited Worker can
still have a task waiting for review. If a worker settled without calling
`h2 pair receipt`, Core never fabricates a receipt; run
`h2 pair nudge --id <dispatch-id>` (allowed at most once per task revision) to
prompt the worker to submit its authenticated receipt. Oral blocking questions
detected on a CLI worker screen by Core AI are promoted into the dispatch
mailbox with `source: "ai_extracted"` so Main can answer and resume them
normally. If an interrupt result is unknown, inspect its evidence and mark
recovery required before repeating destructive work.

## Review and recovery

Use `pair result`, `pair diff` and the worker's reported checks as evidence.
Reject or request rework when acceptance is incomplete. Use takeover only when
Main is explicitly taking ownership of the retained worktree. Keep unrelated
local changes intact. After a Core or CLI restart, read the task and event
history before resuming.
