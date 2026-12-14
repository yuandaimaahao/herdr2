---
name: pair
description: 1-to-1 Master/Sub-Agent pairing workflow inside herdr2. Lets a stronger main agent (CLI or ACP) bind and delegate concrete coding, test writing, and compile-fix loops to a persistent headless ACP or background CLI sub-agent with automatic checkpoints, incremental diff review, and one-click rollback (preview with `--dry-run`, reserve `--force` for legacy snapshots).
---

# `/pair`: Master/Sub-Agent 1-to-1 Collaboration

When a paired sub-agent (headless ACP `a*` by default, or background CLI PTY `t*` via `--kind cli` / `--cli`) is bound to your session, you act as the **Main Agent** (architect, planner, reviewer, verifier) and delegate routine implementation work to your **Paired Sub-Agent** while keeping the human user's interaction strictly in this single conversation.

## 1. Division of Labor

- **Keep in Main Agent (you)**:
  - Requirement clarification, architecture/interface design, targeted exploration to identify the interface and important constraints. Leave implementation tracing to the worker.
  - Tiny 1–2 line edits where writing a delegation spec would cost more than editing directly.
  - Diff review, edge-case auditing, and final acceptance reporting to the user.
- **Delegate to Paired Sub-Agent**:
  - Feature implementation once the spec & touched files are clear.
  - Multi-file mechanical refactors and boilerplate generation.
  - Unit/integration test authoring and compile/test fix loops.
  - **Slice by Verifiable Closure (Not Rigid File Counts)**: Scope each dispatch to **one complete, independently verifiable slice**—bundle coupled types/interfaces, implementations, affected call sites, and unit tests into a single dispatch so the workspace compiles and passes `--verify` cleanly (never split coupled edits into uncompilable half-steps; split only across independent stages).
- **Spec the Contract, Not the Code**: in each dispatch specify interfaces, invariants, target files, and the **exact** verify command (e.g. the precise `cargo test <module>::` filter) — never paste full implementation code for the sub-agent to transcribe. An over-broad verify filter wastes a dispatch; a wrong filter that matches zero tests fails verification (`[zero-tests]`).
- **No Hard Execution Time Limit**: Paired sub-agents have **no hard wall-clock execution timeout**—as long as the sub-agent is actively working (streaming tokens/thoughts, calling tools, printing output, or running child build/test processes), Herdr2 waits until completion.

### Choosing a workflow

Use `h2 pair plan --risk normal --files a,b --verify CMD` for advice. Reserve `low` for a tiny localized edit. Use `high` for changes to trust boundaries, data consistency or concurrency. An unclear scope or missing check calls for investigation. Handle an existing candidate, blocker or takeover first. Pass `--new-task` only for unrelated work. The recommendation never runs a command or changes reviewer settings. When `needsReviewer` is true, arrange independent review before relying on `--review force`.

For a broad question, `h2 pair explore 'question'` returns a short answer, call chain, source citations and unresolved questions. It runs in a fresh ACP process against the owner baseline, independent of any pending worker candidate. It requires Linux bwrap and a sandboxed ACP binding. Use separate read-only credentials for remote services. If unavailable, investigate locally without edits.

For rework, run `h2 pair inspect --id ID`. Check `scope`, `reason`, `truncated`, `files` and `patch`. After examining the code and any external patches, record the read with `h2 pair inspect --id ID --candidate SHA` and include `--evidence-digest DIGEST` from `identity.evidenceDigest` for external patches. Read receipts only narrow subsequent comparisons. Check the cumulative candidate and merge explicitly. Report retained costs with `h2 pair stats --task-id TASK`. Keep missing values separate and count shared main turns once. For MCP use `plan`, `explore`, `inspect` and `stats` with `risk`, `files_hint`, `verify_cmd`, `task`, `dispatch_id`, `candidate`, `evidence_digest` or `task_id` as applicable.

## 2. How to Call Pair Tools

