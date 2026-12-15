# 副手 Worktree 治理与优化计划（Pair Worktree Optimization Plan）

> 2026-12-15 制定。基于仓库基线 `0ef84b4d9`（含桌面端工作区隐藏修补），结合本方案初稿与 Codex 只读源码评审结论综合形成。

## 0. 核心原则与设计目标

本方案严格服从两条不可违背的基本原则：

1. **数据不能丢**：任何情况下禁止静默丢失未合入、未提交或尚未经用户明确确认放弃的改动（覆盖追踪文件、未追踪文件、ignored / 大文件 / 敏感文件边界、独立 staged 内容、detached HEAD 独有提交、子模块/嵌套仓库、多仓库 Provider 场景，以及尚未确认清理的 recovery ref）。
2. **只要副手 agent 还在，就不回收对应的工作区**：只要对应工作区仍存在有效归属（绑定仍在、副手存活或休眠待唤醒、崩溃待拉起、主会话接管中、`--keep-sub` 保留中、Reviewer 仍在使用或无法确认占用已结束），**一律不得删除其目录**。

**总体目标**：
- 每个受管工作区都有**可追踪的独立身份与归属**；
- 每次破坏性操作（删除、原地 refresh、`--new-task`、rollback、unbind、session close、Provider 释放、fork 清理）都必须经过**可验证的数据安全闸门**；
- 每份尚未确认放弃的恢复材料都拥有**不可变、独立的生命周期**；
- 即使目录因保护机制暂未回收，用户也能明确看到**为何保留、包含什么改动、如何恢复或安全清理**。

---

## 1. 现状盘点与双方评审共识

### 1.1 已核实的关键问题

