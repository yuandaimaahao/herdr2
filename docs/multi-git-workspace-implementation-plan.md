# 多 Git 仓库工作区实施计划

## 目标

让用户从非 Git 项目根目录启动 Agent 时，Herdr2 能识别并管理该项目内的多个独立 Git 仓库。首个闭环覆盖仓库发现、状态聚合、变更查看、轮次快照与安全回滚，并保持单仓库行为兼容。

## 设计原则

- Core 维护唯一的 Workspace/Repository 事实模型，桌面端不各自扫描仓库。
- 独立 Git 仓库按真实 Git 根目录建模。Git submodule、linked worktree 和符号链接需要显式区分。
- 每个仓库保留自己的根路径、逻辑名称、HEAD、分支和工作区状态。
- 跨仓库操作采用逐仓库记录与校验。没有跨 Git 仓库的原子提交假设。
- 回滚先创建恢复点并检查基线漂移，部分失败必须保留现场和逐仓结果。
- 非 Git 项目文件的保护范围必须显式展示，不把在 A 根目录执行 `git init` 当作隐式修复。
- 大型项目使用异步、缓存、深度限制和排除目录，禁止在每次刷新时无界递归。

## 分阶段实施

### Phase 1：Core 多仓库事实模型与发现

1. 新增可复用的本地发现器，从非 Git根目录递归发现独立 Git 仓库。
2. 处理 `.git` 目录、`.git` 文件、符号链接循环、重复根和排除目录。
3. 为仓库生成稳定的相对逻辑名称，并返回绝对根路径与发现警告。
4. 增加单元测试，覆盖 A/A1、A/A2、A/A3、嵌套仓库、worktree、权限错误和深度限制。

### Phase 2：Core 状态 API

1. 增加 workspace repositories/status 查询，返回仓库清单、分支、HEAD、dirty 文件统计和错误。
2. 为 Agent 启动、Handoff、AI 摘要提供按需的多仓库上下文。
3. 明确非 Git 文件状态与扫描范围，避免把未扫描内容误报为干净。
4. 更新 RPC schema、CLI 文档和 Core 手册。

### Phase 3：桌面端聚合视图

1. Spaces、Files、Changes、Workspace Status 使用 Core 状态 API。
2. Changes 按仓库分组，支持仓库筛选、分支和文件状态展示。
3. 文件详情使用所属仓库的根路径计算相对路径。
4. 明确非 Git 工作区提示，去掉要求在项目根目录执行 `git init` 的误导性文案。

### Phase 4：多仓库 Checkpoint、Diff 与回滚

1. 一个轮次记录多个仓库的基线和结果，保留原有单仓库格式兼容。
2. 回滚前逐仓检查 HEAD、分支、index、工作区和并发会话，创建恢复点。
3. 支持整轮、指定仓库和指定文件回滚。
4. 逐仓报告成功、跳过、失败和需要人工处理的结果，支持幂等重试。
5. 对 A 根目录的非 Git 文件单独记录保护范围和未保护警告。

### Phase 5：提交、Worktree、Pair 与 Drove

1. Changes 支持按仓库选择性提交和分别生成提交信息，避免 `git add -A` 误收用户修改。
2. 创建保持相同相对目录结构的多仓库隔离工作区，支持部分仓库隔离。
3. 将现有 Workspace Provider 的逐仓候选、验证和交付协议复用到普通本地多仓库。
4. Pair 按仓库分配范围、审查和合入，失败时保留逐仓现场。
5. Drove 自动使用发现结果初始化多仓基线，仍支持显式 Provider 覆盖。

### Phase 6：大型工程优化与文档

1. 增加项目级配置、仓库分组、发现深度和排除规则。
2. 支持 Android Repo Manifest、AOSP 等可选适配。
3. 更新 QA catalog、用户指南、发布说明和跨端契约测试。

## 当前落地顺序

本轮已完成 Phase 1，并接入了 Phase 2 的只读状态查询、Phase 3 的 Changes/Workspace Status 聚合，以及 Phase 4 的逐仓 Checkpoint 捕获、跨仓 diff 和带确认回滚基础。Phase 5 已完成按仓库选择提交、只读 Worktree 规划、聚合 checkout 的安全创建/校验/清理工具，以及 Pair 对非 Git 多仓根目录的 fail-closed 预检。Phase 6 已补充扫描深度与排除规则、空轮次和 pre-turn 快照、QA 契约覆盖与模块拆分。

已落地的能力包括 `workspace.repos`、`workspace.worktree_plan` 和 `workspace.commit` RPC、对应 CLI、扫描深度与排除目录选项、桌面端仓库状态聚合、按仓库选择性提交、显式路径范围的逐仓提交编排与 dry-run、Drove 默认逐仓基线、逐仓隐藏 Checkpoint ref、空轮次与 pre-turn 多仓快照、跨仓文件路径隔离和回滚前逐仓安全检查。Worktree 模块提供确定性 manifest、逐仓 detached checkout 的全量失败回收、所有权校验和安全清理。Pair 发现非 Git 多仓根目录时会在创建任何目录前给出明确能力错误，避免伪造单仓候选或留下半成品隔离目录。

仍需独立批次推进的能力包括将聚合 checkout 接入完整的 Agent/Pair 运行时生命周期、普通本地多仓的逐仓任务分配与跨仓合入、远端仓库适配、Android Repo Manifest/AOSP 专用适配，以及 A 根目录非 Git 文件的独立保护快照。当前实现对此保持显式边界，优先保证单仓行为与多仓安全失败。

## 验收标准

- 从非 Git 根目录能够稳定列出 A1、A2、A3，并区分逻辑名称和绝对根路径。
- 单仓库项目现有发现、Changes、Checkpoint、回滚和 Worktree 测试保持通过。
- 多仓库状态不把某一个仓库的状态误当成整个项目状态。
- 任何跨仓库回滚或合入都能列出逐仓结果，失败时不静默丢失文件。
- 文档和 UI 明确说明非 Git 根目录的保护边界。
- Worktree 规划无副作用，聚合 checkout 创建失败时不留下部分 worktree，清理前会验证所有权、HEAD 和工作区干净状态。
- Pair 对暂未支持的聚合候选协议返回可执行的错误提示，不以 `git init` 作为隐式修复。
