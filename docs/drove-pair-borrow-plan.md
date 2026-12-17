# Drove 借鉴 Pair 实施方案与落地记录

2026-12-17 · 适用于 Herdr2 原生多智能体编排引擎 Drove（`herdr-core/crates/herdr2/src/drove/`、`worktree/` 与 `drove-web/`）。代码基线：`9f8fe1344`（分支 `drove优化`）。

---

## 1. 基线对齐与设计边界

### 1.1 已与 Pair 共用的底座能力（不重复建设）
- 共享 `worktree` 数据安全闸门：`save_verified`、`RecoveryOutcome`、退居台账 `drove/retention.rs` 与只读盘点/维护命令 `h2 drove worktrees / gc / recovery`。
- Workspace Provider v1 协议与 AOSP Harness 多仓交付。
- 增量审阅与显式已读回执（`h2 drove inspect --since-read / --record-read`）、按轮次增量 diff（`h2 drove diff --attempt`）、非破坏性回滚预览（`h2 drove rollback --dry-run --expected-tree`）。
- 验证证据分层（`spec.verifyMode: independent | worker | both`）与基础 Coordinator 恢复上下文注入（`<h2-drove event="recovery" / "changed">` + `PostCompact`）。

### 1.2 明确不照搬 Pair 的三项差异
1. **保持默认独立验证（`verifyMode: independent`）**：Drove 面向多并发 DAG 自动推进，不将默认验证退化为仅信 `workerCheck`；需要仅自验时由任务显式配置 `verifyMode: worker | both` 或使用 `verifyPolicy` 归并重复全量验证。
2. **保持三段式 Review 熔断与显式 `merge`**：Drove 的 `takeover` 复用隔离验证、`post_handoff_review`（1/1）和显式 `merge`，不照搬 Pair 的 `takeover -> finish` 免二审直合。
3. **保持脏工作区快照基线与全无头 ACP Worker**：Drove 继续使用 `herdr2.workspaceBase=auto`（允许并发写入在脏主仓派生并增量合入）与无头 ACP `a*` + 3-tool 强 Schema MCP + OS 沙盒，不引入 `dirty_owner` 硬拒绝或后台 PTY CLI Worker。

---

## 2. 本轮已落地实施方案（P0-1 ~ P0-3 + P1-1 ~ P1-4b 全部完成）

