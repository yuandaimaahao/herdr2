# h2 manual (herdr2)

`h2` (`herdr2`) combines real Ghostty/PTY workspace terminals (`t1`, `t2`, ...) for human interactive sessions with a headless ACP (Agent Client Protocol) orchestration runtime (`a1`, `a2`, ...) for subordinate agents. Called ACP sub-agents receive `terminal: false` and `fs: false` capabilities, zero PTYs, and zero terminal environment variables (`TERM`, `COLORTERM`, `TERM_PROGRAM` are omitted), and open no terminal panes in `Herdr2`.

- Inside an ACP sub-agent, `$H2_AGENT_ID` holds your address (`a1`, `a7`, ...) and `$H2_AGENT_SOCKET` points to the daemon socket. Inside a workspace PTY terminal, `$H2_TERMINAL_ID` holds `t1`, ... and `$H2_TERMINAL_SOCKET` points to the same socket, so launching `h2 run` or `h2 mcp` from a workspace automatically parents child ACP sub-agents to that terminal.
- Agents you launch default to becoming your children (they receive `<h2>` tags on inter-agent messages and exit automatically when you exit or are closed unless `--outlive-parent` is passed).
- **Keep & reuse warm sub-agents (do NOT `h2 kill` after a task)**: Healthy ACP sub-agents stay idle after completing a turn and preserve their loaded repo context and prompt/KV cache. Before calling `h2 run`, check `h2 ls` and reuse an existing idle child via `h2 send <name> "..."` for related follow-up tasks (saves input tokens and cold-start overhead). Never `h2 kill` a healthy sub-agent just because a turn finished — let it stay warm until you (its parent) close, and only `h2 kill` if a child is stuck/broken, context-bloated on an unrelated task, or explicitly requested by the user.
- Piped output is JSON except `run` (waited), `exec`, `read`, and `file read` (text unless `--json`).
- Run `h2 --help` for commands or `h2 <command> --help` for exact flags.

## Launch an ACP agent

Built-in presets for `--agent` (or positional first argument): `agy`, `claude`, `codex`, `opencode`, `copilot`, `grok`, `dsh`, `kimi`, `qwen`, `pi`, `hermes`, `glm`, `zcode`, `trae`, `qodercn`. Custom command lines work via `--agent "python3 my_acp.py"` or positional argv `h2 run -- python3 my_acp.py`.

```sh
# Check reusable Markdown templates in ~/.config/herdr2/templates/*.md
h2 templates

# Launch with preset + initial prompt in background
h2 run --bg --name reviewer --cwd /path/to/repo --agent claude --prompt "Review src/x.rs only. Report findings via h2 send $H2_AGENT_ID."

# Wait for an agent to finish or block (or pass --no-timeout inside a background command runner)
h2 wait reviewer
h2 wait reviewer --no-timeout

# Launch a template (instructions from template body + task argument)
h2 run --bg --name worker reviewer "Check src/acp/mod.rs for edge cases"
```

Overrides on `run`: `--model <MODEL>`, `--mode <MODE>`, `--system-prompt <TEXT>`, `--permissions <approve-all|approve-reads|deny-all|ask>`, `--no-mcp`, `--keep`, `--rm`, `--no-notify`, `--outlive-parent`, `--label k=v`, `--on <machine>`.

