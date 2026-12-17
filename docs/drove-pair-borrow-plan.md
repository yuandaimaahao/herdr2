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

## 2. 本轮已落地实施方案（P0-1 ~ P0-3 + P1-1）

| 编号 | 目标 | 核心实现位置 | 验收标准与不变量 |
| --- | --- | --- | --- |
| **P0-1** | **非破坏性 Worktree 热复用**（保 `ignored` 编译缓存，零 `git clean`） | [warm_reuse.rs](../herdr-core/crates/herdr2/src/drove/warm_reuse.rs)、[integrate.rs](../herdr-core/crates/herdr2/src/drove/integrate.rs)、[reuse.rs](../herdr-core/crates/herdr2/src/worktree/reuse.rs)、[integrate_tests.rs](../herdr-core/crates/herdr2/src/drove/integrate_tests.rs) | 热复用切换调用共享 `worktree::refresh_owned_worktree_keep_ignored`（`--no-overwrite-ignore`，零 `git clean`），保留 `node_modules`/`target`/`dist`/`.env`；仅对未回滚且非手工/非工作树增量的干净合入传递 `landed_candidate`；遇到 `.gitignore` 放宽或目标分支跟踪同名忽略文件时 fail-closed，原目录保持不动并分配新隔离目录。 |
| **P0-2** | **Reviewer 基础设施故障预算隔离** | [reviewer_outage.rs](../herdr-core/crates/herdr2/src/drove/reviewer_outage.rs)、[review.rs](../herdr-core/crates/herdr2/src/drove/review.rs)、[routes.rs](../herdr-core/crates/herdr2/src/drove/routes.rs)、[takeover.rs](../herdr-core/crates/herdr2/src/drove/takeover.rs)、[exec.rs](../herdr-core/crates/herdr2/src/drove/exec.rs)、[delivery.rs](../herdr-core/crates/herdr2/src/drove/delivery.rs)、[types.rs](../herdr-core/crates/herdr2/src/drove/types.rs)、[recap.rs](../herdr-core/crates/herdr2/src/drove/wait/recap.rs)、[drove-web/src/failure.ts](../drove-web/src/failure.ts) | 新增 `FailureKind::ReviewerUnavailable`（同步至 `drove-web` 契约与中英 i18n）。当全部 Reviewer 候选不可用（`502 reviewer_unavailable`）时：作者与 `exec` 任务停放为 `TaskStatus::Blocked` + `TaskPhase::Review`，**不增加 `task.failures`、不推进 `review_circuit`、不丢弃候选 ref**，清理 attempt/loop 状态并通知 Coordinator；`takeover` 中若已预占 `post_handoff_review_used` 则自动回退至 `HandoffToCoordinator`；`h2 drove retry` 保持工作区 `reserved` 并可安全重审。 |
| **P0-3** | **Merge Preflight 诊断 + 隔离 Worktree 变基（`--delegate`）+ `priorEvidence`** | [worktree/rebase.rs](../herdr-core/crates/herdr2/src/worktree/rebase.rs)、[drove/rebase.rs](../herdr-core/crates/herdr2/src/drove/rebase.rs)、[drove/cli/rebase.rs](../herdr-core/crates/herdr2/src/drove/cli/rebase.rs)、[drove/types/prior.rs](../herdr-core/crates/herdr2/src/drove/types/prior.rs)、[drove/delivery.rs](../herdr-core/crates/herdr2/src/drove/delivery.rs)、[drove/http.rs](../herdr-core/crates/herdr2/src/drove/http.rs)、[tests/drove/rebase.rs](../herdr-core/crates/herdr2/tests/drove/rebase.rs) | `409 manual_required` 附带只读 `MergePreflight`（`aheadCommits`、`overlappingFiles`、`cleanMergeable`、`conflictFiles`），人类终端输出精简预检摘要，`--json` 保留完整结构。新增 Coordinator 专用 `POST /api/tasks/:id/rebase` 与 `h2 drove rebase TASK [--candidate SHA] [--delegate] [--on MACHINE]`：先写纯下划线命名 `refs/herdr2/recovery/drove_rebase_*`（兼容 `h2 drove recovery`），再在 detached 隔离目录变基；无冲突时更新基线、重钉候选、按需隔离重验并累加 `Delivery.priorEvidence`（`superseded: true`）；有冲突时默认安全 abort 还原原候选，`--delegate` 暂停变基并将冲突文件/恢复点写入返工提示，交回 Worker 解冲突（且在 `delivery::start` 保留 `prior_evidence`，`rollback` 在 `expected_tree` 校验前绝不提前变更工作区）。 |
| **P1-1** | **审阅导航（`navigation`）+ Git 单文件 `--path` 按需查看** | [inspect_nav.rs](../herdr-core/crates/herdr2/src/drove/inspect_nav.rs)、[inspect_read.rs](../herdr-core/crates/herdr2/src/drove/inspect_read.rs)、[cli/inspect.rs](../herdr-core/crates/herdr2/src/drove/cli/inspect.rs)、[tests/drove/incremental_inspect.rs](../herdr-core/crates/herdr2/tests/drove/incremental_inspect.rs) | `h2 drove inspect TASK --since-read --path <file>` 同时支持普通 Git 与 Provider 候选（覆盖 `full` 与 `delta`），`--record-read --path` 保持拒绝（绝不允许局部回执）；`completeLocalPatch` 仅在未过滤的完整 Git patch 时为 `true`；返回有界（上限 64 项）风险排序 `navigation`（`review_finding` → `deletion` → `changedSinceRead` → `source/configuration/binary` → 路径），自动聚合 review findings 行号（单文件去重上限 8 行）。 |