| 优先级 | 问题 | 源码依据 | 影响 |
| --- | --- | --- | --- |
| **P0** | 普通 `retired`（`kept: null`）直接 `git worktree remove --force`，释放前不保存任何数据 | [retention.rs](../herdr-core/crates/herdr2/src/pair/retention.rs#L273-L296)、[worktree/mod.rs](../herdr-core/crates/herdr2/src/worktree/mod.rs#L976-L979) | `verify_failed` / `rejected` 等状态下关闭主会话，副手退出即永久丢失未合入改动 |
| **P0** | 下一次 `dispatch` 的原地 `refresh` 执行 `checkout -f && clean -fdx`，绕过数据保护 | [reuse.rs](../herdr-core/crates/herdr2/src/worktree/reuse.rs#L5-L10)、[isolation.rs](../herdr-core/crates/herdr2/src/pair/isolation.rs#L168-L255) | 首次派单前写入、合入后新增改动、`--new-task` 部分快照后均可能被原地清空 |
| **P0** | `reuse::save()` 复用 `snapshot::working_tree()`，跳过 ignored / >16 MiB / 敏感文件 / 符号链接 / staged 差异 / 嵌套仓库，存在「部分成功」返回 `Ok(Some(ref))` | [reuse.rs](../herdr-core/crates/herdr2/src/worktree/reuse.rs#L66-L78)、[snapshot.rs](../herdr-core/crates/herdr2/src/worktree/snapshot.rs#L51-L94) | 误把部分快照当作完整备份，随后的清理丢失其余文件 |
| **P0** | `recovery ref` 使用覆写式 `git update-ref`，无防覆盖保护 | [reuse.rs](../herdr-core/crates/herdr2/src/worktree/reuse.rs#L75-L77) | 同一 `dispatchId` 或 `kept_<hash>` 重复保存时，旧恢复点被静默覆盖 |
| **P0** | `sessions.rs` 显式关闭/删除副手绕过 `check_unbind_guard()`；`--keep-sub` 仍清理历史 patch 与 pair refs；`retire_checkout` 入队失败仅打印 stderr 后丢失追踪 | [sessions.rs](../herdr-core/crates/herdr2/src/pair/sessions.rs#L328-L346)、[bindings.rs](../herdr-core/crates/herdr2/src/pair/bindings.rs#L530-L535)、[retention.rs](../herdr-core/crates/herdr2/src/pair/retention.rs#L149-L153) | 未合入改动或回滚依据在用户未授权放弃时消失 |
| **P0** | Provider 释放缺少完整数据保护契约（测试实现已暴露只快照 `note` 却 `rmtree` 整个目录） | [retention.rs](../herdr-core/crates/herdr2/src/pair/retention.rs#L279-L282)、[fake_workspace_provider.py](../herdr-core/crates/herdr2/tests/common/fake_workspace_provider.py#L15) | 多仓库或目录内未纳入 snapshot 的文件在 `release` 后永久丢失 |
| **P0** | Core 删除 Fork 会话时直接 `git branch -D` 强删分支，未核实目标分支已真正 Git 合入 | [drove/integrate.rs](../herdr-core/crates/herdr2/src/drove/integrate.rs#L641-L647)、[api.rs](../herdr-core/crates/herdr2/src/api.rs#L736-L776) | 仅发合入通知但未真实合入时，删除 Fork Agent 直接丢失用户提交 |
| **P1** | `retiredWorktrees` 按 `entry.main` 抢 dispatch 锁，且失败无结构化原因、无退避、不可查询 | [retention.rs](../herdr-core/crates/herdr2/src/pair/retention.rs#L202-L270) | 同一 main 在新 worktree 派单时阻塞旧 worktree 回收；异常条目长期堆积却不可见原因 |
| **P1** | 路径拼出双层 `<state>/pair/pair/worktrees/herdr2-wt-*`；`marker.base` 在原地 refresh 后过期；启动未盘点普通 worktree 孤儿 | [pair/mod.rs](../herdr-core/crates/herdr2/src/pair/mod.rs#L142-L149)、[pair/mod.rs](../herdr-core/crates/herdr2/src/pair/mod.rs#L379)、[isolation.rs](../herdr-core/crates/herdr2/src/pair/isolation.rs#L60-L62) | 崩溃/重置后目录成孤儿；启动若盲目按 `marker.base` 或损坏 `state.json` 清扫会误删 |
| **P1** | 显式 `pair bind --lazy` 仍提前创建 worktree；`reviewer-only` 配置路径存在回落 owner cwd 风险 | [bindings.rs](../herdr-core/crates/herdr2/src/pair/bindings.rs#L360-L374)、[reviewer.rs](../herdr-core/crates/herdr2/src/pair/reviewer.rs#L125) | 仅配置/延迟绑定场景产生空 worktree |
| **P1** | 桌面端已修补副手 worktree 在工作区清单的隐藏，但需补齐两处边界：Drove `<state>/drove/worktrees/<run-id>/herdr2-wt-*` 路径识别，以及 `worktree/main.js` 删除入口拒绝托管 worktree | [space_routing.rs](../herdr-app/src/window/space_routing.rs#L3-L31)、[worktree/main.js](../herdr-app/defaults/mods/worktree/main.js#L356-L401) | 避免 Drove 运行目录或显式路径绕过防护 |
| **P2** | 隐藏 ref（`candidates/*`、`applied/*`、`recovery/*`、`pair/*`）缺少跨会话统一盘点与安全治理工具 | [pair/mod.rs](../herdr-core/crates/herdr2/src/pair/mod.rs#L981-L1040) | 长期使用后仓库 ref 增长，且 `merged`（`worktree_applied` / `manual`）不能简单等同可清理 |

### 1.2 双方讨论后的关键策略修正

| 议题 | 初稿想法 | Codex 评审反例与意见 | 最终采纳决策 |
| --- | --- | --- | --- |
| **实施顺序** | 先修 `retention` 锁阻塞与启动扫盘 | `retention.rs` 当前直接 `--force` 删除普通 retired，**先通回收反而会加速丢数据** | **先 P0 堵死所有数据丢失路径，再 P1 修锁/可观测/延迟创建，最后 P2 做安全自动清理** |
| **副手空闲时回收 worktree** | 终态空闲超阈值后回收目录 | 直接违反原则 2，且可能破坏热驻留副手上下文与后续文件 | **彻底禁止**：只要绑定或保留副手还在，绝不回收目录 |
| **恢复快照判定** | `reuse::save()` 成功即可删目录 | `working_tree()` 会跳过敏感/大文件/ignored，返回 `Ok(Some)` 可能是部分快照 | **否决**：必须改为带完整覆盖证明的 `RecoveryOutcome`，部分覆盖强制保留目录（`quarantined`） |
| **Lazy Checkout** | 所有 `bind` 延迟到首次 `dispatch` 建目录 | 默认 eager spawn 副手必须在真实隔离 `exec_cwd` 启动，不能先跑在 owner cwd 或空目录 | **分流**：P1 先修复显式 `--lazy` 与 `auto_bind` 真正延迟创建；eager 模式保持 bind 时创建；P2 再评估桌面端是否默认 lazy |
| **自动 `git worktree prune`** | 异常/失效注册时自动执行 `git worktree prune` | `prune` 影响整个共享 Git 仓库，可能波及非本 Pair 的 worktree 或离线挂载 | **否决自动执行**：默认仅盘点并标记，仓库级 `prune` 仅作为显式预览确认的维护动作 |
| **启动孤儿清扫** | Core 启动时自动清扫 `worktrees_root` 孤儿 | `PairRuntime::open()` 早于会话恢复；`state.json` 损坏会返回空状态导致全盘误判为孤儿 | **两阶段 + 保护模式**：区分 `StateLoadStatus`（损坏禁止自动删除）；P1 启动仅只读盘点登记，P2 仅对身份和覆盖完全可证的条目开放自动清理 |
| **Recovery Ref TTL** | 超过 14 天自动过期清理 | 违反原则 1，未确认放弃的恢复点不可按时间删除 | **禁止按时间自动清理**：recovery ref 默认不可变、永久保留，直到用户核对并按 `--expected-oid` 显式删除 |

---

## 2. 两条基本原则的精确边界定义

### 2.1 「副手 agent 还在」= 工作区仍存在有效归属

不以单一 PID 或 `sub_addr != None` 判定，而以**逻辑归属 + 实际占用**联合判定：

| 状态 | 允许回收目录？ | 说明 |
| --- | --- | --- |
| 副手执行中 / 热驻留 `idle` | ❌ | 活跃工作区 |
| TTL 休眠（`sub_addr = None` 但 `binding` 仍在） | ❌ | 绑定存活，下次派单唤醒复用 |
| 副手异常崩溃待拉起 / `pair reset` 后待派单 | ❌ | 绑定和任务上下文仍在 |
| 副手启动中（尚未拿 PID）/ 关闭通知已发但进程未确认退出 | ❌ | 生命周期过渡期禁止竞态删除 |
| `unbind --keep-sub` 后保留副手存活 / 跨重启恢复中 | ❌ | 独立为 `detached_kept`，直到确认退出 |
| Reviewer 仍在使用该目录 / 主会话 `takeover` 接管中 | ❌ | 存在额外合法使用者 |
| 任意活跃终端（检查 `foreground.cwd -> last_cwd -> cwd`）或外部进程占用未知 | ❌ | 保守等待占用解除 |
| 新目录已接管绑定且旧副手/Reviewer 均已确认退出 | 仅进入安全检查 | 仍须通过数据安全闸门 |
| 无任何归属、无占用、且数据安全已证明 | ✅ | 允许安全释放 |

### 2.2 「数据不能丢」= 统一的破坏性操作安全闸门

在共享 `worktree` 层区分三种职责（严禁混用）：
1. **Candidate Capture**（`pin_candidate`）：生成待审阅/合入的交付提交；
2. **Recovery Snapshot**：将允许入 Git 对象库的内容保存为不可变恢复点；
3. **Destructive-Operation Inspection**（扩展现有 [worktree/revert.rs](../herdr-core/crates/herdr2/src/worktree/revert.rs#L149-L214) `inspect_discard()`）：完整盘点即将被删除/覆盖的全部内容，涵盖 HEAD 独有提交、index（staged）、working tree、ignored/untracked 文件、大文件、敏感文件、符号链接、子模块/嵌套仓库、未完成 Git 操作、`skip-worktree`/`assume-unchanged` 等。

所有破坏性操作统一经过闸门，并产出明确结构：

```rust
enum RecoveryOutcome {
    Clean,                                               // 完整盘点确认无额外数据
    Complete { reference: String, fingerprint: String }, // 100% 需要保留的数据已验证落盘且不可变
    Incomplete { reference: Option<String>, uncovered: Vec<UncoveredPath> }, // 含未覆盖文件，强制保留目录
    Failed { reason: String },                           // 失败，强制保留目录
}
```

**唯一合法的释放条件**：

```rust
can_release =
    ownership_verified
    && !has_binding_reference
    && !has_worker_or_reviewer_reference
    && !has_pending_spawn_or_recovery
    && !has_active_users
    && state_persisted
    && (proven_clean || recovery_complete_verified || explicit_discard_with_digest)
    && unchanged_since_inspection; // 保存/预览后、删除前二次核对摘要
```

> 敏感文件**不通过取消过滤来塞进共享 Git 对象库**；凡存在敏感/ignored/超大/嵌套仓库等无法完整入库的内容，默认判定为 `Incomplete`，**原地保留目录并进入 `quarantined` 状态**，交由用户查看路径后决定手动取走或带摘要确认丢弃。

---

## 3. 目标架构与全生命周期规则

### 3.1 状态机（归属状态与数据安全状态解耦）

```mermaid
flowchart TD
    Bind["Binding 建立"] --> Unmat["Unmaterialized<br/>(--lazy / auto_bind)"]
    Bind --> Active["Active<br/>(eager spawn 立即建 checkout)"]
    Unmat -->|"首次 dispatch / 显式拉起"| Active
    Active --> Hiber["Hibernated<br/>(idle TTL / 崩溃待拉起 / reset)"]
    Active --> Takeover["Takeover<br/>(主会话接管)"]
    Active --> Kept["Detached Kept<br/>(--keep-sub 独立存活)"]
    Hiber --> Active
    Takeover --> Active
    Active -->|"unbind / main 关闭 / 切换 cwd / 替换目录"| RelOwn["解除归属<br/>(先事务持久化)"]
    Hiber --> RelOwn
    Kept -->|"保留副手确认退出"| RelOwn
    RelOwn --> Wait["waiting_for_exit<br/>(等待副手/Reviewer/终端退出)"]
    Wait --> Inspect["Safety Inspection<br/>(完整盘点 + 不可变恢复保存)"]
    Inspect -->|"Clean / Complete + 二次摘要一致"| Released["Released<br/>(安全移除工作区)"]
    Inspect -->|"Incomplete / 不可验证"| Quar["quarantined<br/>(保留目录 + 告警原因)"]
    Inspect -->|"IO/Git 锁临时错误"| Retry["retryable_error<br/>(指数退避重试)"]
    Inspect -->|"owner 缺失 / marker 异常"| Attn["needs_attention<br/>(人工处理)"]
    Quar -->|"用户恢复或带摘要确认丢弃"| Released
```

### 3.2 何时创建、何时合入、何时复用、何时移除

1. **何时创建**：
   - 显式 `--lazy` 与 `auto_bind`：**不建目录、不启进程**，直到首次 `dispatch` 或用户主动点击打开副手/显式拉起 Reviewer 时才创建；
   - 默认 eager `bind`：创建隔离目录后启动副手（保证副手绝不落在 owner cwd）；
   - 新目录统一使用 `<state>/pair/worktrees/herdr2-wt-*`；旧路径 `<state>/pair/pair/worktrees/` **原地兼容校验与治理，不搬迁活目录**。
2. **何时合入**：
   - 保持**显式验收合入**（主 Agent 或用户确认后执行 `pair.merge` / `pair.merged` / `pair.finish`），**绝不在关闭/解绑/超时时自动合入**；
   - 准确区分 `merged` 的底层落盘方式：
     - 已验证的 Git 快进提交（`worktree_applied == false && !manual`）：核实目标提交可达且无新增漂移后，目录才可视作已落地；
     - 快照增量应用（`worktree_applied == true`）：仅改动主工作区未提交文件，保留 `applied` 回执与撤销能力，不可直接当已提交清理；
     - 手工混合合入（`manual == true`）：不推断所有候选内容均已落地，保留必要恢复依据。
3. **何时复用（原地 Refresh 安全化）**：
   - 同一绑定一主一槽位；在 `dispatch`（非返工）或 `--new-task` 执行原地 `checkout -f && clean -fdx` 前，**必须先过破坏性操作安全闸门**；
   - 若目录存在未归档改动（例如 eager 绑定后派单前写入、合入后新改、或 `--new-task` 保存返回 `Incomplete`），拒绝静默清空，提示用户或先完整归档。
4. **何时移除与并发控制**：
   - 引入独立 `checkout_id`（与可变任务 `base` 分开持久化，避免 `marker.base` 在 refresh 后失真）；
   - 建立三级锁：**main lifecycle lock**（单主会话命令串行）、**checkout 独占锁**（同一 checkout 的启动/占用/refresh/释放串行）、**repo common-dir lock**（复用 `RepoMergeGuard` 序列化共享 Git 操作）；
   - `sweep_retired` 按 `checkout_id` 独立执行（设置超时，防止单个无响应 Provider 拖死整批），不再被同一 `main` 在新 checkout 上的长时间派单锁死；
   - `RetiredCheckout` 持久化 `checkout_id`、`repo_root`、`git_common_dir`、`state`（`detached_kept` / `waiting_for_exit` / `pending` / `releasing` / `retryable_error` / `quarantined` / `needs_attention`）、`reason`、`attempts`、`next_retry_ms`、`last_error`、`recovery_refs`；
   - 入队退休与解除绑定统一改为**事务式持久化**，写盘失败必须回滚/中止删除动作。
5. **隐藏 Ref、Provider 与 Fork 分支治理**：
   - **Recovery Ref**：改为不可变、create-only 路径 `refs/herdr2/recovery/<checkout-id>/<recovery-id>`，删除必须带 `--expected-oid`，永不按年龄自动清理；
   - **Candidate / Applied / Pair Refs & 外部补丁**：与 checkout 生命周期解耦但绑定归属；`--keep-sub` 或 checkout 尚未安全释放前禁止提前清理；盘点时以 Git common-dir 为单位并感知多 `H2_SESSION`，未知归属标为 `unknown` 禁止删；
   - **Provider / 多仓库**：无法提供完整覆盖与校验能力（`inspect-release` / `save-recovery` / `verify-recovery` / `release-if-unchanged`）的旧 Provider 默认**禁止自动破坏性释放**（转为 `quarantined`/`needs_attention`，仅允许显式确认）；部分仓库释放失败按仓库持久化状态支持幂等重试；
   - **Fork 分支（`herdr/fork-*`）**：立即取消 `cleanup_fork_worktree` 中的无条件 `git branch -D`；删除 agent、删除 worktree、删除分支三者解耦；仅当真实 Git `merge-base --is-ancestor` 证明已合入原始目标分支且目录无未保存改动时，UI 才默认勾选同步删分支，否则默认保留。

---

## 4. 治理 CLI / 可观测工具设计

新增只读盘点与显式治理命令（默认只读，`--dry-run` 绝不写入 Git 对象、index、refs 或 Provider 状态）：

```bash
# 1. 盘点所有托管 worktree（展示状态、占用者、失败原因、未覆盖文件、推荐动作）
h2 pair worktrees [--all] [--json]

# 2. 安全 GC（默认 dry-run；--apply 仅处理已 100% 证明安全的条目，绝不越过保护闸门）
h2 pair gc [--dry-run | --apply]
h2 pair gc --checkout <checkout-id> --retry

# 3. 恢复点管理（独立于绑定生命周期，恢复优先写入独立目录，不覆盖主工作区）
h2 pair recovery list [--repo <path>]
h2 pair recovery inspect <id>
h2 pair recovery restore <id> --to <path>
h2 pair recovery delete <id> --expected-oid <sha>

# 4. 共享仓库隐藏 ref 盘点（含未知归属识别，不盲删跨 session ref）
h2 worktree refs --repo <path>
```

---

## 5. 分期实施路线（P0 → P1 → P2）

### P0：堵死所有既有数据丢失路径（必须最先落地，暂不开放激进自动清理）

| 序号 | 任务 | 核心改动位置 | 验收要点 |
| --- | --- | --- | --- |
| P0.1 | **扩展 `inspect_discard()` 并引入 `RecoveryOutcome`** | `worktree/revert.rs`, `worktree/reuse.rs`, `worktree/snapshot.rs` | 完整覆盖 HEAD/index/工作区/ignored/大文件/敏感文件/符号链接/嵌套仓库；部分快照返回 `Incomplete` 而非 `Ok(Some)` |
| P0.2 | **普通 `retired` 禁止无保护 `--force` 删除** | `pair/retention.rs`, `worktree/mod.rs` | `kept: null` 同样过安全闸门；未覆盖内容进入 `quarantined` 保留目录 |
| P0.3 | **保护原地 `refresh` / `--new-task` / `rollback` / `cwd` 切换** | `pair/isolation.rs`, `worktree/reuse.rs`, `pair/history.rs`, `pair/bindings.rs`, `drove/integrate.rs` | 同步审计 Drove `refresh` 失败回退 `discard` 路径，区分「禁止破坏」与「刷新失败」 |
| P0.4 | **`recovery ref` 不可变与防覆写** | `worktree/reuse.rs`, `pair/types.rs` | 采用 create-only ref 更新 + 独立恢复点 ID，二次保存不覆盖旧恢复点 |
| P0.5 | **扩大 `unbind`、`session close`、`--keep-sub` 保护** | `pair/bindings.rs`, `pair/sessions.rs`, `pair/mod.rs` | 非 force unbind 拦截全部未决/可返工状态并做现场检查；关闭副手/主会话不绕过数据保护；`--keep-sub` 不再提前删 patch/refs，takeover 中禁止直接 `--keep-sub` |
| P0.6 | **退休入队与状态更新事务化** | `pair/retention.rs`, `pair/mod.rs` | 写盘失败保住原绑定/禁止后续删目录与删 ref；缺失 marker 也可登记 `needs_attention` |
| P0.7 | **Provider 无完整覆盖证明时停止自动 `release`** | `pair/retention.rs`, `pair/provider.rs`, `worktree/provider.rs` | 目录 `NotFound` 不再自动判定远程已释放；旧 Provider 需显式确认 |
| P0.8 | **修复 Fork 会话删除强删分支漏洞** | `drove/integrate.rs`, `api.rs`, `api/pty.rs`, `tests/handoff.rs` | 解耦删 agent 与删分支；验证真实 Git 合入目标分支，禁止 `-d` 失败升级 `-D` |
| P0.9 | **扩展 `RetiredCheckout` 诊断字段与基础查询** | `pair/retention.rs`, `pair/rpc_types.rs` | 记录 `state`、`reason`、`last_error`、`attempts`、`recovery_refs`，能直接解释每个残留目录原因 |

### P1：修通资源回收、规范路径与建立完整可观测性

| 序号 | 任务 | 核心改动位置 |
| --- | --- | --- |
| P1.1 | 修复显式 `--lazy`（与 `auto_bind`）真正延迟创建 checkout；修复 reviewer-only 启动前确保 checkout 就绪 | `pair/bindings.rs`, `pair/reviewer.rs` |
| P1.2 | 新目录统一使用 `<state>/pair/worktrees/`；`validate_path` 同时严格校验新旧两处路径（防祖先软链接）；分离不可变 `checkout_id` 与可变任务 `base` | `pair/mod.rs`, `pair/isolation.rs`, `pair/retention.rs`, `worktree/mod.rs` |
| P1.3 | 引入 `checkout_id` 归属引用表与 checkout 独占锁；`sweep_retired` 按 checkout 解耦 main 锁，补齐指数退避、超时与去重；terminal 占用检查升级为 `foreground.cwd -> last_cwd -> cwd` | `pair/retention.rs`, `pair/mod.rs` |
| P1.4 | 启动阶段区分 `StateLoadStatus`（`Loaded/Missing/Corrupt/Unreadable`），损坏即入保护模式；在 `reconcile_startup` + `kept` 恢复完成后执行**只读孤儿盘点与分级登记**（不自动删除） | `pair/store.rs`, `pair/sessions.rs`, `server.rs` |
| P1.5 | 落地只读治理命令 `h2 pair worktrees`、`h2 pair gc --dry-run` 与恢复材料独立持久化 | `cli/pair.rs`, `pair/inspect.rs`, `api/types.rs` |
| P1.6 | 补齐桌面端两处边界：识别 Drove `<state>/drove/worktrees/<run-id>/herdr2-wt-*` 路径；[worktree/main.js](../herdr-app/defaults/mods/worktree/main.js) 移除入口拒绝托管 checkout | `herdr-app/src/window/space_routing.rs`, `herdr-app/defaults/mods/{spaces,picker,worktree}/main.js` |

### P2：安全自动化与交互闭环

1. 开放 `h2 pair gc --apply` 与可验证孤儿（身份、最新基线、完整覆盖均已验证）的自动安全回收；
2. 扩展 Workspace Provider v2 安全能力（`inspect-release` / `save-recovery` / `verify-recovery` / `release-if-unchanged` / 按仓库幂等重试）；
3. 补齐 `h2 pair recovery list/inspect/restore/delete` 及解绑后历史候选的查看/导出/重新接管闭环，并在桌面端设置/Pair 弹窗呈现 `quarantined` / `needs_attention` 告警与处置入口；
4. 实现跨 `H2_SESSION` 感知的 `h2 worktree refs` 盘点与安全清理，区分 `AppliedToWorktree`、`manual mixed`、tree-pointing `pre` ref；
5. Drove 复用共享安全闸门并建立独立的 Drove 生命周期治理（不让 Pair reaper 越界清理 Drove）；
6. 桌面端对已确认合入原目标分支的 `herdr/fork-*` 默认勾选同步删分支；评估桌面端默认 lazy bind（点击打开副手时再按需创建）。

---

## 6. 核心验收用例矩阵

实施时直接扩展 `tests/pair/lifecycle.rs`、`tests/pair/attempts.rs`、`worktree/snapshot_tests.rs`、`tests/handoff.rs`、`tests/common/fake_workspace_provider.py` 与 `tests/pair.rs`（将第 170 行 `contains("pair/worktrees/")` 改为精确相对路径校验）：

- **A. 数据保护（P0）**：
  - `verify_failed` / `rejected` 后普通 unbind 或关闭主会话，改动完整保留；
  - eager 绑定未派单写入文件、已 `merged` 后新增文件，下一次 dispatch 不得清空；
  - 普通改动 + `.env` / ignored / `>16 MiB` 追踪大文件混合存在，部分快照后仍强制保留目录并标 `quarantined`；
  - staged 内容 A 与工作区内容 B 同时存在、staged 后删工作区文件、detached HEAD 独有提交、子模块/嵌套仓库/符号链接均不丢失；
  - 同一 dispatch 两次保存产生独立不可变 recovery ref；保存后发生新写入时二次摘要核对阻止删除；
  - `AppliedToWorktree` 与 `manual mixed` 合入不误删回执与未覆盖候选；
  - 磁盘满 / ref lock / `state.json` 写失败时原目录绝不删除。
- **B. 归属与并发（P0/P1）**：
  - TTL 休眠、异常崩溃、`pair reset`、`--keep-sub` 跨重启恢复、Reviewer 占用、终端从他处 `cd` 进入 worktree 均阻止回收；
  - 同一 main 在新 checkout 长时间 dispatch 时，已安全释放归属的旧 checkout 可独立回收；双 reaper 并发仅释放一次；
  - 释放检查后发生新占用或 marker 被替换，中止删除并告警。
- **C. 启动、迁移与故障恢复（P1）**：
  - 新旧路径（`pair/worktrees` 与 `pair/pair/worktrees`）共存且老路径热驻留绑定正常继续运行；
  - `state.json` 损坏/不可读/丢失进入保护模式，只盘点禁止自动删除；
  - 多次 refresh 后 `marker.base` 过期不误判孤儿干净；owner 移动/删除保守保留；
  - 创建目录后 / 保存 recovery 后 / 删除目录后三处崩溃断点重启均可幂等恢复。
- **D. Provider、Ref 与 Fork（P0/P2）**：
  - `fake_workspace_provider.py` 目录内存在除 `note` 外的未覆盖文件时禁止自动 `release`；多仓库部分失败保留状态并支持幂等重试；
  - 双 `H2_SESSION` 共享同仓库时互不误删对方 ref；`gc --dry-run` 零副作用；
  - Fork 仅发合入通知但未真正在 Git 合入目标分支时，删除 agent 后分支与提交完好保留；真合入但工作区有新增未提交文件时不自动删目录。