Never use shell `&` or `sleep` polling for agents: use `h2 run --bg` with `h2 wait` (or your host's background command runner).

## Non-blocking waiting (for hosts with background command execution)

If your host supports running shell commands in the background, do not block your active turn waiting synchronously:

1. Start child agents with `h2 run --bg --name <name> ...`.
2. Run `h2 wait <name> --no-timeout` (or `h2 wait --children all --no-timeout`, or `--children any --no-timeout`) in **your host's background command runner**:
   - **Claude Code / `dsh`**: call `Bash` with `run_in_background: true` (wakes you via task notification on exit).
   - **Antigravity (`agy`)**: call `run_command` with short `WaitMsBeforeAsync` (e.g. `500`), then end your turn; reactive wakeup resumes you when `h2 wait` exits.
   - **Codex CLI**: call `exec_command` (yields to a background `session_id` after ~10s) and read completion via `write_stdin`.
3. Once `h2 wait` finishes (`status`, `exit`, `output`, or `message`), inspect with `h2 read <name> --last` or resolve `blocked` permissions with `h2 approve` / `h2 deny`.
4. If your host does not support background commands, run `h2 wait <name>` synchronously (default 180s check-in; re-run on `timeout`) or omit `wait` and let `notes` / `h2 send` deliver updates.

## Coordinate, steer, and read transcripts

```sh
h2 ls                                   # list live agents (--all includes finished)
h2 get worker                           # full JSON/summary agent state
h2 send worker "Also inspect error.rs"  # queue prompt into serial ACP inbox
h2 send worker --image shot.png "Fix this layout bug" # attach native ACP image/resource blocks (--resource, --resource-link)
h2 inbox ls|edit|rm worker ...          # inspect, edit, or remove queued prompts before turn starts
h2 send worker --steer "Stop that; inspect foo.rs instead" # cancel active turn & deliver next
h2 read worker                          # rendered JSONL transcript
h2 read worker --last                   # final assistant message from latest turn
h2 read worker --lines 50               # trailing 50 rendered transcript lines
h2 read worker --from-turn 2 --to-turn 5 # slice specific turn range for handoff lookup
h2 read worker --wait --last            # wait for current turn to settle, then read --last
h2 handoff worker --kind handoff --preset codex --prompt "Finish tests" # cross-provider context handoff
h2 handoff worker --kind side-chat --into main --prompt "Merge back"    # merge/deliver context into existing target
h2 interrupt worker                     # send ACP session/cancel without killing process
h2 kill worker                          # ONLY when stuck/broken or requested; do NOT kill healthy idle sub-agents after a task (reuse via `h2 send`; they auto-exit when parent closes)
h2 rm worker                            # remove a finished agent record
h2 keep worker [--off]                  # resume crashed/restarted agent via session/load
h2 label worker env=staging             # set or clear labels (`env=` removes)
h2 put worker ./payload.bin             # stage a file beside the agent or terminal
h2 attach t1                            # inspect a live PTY workspace terminal (Ctrl-\ then d)
h2 keys t1 enter                        # send named keys (enter, esc, ctrl+c, ...) to a PTY
h2 events                               # follow ordered lifecycle events as JSON lines
```

Messages sent from one ACP agent to another (when `notes != false` in `~/.config/herdr2/config.toml`) are attributed with `<h2 from="...">...</h2>` tags (and `reach="h2 send <addr> when done or stuck"` for ACP parents). ACP agents cannot inject terminal input into PTY terminals (`t*`); terminal coordinators receive results exclusively via `h2 wait` and `h2 read`.

Wait reasons:
- `status`: target is now `idle`, `done`, `blocked`, or `error`.
- `exit`: target process exited (`exit_code` / `signal`).
- `output`: `--output TEXT` matched streamed transcript output.
- `message`: a caller queued a prompt into your inbox while you waited on children (inspect inbox).
- `timeout`: default 180s check-in (unless `--no-timeout`); call `h2 wait` again to continue waiting.

## Permission policy (`approve-reads` default)

`session/request_permission` is evaluated against `default_permissions` (or `--permissions` / template `permissions`):
- `approve-reads` (default): automatically approves read-only tool kinds (`read`, `search`, `think`, `fetch`, `list`, `glob`, `grep`); transitions to `blocked` on mutating/execution requests (`edit`, `write`, `execute`, `delete`, etc.), sets `pending_permission`, and notifies parent with `<h2>...</h2>`.
- `approve-all`: auto-approves every permission request (when an allow option is offered).
- `deny-all`: auto-denies/cancels every permission request.
- `ask`: holds every permission request in `blocked`.

Resolve a `blocked` agent:
```sh
h2 get worker                  # inspect pending_permission or pending_question
h2 approve worker              # approve permission (or --option <option_id>)
h2 deny worker                 # deny/cancel permission (or --option <option_id>)
h2 answer worker --answer "1"  # answer structured ACP question (or --content '{...}' / --cancel)
```

## CLI-first orchestration (no MCP required)

Use the `h2` CLI directly together with your host's shell / background command runner. Set `inject_mcp = false` in `~/.config/herdr2/config.toml` if you also want ACP child agents to use `h2` CLI + `herdr2` skill without auto-injecting `h2 mcp`.

## Non-agent commands, files, and machines

- `h2 exec [--on box] [--cwd dir] <cmd>`: execute plain non-agent commands directly (no ACP, no PTY); returns exact stdout/stderr and exit code (`-i` feeds stdin).
- `h2 file read|write|edit [--on box] <path>`: read lines (`--offset`/`--limit`), atomically write stdin, or exact-match replace (`--old`/`--new`).
- `h2 machine add|ls|login|update|rename|rm`: orchestrate agents across SSH (`--port`, `--user`, `--password-file <file> --consume`, `--install`) or custom `--via` hosts (`box/a7` addresses).
- `h2 server start|stop|status|restart`, `h2 update`, `h2 connect`, `h2 schema`: manage daemon, self-updates, stdio JSON-RPC bridge, and OpenRPC schema.
- `h2 adapter status [--refresh] | install | update | config [--all|--detected] [--on <machine>]`: inspect, auto-install, update, or configure managed ACP adapters (`claude`, `codex`, `pi`, `glm`) from the official ACP Registry into `~/.local/share/herdr2/adapters/`.
- `h2 checkpoint ls|snap|diff|rollback|bisect <target>`: inspect hidden Git ref snapshots (`refs/herdr2/checkpoints/<session>/<addr>/<turn>`), view pure authored turn diffs (`--from`/`--to`), locate regressions (`bisect --query`), or roll back conversation + files (`--to <turn> [--no-files] [--confirm]`).
- `h2 session ls|read [target]`: list historical workspace CLI agent sessions with full-access resume commands (`ls [t*] [--cwd dir] [--agent kind]`), or inspect structured historical session entries (`read <session_id>`).
- `h2 skill status|install|sync|ai-install [--on <machine>]`: inspect detected coding agent skill directories, install bundled Herdr2 skills (`herdr2`, `drove`, `drove-add`, `drove-setup`, `pair`), sync already-installed skills (`sync`), or let Core AI plan and apply skill setup (`ai-install`).
- `h2 cron ls|create|edit|pause|resume|run|cancel|rm|runs|run-trash|run-restore|run-purge|runs-empty-trash|output|status|tick|optimize-schedule`: manage manual (`manual`/`手动执行`), recurring (`30m`, `every 2h`, `weekdays at 9am`, `0 9 * * *`), or one-shot (`in 15m`, ISO-8601) tasks targeting headless ACP agents (`--kind acp --agent claude`) or interactive PTY CLI agents (`--kind cli --agent codex` / `--line`), with Core AI schedule parsing (`optimize-schedule`) and a run recycle bin (`run-trash|run-restore|run-purge|runs-empty-trash`). Every task has a unique monotonic number (`#1`, `#2`, ...); run by number with `h2 cron run #1` (`--mode current` default inside an Agent to execute inline in the current Agent context, or `--mode new` / `--new` to spawn a fresh Agent for multi-task orchestration). Supports `--keep-session`, `--reuse-session`, `--target <a*|t*>`, `--continuity`, `--context-from`, `--timezone`, `--grace-minutes`, `--repeat`, `--timeout`, and archived Markdown run outputs. Also exposed as the `h2_cron` MCP tool (mutations disabled inside cron runs).
- `h2 pair config|config-set|bind|unbind|status|result|ls|plan|explore|dispatch|steer|inspect|diff|stats|takeover|verify|merge|merged|reject|rollback|reset|patch` pairs a CLI or ACP main with a headless ACP sub-agent or a CLI sub-agent (`--kind cli`). Bind starts the worker eagerly unless you pass `--lazy`. Pair and Drove use the repository's `herdr2.workspaceBase` Git setting. The default `auto` captures current working files at task start, including local edits and ordinary untracked files. Local symlinks, ignored untracked files, selected caches, common credential filenames and changes over 16 MiB per file are excluded. Set `git config herdr2.workspaceBase head` to use committed code only or `snapshot` to always use a private snapshot. After integration, rollback or cancellation, dispatch on the same binding to reuse healthy workers and reviewers. The private directory refreshes in place. Rework keeps the original baseline, edits and `taskId`. Each attempt has a fresh `dispatchId`. Use relative paths with `--strict-files` to limit just this attempt. The final diff includes all retained edits. Check `revertedUnhintedFiles` when scope cleanup leaves no new edits (`workspace_changed`). A new user turn or disjoint file hints do not reset review handoff. Use `--new-task` to switch assignments after resolving any pending candidate. For interrupted or failed background attempts, inspect `lastError`, resolve the cause and retry. Each Verify runs from the candidate SHA (or task base) in a fresh detached checkout. See `verify.verifiedCommit`, `verify.reason` and `verify.changedFiles`. A check that edits source files blocks integration even on exit 0. Direct build outputs to a cache or a temporary path. A changed task returns `pending` after independent Verify (default 200 seconds, configurable with `--verify-timeout`) and optional Review (`--reviewer`, default two rounds). During work, use `h2 pair diff --live [--path PATH]` for a read-only snapshot against the worktree base. Inspect the pinned tree with `h2 pair diff`. Use `h2 pair merge --id ID --candidate SHA` to fast-forward a HEAD candidate or apply only a snapshot's worker delta as unstaged changes, `h2 pair reject` to retain the checkout for rework, or `h2 pair merged --commit SHA` after manual integration. The main owns conflict resolution. Unrelated local work stays intact. `h2 pair rollback --dry-run` previews discard, reversal of an applied delta or revert of an isolated commit. Mixed manual commits require manual reversal. Only legacy records support patch reversal and explicit `--force` snapshot restoration. Use `h2_pair` for the same decisions from ACP.
- `h2 pair plan --risk low|normal|high|unknown --files a,b --verify CMD` gives advice only. Pass `--new-task` for unrelated work. Address blockers and pending candidates first. High risk or rework merits independent review. Check `needsReviewer` before dispatch.
- Give `h2 pair dispatch` one verifiable outcome. Specify the behavior, module, constraints, acceptance criteria and exact check. The worker locates the implementation, callers and tests. Omit `--files` by default, use it for optional hints or combine it with `--strict-files` to limit edits.
- `h2 pair explore QUESTION` uses a fresh restricted ACP process and the owner baseline. Requires Linux bwrap and a sandboxed ACP binding. Check the cited paths and lines, call chain and open questions. Use read-only credentials for external services. Never substitute a writable dispatch.
- `h2 pair inspect --id ID` shows full or incremental changes. After reading, add `--candidate SHA` and, for external patches, `--evidence-digest DIGEST` from `identity`. Check truncated patches via diff. Always verify the cumulative candidate before explicit integration. `h2 pair stats [--task-id TASK]` reports measured subtotals and missing data. MCP actions use the same names with `files_hint`, `verify_cmd`, `task`, `dispatch_id`, `candidate`, `evidence_digest` or `task_id`.
- A CLI startup dialog returns `blocked` with a pending permission. Inspect the dialog. After the user authorizes it, `h2 approve SUB` resumes the original dispatch. Use `h2 deny SUB` to stop it. Poll the same dispatch ID and avoid duplicate dispatches.
- Prefer `h2 pair dispatch --compact` for coding and `h2 pair status --compact` for polling (`binding.latest` and `binding.activeTask`). MCP uses `compact: true`. Check `verify` and `review` (null means no result), then inspect the cumulative `pair diff --id ID` before merge. Use `h2 pair result --id ID --section summary|verify|review|files|evidence` for retained diagnostics, findings, scope and external material. MCP uses `action: "result"`, `dispatch_id` and `section`. Omit compact when you need the worker reply, which dispatch history does not store.
- Preview with `h2 pair rollback --dry-run`. Check `affectedFiles`, `conflicts` and `warnings`. For a discard, confirm with `--id ID --expected-tree DIGEST` from that preview. A changed checkout needs a fresh preview. For landed work use `--id ID` alone. The owner Git checks run again. Mixed commits need manual reversal.
- `h2 pair unbind --keep-sub` requires a live worker with no active dispatch. It detaches the worker, stops the reviewer and returns `keptSub` and `retainedWorktree`. On exit eligible edits are saved under `refs/herdr2/recovery/kept_*` before cleanup. Save excluded files yourself before closing the worker. Older targets reject the dedicated keep and confirmed discard RPCs.
- Pair review defaults to read-only instructions and local post-turn checks. For restricted ACP review use `--reviewer-access restricted --sandbox true` with a reviewer on Linux with bwrap. This mounts the owner and worker checkouts read-only and rejects non-read ACP permission requests. Remote rights and tools outside the ACP permission protocol require separate controls. Use Verify for builds.
- Pair reads isolated Git changes from pinned commits. For external projects use the owner root. A v1 `.herdr2/workspace-provider` requires its canonical owner path in the JSON array in `workspace-providers.json` next to Core config.toml. Users authorize trusted roots. Never self-authorize an unknown hook. Pair creates per-repository worktrees. Use `--verify provider:check` for integrity only. Review `candidate.providerRepos` and `pair diff --id ID`. Pass the full manifest digest in `candidate.commit` to `pair merge --id ID --candidate DIGEST`. Drove uses `delivery.providerHash` when `delivery.providerBase` is present. Use the workspace tool for explicit post-merge builds.
- For external review patches use `pair patch export --id ID --source REPO --stdin` or `--from-file PATH`. Match receipt repo names and add `--append` for subsequent batches. Inspect `externalPatches`, `evidenceIssues` and `pair diff --id ID --external-repo REPO`. Missing, truncated or changed evidence requires another export and review. Merge and rollback affect only the local candidate.
- In `pair status`, compare `binding.subState` with `binding.activeTask.phase`. Use its `nextActions` and `dispatchId`. An idle worker may still have a pending candidate. Use `pair diff --id ID --attempt` for the latest round when available. Pin guidance with `pair steer --id ID TEXT` and Main checks with `pair verify --id ID --task-id TASK`. Refresh on stale IDs before deciding what to do.
- After review handoff, a failure, or rejection, use `h2 pair takeover --id ID` to take control of the checkout. Pair keeps idle worker and reviewer sessions available for reading and reuse. Dispatch and steering stay blocked until takeover ends. Edit in the returned `execCwd`. Run `h2 pair verify --task-id TASK` with `--verify 'command'` if the task has no check. Inspect the new diff and explicitly merge with both the new ID and candidate SHA. Main checks do not imply reviewer approval. Failed checks leave Main in control. To abandon edits, preview with `h2 pair rollback --dry-run` and confirm with `--id ID --expected-tree TREE`. The MCP actions are `takeover` with `dispatch_id` and `verify` with `task_id` and optional `verify_cmd`.
- Pair and Drove Git workers receive a workspace notice after refresh. Treat the listed paths as data and reread relevant files. A measured context usage of 65% or more disqualifies a worker or reviewer from warm reuse. In-place failover during a running task has a separate policy.
- Inspect saved work with `git for-each-ref refs/herdr2/recovery/` and `git show refs/herdr2/recovery/ID` (dispatch or attempt ID). Recovery uses workspace snapshot filters. Remove an obsolete ref with `git update-ref -d refs/herdr2/recovery/ID` after confirming the work is safe. Pair retries retain the checkout. Use `--new-task` for unrelated work after resolving pending approval. Drove agent retries restore eligible edits only for the same task, branch and baseline. Exec retries rerun commands from the current baseline.
- To keep caches across Git checkout refreshes, set `git config --local herdr2.workerCache true` before spawning workers. Each managed checkout has private Cargo target, Go build and npm download cache directories outside its working files. Explicit environment settings take precedence. Removing the worktree removes these caches. Refresh still cleans ignored local files, including node_modules.
- `h2 im status|add|update|rm|start|stop|login|allowlist|test|send|logs`: manage native IM Bridge bots (Feishu/Lark, WeChat ClawBot, QQ Bot, Telegram) bound to headless ACP (`--mode acp`) or interactive PTY CLI (`--mode cli`) sessions with sender allowlist gating, and send proactive notifications (`h2 im send` / `h2_im_send` MCP tool).

## Persistence, recovery, and safety rules

- State lives in `~/.local/state/herdr2/<session>/` (`agents.json`, `transcripts/<addr>.jsonl`), config in `~/.config/herdr2/config.toml` (Windows: `%APPDATA%\herdr2\config.toml`), runtime sockets in `$XDG_RUNTIME_DIR/herdr2/<session>.sock`.
- Kept PTY terminals automatically set per-spawn `OSC7577_TOKEN` and support both the **Program Resume Protocol (`OSC 7577`)** and declarative **`[resume]` / `[resume.rules.<name>]`** rules (`detect = true`, `command`, `flags`, `dirs`, `except`) in `config.toml` so editors (`nvim`), `ssh`, REPLs, and custom CLIs resume in place across restarts and drop back to an interactive shell when exited.
- Side-by-side coexistence: `herdr2`/`h2` uses completely separate binaries, env vars (`H2_*`), sockets, and state paths from legacy `herdr-core`/`hc`.
- Never call `h2 server stop` or `h2 server restart` on a shared session unless requested; tests must use a dedicated `H2_SESSION` and scratch XDG paths.
- For incremental updates use `h2 drove recap RUN --since-ms CURSOR --budget-bytes 32768`. Check omitted counts before advancing cursorMs. Review metrics, history and outstanding decisions. With `goal.reminders`, acknowledge the current notice using `h2 drove ack-notice RUN NOTICE`. This does not handle messages. Only a new live local session can use `h2 drove resume RUN --takeover` after coordinator closure.
- Only authorize idempotent work under `goal.recovery.<taskKey>`. Optional retryOnce, repairHint and after/split each allow one bounded step after normal retries. Exec does not support repairHint or split. Use goal.individualPaths to require individual review of repository-relative files or directories. Review pending decisions manually. To resume a stopped batch, review the remaining candidates again in order and use `h2 drove approve RUN --resume BATCH --file remaining.json`. Inspect uncertain landings individually.

- Resume a long Run with `h2 drove recap RUN --limit 12`. Inspect omitted counts and fetch all decisions with `h2 drove wait RUN --now --json`. For a failed task, check the recommendation and side effects. Retry the observed failure with `h2 drove retry TASK --from-attempt ATTEMPT`, optionally including `--hint` for repair. Replan recurring failures with edit/add. Review handoff and user decisions take priority.
- Use `h2 drove candidates RUN --json` for up to eight pinned patches per page. Continue with `--offset` and nextOffset. Optional `goal.batchApproval` accepts off (default), low or medium. Review every eligible patch before explicitly selecting 1–8 entries. Pass a JSON array containing only taskId, candidate and reviewId per entry to `h2 drove approve RUN --file reviewed.json`. High risk stays individual. For `inspect_integration`, compare HEAD and working files with the pinned diff before acting. The write may have landed before Core restarted. On failure inspect merged, failed and remaining before refreshing. Do not resubmit blindly.
- Drove plans may set `goal.autoComplete: true` with a nonempty Run `verify`. Core verifies eligible Runs after approvals and pending messages are resolved, including after approved repairs. Without this option, call `h2 drove complete RUN`. Use `h2 drove wait RUN --now --json` after reconnect and follow `nextActions`. Use normal `wait` between decisions. Inspect the failure log before explicitly completing after a failed or interrupted check. Never infer approval or verification from `settled`.
- Preview a Drove plan with `h2 drove plan --file plan.yaml --dry-run` (alias `--validate-only`). This checks the graph and worktree prerequisites without creating or selecting a Run. Submit by dropping the flag. Use an updated Core on the target machine. A plan or batch addition is published as a unit. Forward references work within the batch. Fix duplicate keys, missing references or dependency cycles before resubmitting. `when.task` and `foreachFrom.task` add dependencies automatically. Exec tasks with `outputSchema` must print JSON to stdout. An exec task can request inline `review`. Core sends the patch and up to 4096 characters of stdout to the reviewer. Keep secrets out of both. A rejection or unavailable reviewer blocks delivery. Exec cannot keep Breaker-generated tests.
- Drove runs Git task and Run verification in disposable worktrees. Use relative paths and install dependencies inside the checkout if needed. Temporary outputs are discarded. A check that changes tracked inputs or HEAD fails. Run verification includes eligible uncommitted changes. If the source changes, retry `h2 drove complete`. Without a Git snapshot, verification fails closed. The checkout does not isolate external paths or services. A libtest command that exits 0 after matching zero tests is rejected (`[zero-tests]`, reason `zero_tests`). Fix the filter. Drove does not start `goal.autoRepair` for that result. A timeout, cancellation, missing command, or that filtered run is not a code defect, so the Breaker does not claim one. A non-test command, a suite that is actually empty, and a run where another target passed stay successful.
- `h2 drove status|web|probe` manages native Drove role-based multi-agent orchestration (Workers appear as `a*` sub-agents). A worker task spec lists `files` beside the verify gate as advisory context. Role access stays the configured restriction. Every writable, scoped or exec task requires an isolated worktree. Git tasks share the Pair workspace baseline policy. Downstream tasks capture accepted upstream work when they start. `h2 drove wait` returns `awaiting_approval` before downstream tasks can run. Use `h2 drove diff TASK --live` to inspect current work and `h2 drove diff --all [--run RUN]` to summarize active isolated tasks, including pending candidates. Owner prompts automatically include a bounded worktree summary. Shared paths indicate possible conflicts. The coordinator inspects `h2 drove diff TASK` and chooses `merge TASK --candidate SHA`, `merged TASK --candidate SHA --commit LANDED_SHA` after manual resolution, or `reject TASK --candidate SHA --reason TEXT`. Use `h2 drove rollback TASK --candidate SHA` to discard pending work, undo an applied delta or revert a safe Git landing. Snapshot merges preserve HEAD and the index. Cancellation during integration returns `merge_in_progress`. Wait for the result. All four decisions require the original reviewed commit or harness digest. Roll back downstream deliveries first. A successful revert invalidates the Run proof and skips dependent tasks until retry.
- `h2 ai status|settings-set|test|polish-prompt|predict-prompt|briefing|commit-message` inspects, updates, or invokes the shared Core AI assistant (prompt polishing, contextual prompt prediction, KV-cache metrics, terminal state arbitration, catch-up briefings, and Drove/notes helpers).
- Exit codes: `2` usage, `3` not_found, `4` machine_unknown, `5` unavailable, `6` invalid_params, `7` needs_target, `8` config, `9` blocked, `10` status_mismatch, `11` finished, `124` waited run/exec timeout.