| 编号 | 目标 | 核心实现位置 | 验收标准与不变量 |
| --- | --- | --- | --- |
| **P0-1** | **非破坏性 Worktree 热复用**（保 `ignored` 编译缓存，零 `git clean`） | [warm_reuse.rs](../herdr-core/crates/herdr2/src/drove/warm_reuse.rs)、[integrate.rs](../herdr-core/crates/herdr2/src/drove/integrate.rs)、[reuse.rs](../herdr-core/crates/herdr2/src/worktree/reuse.rs)、[integrate_tests.rs](../herdr-core/crates/herdr2/src/drove/integrate_tests.rs) | 热复用切换调用共享 `worktree::refresh_owned_worktree_keep_ignored`（`--no-overwrite-ignore`，零 `git clean`），保留 `node_modules`/`target`/`dist`/`.env`；仅对未回滚且非手工/非工作树增量的干净合入传递 `landed_candidate`；遇到 `.gitignore` 放宽或目标分支跟踪同名忽略文件时 fail-closed，原目录保持不动并分配新隔离目录。 |
| **P0-2** | **Reviewer 基础设施故障预算隔离** | [reviewer_outage.rs](../herdr-core/crates/herdr2/src/drove/reviewer_outage.rs)、[review.rs](../herdr-core/crates/herdr2/src/drove/review.rs)、[routes.rs](../herdr-core/crates/herdr2/src/drove/routes.rs)、[takeover.rs](../herdr-core/crates/herdr2/src/drove/takeover.rs)、[exec.rs](../herdr-core/crates/herdr2/src/drove/exec.rs)、[delivery.rs](../herdr-core/crates/herdr2/src/drove/delivery.rs)、[types.rs](../herdr-core/crates/herdr2/src/drove/types.rs)、[recap.rs](../herdr-core/crates/herdr2/src/drove/wait/recap.rs)、[drove-web/src/failure.ts](../drove-web/src/failure.ts) | 新增 `FailureKind::ReviewerUnavailable`（同步至 `drove-web` 契约与中英 i18n）。当全部 Reviewer 候选不可用（`502 reviewer_unavailable`）时：作者与 `exec` 任务停放为 `TaskStatus::Blocked` + `TaskPhase::Review`，**不增加 `task.failures`、不推进 `review_circuit`、不丢弃候选 ref**，清理 attempt/loop 状态并通知 Coordinator；`takeover` 中若已预占 `post_handoff_review_used` 则自动回退至 `HandoffToCoordinator`；`h2 drove retry` 保持工作区 `reserved` 并可安全重审。 |
| **P0-3** | **Merge Preflight 诊断 + 隔离 Worktree 变基（`--delegate`）+ `priorEvidence`** | [worktree/rebase.rs](../herdr-core/crates/herdr2/src/worktree/rebase.rs)、[drove/rebase.rs](../herdr-core/crates/herdr2/src/drove/rebase.rs)、[drove/cli/rebase.rs](../herdr-core/crates/herdr2/src/drove/cli/rebase.rs)、[drove/types/prior.rs](../herdr-core/crates/herdr2/src/drove/types/prior.rs)、[drove/delivery.rs](../herdr-core/crates/herdr2/src/drove/delivery.rs)、[drove/http.rs](../herdr-core/crates/herdr2/src/drove/http.rs)、[tests/drove/rebase.rs](../herdr-core/crates/herdr2/tests/drove/rebase.rs) | `409 manual_required` 附带只读 `MergePreflight`（`aheadCommits`、`overlappingFiles`、`cleanMergeable`、`conflictFiles`），人类终端输出精简预检摘要，`--json` 保留完整结构。新增 Coordinator 专用 `POST /api/tasks/:id/rebase`（纳入 `candidates` 安全围栏，拒绝 Worker Token）与 `h2 drove rebase TASK [--candidate SHA] [--delegate] [--on MACHINE]`：先写纯下划线命名 `refs/herdr2/recovery/drove_rebase_*`（兼容 `h2 drove recovery`），再在 detached 隔离目录变基；无冲突时更新基线、重钉候选、按需隔离重验并累加 `Delivery.priorEvidence`（`superseded: true`）；有冲突时默认安全 abort 还原原候选，`--delegate` 暂停变基并将冲突文件/恢复点写入返工提示，交回 Worker 解冲突（且在 `delivery::start` 保留 `prior_evidence`，`rollback` 在 `expected_tree` 校验前绝不提前变更工作区）。 |
| **P1-1** | **审阅导航（`navigation`）+ Git 单文件 `--path` 按需查看** | [inspect_nav.rs](../herdr-core/crates/herdr2/src/drove/inspect_nav.rs)、[inspect_read.rs](../herdr-core/crates/herdr2/src/drove/inspect_read.rs)、[cli/inspect.rs](../herdr-core/crates/herdr2/src/drove/cli/inspect.rs)、[tests/drove/incremental_inspect.rs](../herdr-core/crates/herdr2/tests/drove/incremental_inspect.rs) | `h2 drove inspect TASK --since-read --path <file>` 同时支持普通 Git 与 Provider 候选（覆盖 `full` 与 `delta`），`--record-read --path` 保持拒绝（绝不允许局部回执）；`completeLocalPatch` 仅在未过滤的完整 Git patch 时为 `true`；返回有界（上限 64 项）风险排序 `navigation`（`review_finding` → `deletion` → `changedSinceRead` → `source/configuration/binary` → 路径），自动聚合 review findings 行号（单文件去重上限 8 行）。 |
| **P1-2** | **版本化 Steer（`SpecRevision`）+ `drove_finish` 回执对齐 + `rebase` 路由围栏** | [types/revisions.rs](../herdr-core/crates/herdr2/src/drove/types/revisions.rs)、[types/attempt_parts.rs](../herdr-core/crates/herdr2/src/drove/types/attempt_parts.rs)、[spec_steer.rs](../herdr-core/crates/herdr2/src/drove/spec_steer.rs)、[routes.rs](../herdr-core/crates/herdr2/src/drove/routes.rs)、[protocol.rs](../herdr-core/crates/herdr2/src/drove/protocol.rs)、[mcp.rs](../herdr-core/crates/herdr2/src/mcp.rs)、[cli/inspect.rs](../herdr-core/crates/herdr2/src/drove/cli/inspect.rs)、[http.rs](../herdr-core/crates/herdr2/src/drove/http.rs)、[tests/drove/revisions.rs](../herdr-core/crates/herdr2/tests/drove/revisions.rs) | `h2 drove send TASK TEXT [--kind append\|correct\|replace] [--target-version N]` 为任务追加有界脱敏单调 `specRevisions`（未知或已被覆盖目标返回 `revision_superseded` / `invalid_revision` 且零副作用），返工与接管仅注入当前有效需求 `effectiveChange`；Worker 通过 `drove_finish(..., spec_revision)` 或 `h2 drove worker done --spec-revision N` 回传所实现的版本，显式区分 `current`/`behind`/`missing`/`unknown_future` 与 `unconfirmedRevisions`；同时将 `/api/tasks/:id/rebase` 纳入 `candidates` 安全围栏。 |
| **P1-3** | **Coordinator 感知诊断与非打扰式工具边界通知** | [awareness.rs](../herdr-core/crates/herdr2/src/drove/awareness.rs)、[context.rs](../herdr-core/crates/herdr2/src/drove/context.rs)、[notify.rs](../herdr-core/crates/herdr2/src/drove/notify.rs)、[http.rs](../herdr-core/crates/herdr2/src/drove/http.rs)、[pty_adapters/hooks.rs](../herdr-core/crates/herdr2/src/pty_adapters/hooks.rs)、[codex_hooks_tests.rs](../herdr-core/crates/herdr2/src/pty_adapters/codex_hooks_tests.rs) | `GET /api/runs/:id` 暴露只读 `coordinatorAwareness`（`launchSource`：`managed`/`shell`/`fresh_fallback`、`hookStatus`：`ok`/`core_unreachable`/`custom_settings`/`not_applicable`、恢复/提醒投递与待投递状态）；`pty_adapters::hooks::mid_turn_context` 在 `PreToolUse`/`PostToolUse` 工具安全边界合并 Pair 与 Drove 一次性 `<h2-drove event="changed">` 提醒且绝不消费完整 recovery；Hook 已送达当前指纹时 `notify.rs` 自动抑制重复延迟 `pty_send`。 |
| **P1-4a** | **`drove-web` Worktree 治理、Coordinator 感知条与交付上下文 UI** | [retention.rs](../herdr-core/crates/herdr2/src/drove/retention.rs)、[http.rs](../herdr-core/crates/herdr2/src/drove/http.rs)、[WorktreeGovernanceCard.tsx](../drove-web/src/components/WorktreeGovernanceCard.tsx)、[CoordinatorAwarenessBar.tsx](../drove-web/src/components/CoordinatorAwarenessBar.tsx)、[DeliveryMetaSection.tsx](../drove-web/src/components/DeliveryMetaSection.tsx)、[governance.ts](../drove-web/src/governance.ts)、[governance_and_awareness.test.ts](../drove-web/tests/governance_and_awareness.test.ts) | 在 `GET /api/health` 提供内存计算、路径脱敏的 `worktreeGovernance` 只读摘要（严守 `/api/worktrees` 与 `/api/worktrees/gc` 仅限 `internal_admin`）；在 `DaemonView`、`CoordinatorView`、`NodePanel`/`TaskAttemptCard` 中呈现隔离/孤儿告警、`coordinatorAwareness` 诊断条、`priorEvidence` 与 `specRevisions` 视图及对应 CLI 指引。 |
| **P1-4b** | **离线多任务 DAG 对照评估脚本** | [drove_eval.py](../scripts/qa/drove_eval.py)、[test_drove_eval.py](../scripts/test_drove_eval.py) | 纯 Python 标准库离线评估框架，覆盖 5 类 10 个基准用例（`parallel`、`contract`、`verifypolicy`、`research`、`review`）与 4 个对照臂（`solo`、`drove_default`、`drove_verify_policy`、`drove_hybrid_review`），支持盲评隔离、基线指纹防漂移、`verifyRunsVsDefault` 与 `warmReuseRate` 汇总及 `stopExpansion` 严重回归闸门。 |

