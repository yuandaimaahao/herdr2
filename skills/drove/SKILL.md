---
name: drove
description: Multi-agent DAG orchestration inside herdr2. Coordinates specialized Role workers (`coder`, `tester`, `writer`, `illustrator`, `reviewer`, `researcher`) spawned as native headless ACP `a*` sub-agents under your session (`parent`), handles blocking worker questions (`inbox` / `reply`), verify gates, git/AOSP worktree merges, and adversarial reviews.
disable-model-invocation: true
---

# `/drove`: Multi-Agent Task Dispatch & DAG Orchestration

When invoked, you act as the **Coordinator** for a single Drove Run inside `herdr2`. Drove spawns workers as real `herdr2` headless ACP `a*` sub-agents parented to your session (`$H2_AGENT_ID` / `$H2_TERMINAL_ID`), so users can monitor every worker live in the bottom-left **Agents** tree and view the macro DAG in **Drove Web** (`h2 drove web`).

---

## 1. Choose the Right Execution Size

Run `h2 drove stats [RUN]` to compare outcomes, retries, handoffs, time and cost per task, role and agent/model. Only succeeded or failed tasks with author attempts count toward first-pass rates. Timings use finished intervals and merge nested review time within each task. The critical path measures recorded work, excluding approval waits. Check usage coverage before comparing costs; missing values are null with coverage counts. Core AI usage is separate and external coordinator usage is unknown. `reuse` separates actual worker warm/cold samples from `unknownAttempts` (exec, coordinator_takeover, other); `retryUsage` isolates retry cost/time; `acceptance` reports coverage-aware averages; `approvalExposure` reports per-task estimates and their union (not causal wall-clock latency); `planEstimates` is explicitly plan-based for duplicate verify/build/investigation estimates.

- Use `h2 drove explore "question" ["second question"] --wait` for 1–8 independent read-only research tasks (default concurrency 4, cap 8). Pass `--cwd DIR` with `--on MACHINE`. Requires updated Core, working Linux bwrap and a readonly researcher. Default is a fresh restricted ACP session per task; explicit `--reuse-researcher` reuses only an idle healthy same-Run readonly researcher with matching role/config/project/permissions (never writers/cross-Run; failures fall back to fresh equivalent sandbox). Reports are bounded and local evidence paths/lines are validated (reject absolute/traversal/symlink/out-of-range); external or unverifiable evidence is explicitly marked without network fetch. Pass selected findings to a downstream implementation agent task with `researchRefs: [{run, task, version}]` (required actual `executionVersion`, optional result hash); same canonical project root and eligible non-exec/non-explore/non-readonly agent target only, validated at dry-run and dispatch with stale-version rejection. Handoffs are injected as untrusted structured JSON data; they never change permissions, auto-add tasks, or auto-execute. Remote credentials must also be read-only. Continue with `h2 drove wait RUN` and `h2 drove show RUN --full` if interrupted.
- **Simple inline edit (1-2 small files)**: Handle directly in the current conversation.
- **Single delegated task**: Use `h2 drove quick`!
  ```bash
  h2 drove quick "Implement auth middleware" \
    --role coder \
    --cwd /path/to/repo \
    --verify "cargo test" \
    --worktree \
    --wait
  ```
