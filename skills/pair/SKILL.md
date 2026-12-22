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
message. A worker never writes into another session's stdin or PTY.

## Main workflow

```sh
h2 pair status --compact
h2 pair bind --kind cli --agent <worker>
h2 pair dispatch --no-wait --stdin --compact \
  --acceptance '...' --verify '...' <<'EOF'
<task specification>
EOF
h2 pair wait --id <dispatch-id> --after 0
h2 pair diff --id <dispatch-id>
h2 pair result --id <dispatch-id>
h2 pair merge --id <dispatch-id> --candidate <digest>
```

For WorkspaceProvider v1 projects (such as AOSP Harness), pass
`--verify provider:check` for manifest checks, and optionally enforce provider
evidence gates with `--verify-target <target> --verify-required build[,deploy,device-check,feature-check]`.

Write the objective, acceptance criteria, file scope, constraints and checks
before dispatch. Binding and dispatch are separate. Inspect the cumulative Diff,
latest-round Diff, worker receipt, verification output, branch and worktree
before merge. A merge is allowed only after the current task version passes
acceptance.

### Slice-first delegation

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

## Worker workflow

A worker acknowledges a task, reports progress, asks questions by question ID,
reports blocking reasons, runs the requested checks and sends a structured
completion receipt.

```sh
h2 task update --session "$H2_TERMINAL_ID" --id "$TASK_ID" \
  --version "$TASK_VERSION" --status acknowledged
h2 task update --session "$H2_TERMINAL_ID" --id "$TASK_ID" \
  --version "$TASK_VERSION" --status progress --body '{"summary":"..."}'
h2 task update --session "$H2_TERMINAL_ID" --id "$TASK_ID" \
  --version "$TASK_VERSION" --status completed --body '{"checks":["..."]}'
```

Never claim a check that was not run. Use `blocked` when the task cannot
continue. Use a question message with `reply_to` when a decision is needed.
Replying answers that question only. A changed objective is a versioned steer.

## Delivery safety

Messages use at-least-once delivery with idempotency keys. Duplicate commands
return the original receipt. Events are ordered per session and can be replayed
with `h2 message read --after`. A stale task version is rejected. A timeout is
not a failure. Inspect the message or task ID before retrying.

Worker process state and task state are separate. An idle or exited Worker can
still have a task waiting for review. If an interrupt result is unknown, inspect
its evidence and mark recovery required before repeating destructive work.

## Review and recovery

Use `pair diff`, `pair result`, and the listed verification commands as evidence.
Reject or request rework when acceptance is incomplete. Use takeover only when
Main is explicitly taking ownership of the retained worktree. Keep unrelated
local changes intact. After a Core or CLI restart, read the task and event
history before resuming.
