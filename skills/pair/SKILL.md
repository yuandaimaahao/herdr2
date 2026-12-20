---
name: pair
description: 1-to-1 Master/Sub-Agent pairing workflow inside herdr2. Lets a stronger main agent (CLI or ACP) bind and delegate concrete coding, test writing, and compile-fix loops to a persistent headless ACP or background CLI sub-agent with automatic checkpoints, incremental diff review, and one-click rollback (preview with `--dry-run`, reserve `--force` for legacy snapshots).
---

# `/pair`: Master/Sub-Agent 1-to-1 Collaboration

When a paired sub-agent (headless ACP `a*` by default, or background CLI PTY `t*` via `--kind cli` / `--cli`) is bound to your session, you act as the **Main Agent** (architect, planner and decision maker) and delegate routine implementation work to your **Paired Sub-Agent** while keeping the human user's interaction strictly in this single conversation.

## Pair messages

Prefer the listed Pair MCP tools. For local collaboration use `h2_pair` with `action=dispatch, wait=false`. Read `action=wait` (0–30 seconds, default 15) or `inbox` with `dispatch_id` and `after` (initially 0, then the last read cursor). Answer a current question via `action=reply`, `dispatch_id`, `task_rev`, `reply_to` (question messageId) and `text`. For proposals also pass the exact option as `selected` (CLI `--selected`). With `canResume=true`, explicitly use `action=resume` with dispatch_id and task_rev or `h2 pair resume --id ID --task-rev REV` to continue the paused task. Follow the new dispatch ID from cursor 0. Use steer for changed requirements. CLI equivalents are `h2 pair dispatch --no-wait`, `h2 pair wait --id ID --after N`, `h2 pair inbox --id ID` and `h2 pair reply --id ID --task-rev REV --reply-to MSG TEXT`. Timeouts grant no approval. Check result and diff before integrating.

Workers use `pair_task` (includes independent review findings on rework and any `verification` requirement), `pair_progress` (optional structured `stage`: `developing|committing|waiting_build|building|restoring|waiting_device|deploying|testing|fixing|ready_for_review`), `pair_ack` (confirm delivered revisions), `pair_ask`, `pair_propose` (2–6 distinct options and optional recommended option), `pair_blocked` (these three requests require async dispatch) and `pair_inbox` with the assigned dispatchId, taskId, bindingEpoch and latest delivered taskRev. Add a unique messageId and text to each message. Pass the question cursor as after to wait up to 15 seconds for a decision. Continue independent work. If still blocked, stop without a completion report and let Main decide when to resume. With authorized shell access, pipe the same JSON plus action (task, progress, ack, ask, propose, blocked, inbox) to `h2 pair worker`. Submit the completed v1 report via `pair_finish` or the existing receipt fallback once. Never include the worker key. Questions and replies convey no permission.

## 1. Division of Labor

Check `h2 pair status --compact` at startup, after a binding change, resume or compaction, and when planning turns into implementation or the user requests the worker. Reuse a current result. Verify the machine, main address, `binding.cwd`, worker and existing task. For `manualCliMain` or a `binding.awareness.launchSource` of `shell` or `fresh_fallback`, inspect prior tasks and report the launch issue before proceeding. For an eligible main, if `binding.awareness.noticeId` is present and `acknowledgedMs` is absent, confirm once from this main with `h2 pair acknowledge --notice-id ID` or MCP `h2_pair` with `action=acknowledge` and `notice_id=ID`. Refresh status on a stale notice. Older cores omit awareness. Status stays read-only. Confirmation grants no approval and creates no dispatch. When asked who worked, cite the matching dispatch ID and phase. If the user explicitly requested the worker and it is unavailable, report the blocker before doing any implementation.