---

## 3. 后续分期路线图（P1-2 ~ P1-4，待按需推进）

| 批次 | 目标 | 计划落点 | 核心验收点 |
| --- | --- | --- | --- |
| **P1-2** | **版本化 Steer 与回执对齐** | `drove/types.rs`、`drove/pool.rs`、`drove/routes.rs`、`mcp.rs`（`drove-worker`） | 为 `Task` 引入轻量 `specRevision` 及修订列表（`append`/`correct`/`replace`）；`drove_finish` 回执校验修订版本，显式区分“已下发纠偏”与“Worker 按最新修订交付”；返工与接管只注入当前有效需求。 |
| **P1-3** | **Coordinator 感知诊断与工具边界通知** | `drove/context.rs`、`drove/notify.rs`、`pty_adapters/hooks.rs` | 暴露 Coordinator 启动来源（`managed`/`shell`/`fresh_fallback`）与 Hook 连通状态（`core_unreachable`/`custom_settings`）；在 CLI 工具回调安全边界支持一次性无打扰状态提醒，减少对终端 `pty_send` 文本注入的依赖。 |
| **P1-4** | **`drove-web` 治理闭环与量化评估脚本** | `drove-web/src/components/`、`scripts/qa/drove_eval.py` | 在 `drove-web` 展示 `quarantined`/`orphans`/恢复点告警与一键 `rebase` 入口；补充多任务 DAG 对照评估脚本，量化验证 `verifyPolicy`、`forkFrom`、`reuseResearcher` 与 `hybrid review` 的成本与质量收益。 |

---

## 4. 实施提交与独立验证记录

### 4.1 已合入提交（分支 `drove优化`）
- `d74b30d3f` + `912c1e75e` + `c93ad244e`（Pair 派单 `dp_72d5d8941c86` / `dp_f56bb3085766`）：P0-1 非破坏性 Worktree 热复用 + P0-2 Reviewer 基础设施故障预算隔离（含返工修复：排除已回滚交付、补齐 `cleanup_attempt` / loop session 清理与 `exec` 通知）。
- `7952c429e` + `e5ebd71c3`（Pair 派单 `dp_5a3e6d24d5ee` / `dp_9b94e9644948`）：P0-3 Merge Preflight 诊断 + 隔离 Rebase（`--delegate`）+ `priorEvidence`（含返工修复：下划线命名 `drove_rebase_*` 恢复引用、`rollback` 先校验 `expected_tree` 再 abort、`delivery::start` 保留 `prior_evidence`、人类可读 CLI 预检提示）。
- `b6f289f85`（Pair 派单 `dp_4b96820240a7` / `dp_a3ae9f61ecd9`）：P1-1 审阅导航 `navigation` + Git `--since-read --path` 按需查看。
- 主会话文档与契约同步：`herdr-core/docs/commands.md`、`herdr-core/crates/herdr2/src/SKILL.md`、`skills/drove/SKILL.md`、`docs/drove-architecture.md`、`qa/features.yaml`、`qa/CATALOG.md`、`worktree/reuse.rs`（消除仅测试函数导致的 dead_code/unused_imports 编译告警）及本文档。

### 4.2 独立验证结果

| 检查项 | 命令 | 结果 |
| --- | --- | --- |
| 架构与契约守护 | `python3 scripts/arch_guard.py` | **通过**（hygiene / shared-proto / ratchets / QA contracts 全绿） |
| QA 目录与漂移检查 | `python3 scripts/qa/sync_check.py --render && --drift` | **通过**（22 features / 125 cases；rpc 161/161、app_commands 111/111、mods 29/29、frames 3/3） |
| CLI 命令参考校验 | `cd herdr-core && sh scripts/docs.sh --check` | **通过**（`cli_docs`: 2 passed, 0 failed） |
| 代码格式与零告警编译 | `cd herdr-core && cargo fmt --all -- --check && cargo check --locked -p herdr2` | **通过**（0 warnings, 0 errors） |
| OpenRPC 契约与基础协议 | `cd herdr-core && cargo test --locked -p herdr2 --test m0` | **通过**（12 passed, 0 failed） |
| Core 单元测试 | `cd herdr-core && cargo test --locked -p herdr2 --lib` | **通过**（942 passed, 0 failed, 1 ignored） |
| Drove 审查与补丁守卫集成测试 | `cd herdr-core && cargo test --locked -p herdr2 --test drove_reviewer --test drove_patch_guard` | **通过**（`drove_reviewer`: 54 passed, 1 ignored；`drove_patch_guard`: 2 passed） |
| Drove 主集成测试 | `cd herdr-core && cargo test --locked -p herdr2 --test drove` | **81 passed, 1 ignored, 2 failed**（失败的 `drove_ai_note_buttons_*` 与 `drove_roles_ai_configure_*` 为本机环境 `drove probe` 发现的外部 `hermes_cli` 进程导致的泄露断言，与本次改动无关；新增 `rebase`、`incremental_inspect`、`gates`、`rollback` 等相关用例全通过） |
| Drove Web 构建与测试 | `cd drove-web && npm run build && bun test` | **通过**（Vite 构建成功，13 passed, 0 failed，含 Rust↔TS 枚举契约反漂移检查） |

### 4.3 未验证项
- Windows 交叉编译 `cargo clippy --target x86_64-pc-windows-msvc` 与跨机 SSH 远程 `--on MACHINE` 实机 `drove rebase` 联调未在本轮执行。