- **Multi-task DAG (sequential, parallel, `foreach`, `when`, adversarial `review`)**: Write `/tmp/plan.yaml` and run `h2 drove plan`:
  ```yaml
  objective: Refactor storage layer and add tests
  maxConcurrency: 3
  verify: "cargo test"
  goal:
    autoComplete: true  # optional, requires Run verify
    autoRepair: true
    maxRounds: 2
  tasks:
    - key: impl
      title: Implement storage engine
      role: coder
      forkFrom: coordinator     # optional: inherit distilled/native context from coordinator or upstream task key
      channels: [storage-api]   # optional: subscribe to Run-scoped shared contract board (#contract:<seq>)
      isolation: worktree
      strictFiles: true         # Limit delivery to the paths below
      files: ["src/storage.rs", "src/storage/**"]
      review:
        mode: hybrid            # static (default) | breaker (throwaway adversarial test worktree) | hybrid
        maxRounds: 2
      spec:
        target: src/storage.rs
        change: |
          Implement indexed lookup and atomic persistence.
        acceptance: Clean unit tests and API compatibility
        verify: "cargo test storage"
    - key: audit
      title: Check storage with the attached device
      role: coder
      spec:
        target: .
        change: Run the device checks and report the commands and outcomes at completion.
        acceptance: Checks reported via worker_check
        verifyMode: worker          # independent (default) | worker | both; see notes below
    - key: tests
      title: Add integration tests
      role: tester
      deps: [impl]
      channels: [storage-api]
      spec:
        target: tests/storage_test.rs
        change: Write regression tests covering concurrent reads/writes.
        acceptance: Integration suite passes
        verify: "cargo test --test storage_test"
  ```
  Preview the graph with `h2 drove plan --dry-run`: besides validation, the preview prints read-only actionable warnings (JSON `warnings`) for overlapping writers (queue/split), ordered same-file tasks (merge/split), shared investigations, duplicate verify commands (use verifyPolicy), duplicate exec/build commands (converge), sensitive paths without review, and a single low-risk task (Pair/direct); warnings never block or mutate the plan. Runtime `wait` may add `advisories` suggesting replan or takeover after repeated failures. Preview the graph, then submit and monitor.
  Opt into duplicate full-command convergence only on a new plan with top-level `verifyPolicy`: select at least two tasks sharing the same non-empty full `spec.verify` and give each a distinct lightweight `localVerify` or, for agent tasks, `verifyMode: both` requiring a passed workerCheck (exec must provide localVerify). The full command then runs once at final Run verification on the integrated tree during complete/autoComplete; Run verify is derived or must already match (never overridden), cannot be weakened, and `complete --force` is rejected. Local checks still run per task/replay, failures block completion and require re-verification, rollback/merge invalidates verification, and no cross-task/baseline/environment result cache exists. Default per-task verification is unchanged without this opt-in. Use an updated Core on the target machine. Preview leaves the current Run unchanged. A rejected plan creates no Run or tasks. Forward references work within a batch. Both `when.task` and `foreachFrom.task` add dependencies, so check the reported path if Drove detects a cycle. Exec tasks with `outputSchema` must print a JSON value to stdout. Exec tasks can request inline `review` after verification. The reviewer sees the patch and up to 4096 characters of stdout. Keep secrets out of both. Resolve rejected or unavailable reviews before retrying. Omit `keepRegressionTests` for exec.

  Git task verification, replay verification and Run verification each use a disposable checkout. Use relative paths. Do not depend on files generated by earlier verification commands, ignored dependencies, or writes outside the checkout. Verification cannot run without an isolated Git snapshot. A source change during Run verification requires repeating `h2 drove complete`. A libtest filter that exits 0 after running zero tests is rejected with `[zero-tests]`. Correct the filter. That result does not start `goal.autoRepair`, and the Breaker does not treat a filtered-out run, timeout, cancellation, or missing command as a candidate defect. Non-test commands, genuinely empty suites, and mixed targets that still ran tests stay successful.
  ```bash
  h2 drove plan --file /tmp/plan.yaml --cwd /path/to/repo --dry-run
  h2 drove plan --file /tmp/plan.yaml --cwd /path/to/repo
  h2 drove web   # optional browser DAG view (opens automatically on local SSH host when remote)
  h2 drove wait --timeout 300
  ```

---

## 2. Role Routing (`Settings -> Drove`)

Roles (`coder`, `tester`, `writer`, `illustrator`, `reviewer`, `researcher`, plus custom roles) and their candidate `Agent + Model + Thinking Effort + Strengths + Note` plus optional global routing `note` (e.g., time-window or quota-cost policies) are configured by the user (or auto-configured via AI) in **`Herdr2 App -> Settings -> Drove`**.