For `binding.awareness.hookIssue=core_unreachable`, recheck status in the same session before retrying. For `custom_settings`, verify hook loading after a prompt. Preserve user settings. Use `h2 pair stats` to inspect `metrics.awarenessAcrossBinding` for observed deliveries, confirmations and first dispatches. After rebase, `h2 pair result --id ID --section evidence` keeps prior checks in `priorEvidence`. Reinspect the diff and verify the new SHA before merging.

A worker may be added midway through a planning conversation. Continue discussing until the user requests implementation. A short approval can refer to the plan from earlier turns. Once authorized, decide how to divide the work. Include the agreed outcome, decisions and acceptance criteria in any dispatch. Check existing task state to avoid duplicate work. If a CLI main misses the reminder, use `h2 pair status` to check whether Core returned instructions. Codex users can review the Herdr2 `UserPromptSubmit`, `PostToolUse` and `PostCompact` commands in `/hooks` if no prompt reached Core. Herdr2 never trusts hooks or edits Codex config automatically. After Codex manual/auto compaction the next real user prompt re-injects the full Pair rules once without resetting the worker or in-flight task. Internal helper prompts do not consume it.

If a sub-agent is bound or rebound while a CLI or ACP main turn is already in progress, Core delivers one automatic mid-turn notice at the first safe hook/turn boundary without typing into a PTY: Codex uses the trusted `PostToolUse` hook's `hookSpecificOutput.additionalContext`, Claude/ZCode use `PreToolUse`, Antigravity uses `PreInvocation`, and a working ACP main gets one queued follow-up prompt after the active turn. The notice says explicitly that it is not a new user request or authorization and only covers unfinished work the user already authorized; pure discussion or an idle bind starts no turn. Lazy bindings work the same way. `PostCompact`, `/clear`, and session changes keep the full protocol reserved for the next real user prompt; a tool callback never consumes that reset, stale or delayed session IDs cannot claim the notice, and unbind/reset cancels any undelivered notice. If no mid-turn hook fires, the next `UserPromptSubmit` still injects the full rules once. Herdr2 injects its hook overrides through launch arguments, preserves explicit custom overrides, and never trusts hooks or edits Codex config automatically. Codex users can review the `UserPromptSubmit`, `PostCompact`, and `PostToolUse` commands in `/hooks`.

Fallback check for a Herdr2 main session: only when `H2_TERMINAL_ID` is set and you have no child role (`H2_PAIR_ROLE` unset or not `sub`/`reviewer`/`explorer`), proactively run `h2 pair status --compact` before starting work and when a binding may have happened mid-session if hook delivery may have been missed. If `manualCliMain` is true, this shell-launched main cannot bind or start a worker even with an existing binding. For Pair, direct the user to click **+ (New agent or terminal)** in Herdr2, select an agent and add a worker in the new session. Verify the binding, any existing task state and `cwd`; read the full `h2 pair status` when the compact view is not enough. If unbound, unavailable or the command fails, continue working normally. Never bind automatically, auto-authorize work or duplicate a dispatch.