---

## 3. 实施提交与独立验证记录

### 3.1 已合入提交（分支 `drove优化`）
- `d74b30d3f` + `912c1e75e` + `c93ad244e`（Pair 派单 `dp_72d5d8941c86` / `dp_f56bb3085766`）：P0-1 非破坏性 Worktree 热复用 + P0-2 Reviewer 基础设施故障预算隔离（含返工修复：排除已回滚交付、补齐 `cleanup_attempt` / loop session 清理与 `exec` 通知）。
- `7952c429e` + `e5ebd71c3`（Pair 派单 `dp_5a3e6d24d5ee` / `dp_9b94e9644948`）：P0-3 Merge Preflight 诊断 + 隔离 Rebase（`--delegate`）+ `priorEvidence`（含返工修复：下划线命名 `drove_rebase_*` 恢复引用、`rollback` 先校验 `expected_tree` 再 abort、`delivery::start` 保留 `prior_evidence`、人类可读 CLI 预检提示）。
- `b6f289f85`（Pair 派单 `dp_4b96820240a7` / `dp_a3ae9f61ecd9`）：P1-1 审阅导航 `navigation` + Git `--since-read --path` 按需查看。
- `1acd4adc2`：阶段一文档与契约同步 + `worktree/reuse.rs` 告警清理。
- `2c1f15269`（Pair 派单 `dp_ba1d7f5d4a49`）：P1-2 版本化 Steer（`SpecRevision`）+ `drove_finish` 回执对齐 + `rebase` 路由围栏。
- `13ce18127`（Pair 派单 `dp_6d718d20b277`）：P1-3 Coordinator 感知诊断（`coordinatorAwareness`）+ 非打扰式工具边界通知（`PreToolUse`/`PostToolUse` + `pty_send` 去重）。
- `3dd4a9014`（Pair 派单 `dp_3ebea70edf58`）：P1-4a `drove-web` 脱敏 Worktree 治理、Coordinator 感知条与 `PriorEvidence`/`SpecRevision` UI。
- `e3d1edbde`（Pair 派单 `dp_76a3d44cce0c`）：P1-4b 离线多任务 DAG 对照评估脚本 `scripts/qa/drove_eval.py` 与单元测试 `scripts/test_drove_eval.py`。
- 终版收尾同步：修复本次改动目录全部 4 处 clippy 告警（`drove/context.rs`、`drove/rebase.rs`、`worktree/rebase.rs`）与 `tests/drove/revisions.rs` 高并发 Worker `h2Agent` 就绪竞态，并同步 `herdr-core/docs/commands.md`、`herdr-core/crates/herdr2/src/SKILL.md`、`skills/drove/SKILL.md`、`docs/drove-architecture.md`、`qa/features.yaml`、`qa/CATALOG.md` 与本文档。