- **If you are an ACP Main Agent (`a*`)**: use the built-in MCP tool **`h2_pair`** (`action`: `status | result | bind | dispatch | steer | diff | takeover | verify | merge | merged | reject | rollback | reset | unbind`; supports `kind: "acp" | "cli"` and `argv`).
- **If you are a CLI Main Agent (`t*`)**: run `h2 pair ...` via shell (your `$H2_TERMINAL_ID` is detected automatically; **always single-quote `--title`/`--acceptance`/`--constraints`/`--verify` and use `<<'EOF'` so bash never expands backticks or `$VAR`**):
  ```bash
  h2 pair status --compact                         # Current task and latest summary
  h2 pair bind --agent codex                       # Bind headless ACP sub-agent (default)
  h2 pair bind --agent claude --cli                # Or bind background CLI PTY sub-agent (t*)
  h2 pair dispatch --stdin --compact \
    --files 'src/types.rs,src/rate_limit.rs,src/router.rs,tests/rate_limit_test.rs' \
    --acceptance 'All unit tests pass; no breaking signature changes' \
    --verify 'cargo test rate_limit' <<'EOF'
  Implement rate limiter middleware across router call sites and add unit tests.
  EOF
  h2 pair result --id ID --section verify          # Check the retained log on failure
  h2 pair result --id ID --section review          # Inspect findings before deciding on rework
  h2 pair diff --id ID                             # Review the cumulative candidate
  h2 pair diff --live                              # Snapshot the active checkout, including untracked edits
  h2 pair diff --path src/rate_limit.rs            # Inspect full patch for a file if truncated
  h2 pair diff --id ID --attempt                   # Rework delta when activeTask.nextActions includes attempt
  h2 pair steer --id ID 'Use token bucket instead of fixed window'
  h2 pair merge --id <dispatch_id> --candidate <sha>    # Confirm the reviewed candidate
  h2 pair merged --commit <landed_sha>                  # After manual conflict resolution
  h2 pair reject                                        # Keep this checkout for rework
  h2 pair rollback --dry-run                        # Inspect actual files, conflicts and warnings
  h2 pair rollback --id ID --expected-tree DIGEST    # Confirm discard using the returned expectedTree
  h2 pair rollback --id ID                           # Undo a clean landing after preview
  h2 pair unbind --keep-sub                          # Detach an idle worker, stop review and keep its cwd until exit
  h2 pair rollback --force                              # Legacy records only, restores the entire snapshot
  h2 pair reset                                    # Clear sub-agent context & respawn fresh next time
  ```

Prefer `--compact` (MCP `compact: true`) for coding dispatches and status. For the exact dispatch, use `result` with `dispatch_id` and `section` in MCP. Check `files` for scope counts, `evidence` for any external changes or issues, `review` for findings and `verify` for diagnostics. Null checks did not report a result. Use full dispatch when you need the worker reply, which history does not retain. Never rerun a task just to read a log.

## 3. Mandatory Review & 2-Round Circuit-Breaker

1. New tasks refresh the isolated checkout in place so healthy workers and reviewers stay warm. Rework keeps the existing baseline and edits. Git setting `herdr2.workspaceBase` defaults to `auto` (working files when dirty, otherwise HEAD). Choose `head` for committed inputs only or `snapshot` for unstaged integration even on clean trees. Snapshot diffs include only worker changes. Snapshot merge and rollback preserve HEAD and the real index. Check verification and reviewer decisions. On rework start with `diff --attempt` when available. Inspect the cumulative `diff --id ID` before merge, by path for large patches. A changed delivery stays `pending` until you decide. Choose `merge` only after inspecting owner edits. Git preserves unrelated changes. If the merge requires manual resolution, reconcile in the owner checkout yourself, verify the result and record the real commit with `merged`. Mixed commits require manual reversal.
2. **Always review the actual diff and verification result** before reporting completion to the user.
3. If `status == "blocked"`, inspect `pendingPermission` / `pendingQuestion` and either approve (`h2 approve <sub_addr>`) or ask the user.
4. **2-Round Rework Limit**: If the same subtask fails acceptance or verification after **2 rounds** of delegation, stop delegating that subtask—take over directly in the main session (or `rollback` and simplify the spec) and explain clearly to the user.

A new task uses its first dispatch ID as `taskId`. Each repair has a distinct `dispatchId` and retains that task ID. For `--strict-files`, list relative paths or globs from the bound working directory. Repository paths beginning with that directory’s prefix are also accepted. Only out-of-scope changes since this dispatch started are restored. If every edit is reverted, check `revertedUnhintedFiles` and correct the scope before retrying. Always inspect the cumulative candidate. Each Verify uses a disposable checkout at `verify.verifiedCommit`. Inspect `verify.reason` and `verify.changedFiles`. Use a read-only check or redirect outputs to a cache or temporary path. The checkout shares the repository and does not sandbox absolute paths or network effects.

### Main takeover