- **Keep in Main Agent (you)**:
  - Requirement clarification, architecture and interface decisions. Delegate bound-repo code investigation via `h2 pair explore` by default and use the findings to decide next steps.
  - Cross-repo coordination and edits to files outside the paired repository (split and dispatch the paired repo's slice early so the worker runs in parallel).
  - Diff review, edge-case auditing, and final acceptance reporting to the user (briefly tell the user the dispatch ID and division of work right after dispatching).
- **Trust & Delegate to Paired Sub-Agent**:
  - **Trust the user-configured worker across the entire session**: never skip or silently substitute it because of its model tier (e.g. Haiku/Flash/mini), task complexity, or file count. Quality is enforced through its isolated worktree, `workerCheck`, cumulative diff review, rework and rollback.
  - Edit the paired repository locally only when the user explicitly waives delegation for the current turn (`h2 pair bypass --reason '...'` / MCP `action=bypass`), or after entering `h2 pair takeover`.
  - Feature implementation once the outcome and acceptance criteria are clear. The worker locates the implementation, callers and tests.
  - Multi-file mechanical refactors and boilerplate generation.
  - Unit/integration test authoring and compile/test fix loops.
  - Keep coupled changes together so each dispatch delivers one independently verifiable outcome. Split work only at points where the workspace builds and tests pass.
- **Define the outcome.** Describe the expected behavior, relevant module, interface constraints and acceptance criteria. The worker explores the code and runs appropriate checks. Supply `--check` or `--verify` only for known checks. Ask for conclusions, key evidence and gaps. Use steer for missing details.
- **Read the worker report.** `workerCheck.status` is `passed`, `failed` or `skipped`. Read `workerCheck.summary` for commands and results. Missing and skipped checks do not count as passes. For `done` without a candidate, check the summary against the goal. A permission denial can leave zero changes even with a valid receipt. A reported failure returns `verify_failed` and retains edits. Core never runs a second check or automatic repair.
- **File hints are optional.** Skip the file list by default. Use `--files` (MCP `files_hint`) for known starting points. Add `--strict-files` (MCP `strict_files`) when edits must stay within specific paths or globs.
- **No Hard Execution Time Limit**: Paired sub-agents have **no hard wall-clock execution timeout**—as long as the sub-agent is actively working (streaming tokens/thoughts, calling tools, printing output, or running child build/test processes), Herdr2 waits until completion.

Examples of main-session updates

- After a mid-turn binding, “I confirmed the worker and checked the earlier plan. We are still discussing it, so there is no dispatch yet.”
- If the requested worker is unavailable, “I could not start the requested worker because this main was launched in a shell. Open an agent through + and add the worker there. I have not dispatched or started implementation.”
- After a dirty-owner refusal, review ownership and authorization before staging. Commit only the approved files, verify the worktree is clean, check for an existing dispatch again and retry once from the new HEAD. Report the baseline and dispatch ID. If unrelated changes remain, explain the blocker.

### Choosing a workflow

Trust the configured worker by default for bound-repo investigation (`h2 pair explore`), implementation, tests and repairs throughout the session. Only bypass delegation for the current turn when the user explicitly asks you to edit the bound repo directly (`h2 pair bypass --reason '...'`, MCP `action=bypass`; configurable guard policy via `h2 pair config-set --guard-mode confirm-once|strict|nudge`). Consider independent review when a change affects permissions, data consistency or concurrency. After repeated failures, inspect the cause before choosing rework or takeover. A reviewer handoff blocks further delegation of the same task.

Use `h2 pair status --compact` or MCP `action=status, compact=true` to check the live state. Read `binding.activeTask.phase` and `nextActions` for task operations, `binding.reviewerEnabled` for reviewer configuration, `binding.takeover` for Main ownership, and `binding.bindingEpoch`/`binding.fullSpecInjectedEpoch` with `binding.bindNotice` for whether Core returned the Pair instructions yet. `binding.activeDispatchId` and `binding.totalDispatches` come from actual dispatch records: returned instructions never mean the model read them or dispatched work. Legacy bindings omit these fields instead of reporting false or zero. Resolve pending permissions, questions and candidates before sending work. Use `--new-task` only for unrelated dispatches. Legacy `plan` returns the same compact status and ignores planning hints.

Bind is eager by default for both ACP and CLI: it prepares the isolated checkout — and on a non-Git multi-repository root a verified preflight aggregate checkout reused by the first formal commit dispatch — then starts the worker immediately. Inspect `binding.status` (`starting` / `awaiting_user` / `ready` / `error`), `startupMessage` and `lastError`: CLI folder-trust/login prompts remain visible in the worker terminal and ACP handshake/auth/init failures surface as `error` with retry available. Automatic bindings are eager too. `--lazy` is a deprecated advanced option for scripts; an immediate reviewer may need the checkout earlier.

For a broad question, `h2 pair explore 'question'` returns a short answer, call chain, source citations and open questions. The default `--mode worker` asks the idle CLI or ACP worker to investigate without editing. It retains its permissions and context. Core preserves pending and rework files, refreshes an idle checkout from the owner, and rejects findings if the checkout changes during investigation. If the final report is invalid, retry the investigation. If the checkout changes, inspect the reported directory and paths before continuing. Wait for active dispatches or Main takeover to finish. For enforced local read-only access to the owner baseline, use `--mode restricted` with a sandboxed ACP binding and Linux bwrap. For MCP pass `action: "explore"`, `task` and optionally `mode`. Use read-only credentials on external services.

For rework, run `h2 pair inspect --id ID`. Check `scope`, `reason`, `truncated`, `files` and `patch`. After examining the code and any external patches, record the read with `h2 pair inspect --id ID --candidate SHA` and include `--evidence-digest DIGEST` from `identity.evidenceDigest` for external patches. Read receipts only narrow subsequent comparisons. Check the cumulative candidate and merge explicitly. A full inspect patch marked `completeLocalPatch` covers the same local candidate. Check external evidence separately. Use `navigation` for review findings and changed paths. Report retained costs with `h2 pair stats --task-id TASK`. Keep missing values separate and count shared main turns once. For MCP use `explore`, `inspect` and `stats` with `task`, `dispatch_id`, `candidate`, `evidence_digest` or `task_id` as applicable.

## 2. How to Call Pair Tools

- **If you are an ACP Main Agent (`a*`)**: use the built-in MCP tool **`h2_pair`** (`action`: `status | result | bind | dispatch | steer | diff | takeover | finish | merge | merged | reject | rebase | rollback | reset | clear | compact | unbind`; supports `kind: "acp" | "cli"` and `argv`).
- **If you are a CLI Main Agent (`t*`)**: run `h2 pair ...` via shell (your `$H2_TERMINAL_ID` is detected automatically; **always single-quote `--title`/`--acceptance`/`--constraints`/`--verify` and use `<<'EOF'` so bash never expands backticks or `$VAR`**):
  ```bash
  h2 pair status --compact                         # Current task and latest summary
  h2 pair bind --agent codex                       # Bind headless ACP sub-agent (default)
  h2 pair bind --agent claude --cli                # Or bind background CLI PTY sub-agent (t*)
  h2 pair dispatch --stdin --compact \
    --acceptance 'Reject excess requests with HTTP 429 and preserve the middleware signature' \
    --verify 'cargo test rate_limit' <<'EOF'
  Add per-client rate limiting to the router and cover the limit and reset boundaries.
  EOF
  h2 pair result --id ID --section verify          # Read worker checks or historical verification
  h2 pair result --id ID --section review          # Inspect findings before deciding on rework
  h2 pair diff --id ID                             # Review the cumulative candidate
  h2 pair diff --live                              # Snapshot the active checkout, including untracked edits
  h2 pair diff --path src/rate_limit.rs            # Inspect full patch for a file if truncated
  h2 pair diff --id ID --attempt                   # Rework delta when activeTask.nextActions includes attempt
  h2 pair steer --id ID 'Use token bucket instead of fixed window'
  h2 pair merge --id <dispatch_id> --candidate <sha>    # Confirm the reviewed candidate
  h2 pair rebase --id <dispatch_id> [--delegate]        # Rebase onto moved target in isolated worktree (--delegate sends conflicts to worker)
  h2 pair merged --commit <landed_sha>                  # After manual conflict resolution
  h2 pair reject                                        # Keep this checkout for rework
  h2 pair rollback --dry-run                        # Inspect actual files, conflicts and warnings
  h2 pair rollback --id ID --expected-tree DIGEST    # Confirm discard using the returned expectedTree
  h2 pair rollback --id ID                           # Undo a clean landing after preview
  h2 pair unbind --keep-sub                          # Detach an idle worker, stop review and keep its cwd until exit
  h2 pair rollback --force                              # Legacy records only, restores the entire snapshot
  h2 pair compact --focus 'keep the public API'   # Same task, high sub context: summarize in place
  h2 pair clear                                    # Drop worker context; restarts only the worker if in-place clear is unavailable
  h2 pair reset                                    # Stop the worker and the reviewer, then respawn fresh next time
  ```

Check `h2 pair result --id ID --section task` after compaction or takeover. It shows effective requirements, recent progress, attempts and outstanding acknowledgements. A plain steer appends. For a correction or replacement, pin `--rev-task-id TASK --rev-kind correct|replace --target-version N` to the revision being rewritten. Version 0 is the original goal. Delivery, worker confirmation and owner acceptance are separate. Use `metrics.exploreAcrossBinding` for the most recent 32 investigations even when reading one task's stats.

Use `--no-wait` (MCP `wait=false`) for independent work. Keep the dispatch ID. Check the latest `async-result` notice at a supported hook or on the next turn. For an authorized extra ACP Main turn, add `--wake-main` (MCP `wake_main=true`). A terminal cannot be woken by this option. A busy inbox, a pending question or permission, or a restart can defer delivery. Recover by ID with `result`, without dispatching the task again. An automatic notice never grants permission to merge or start new work.

Prefer `--compact` (MCP `compact: true`) for coding dispatches and status. For the exact dispatch, use `result` with `dispatch_id` and `section` in MCP. Check `files` for scope counts, `evidence` for any external changes or issues, `review` for findings and `verify` for diagnostics. Null checks did not report a result. Use full dispatch when you need the worker reply, which history does not retain. Never rerun a task just to read a log.

## 3. Worker delivery and rework

1. **Prepare Main.** For ordinary Git dispatches, check the current branch and `git status`, including staged and untracked changes. Tell the user before committing reviewed local changes or adding known build outputs to `.gitignore`. Stage only identified paths. Stop for secrets, uncertain ownership, concurrent edits or split staging. Do not push. Core requires a clean branch with no Git operation in progress. When the user does not want to commit current edits yet, `--from-dirty` (MCP `from_dirty=true`) dispatches from a temporary immutable working-tree snapshot without touching `HEAD`, branch or index; merging applies only the worker delta to the working tree and `pair rollback` reverts only that delta. A freshly bound worker (0 dispatches) should receive substantive implementation unless the user opts out; if the main worktree is dirty, pause and ask about a checkpoint commit or `--from-dirty`.
2. **Deliver.** A new task starts at Main's HEAD on `herdr2/task/<taskId>` in the isolated worktree. Commit only task files, run checks, leave the worktree clean and include the full `git rev-parse HEAD` as `head` in the completion report. Core checks the branch, linear history, clean state and SHA. It never stages or commits on the worker's behalf.
3. **Review and integrate.** The candidate is the worker's actual tip. Check worker evidence and independent review, inspect the cumulative diff (by path if truncated), then use `pair merge --id ID --candidate SHA`. Both checkouts must still be clean and at the expected commits. Integration fast-forwards the original branch. If the target branch advanced since the candidate base, `pair merge` returns `manual_required` with read-only `preflight` diagnostics (`aheadCommits`, `overlappingFiles`, `cleanMergeable`, `conflictFiles`); use `pair rebase --id ID` (or `--delegate` to hand conflicts to the bound worker in the isolated worktree) to re-pin onto the latest target tip so `pair merge` fast-forwards cleanly and keeps automatic rollback safe, or integrate manually and register the commit with `pair merged --commit SHA`. For a blocked permission or question inspect the pending request before answering.
4. **Return for fixes.** Use `pair reject` and dispatch again without `--new-task`. Append commits to the same branch. Never amend or rebase delivered history. The initial dispatch ID is the task ID. Each attempt gets a fresh dispatch ID. Inspect `diff --attempt` and the cumulative candidate before accepting. After two failures reassess retry versus takeover. An independent reviewer handoff still requires takeover for this task.
5. **Switch tasks.** Resolve pending work first. Use `--new-task` for unrelated work after a failure or rejection. A clean worktree switches to a fresh task branch at Main's current HEAD without `git clean`. Prior branches remain available. Preserve ignored files. Resolve collisions or changed ignore rules before retrying.

`--files` supplies hints. With `--strict-files` use relative paths or globs from the bound directory. In commit mode an out-of-scope delivery is refused and the commits remain available for repair. A later strict retry still checks undelivered changes. In snapshot mode check `revertedUnhintedFiles` for scope cleanup.

For legacy working-file inputs set `git config --local herdr2.pairDelivery snapshots` before a new task. Only this path uses `herdr2.workspaceBase` for Git dispatch. Restore the default with `git config --local herdr2.pairDelivery commits`. Existing tasks retain their mode. Older records keep snapshot semantics and workspace providers follow their own contracts.

### Worker receipt

When the dispatch offers a version 1 identity and local shell use is authorized, the assigned worker may pipe one JSON object (up to 16 KiB) to `"$H2_BIN" pair receipt`. Use the supplied identity and latest delivered `taskRev`, include `head` for Git commit deliveries, `changed`, `repos`, `targets` and a `workerCheck` with status and summary. Never print or save the environment key. If an acknowledgement is lost, retry only the same payload. After confirmation, reply in prose. Without the capability or permission use the standalone `<pair-result>` line.

Main can check `result --section summary` under `acceptance.receipt.ack`. Acknowledgement only confirms storage. Wait for settlement and inspect the candidate. For conflicting reports reconcile the actual edits and checks. For interruptions inspect retained work before considering another dispatch.

### Main takeover

1. Use `h2 pair takeover --id ID` on the latest failed or rejected worker dispatch. For MCP use `action=takeover` and `dispatch_id`. Main takes control of the worktree. Pair keeps the idle worker and reviewer sessions available for reading and reuse. Do not send them work during takeover. Inspect the recovery ref and findings, then edit in `execCwd`.
2. In commit mode, commit your changes on the retained task branch and verify the clean worktree. Run `h2 pair finish` or MCP `action=finish` to integrate directly. Optionally pin the task with `--id ID --task-id TASK` or `dispatch_id` and `task_id`. No self-review, reviewer turn or pending approval is required. Report `merged`, `applied` (still uncommitted) or `done` (no changes).
3. Conflicts leave Main in control. Resolve them and retry or register a manual commit with `pair merged --id ID --commit SHA`. Before rollback, run `h2 pair rollback --dry-run` and confirm with `--id ID --expected-tree TREE`. An unmerged commit-mode rollback closes the task and keeps its branch. For landed work preview and revert the whole task with `pair rollback --id ID`. Check `binding.takeover` after reconnecting.

A retry after a timeout or error continues in the retained checkout. Check `lastError` and the latest history record for failed background calls. Use `--new-task` to start unrelated work. Read the workspace notice before reusing earlier assumptions. If a failure snapshot was recorded, inspect it with `git show refs/herdr2/recovery/DISPATCH_ID`. Set `git config --local herdr2.workerCache true` before binding to enable private Cargo, Go and npm caches.

### External workspaces

Pair uses workspace provider v1 for projects with `.herdr2/workspace-provider`. After reviewing this executable, the owner can authorize the exact physical workspace root in the JSON array `workspace-providers.json` next to Core config.toml. Respect trust errors. Plain Git needs no provider configuration. Follow the workspace instructions. Core checks manifest integrity.

### AOSP Harness and Buildlink

Start Main in a trusted, configured Harness root with an authorized `.herdr2/workspace-provider` v1 entry point. Resolve pending tasks using the original version before upgrading an old template. Pair automatically prepares worktrees for the feature repositories. Edit inside the assigned checkout, using its own Buildlink configuration for remote sources. Deliver by making clean, linear `git commit`s in each isolated repository (`git commit` only task paths; never switch branches, merge or push yourself). Use feature-relative paths like `frameworks/base/foo` in file hints. Strict scope applies to the full candidate and preserves out-of-scope edits for repair. The `--verify provider:check` marker covers manifest integrity only. For provider-verified acceptance gates, pass optional `verification: {"target": "<target>", "required": ["build","deploy","device-check","feature-check"]}` (or any subset) on `h2_pair` `dispatch`; it does NOT grant device or build permissions, persists across rework/rebase/resume/merge, and requires a provider advertising capability `verification` (`op=verification`) returning fresh, sourceRestored, matching candidate/target, non-empty buildId and `PASS` for every required check before merge. Report compilation and device tests separately (`pair_progress` stage updates and `workerCheck` self-report remain distinct from provider-verified evidence in `result --section verify`).

Use `candidate.providerRepos` for individual base, commit and tree IDs. With this field populated, `candidate.commit` identifies the entire manifest. Inspect `diff --attempt`, then the cumulative diff. Use the full digest for `merge --id ID --candidate DIGEST`. Manual single-commit confirmation is unavailable for multiple repositories. If interrupted, inspect each repository before retrying. For authorized Harness worktree checks, `./bin/harness worktree build --target <target>` or `./bin/harness worktree test --target <target>` may be used only when explicitly authorized. For an authorized post-merge Buildlink build, run `./bin/harness candidate build --id "$DIGEST" --run "$BATCH" --command "$BUILD_CMD"` in the owner directory. Resume with `candidate job` and `candidate logs` using the same ID and batch.

### External review material

Use `h2 pair patch export --id ID --source REPO --stdin` or `--from-file PATH` for each external diff. Use the same label in the receipt's `repos` list and pass `--append` after the first batch. Main checks `externalPatches` and `h2 pair diff --id ID --external-repo REPO` (MCP `external_repo`). A missing, truncated or modified attachment requires re-export and a fresh review. Check `evidenceIssues`. Local checks, merge and rollback do not establish the state of an external repository.

## 4. Independent Reviewer Agent (optional, off by default)

When the user enables a reviewer (`h2 pair bind --reviewer <AGENT>`, rounds via `--review-rounds 1..=5`, default 2; remove with `--no-reviewer`), Core automatically runs an **independent reviewer** for eligible worker deliveries.

Default `prompt` mode uses read-only instructions and checks local changes after review. Tools can still write. Select `--reviewer-access restricted` (MCP `reviewer_access`) for ACP on Linux with bwrap and sandbox enabled. Core rejects non-read permission requests and mounts both local checkouts read-only. Unsupported configurations fail. Delegate diagnostics to the worker and arrange read-only access separately on each remote service.

0. Choose `--review auto|force|skip`. Changes after pinning invalidate approval. A failed worker check skips review.

1. The reviewer audits requirement completeness, logic/concurrency/edge-case bugs, and caller contract regressions (never style nitpicks) against the task spec and checkpoint diff, returning `review.verdict` + `findings` on the dispatch result.
2. `status == "changes_requested"` with `review.handoffToMain == false`: **audit the findings first** — drop false positives — then dispatch ONLY the valid issues as rework to the same sub-agent (the reviewer verifies resolution next round, so don't delegate brand-new unrelated work in the same round).
3. `review.handoffToMain == true` (max rounds reached): **stop dispatching this subtask**. Follow the Main takeover steps above, then report the actual integration result. Further re-dispatches of the same subtask return a `review_handoff` error even if the user sends another message or the file list changes. Use `--new-task` only for an unrelated assignment after resolving any pending candidate.
4. Reviewer failures keep the isolated checkout available for rework. A failed review cannot authorize a merge.