### 3.2 终版独立验证结果

| 检查项 | 命令 | 结果 |
| --- | --- | --- |
| 架构与契约守护 | `python3 scripts/arch_guard.py` | **通过**（hygiene / vendor / shared-proto / dedup / ESM / async safety / ratchets / QA contracts 全绿） |
| Python 脚本单元测试 | `python3 -m unittest discover -s scripts -p "test_*.py"` | **通过**（22 passed, 0 failed，含 `test_drove_eval.py`） |
| QA 目录与漂移检查 | `python3 scripts/qa/sync_check.py --render && --drift` | **通过**（22 features / 125 cases；rpc 161/161、app_commands 111/111、mods 29/29、frames 3/3） |
| CLI 命令参考校验 | `cd herdr-core && sh scripts/docs.sh --write && sh scripts/docs.sh --check` | **通过**（`cli_docs`: 2 passed, 0 failed） |
| 代码格式与零告警编译 | `cd herdr-core && cargo fmt --all -- --check && cargo check --locked -p herdr2 --all-targets` | **通过**（0 warnings, 0 errors；本次改动目录 `drove/`/`worktree/`/`pty_adapters/` clippy 零告警；仓库其他无关模块存在既有 Rust 1.95 clippy 项未动） |
| OpenRPC 契约与基础协议 | `cd herdr-core && cargo test --locked -p herdr2 --test m0` | **通过**（12 passed, 0 failed） |
| Core 单元测试 | `cd herdr-core && cargo test --locked -p herdr2 --lib` | **通过**（951 passed, 0 failed, 1 ignored） |
| Drove 审查与补丁守卫集成测试 | `cd herdr-core && cargo test --locked -p herdr2 --test drove_reviewer --test drove_patch_guard` | **通过**（`drove_reviewer`: 54 passed, 1 ignored；`drove_patch_guard`: 2 passed） |
| Pair/Drove Hooks 集成测试 | `cd herdr-core && cargo test --locked -p herdr2 --test pair codex_hooks` | **通过**（4 passed, 0 failed） |
| Drove 主集成测试 | `cd herdr-core && cargo test --locked -p herdr2 --test drove` | **82 passed, 1 ignored, 2 failed**（新增/相关 `revisions`、`rebase_it`、`incremental_inspect`、`context`、`retention`、`rollback_preview`、`rounds`、`verify_policy`、`takeover` 等全部通过；失败的 `drove_ai_note_buttons_*` 与 `drove_roles_ai_configure_*` 为本机环境 `drove probe` 发现的外部 `hermes_cli` 进程导致的泄露断言，与本次改动无关） |
| Drove Web 构建与测试 | `cd drove-web && npm run build && bun test` | **通过**（Vite 构建 147 模块成功，16 passed, 0 failed，含 `governance_and_awareness.test.ts` 与 Rust↔TS 枚举契约反漂移检查） |

### 3.3 未验证项
- Windows 交叉编译 `cargo clippy --target x86_64-pc-windows-msvc` 与跨机 SSH 远程 `--on MACHINE` 实机 `drove rebase` / `drove send --kind` 联调未在本轮执行。
- 全仓 `cargo clippy --locked --all-targets -- -D warnings` 因仓库既有无关模块（`api/cron.rs`、`api/waiting.rs`、`pair/rollback.rs`、`im/bridge/*`、`ai/agent_digest.rs`、`pty_transcript/parsers.rs`、`input.rs`、`resume.rs`）在 Rust 1.95 下存在既有 lint 而未全绿；本次改动涉及的 `drove/`、`worktree/`、`pty_adapters/` 目录已确认零 clippy 告警。