1. Use `h2 pair takeover --id ID` on the latest failed or rejected worker dispatch. For MCP use `action=takeover` and `dispatch_id`. Main takes control of the worktree. Pair keeps the idle worker and reviewer sessions available for reading and reuse. Do not send them work during takeover. Inspect the recovery ref and findings, then edit in `execCwd`.
2. Read `binding.activeTask` from Pair status. Use full status for takeover and recovery details. Run `h2 pair verify --id ID --task-id TASK` or MCP `action=verify` with `dispatch_id` and `task_id`. Supply `--verify 'command'` or `verify_cmd` if the original task had no check. A failed check leaves Main in control. A successful check of changed files returns a new pending dispatch without a reviewer verdict.
3. Inspect `h2 pair diff --id NEW_ID` before `h2 pair merge --id NEW_ID --candidate SHA`. To keep editing a pending candidate, reject it first. To discard the takeover, run `h2 pair rollback --dry-run` and confirm using the returned `--id ID --expected-tree TREE`. Check `binding.takeover` after reconnecting.

A retry after a timeout or error continues in the retained checkout. Check `lastError` and the latest history record for failed background calls. Use `--new-task` to start unrelated work. Read the workspace notice before reusing earlier assumptions. Inspect a failure snapshot with `git show refs/herdr2/recovery/DISPATCH_ID`. Set `git config --local herdr2.workerCache true` before binding to enable private Cargo, Go and npm caches.

### External workspaces

Pair uses workspace provider v1 for projects with `.herdr2/workspace-provider`. After reviewing this executable, the owner can authorize the exact physical workspace root in the JSON array `workspace-providers.json` next to Core config.toml. Respect trust errors. Plain Git needs no provider configuration. Use the task’s workspace instructions and `--verify provider:check` for candidate integrity.

### AOSP Harness and Buildlink

Start Main in a trusted, configured Harness root with `bin/harness candidate` support. Pair automatically prepares worktrees for the feature repositories. Edit inside the assigned checkout, using its own Buildlink configuration for remote sources. Leave Git commits to Harness. Use feature-relative paths like `frameworks/base/foo` in file hints. Strict scope applies to the full candidate and preserves out-of-scope edits for repair. Only `--verify provider:check` is supported here. It checks candidate integrity. Report compilation and device tests separately.

Use `candidate.providerRepos` for individual base, commit and tree IDs. With this field populated, `candidate.commit` identifies the entire manifest. Inspect `diff --attempt`, then the cumulative diff. Use the full digest for `merge --id ID --candidate DIGEST`. Manual single-commit confirmation is unavailable for multiple repositories. If interrupted, inspect each repository before retrying. For an authorized post-merge Buildlink build, run `./bin/harness candidate build --id "$DIGEST" --run "$BATCH" --command "$BUILD_CMD"` in the owner directory. Resume with `candidate job` and `candidate logs` using the same ID and batch.

### External review material

Use `h2 pair patch export --id ID --source REPO --stdin` or `--from-file PATH` for each external diff. Use the same label in the receipt's `repos` list and pass `--append` after the first batch. Main checks `externalPatches` and `h2 pair diff --id ID --external-repo REPO` (MCP `external_repo`). A missing, truncated or modified attachment requires re-export and a fresh review. Check `evidenceIssues`. Local Verify, merge and rollback do not establish the state of an external repository.

## 4. Independent Reviewer Agent (optional, off by default)

When the user enables a reviewer (`h2 pair bind --reviewer <AGENT>`, rounds via `--review-rounds 1..=5`, default 2; remove with `--no-reviewer`), Core automatically runs an **independent reviewer** for eligible dispatches after verification.

Default `prompt` mode uses read-only instructions and checks local changes after review. Tools can still write. Select `--reviewer-access restricted` (MCP `reviewer_access`) for ACP on Linux with bwrap and sandbox enabled. Core rejects non-read permission requests and mounts both local checkouts read-only. Unsupported configurations fail. Run diagnostics via Verify and arrange read-only access separately on each remote service.

0. Choose `--review auto|force|skip` and optionally `--verify-timeout <seconds>`. Core captures the entire isolated Git candidate before Verify. Verify runs independently even if the worker already ran the command. Changes after pinning invalidate approval. Clean or refresh the candidate and rerun the checks.

1. The reviewer audits requirement completeness, logic/concurrency/edge-case bugs, and caller contract regressions (never style nitpicks) against the task spec and checkpoint diff, returning `review.verdict` + `findings` on the dispatch result.
2. `status == "changes_requested"` with `review.handoffToMain == false`: **audit the findings first** — drop false positives — then dispatch ONLY the valid issues as rework to the same sub-agent (the reviewer verifies resolution next round, so don't delegate brand-new unrelated work in the same round).
3. `review.handoffToMain == true` (max rounds reached): **stop dispatching this subtask**. Follow the Main takeover steps above, then report the actual integration result. Further re-dispatches of the same subtask return a `review_handoff` error even if the user sends another message or the file list changes. Use `--new-task` only for an unrelated assignment after resolving any pending candidate.
4. Reviewer failures keep the isolated checkout available for rework. A failed review cannot authorize a merge.