- Assign tasks by `role:` in YAML or `--role` in CLI; add concise `tags:` (e.g. `[前端UI]`, `[后端架构]`, `[快速修复]`) or clear `title`/`files` so the Drove router automatically picks the candidate whose configured `strengths` and `note` best fit the task and current local time (with AI routing evaluation, Magpie quota skipping, and `#1 -> #2 -> #3` retry rotation). The worker task spec lists `files` beside the verify gate as advisory context; `strictFiles: true` opts that task into a hard repository-relative delivery scope instead (unsafe or empty scopes are rejected at plan/edit; out-of-scope edits block completion and are preserved, never auto-deleted; `**/` matches whole path components). Role access stays the configured restriction.
- `spec.verifyMode` picks the verification evidence (default `independent`): `independent` keeps the Core-run `spec.verify` command gate; `worker` (no `spec.verify` allowed) trusts only an explicit passed self-report — `worker_check: {status: "passed", summary: "<commands and outcomes>"}` on `drove_finish`, or `h2 drove worker done --check-status passed --check-summary "..."`; `both` requires the report AND the command. Missing, skipped or summary-less reports never pass a `worker`/`both` task; an explicit `failed` report never passes any mode and sticks to the attempt until re-reported. Exec tasks must stay `independent`. Coordinator `takeover`/`verify` follows the same contract (`h2 drove verify ... --check-status passed --check-summary ...` for `worker`-mode tasks).
- You can inspect all roles, candidate models, their `strengths`, and global/per-candidate `note` at any time via `h2 drove settings`; if you ever choose or override `--agent`/`--model` manually when spawning sub-agents, always read `config.note` and each candidate's `note` first and follow those constraints (e.g., avoiding double-quota models during restricted hours unless no alternative is available).
- Access guardrails are enforced in **two layers** (pre-tool ACP permission interception / `h2 drove worker guard-hook` before disk writes, plus post-turn baseline diff verification on completion):
  - Set `goal.reviewerAccess: restricted` for static inline and standalone reviewers on Linux with working bwrap. Each attempt gets fresh ACP read permissions and local read-only owner, checkout and evidence mounts. Unsupported hosts and breaker/hybrid reviews are rejected. Remote systems still need read-only credentials. Omit the field or set `prompt` for the default prompt-based policy.
  - `reviewer`: prompt-governed read-only discipline (`prompt-readonly` — unrestricted local/remote MCP reads & read-only diagnostics without tool prompts, auditing programmer-exported per-round `.patch` artifacts with post-turn local mutation revert/diff guards).
  - `readonly` (`researcher`): zero workspace edits permitted (ACP pre-tool auto-deny allowing external read-only MCPs + OS sandbox: Linux `bwrap --ro-bind` / macOS `sandbox-exec` / Windows `restricted-token` + diff check).
  - `scoped_write`, `writable` and `exec` tasks always run in separate worktrees. Local Git candidates come from the entire checkout at completion. Use `patch-init` and `patch-export` for an isolated external provider. Do not write to a shared remote checkout.
