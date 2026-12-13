---
name: drove-add
description: Append new tasks dynamically to an active or existing Drove Run without restarting or losing warm workers. Use when adding follow-up implementation, verification, or review tasks to the current Run.
disable-model-invocation: true
---

# `/drove-add`: Append Tasks to the Current Drove Run

Use `h2 drove add` to hot-plug new tasks into the current Run (recorded by `h2 drove use` / latest `h2 drove plan`). Workers remain warm (`idle`) after tasks finish and after `h2 drove complete` until the Coordinator closes or the Run is deleted in Drove Web, so appending tasks to a settled or `done` Run automatically reactivates it and reuses those warm workers:

Drove validates an entire addition against the existing graph before publishing it. Use unique keys. You can refer to tasks later in the same batch. A missing source or cycle in `deps`, `when.task` or `foreachFrom.task` rejects the whole addition. Fix the batch and resubmit it together.

## Single Task (Quick Flags)

```bash
h2 drove add \
  --key fix-lint \
  --title "Fix clippy warnings" \
  --role coder \
  --fork-from coordinator \
  --channels api \
  --change "Resolve clippy warnings in src/drove/" \
  --deps impl \
  --verify "cargo clippy --all-targets"
```

Writers and exec tasks always use isolated worktrees. At `awaiting_approval` inspect `h2 drove diff TASK` and choose `merge TASK --candidate SHA`, `reject TASK --candidate SHA` or `merged TASK --candidate SHA --commit LANDED_SHA` after manual integration. Use `--fork-from <coordinator|task_key>` to warm-fork conversation context, and `--channels <c1,c2>` to subscribe the task to shared `#contract:<seq>` entries. If Drove returns `worktree_not_ready`, report the blocker reason and fix hint to the user before retrying.

## Batch Tasks (YAML/JSON)

```bash
h2 drove add --file /tmp/more-tasks.yaml
# or `--run <run_id>` and `--on <machine>` for remote SSH targets
```

After appending tasks:
- Before appending to a long Run, use `h2 drove recap RUN` and check omitted counts. Repeated failures may require a new dependency or smaller tasks. Preserve the Run's approval policy and re-read `h2 drove candidates RUN` after any change. Approve only explicitly reviewed selections.
- Run `h2 drove wait RUN` between decisions. Use `h2 drove wait RUN --now --json` to recover outstanding `nextActions`. If tasks changed during automatic Run verification, inspect the invalidated check and run `h2 drove complete RUN` after resolving all decisions.
- Run `h2 drove show` to see current task statuses, review circuit-breaker stages, and warm worker states.
- **Review Circuit-Breaker Guard**: Do NOT use `h2 drove add` to spawn duplicate `role: reviewer` tasks in order to bypass a tripped `handoff_to_coordinator` or `awaiting_user_decision` review circuit breaker; follow the Coordinator takeover (1 post-handoff review) -> user decision escalation protocol instead.