- **Minimal Strong-Schema Worker MCP & `#ref` Pointers**:
  - Every spawned ACP worker automatically receives a lightweight `drove` MCP server (`h2 mcp --profile drove-worker`) exposing only 3 tools: `drove_finish` (with the task's `outputSchema` dynamically embedded into `data`), `drove_ask`, and `drove_context` (supporting `target: "@task:<key>#data"` + `json_path` slicing and `#contract:<seq>` reads/publishes). CLI `h2 drove worker` remains available as a 100% compatible fallback.
  - Upstream `result.data` payloads larger than `512 B` are collapsed into `@task:<key>#data` pointers with JSON shape summaries so fan-in tasks stay lean.
- **In-Place Model Failover**:
  - On 429/rate-limit/quota errors, Drove automatically switches a healthy live worker session (`< 75%` context) to the next fallback model on the **same ACP adapter** in place without losing uncommitted worktree edits or session history. You can also switch a running worker's model manually via `h2 drove route <task> --model <model> --in-place`.
- Read the workspace notice on reuse. Warm Drove checkout reuse switches tracked files non-destructively (`--no-overwrite-ignore`, zero `git clean`) so ignored build caches (`node_modules`, `target`, `dist`, `.env`) remain intact; on ignore-rule relaxation or path collision, reuse refuses in-place switching, preserves the old checkout untouched, and allocates a fresh checkout. A Git agent retry restores eligible unfinished edits only on the original branch and baseline from the actual immutable recovery ref recorded for the failed attempt. Inspect `git show refs/herdr2/recovery/ATTEMPT_ID` if the baseline changed. If the failed checkout also has ignored, sensitive or staged/worktree-split changes, the snapshot is only partial and the task stops in `rework` with the checkout retained; clean or fix it before retrying because auto-retry and cleanup will not clear uncovered data. Set `git config --local herdr2.workerCache true` before starting workers to persist per-checkout Cargo, Go and npm caches across refreshes.
- Checkout maintenance: `h2 drove worktrees [--run RUN]` is read-only and shows occupied, retired/quarantined and orphan checkouts. `h2 drove gc` previews; `--apply` only retries recorded retirements after ownership/path/occupancy/coverage checks and never deletes quarantined files or orphans. `h2 drove recovery list|inspect|restore --repo REPO --to DIR` handles only Drove refs. Worker environments cannot run these commands.
- New Git writers in the same ready batch share a baseline. The repository Git setting `herdr2.workspaceBase` selects `auto` (default, working files if dirty), `snapshot` or `head`. Snapshot merges apply only worker changes without moving HEAD or touching the real index. Downstream tasks see accepted changes.

Writers require a named Git branch with a commit or a trusted workspace provider with isolation support. A single writer still requires isolation. Resolve any preflight error before retrying.

---

A v1 workspace provider must be authorized in the JSON array `workspace-providers.json` beside Core config.toml. Use the canonical owner root and respect trust errors. A compatible provider returns `delivery.providerBase` and a pinned manifest digest in `delivery.providerHash`. Use that digest for approval. For AOSP Harness, resolve old tasks before upgrading to the v1 template. Core requires the authorized provider for isolation and a pinned manifest for integration. Keep the source repositories on the configured feature branch. Harness integrates each repository by fast-forward and reports per-repository revert IDs in `providerReverts`. The archived review diff is for inspection. Use the main Harness for explicit builds after merge.

## 3. Event Loop & Handling Worker Messages

The coordinator gets a short worktree summary on new turns. Use `h2 drove diff --all --run RUN` for paths shared by workers or the coordinator and `h2 drove diff TASK --live` to see current edits. Overlaps are advisory. Live views never authorize a merge.

- For incremental updates use `h2 drove recap RUN --since-ms CURSOR --budget-bytes 32768`. Check omitted counts before advancing cursorMs. Review metrics, history and outstanding decisions. With `goal.reminders`, acknowledge the current notice using `h2 drove ack-notice RUN NOTICE`. This does not handle messages. Only a new live local session can use `h2 drove resume RUN --takeover` after coordinator closure.
- The coordinator session receives automatic bounded context recovery from the same recap/nextActions data: one `<h2-drove event="recovery">` block with objective, task progress, blockers, pending candidate approvals and next actions on its first real turn, after coordinator takeover/generation change, `/clear`, `/compact`, or Codex PostCompact, then only bounded `<h2-drove event="changed">` hints when state changes. At safe CLI tool boundaries (`PreToolUse`/`PostToolUse`), Drove can also surface a one-shot `<h2-drove event="changed">` notice without consuming full recovery and skips redundant deferred `pty_send` injection for that same fingerprint. `GET /api/runs/:id` exposes read-only `coordinatorAwareness` diagnostics (`launchSource`, `hookStatus`, delivery/pending notice state). Auxiliary hooks and `[drove]` notifications do not consume recovery; slash turns inject nothing; stale sessions/generations and other sessions receive nothing; recovery is read-only and never changes authorization or task state.
- Only authorize idempotent work under `goal.recovery.<taskKey>`. Optional retryOnce, repairHint and after/split each allow one bounded step after normal retries. Exec does not support repairHint or split. Use goal.individualPaths to require individual review of repository-relative files or directories. Review pending decisions manually. To resume a stopped batch, review the remaining candidates again in order and use `h2 drove approve RUN --resume BATCH --file remaining.json`. Inspect uncertain landings individually.

For long runs use `h2 drove recap RUN --limit 12` to restore the objective, recent task summaries, blockers and review decisions. A nonzero omitted count means you need the full wait snapshot. For failed attempts, inspect the evidence and follow the recommendation only when appropriate. `h2 drove inspect TASK --compact` gives a transcript-free one-glance summary (status, candidate, workerCheck, verify-log presence, review verdict), and `--section verify|review|files|evidence|failure` returns just that slice. Use `h2 drove retry TASK --from-attempt ATTEMPT` for a safe retry, include `--hint` for a worker repair, or edit/add tasks when the cause recurs. Never retry a side-effectful command without checking what already happened.

For multiple approvals use `h2 drove candidates RUN --json` and continue with `--offset` from nextOffset. Enable `goal.batchApproval` explicitly in the plan for low or medium risk. The default is off. Read each eligible patch, then select only reviewed entries by writing a JSON array of {taskId, candidate, reviewId} to a fresh coordinator-controlled file. Use `h2 drove approve RUN --file reviewed.json` with at most eight entries. Review high-risk items individually. Preflight errors block the entire selection. A runtime failure stops after previous successes, so read merged, failed and remaining and refresh candidates. Never pipe a page directly into approval. On `inspect_integration`, inspect HEAD and working files against the pinned diff before any individual decision. An interrupted write may already have landed.

1. Run `h2 drove wait RUN` between decisions. After reconnect, use `h2 drove wait RUN --now --json` and follow `nextActions`. Answer `reply` by message ID, inspect failures and escalate `user_decision` to the user. At `awaiting_approval`, inspect `h2 drove diff TASK` and the coordinator branch. The task and its dependents remain unsettled. Choose one action and wait again.
   - `h2 drove merge TASK --candidate SHA` accepts the reviewed Git candidate. Unrelated dirty edits and staged changes stay intact.
   - Core can replay parallel candidates and rerun configured verification in isolation. On `manual_required`, read the structured `preflight` diagnostics (`aheadCommits`, `overlappingFiles`, `cleanMergeable`, `conflictFiles`) and run `h2 drove rebase TASK [--candidate SHA] [--delegate]` to replay the pinned candidate strictly inside its isolated worktree (recording a `refs/herdr2/recovery/drove_rebase_*` ref and superseded `priorEvidence`, and optionally delegating conflicts to rework), or resolve conflicts yourself, verify, and run `h2 drove merged TASK --candidate SHA --commit LANDED_SHA` with the real landed commit.
   - If reviewer infrastructure fails (`reviewer_unavailable`), Drove keeps the pinned candidate and worktree intact, parks the task in `blocked` (`execPhase: review`) without incrementing `task.failures` or consuming review circuit / post-handoff review slots, and lets you retry review after fixing reviewer availability.
   - `h2 drove reject TASK --candidate SHA --reason TEXT` requests edits in the retained checkout. `h2 drove rollback TASK --dry-run` previews the discard/revert without mutating anything: it returns the mode, affected paths, blockers, would-invalidate keys (deps/when/foreach edges) and an `expectedTree` fingerprint over the checkout, task, run and downstream state. Confirm with `h2 drove rollback TASK --candidate SHA --expected-tree TOKEN`; a drifted checkout, moved HEAD or changed downstream graph refuses with `rollback_stale` and mutates nothing. The plain `h2 drove rollback TASK --candidate SHA` form still discards pending work, reverses an applied snapshot delta or reverts a safe isolated Git landing — but a pending discard whose checkout drifted since its pin is refused until a fresh preview confirms it. Provider deliveries have no non-mutating preview (fail closed). Mixed manual landings must be undone manually.
   - Every decision requires the original candidate SHA or harness digest from the inspected diff. On `downstream_busy`, resolve active descendants and undo landed descendants first. After a revert, inspect `invalidated`, retry the reverted tasks in dependency order and run `complete` again. If a rollback was interrupted, inspect the checkout before resuming.
   - Read pending candidates incrementally with `h2 drove inspect TASK --since-read` (coordinator only): first read returns the full patch, later reads return `unchanged`, and a same-base rework returns only the previous-tree→current-tree delta, reversions included. A changed base, coordinator transfer, missing tree or unsupported delta falls back to the full patch. Acknowledge what you read with `h2 drove inspect TASK --record-read --candidate SHA`; receipts are stored outside the task, so batch approvals and execution versions are never touched. Reading mutates nothing. Provider manifest candidates additionally require the `--evidence-digest` shown by the unfiltered `--since-read` output (recomputed at ack; drifted or truncated evidence is rejected and never collapses to `unchanged`), and `--since-read --path repo/file` narrows a Git or provider full read or delta to one literal path (`completeLocalPatch` is true only for an unfiltered full Git patch; `navigation` lists the bounded review order). `--record-read --path` is rejected, so a filter never acknowledges a partial read.
   - Verify or Review drift blocks approval. Restore the verified tree or explicitly refresh the patch and verify again. Cancellation during integration returns `merge_in_progress`. Wait for the merge result.
2. Check unread coordinator mail at any time:
   ```bash
   h2 drove inbox
   h2 drove reply <msg_id> "Use port 8080"
   h2 drove ack <msg_id>
   ```
3. Inspect failures, dynamically reshape pending tasks, or intervene cleanly:
   ```bash
   h2 drove inspect <task_key_or_id>
   h2 drove send <task_key_or_id> "Check edge case X" [--interrupt] [--kind append|correct|replace] [--target-version N]
   h2 drove edit <task_key_or_id> [--change "..."] [--deps a,b | --clear-deps] [--worktree]
   h2 drove route <task_key_or_id> --model <model> --in-place
   h2 drove cancel <task_key_or_id> [--skip-ok]
   h2 drove retry <task_key_or_id> --hint "Fix test assertion" [--role tester] [--fresh]
   ```
   - `h2 drove send` pins mid-flight guidance as a versioned `specRevision` (`append` by default; `correct`/`replace` require `--target-version N`, where `0` targets the original `spec.change`, and invalid/superseded targets fail closed with `invalid_revision`). Workers report the implemented revision via `drove_finish(..., spec_revision)` or `h2 drove worker done --spec-revision N`; `h2 drove inspect` shows `specVersion`, `effectiveChange`, `specReceipt` (`current`/`behind`/`missing`/`unknown_future`), and `unconfirmedRevisions`. Rework and takeover prompts inject only the active effective spec.
4. With `goal.autoComplete: true`, Core runs the required Run verification once decisions are clear, independently of the waiter. A repair task still requires normal candidate approval. Check `run.status`, `pauseReason` and `verifiedAt` before reporting success. A failed or interrupted check requires inspection and explicit completion. Without auto-completion, run the command below when `nextActions` includes `complete`.
   ```bash
   h2 drove complete --summary "Implemented and verified storage refactor"
   ```

---

## 4. Review 熔断与主 Agent 接管协议（强制规范 / Review Circuit-Breaker）

为避免对抗式 Review 陷入无限打补丁与二阶故障注入的收益递减循环，Drove 对**所有 Review 流程**（含 `task.review` 对抗审查门禁与独立 `role: reviewer` 任务，覆盖自动修复与手动 `h2 drove retry`）强制执行三段式熔断状态机：

接管修复时请使用通知中的隔离工作区，终审通过后再决定是否合入。推荐用显式接管协议：

```bash
h2 drove takeover <task> [--run RUN] [--candidate SHA]   # 持有保留的隔离检出，返回 worktree + 交接证据 + fencing token
h2 drove diff <task> --run RUN --attempt <ATTEMPT>       # 只看该 attempt 本轮起点到终点的差异（含撤销）
h2 drove revert-round <task> --run RUN --token <TOKEN> --attempt <ATTEMPT> --file <PATH> --dry-run  # 精确文件撤回预览（返回 expectedTree）
h2 drove revert-round <task> --run RUN --token <TOKEN> --attempt <ATTEMPT> --file <PATH> --expected-tree <TOKEN>  # 显式 apply
#   直接在返回的 worktree 中编辑修复（pending 候选必须回传 diff 中看到的精确 candidate SHA）
h2 drove verify <task> --run RUN --token <TOKEN> [--summary "..."]   # 以可归属的新 attempt 验证协调者改动
#   验证失败不消耗 review 名额，保留持有权，修好后可再次 verify
h2 drove takeover <task> --release --run RUN --token <TOKEN>         # 安全退出（保留已有编辑）
```

`takeover` 之后 scheduler、retry、edit、cancel、候选决策、批量审批与自动恢复都被隔离；`verify` 复用隔离验证、角色范围、漂移与 review 门禁，成功只产出待显式 `merge` 的冻结候选，绝不自动合入；post-handoff 终审只在验证通过后消耗唯一名额。独立 reviewer 任务、`awaiting_user_decision` 熔断、Provider 或缺失检出均拒绝接管（fail closed）。

增量返工与安全撤回：每轮 attempt 保留自身实际起点（`h2 drove diff TASK --attempt ATTEMPT` 只显示本轮起点→终点，含撤销旧改动；默认 diff、`strictFiles`、审批与合入仍为累计固定候选）；旧数据或无可靠 Provider 对比时明确提示仅累计，reviewer 在返工/后续 review 轮优先获取本轮差异并保留累计补丁上下文。接管 Git 检出后如需撤回所选 attempt 的本轮误改，先 `h2 drove revert-round TASK --run RUN --token TOKEN --attempt ATTEMPT --file PATH --dry-run` 获取 `expectedTree`，再 `--expected-tree TOKEN` apply：仅恢复该 attempt 自己的轮次起点，保留更早轮次与现有读写权限，校验终点/接管/当前内容、缺失状态、可执行位与指纹，拒绝接管后新手改、冲突、暂存、未跟踪/忽略、符号链接/硬链接、属性转换、敏感路径、越界与旧数据；先保存 `recoveryRef`，并在写文件前使旧候选/证据失效，失败后必须重新 verify/review/approval。无 `verifyPolicy` 的旧 Run 保留历史批次指纹与 reviewId 绑定，升级前中断批次仍可 `--resume`。

1. **连续 2 轮 Review 未通过 → 熔断并转交主 Agent 亲自接管（`handoff_to_coordinator`）**：
   - 当某个审查任务或被审查节点连续 **2 轮** 未通过时，Drove 立即触发熔断并向 Coordinator 发送高优 `escalation` 通知，汇总前两轮的关键未通过项。
   - 此时**停止**常规 worker 修复-review 循环，**禁止**通过 `h2 drove add` 新建重复 review 任务绕过熔断，必须由 **主 Agent（Coordinator）亲自阅读代码与分歧点并直接修复、完成本地验证**。
2. **主 Agent 接管处理完成后 → 仅允许再 Review 1 次（`post_handoff_review`, 1/1）**：
   - 主 Agent 完成直接修改并确认测试通过后，执行 **1 次** `h2 drove retry <task>` 触发唯一一次终审复核（post-handoff review）。
3. **终审复核仍不通过 → 硬熔断并立即上报用户（`awaiting_user_decision`）**：
   - 若这一次复审**仍未通过**，Drove 进入硬熔断状态 `awaiting_user_decision`，默认拦截所有后续 `h2 drove retry`（返回 `409 review_circuit_open`）和无 `--force` 的 `h2 drove complete`。
   - 主 Agent **必须立即停手向用户汇报**：
     - 当前状态与历轮 review 的关键未通过项；
     - 仍未通过的核心分歧点及其实际影响；
     - **主 Agent 自己的明确处理建议**（例如：接受现状直接收口 / 简化设计规避过度复杂 / 定向继续修某项）。
   - **必须等待用户明确拍板后再行动**：
     - 用户批准定向继续修并再审：`h2 drove retry <task> --user-override --override-reason "<用户决策说明>"`（每次 override 仅放行 1 轮受控复审）；
     - 用户批准接受现状直接收口：`h2 drove cancel <task>` 后 `h2 drove complete`，或直接 `h2 drove complete --force`。

---

## 5. SSH Remote Transparency

Append `--on <machine>` to operate on a connected remote `herdr2` host (`h2 drove plan --on rohan ...`, `h2 drove wait --on rohan ...`). Local `Drove Web` (`127.0.0.1:7799`) automatically aggregates and proxies `<machine>/<run_id>` Runs and streams remote SSE events.
