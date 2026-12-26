# Changelog

## v2.1.4

### 中文

#### 新增功能

- **PTY 安全门禁、结构化授权校验与 Peek 快照阶段提取**：Core 新增 AI 通信与 PTY 可靠性助手（`ai/comm_assist.rs`），支持投递前输入就绪门禁（拦截裸 Shell、启动弹窗、选择器与全屏编辑器）、超大消息唤醒信标摘要、中断后屏幕状态核验以及通用 TUI 底部 Token/上下文/成本与阶段遥测；新增结构化 PTY 授权/提问合成（`pty_prompt.rs`），通过 TOCTOU 屏幕指纹锁定与安全按键白名单防止误操作；Peek 对话视图新增确定性/AI 快照阶段分段与底部遥测（`snapshot_stages.js`），并在事件卡片上标识 `AI 提取`（`source: "ai_extracted"`）。
- **Pair 一次性回执催办与口头阻塞提问提升**：新增 `pair.nudge` / `h2 pair nudge --id <id>`（每个任务修订最多一次），在副手已稳定但漏掉 `h2 pair receipt` 时原地催办真实回执且绝不伪造；Core AI 检测到副手终端文本中的口头阻塞提问时自动以 `source: "ai_extracted"` 提升到邮箱供主会话回复并续跑。
- **CLI Token/缓存/成本账本、跨切片接口快照与自动压缩**：新增 `pair/cli_cost.rs` 精确记录 Claude Code、Codex、Gemini CLI、Pi/OpenCode、CodeBuddy、Qwen 等 Token/缓存与 USD 成本（严格区分上报 `costUsd` 与估算 `estimatedCostUsd`，并在 `h2 pair stats` 暴露 `cacheHitRatio` / `effectiveCostUsd`）；`pair merge` 时确定性采集导出符号契约（`pair/interface_snap.rs`）并向后续切片注入 `[Previous Slice Interface Snapshot]`（回滚时清理）；默认 `confirm_once` 守卫下支持单文件 `<= 20` 行微改动直通（`pair/micro_edit.rs`）；合入后或跨模块/`--new-task` 且上下文占用 `>= 65%` 时自动压缩或清理副手上下文；统一全部工作区模式（含 WorkspaceProvider）的 `--verify` 为提示级验证指引。

#### 问题修复

- **同步接口契约与文档**：同步 OpenRPC schema、`docs/commands.md`、`SKILL.md`、`skills/pair/SKILL.md` 及 QA 目录。

### English

#### New Features

- **PTY Safety Gates, Structured Approval Locking & Peek Snapshot Stages**: Add Core AI communication and PTY reliability assistants (`ai/comm_assist.rs`) covering pre-delivery input readiness gating (blocking bare shells, startup dialogs, modal pickers, and full-screen editors), wakeup beacon summaries for oversized payloads, post-interrupt screen verification, and generalized TUI footer token/context/cost and stage telemetry. Add structured PTY permission/question synthesis (`pty_prompt.rs`) with TOCTOU screen-fingerprint verification and whitelisted keystrokes. Add deterministic/AI snapshot stage segmentation and footer telemetry in Peek (`snapshot_stages.js`) plus an `AI Extracted` badge on event cards.
- **One-Shot Pair Receipt Nudge & Oral Question Promotion**: Add `pair.nudge` / `h2 pair nudge --id <id>` (allowed at most once per task revision) to prompt a settled worker for its authenticated `h2 pair receipt` without ever fabricating one, and promote oral blocking questions detected on CLI worker screens into the dispatch mailbox with `source: "ai_extracted"`.
- **CLI Token/Cache/Cost Ledger, Cross-Slice Interface Snapshots & Auto-Compaction**: Add `pair/cli_cost.rs` for deterministic CLI token, prompt-cache, context-window, and USD cost accounting across Claude Code, Codex, Gemini CLI, Pi/OpenCode, CodeBuddy, Qwen, and `agent-host` (keeping reported `costUsd` separate from `estimatedCostUsd` and exposing `cacheHitRatio` / `effectiveCostUsd` in `h2 pair stats`). Capture bounded exported-symbol contracts at `pair merge` time (`pair/interface_snap.rs`) and inject `[Previous Slice Interface Snapshot]` into subsequent slices (cleared on rollback). Add a smart sizing gate (`pair/micro_edit.rs`) allowing localized single-file micro-edits (`<= 20` changed lines with no pending candidate) directly under default `confirm_once`. Auto-compact or clear high worker context (`>= 65%`) after merge or across module / `--new-task` boundaries, and align `--verify` as prompt-level guidance across all workspace modes including WorkspaceProvider.

#### Bug Fixes

- **Contract & Docs Sync**: Update the OpenRPC schema, `docs/commands.md`, `SKILL.md`, `skills/pair/SKILL.md`, and QA contract catalog.

## v2.1.3

### 中文

#### 新增功能

- **对话视图长会话渲染与滚动性能优化**：在 `gpui-pre` / `gpui-kit` 中按窗口内容裁剪区域跳过屏外文本与 `TextView` / `Inline` / `InlineFlow` 绘制（保留选区、Ctrl+A 复制完整性与复用布局），并缓存物化后的 `TextViewStyle` 与语法高亮颜色表；Peek 对话视图移除逐行悬停重绘状态机，改用原生 `.hover()` 透明度样式；缓存 `mdOptions` 与 `withoutCodeBlockCopy`，将 `PREPARED_MD_CACHE` 扩容至 512 并启用 LRU 淘汰；折行代码块改为按 36 行分块渲染，并仅按需计算 fenced 或 chunked 表示。

#### 问题修复

- **空仓（Unborn）与非 Git 目录的 Pair 绑定恢复体验**：Core 新增 `worktree::owner` 将目标目录分类为 `NotGitRepo` / `Unborn` / `Ready`，输出单行可读错误与针对性提示，并提供显式 `pair.bind --init-empty-commit`（仅在已验证的空仓用临时索引创建空根提交，不执行 `git init`、不暂存/提交现有文件，存在进行中 Git 操作时拒绝执行）；桌面端 Pair 弹窗新增本地化恢复卡片，支持一键创建空根提交并绑定或请求主智能体处理，并兼容远端/WSL `--on` 与 `agent.send`；同时修复 `UNKNOWN_FLAG_RE` 将真实 `empty_initial_commit` 失败误判为 Core 不支持该参数的问题。
- **智能体命名、报告标题刷新与包装 CLI 识别**：抽取共享智能体命名规则（`shared/agent_naming.js`）并让任务标题优先于 `pair.display`；支持从报告标题刷新智能体标题，使语义标题适配多轮对话；支持解析包装后的 CLI，并补充 Gemini CLI、Qwen Code 与 GLM 的程序定义及图标（`glm.svg`、`qwen.svg`）。

### English

#### New Features

- **Long-Conversation Rendering & Scroll Performance**: Cull offscreen text painting and `TextView` / `Inline` / `InlineFlow` draws against the window content mask in `gpui-pre` / `gpui-kit` (preserving active selection, Ctrl+A copy completeness, and retained layouts), and cache materialized `TextViewStyle` and syntax color maps. In Peek, remove per-row hover state re-renders in favor of native `.hover()` opacity styling, memoize `mdOptions` and `withoutCodeBlockCopy`, expand `PREPARED_MD_CACHE` to 512 entries with LRU eviction, render wrapped code blocks in 36-line chunks, and compute fenced or chunked representations lazily per block.

#### Bug Fixes

- **Unborn & Non-Git Pair Bind Recovery**: Add `worktree::owner` in Core to classify bound directories as `NotGitRepo` / `Unborn` / `Ready` with concise single-line errors and tailored hints, plus opt-in `pair.bind --init-empty-commit` (creates an empty root commit using a temporary index without running `git init`, staging/committing existing files, or mutating repositories with in-progress Git ops). Add a localized recovery card in the Pair dialog with one-click empty initial commit & bind or ask-main-agent actions (supporting remote/WSL `--on` and `agent.send`), and fix `UNKNOWN_FLAG_RE` so real `empty_initial_commit` failures are no longer misreported as an unsupported Core flag.
- **Agent Naming, Report Title Refresh & Wrapped CLI Resolution**: Extract shared agent naming rules (`shared/agent_naming.js`) and let task titles win over `pair.display`; refresh agent titles from report titles, make semantic titles adapt to chat turns, resolve wrapped CLIs, and add program entries and icons for Gemini CLI, Qwen Code, and GLM (`glm.svg`, `qwen.svg`).

## v2.1.2

### 中文

#### 新增功能

- **Pair 体验与可观测性增强**：支持 `--id` 统一参数、`pair wait --until-settled` 长等待、`pair diff` 过滤/统计/分页、任务更新桥接到邮箱与事件投影；Pair 弹窗支持首帧秒开缓存，并展示当前 `busyOp` / `busyPhase` / 耗时；`h2 pair dispatch` 暴露 WorkspaceProvider `verification` 校验参数；支持取消阻塞中的 `worktree revert` 与受保护忽略文件扫描。
- **外部 Workspace Provider 白名单管理与异步 Worktree 启动信任体验**：新增 `workspace-providers.json` 原子 0600 读写与 `worktree.providers.{list,add,remove}` RPC/CLI（支持本地与 `--on` 远端转发），为 session/fork worktree 返回结构化未信任阻断信息并将远端 worktree 创建超时放宽至 300s；桌面端隔离 worktree 标签页改为后台异步创建并在顶部栏展示 `worktree.creating` 进度，未信任弹窗支持 `worktree.trust_provider` 一键加白并重试，设置页新增 Worktrees 板块支持本地/远端 provider 白名单 CRUD 与本地目录选择。
- **Core 持久通信与性能提升**：通信投递改为响应式且感知远端状态，支持大 Artifact / 事件外置存储与索引查询。
- **终端鼠标捕获卡死恢复**：新增 `terminal.reset_mouse` RPC 与桌面端 `terminal.release_mouse` 命令，Shift+滚轮在异常鼠标追踪下仍可本地滚动。
- **更新产物就绪探测与 PTY 转录媒体解析**：在提示 App / Core 更新前先探测目标平台产物是否已上传就绪，并完善 PTY 转录中的图片/媒体提取。
- **彻底移除旧版 Drove 实现**：从 Core、桌面端、脚本、CI、QA 与文档中移除 Drove 残留并抽离中立原语（`probe`、`sandbox`、`crypto` 等）。

#### 问题修复

- **不再在重绘时回放过期鼠标追踪模式**：修复 `vendor/ghostty` 在重绘时重新触发陈旧鼠标模式的问题。
- **后台 PTY 智能体状态推断修复**：在 Peek 视图中保留活跃 PTY 智能体的 `TerminalView`，并剥离 Claude 静止标题前缀，避免误判运行状态。
- **Pair 回执对账与远端测试隔离**：修复 RPC 回执对账并保留合入漂移豁免；补齐多处 Rust 1.95 Clippy 清理。

### English

#### New Features

- **Pair Workflow & Observability Enhancements**: Unify `--id` flags, add `pair wait --until-settled`, `pair diff` filtering/sizing/pagination, mailbox event projection, and task update bridging. Cache the Pair dialog for instant frame-1 interaction and display active `busyOp` / `busyPhase` / elapsed time. Expose WorkspaceProvider `verification` flags on `h2 pair dispatch`, and make `worktree revert` and protected ignored-path scans cancellable.
- **Workspace Provider Allowlist, Async Worktree Launch & Trust UX**: Add atomic 0600 `workspace-providers.json` management with `worktree.providers.{list,add,remove}` RPC/CLI (local and `--on` remote forwarding), structured untrusted-provider blockers for session/fork worktrees, and a 300s remote forwarding grace for worktree launches. Launch isolated worktree tabs asynchronously off the UI thread with `worktree.creating` progress in workspace chrome, add inline untrusted-provider detection with one-click `worktree.trust_provider` add-and-retry, and add a Worktrees settings section for local/remote allowlist CRUD with local folder browsing.
- **Reactive, Offloaded Core Communication**: Make communication delivery reactive and remote-aware, offload large artifacts/events, and index lookups.
- **Terminal Mouse Capture Recovery**: Add `terminal.reset_mouse` RPC and desktop `terminal.release_mouse` command so stuck TUI mouse tracking can be cleared safely; Shift+wheel scrolls local history while tracking is stuck.
- **Update Artifact Readiness Probe & Transcript Media Parsing**: Probe target artifact availability before advertising app/core updates, and extract inline/block images in PTY transcripts.
- **Complete Removal of Legacy Drove**: Remove Drove from Core, App, scripts, CI, QA, and docs while extracting neutral primitives (`probe`, `sandbox`, `crypto`).

#### Bug Fixes

- **Stop Replaying Stale Mouse Modes on Paint**: Fix `vendor/ghostty` replaying obsolete mouse modes during terminal repaint.
- **Detached PTY Agent Status Inference**: Retain live PTY agent `TerminalView` instances in Peek view and strip static Claude idle title prefixes.
- **Pair Receipt Reconciliation & Clippy Cleanup**: Reconcile RPC receipts while preserving merge drift exemptions, and resolve Rust 1.95 Clippy lints.

## v2.1.1

### 中文

#### 新增功能

- **原生 Rust Merman Mermaid 图表渲染引擎**：桌面端集成 `merman` 原生 SVG 渲染器（通过 `herdr.renderMermaid` 暴露给 QuickJS 宿主），在对话视图（Peek）与文件预览（Files）中优先使用原生渲染，支持 35 种 Mermaid 图族、平滑曲线与边标签避让、深浅主题与中文字体栈自适应，且在旧宿主缺失接口时自动降级回退到纯 JS 渲染器。
- **Core 持久通信一阶段完善与对话视图事件投影**：补齐 Core 持久通信投递、CLI 契约与 Skill 版本校验，并在对话视图中直接投影 Core 事件及旧配置迁移卡片。
- **旧版 ACP 会话归档与 MCP 配置清理迁移**：启动时自动归档历史 ACP 会话并清理残留的 Herdr2 MCP 注入配置，减少旧协议干扰。

#### 问题修复

- **新建标签默认统一打开终端视图**：移除新建智能体菜单中的对话视图选项，新建标签页统一默认在终端视图打开。
- **彻底移除运行时 MCP 注入并迁移 Pair 测试至 CLI 协议**：清理运行时 MCP 注入残留，将 Pair 集成测试与核心模块拆分对齐 v2.1.0 CLI 协议，同时清理 `ai` 模块拆分后的未使用导入。

### English

#### New Features

- **Native Rust Merman Mermaid Renderer**: Integrate `merman` as a native SVG rendering engine exposed to QuickJS via `herdr.renderMermaid`, used by default in Conversation View (Peek) and File Preview (Files) with support for 35 Mermaid diagram families, smooth edge routing and label avoidance, light/dark theme + CJK font adaptation, and automatic fallback to the legacy JS renderer on older hosts.
- **Core Durable Communication Phase 1 & Conversation Event Projection**: Complete Phase 1 Core message delivery, CLI contract, and Skill versioning, and project Core events alongside an in-app migration card in Conversation View.
- **Legacy ACP Session Archival & MCP Config Cleanup Migration**: Archive legacy ACP sessions and clean up stale Herdr2 MCP configuration entries automatically on migration.

#### Bug Fixes

- **Default New Tabs to Terminal View**: Remove the chat-view choice from the New Agent menu and always open new tabs in Terminal View by default.
- **Remove Runtime MCP Injection & Align Pair Tests to CLI**: Remove remaining runtime MCP injection paths, migrate Pair tests to the CLI protocol, split oversized `ai` and `terminal` modules, and remove unused imports.

## v2.1.0

### 中文

- 统一使用原生 CLI Agent 和 Herdr2 Skills，新增终端视图与对话视图入口，并让两种视图共享同一会话输入队列与持久历史。
- 完成 Core 持久通信闭环：消息、事件、Session、版本化 Task、Artifact、幂等去重、序列补读与缺口检测、取消/中断、未知回执、重启恢复与显式恢复（requeue/confirm/discard）；`h2 message`、`h2 task`、`h2 artifact` 提供 JSON 与人类可读通信操作，Pair 派单迁移为结构化 CLI Worker 流程。
- 固定 11 类稳定错误码与 CLI 退出码：`invalid_params`、`not_found`、`permission_denied`、`session_unavailable`、`stale_version`、`duplicate_request`、`delivery_unknown`、`task_blocked`、`verification_failed`、`merge_conflict`、`recovery_required`。
- 对话视图从 `h2 message read --session <addr> --after <seq> --json` 事件流投影消息、任务、问题、回执与 Artifact 卡片（展示 `event_id`、`seq`、来源/目标、任务/回合、状态、时间与未读标记，支持取消、中断、重试、查看 Artifact 与缺口重载），经 `h2 message send/cancel/interrupt` 使用共享 Core 队列；事件流为空或解析失败时自动降级显示原有 transcript/原始输出并提供终端视图跳转。
- Skill 文件声明 `skill_version` 与 `min_core_version`，`h2 skill status` 报告缺失或过旧版本并给出升级提示，同时保持基础 CLI 命令可用；设置页支持一键安装或更新 `herdr2` 与 `pair` Skills，软件更新会同步已安装 Skills。
- 新增 `h2 migration` 迁移工具：只读归档旧 ACP 会话并导出 Markdown/JSON，展示旧 `inject_mcp` 一次性提示，确认后仅清理 Herdr2 自生成的旧 MCP 条目并保留备份，绝不修改第三方 MCP 配置；设置页同步提供 ACP/MCP 迁移卡片。
- 运行时不再向任何 ACP 会话或 CLI 终端自动注入 `h2 mcp`；`h2 mcp` 稳定返回 `removed` 错误，旧 ACP/Drove 入口不再出现在新的产品路径中。

### English

- Standardize on native CLI agents and Herdr2 Skills, with terminal and conversation views sharing one session input queue and durable history.
- Complete the durable Core communication loop: messages, events, sessions, versioned tasks, artifacts, idempotent deduplication, incremental reads with sequence-gap detection, cancellation/interruption, unknown receipts, restart recovery and explicit recovery (`requeue`/`confirm`/`discard`); `h2 message`, `h2 task` and `h2 artifact` expose JSON and human-readable operations, and Pair dispatch moves to structured CLI Worker flows.
- Pin 11 stable error kinds and CLI exit codes: `invalid_params`, `not_found`, `permission_denied`, `session_unavailable`, `stale_version`, `duplicate_request`, `delivery_unknown`, `task_blocked`, `verification_failed`, `merge_conflict` and `recovery_required`.
- Project the Core event stream (`h2 message read --session <addr> --after <seq> --json`) into message, task, question, receipt and artifact cards showing `event_id`, `seq`, source/target, task/turn, status, time and unread state, with cancel, interrupt, retry, view-artifact and gap-reload actions; send/cancel/interrupt use the shared Core queue via `h2 message send/cancel/interrupt`. Empty or unparseable streams fall back to the original transcript/raw output with a Terminal view jump.
- Skill files declare `skill_version` and `min_core_version`; `h2 skill status` reports outdated or missing versions with upgrade hints while base CLI commands remain usable. Settings adds one-click installation/updates for the `herdr2` and `pair` Skills, and software updates sync installed Skills.
- Add the `h2 migration` tool: archive legacy ACP sessions read-only and export Markdown/JSON, show the one-time legacy `inject_mcp` notice, clean only Herdr2-generated legacy MCP entries after confirmation with backups, and never modify third-party MCP configuration; Settings exposes the matching ACP/MCP migration card.
- Stop auto-injecting `h2 mcp` into ACP sessions or CLI terminals; `h2 mcp` returns the stable `removed` error and legacy ACP/Drove entry points leave the new product surface.

## v2.0.59

### 中文

#### 新增功能

- **Pair 立即绑定与可见启动状态**：ACP 与 CLI 副手以及自动绑定默认立即准备隔离工作区并启动副手，`binding.status` 新增 `starting` / `awaiting_user` 语义，`startupMessage` 直接提示 CLI 目录信任、登录或权限确认，ACP 握手、认证或初始化失败保持 `error` 与 `lastError` 并可重试；桌面 Pair 面板区分启动中、等待用户处理、空闲和失败并提供重试与打开副手终端入口，不再以按需启动描述健康绑定。非 Git 多仓根目录现在可直接立即绑定：绑定阶段创建并校验预检聚合 checkout（每仓一个 Core 拥有的任务分支 worktree）并在该稳定根目录启动副手，首次正式 commit 派单复用该已验证 checkout，干净解绑释放，脏或未校验状态 fail-closed 保护并提示；`--lazy` 仅作为兼容脚本的高级弃用选项保留，普通 UI 与默认流程不再使用。
- **本地多 Git 仓库工作区发现与状态聚合**：从非 Git 项目根目录启动 Agent 时，Core 可发现独立子仓库并通过 `h2 workspace repos` 查询分支、HEAD 与变更路径，桌面 Changes 和工作区状态栏展示聚合状态；Changes 和 `h2 workspace commit` 支持按仓库和文件范围安全提交，`workspace.commit` 提供 dry-run、逐仓结果和部分失败保留；Checkpoint 支持逐仓快照、空轮次、pre-turn 基线、跨仓 diff 和安全回滚；`workspace.worktree_plan` 提供无副作用的聚合 Worktree 规划。Pair 对暂未支持的聚合候选协议在创建目录前明确拒绝，Worktree manifest 提供逐仓创建失败回收、所有权校验和安全清理；Drove 的默认基线记录按发现到的仓库处理。
- **Pair Provider `verification` 验收门禁与结构化进展阶段**：新增可选 Provider `verification` 验收门禁（`op=verification`，与自述 `workerCheck` 分离，支持 `build`/`deploy`/`device-check`/`feature-check` 子集，跨返工、变基、恢复、`takeover`/`finish` 与合入前再核验保留），以及 `pair_progress` 可选结构化 `stage`，并在桌面时间线展示。
- **Pair 本地多仓候选、审查差异与逐仓合入**：Pair 正式 commit dispatch 在非 Git 多仓工作区创建逐仓任务分支聚合 checkout，按仓库固定聚合候选与带仓库前缀的审查差异，支持重做尝试差异；合入时按仓库顺序独立快进，逐仓报告 `repos` 结果并以 `partial` / `partial_merged` 明确部分失败，不提供跨仓原子性或自动回滚；新任务在旧聚合 worktree 干净时创建新的任务聚合 checkout 并将旧 checkout 安全退役到 Pair retention 账本（不覆盖、不删除旧 checkout），`--new-task` 遇到脏旧 worktree 时明确拒绝，非 Git 多仓根目录绑定默认立即创建预检聚合 checkout 并启动副手（`--lazy` 保留为高级弃用选项）；多仓待审或已合入 dispatch 的 `pair rollback` 采用显式 fail-closed 拒绝并给出手动逐仓指引，不做任何文件、分支或状态改动，也不提供跨仓自动回滚或快照回滚；多仓 `pair rebase` 同样显式 fail-closed 给出手动逐仓指引且不产生改动；逐仓顺序合入会在写入任一 owner 分支前按确定顺序获取所有仓库的合入锁；单仓行为保持不变。
- **AI 助手设置支持一键拉取模型列表**：在设置页 AI 助手配置中新增「拉取模型」按钮，支持协议探测、加载态反馈与状态提示，并在修改地址或密钥时清理过期结果。

#### 问题修复

- **Peek CLI 消息即时乐观回显**：为 CLI 智能体消息增加即时乐观回显，提升发送交互响应体验。
- **工作区分类头按所属机器隔离**：修复多机器场景下远程工作区分类头泄漏到本机或同路径/裸键碰撞的问题，避免本地 Pair 记录误绑远程 Worktree。

### English

#### New Features

- **Eager Pair Bind & Visible Startup States**: ACP, CLI, and automatic binds now prepare the isolated checkout and start the worker immediately. `binding.status` adds explicit `starting` and `awaiting_user` states, `startupMessage` surfaces CLI folder-trust, login, or permission prompts, and ACP handshake/auth/init failures stay `error` with `lastError` and retry available. The desktop Pair panel distinguishes starting, awaiting user action, idle/ready, and failure with retry and open-worker actions instead of describing healthy bindings as on demand. Non-Git multi-repository roots can now bind eagerly: bind creates and verifies a preflight aggregate checkout (one Core-owned task-branch worktree per repository) and starts the worker against that stable root; the first formal commit dispatch reuses the verified checkout, clean unbind releases it, and dirty or unverified state fails closed and is surfaced. `--lazy` remains only as a deprecated advanced option for scripts and is no longer used by normal UI or default flows.
- **Local Multi-Git Workspace Discovery & Status Aggregation**: Discover independent repositories below a non-Git project root, expose branch, HEAD, and changed paths through `h2 workspace repos`, show the aggregate in Changes and the workspace status bar, support repository/file-scoped safe commits, `workspace.commit` dry-run and partial per-repository results, per-repository checkpoints including no-op and pre-turn baselines, cross-repository diff and guarded rollback, and provide the side-effect-free `workspace.worktree_plan` manifest. Pair rejects unsupported aggregate candidate protocols before creating directories, while the Worktree manifest provides all-or-nothing creation, ownership validation, and safe cleanup. Pair/Drove default baselines remain per discovered repository.
- **Pair Provider `verification` Gate & Structured Progress Stages**: Add an optional provider `verification` gate (`op=verification`, distinct from self-reported `workerCheck`, supporting subsets of `build`/`deploy`/`device-check`/`feature-check` and preserved across rework, rebase, resume, `takeover`/`finish`, and pre-merge re-checks) plus optional structured `stage` values on `pair_progress` shown in the desktop timeline.
- **Pair Local Multi-Repository Candidates, Review Diffs & Sequential Merge**: Formal Pair commit dispatches on non-Git multi-repository workspaces create per-repository task-branch aggregate checkouts, pin validated aggregate candidates with repository-prefixed review diffs and rework attempt deltas, and merge sequentially per repository with per-repository `repos` outcomes plus explicit `partial` / `partial_merged` reporting instead of cross-repository atomicity or automatic rollback. New tasks create a fresh aggregate checkout for the new task id and retire the previous checkout into the Pair retention ledger (never overwriting or deleting it) when its worktrees are clean; dirty retained worktrees fail closed; binding a non-Git multi-repository root eagerly prepares a verified preflight aggregate checkout and starts the worker there (`--lazy` is retained only as a deprecated advanced option), and the first formal commit dispatch reuses that checkout. `pair rollback` for pending or landed multi-repository dispatches is an explicit fail-closed refusal with manual per-repository guidance and performs no mutation (no cross-repository automatic revert or snapshot rollback), and multi-repository `pair rebase` is likewise fail-closed with manual guidance and no mutation. Sequential per-repository merge acquires every repository merge lock in deterministic order before writing any owner branch. Single-repository behavior is unchanged.
- **Fetch Models Button in AI Assistant Settings**: Add a Fetch Models button to AI assistant settings with protocol detection, loading and status feedback, and automatic clearing of stale results when endpoint or key changes.

#### Bug Fixes

- **Immediate Optimistic Echo in Peek for CLI Agents**: Render sent CLI agent messages immediately in Peek for snappier feedback.
- **Machine-Scoped Worktree Category Headers**: Keep remote repository category headers scoped to their owning machine, prevent `wt-cat` ID collisions on identical paths or bare keys across machines, and avoid binding local Pair entries to remote worktrees.

## v2.0.58

### 中文

#### 新增功能

- **Pair 主副专属 MCP 工具、收件箱与暂停/恢复流程**：新增 `pair-worker` stdio MCP 配置与主副会话专属工具/CLI 收件箱（`worker` / `inbox` / `wait` / `reply` / `resume`）；副手可在异步任务中提问、报告进展、确认需求版本、报告阻塞并在返工时读取独立审查意见；Pair 时间线支持人工答复与方案选择，主会话可显式恢复暂停任务并查看等待、恢复、返工和重复派单统计。
- **工作区列表展示非子智能体 Git Worktree 与关闭删除选项**：自动发现并分类展示正式 Worktree 与临时 Pair/Drove Worktree；关闭子 Worktree 对话框支持按需选择同时删除 Worktree 与本地分支，并加强删除守卫。

#### 问题修复

- **Worktree 关闭流程与工作区滚动修复**：修复关闭对话框的 cherry 未合入提交计数、子模块检查与 Harness 配对差异兼容，修复临时 Worktree 分类与删除守卫，并尊重用户在工作区列表中的手动滚动位置。
- **Codex Helper Hooks 与会话自愈修复**：忽略缺少 prompt 的 Codex `UserPromptSubmit` hook，屏蔽 Codex 内部辅助 hook 对会话绑定的干扰，并在固定会话缺失时自动自愈。

### English

#### New Features

- **Pair Role-Specific MCP Tools, Mailbox & Pause/Resume Flow**: Add the `pair-worker` stdio MCP profile and role-specific CLI/MCP inbox commands (`worker` / `inbox` / `wait` / `reply` / `resume`). Workers can ask questions, report progress, acknowledge revisions, report blockers, and read independent review findings during rework. The Pair timeline supports manual replies and option selection, and main sessions can explicitly resume paused tasks and inspect wait, resumption, rework, and repeated-assignment metrics.
- **Git Worktree Discovery & Close Deletion Choices**: Discover and categorize formal and temporary Pair/Drove git worktrees in the Spaces sidebar, and allow choosing whether to delete the worktree and local branch when closing a child worktree (with deletion safety guards).

#### Bug Fixes

- **Worktree Close Flow & Spaces Scroll Fixes**: Fix cherry-counted unmerged commits, submodule checks, and Harness paired diff compatibility in the close dialog; categorize temporary worktrees cleanly; and preserve manual scroll position in the Spaces list.
- **Codex Helper Hooks & Pinned Session Self-Healing**: Return early when a Codex `UserPromptSubmit` hook lacks a prompt, guard against internal helper hooks poisoning session affinity, and self-heal missing pinned sessions.

## v2.0.57

### 中文

#### 新增功能

- **Pair 副手上下文管理（`h2 pair clear` / `h2 pair compact`）**：主 Agent 可在空闲态按需原地清理或压缩副手对话上下文（RPC `pair.clear`/`pair.compact`、MCP `h2_pair` 动作），保留工作区、任务记录与 reviewer；不支持原地清理时自动安全降级为仅重启副手进程。并在 `status --compact`、`dispatch --compact` 与微锚点中透出 `subContext` 水位。
- **智能体侧边栏默认按工作区分组**：默认排序切换为按工作区分组，按需显示设备分组并压平外层嵌套，强化工作区/子 Worktree 视觉层级，收敛常驻按钮并去除重复 `WT` 徽标与过深缩进。
- **Workspace Provider 会话标记与 Rebase**：支持 workspace provider 会话标记、位置校验与 provider rebase。

#### 问题修复

- **AI 助手熔断器切换模型未重置**：修复在 `AiRuntime::update_settings` 中仅修改模型名称或重新启用 AI 助手时未清空熔断器冷却状态的问题，并补充回归单测。
- **Pair `clear` 降级竞态修复**：重启降级路径改为先持久化分离再终止副手进程，同步刷新主 Agent 标签与订阅事件，并恢复 MCP `compact` 参数类型校验。

### English

#### New Features

- **Pair Sub-Agent Context Management (`h2 pair clear` / `h2 pair compact`)**: Allow the main agent to clear or compact an idle worker's conversation context (CLI, RPC `pair.clear`/`pair.compact`, and MCP `h2_pair`) while preserving the worktree, task history, and reviewer. Unsupported in-place clears safely fall back to restarting only the worker process. Expose `subContext` utilization in `status --compact`, `dispatch --compact`, and micro-anchors.
- **Agents Sidebar Default Workspace Grouping**: Switch the default sort mode to grouped-by-workspace, render device groups only when remote agents are active, flatten excess nesting, strengthen workspace/worktree visual hierarchy, move secondary actions to hover, hide redundant `WT` pills, and tighten sub-agent indentation.
- **Workspace Provider Session Marking & Rebase**: Add workspace provider session markers, location validation, and provider rebase support.

#### Bug Fixes

- **AI Assistant Circuit Breaker Reset**: Reset the circuit breaker state when switching models or re-enabling the AI assistant in `AiRuntime::update_settings`, with regression unit tests.
- **Pair `clear` Fallback Race Fix**: Persist detach before terminating sub-agent processes during restart fallback, sync main-agent labels and events, and restore strict MCP `compact` boolean validation.

## v2.0.56

### 中文

#### 新增功能

- **Git Worktree 会话发现与恢复**：跨 Git worktree 自动扫描并归属 CLI 会话，在「会话」面板中展示 Worktree 标记，并支持在对应 worktree 目录中读取与恢复会话。

#### 问题修复

- **Codex CLI 滚轮卡顿与边缘丢事件修复**：为鼠标追踪 TUI 增加快速重绘通道与跨行排版缓存复用，ASCII 单元格跳过冗余字体探测，滚动时将坐标钳位到终端有效网格内、消除反向滚动死区，并修复 Wayland `wl_pointer` `Axis`/`AxisSource` 帧裁决问题。
- **PTY 输入门控、Codex 折叠粘贴与闪念发送修复**：避免被动焦点/鼠标事件误触发输入门控，识别 Codex 折叠粘贴载荷，并为闪念发送参数正确加引号。
- **Peek 问答卡片取消与误判修复**：按终端持久化已关闭的问答卡片状态并在提交回答时同步记录，避免切换标签或刷新后卡片回弹，同时阻止普通陈述列表被误判为交互式问答卡片。

### English

#### New Features

- **Git Worktree Session Discovery & Resume**: Discover and attribute CLI sessions across Git worktrees, display Worktree badges in the Sessions panel, and read or resume them in their respective worktree directories.

#### Bug Fixes

- **Codex CLI Scrolling Lag & Edge Event Fixes**: Add a fast redraw path and cross-row paint-pool reuse for mouse-tracking TUIs, skip redundant font probes for ASCII cells, clamp scroll coordinates to the terminal grid, eliminate reverse-scroll deadzones, and fix Wayland `wl_pointer` `Axis`/`AxisSource` frame handling.
- **PTY Input Gate, Codex Folded Paste & Flash-Note Quoting**: Keep passive focus/mouse events out of the typing gate, recognize Codex folded paste payloads, and properly quote flash-note sends.
- **Peek Question Card Cancellation & False-Positive Fixes**: Persist per-terminal dismissed question state across tab switches and submissions so stale or cancelled cards stay dismissed, and prevent declarative summary lists from being misclassified as interactive question cards.

## v2.0.55

### 中文

#### 新增功能

- **Pair 防遗忘护栏、`pair.bypass` 与漂移检测**：新增周期性协议刷新、路径感知工具护栏、单轮绕过（`h2 pair bypass` / `pair.bypass`）以及轮次结束后的本地编辑漂移检测，防止主会话遗忘 Pair 委托约束。
- **AOSP Harness 配对 Worktree 与 Workspace Provider 恢复清单**：支持 AOSP Harness 配对 Worktree 的隔离、变基（`pair.rebase`）及基于 `recovery-manifest` 的安全释放与恢复校验。
- **桌面端 Pair 模式高亮**：精简 Drove 相关界面入口并突出 Pair 模式显示。

#### 问题修复

- **Codex CLI Wayland 剪贴板与 OSC 52 修复**：当 Wayland 合成器不支持 `data-control` 协议时，为 Codex PTY 会话移除继承的 `DISPLAY` 环境变量并通过子环境探测能力；补全桌面端 OSC 52 到剪贴板的端到端测试及参数化文本 MIME 支持。

### English

#### New Features

- **Pair Anti-Amnesia Guardrails, `pair.bypass` & Drift Detection**: Add periodic protocol refreshes, path-aware tool guardrails, turn-scoped bypass (`h2 pair bypass` / `pair.bypass`), and post-turn local-edit drift detection to keep main sessions aligned with Pair delegation rules.
- **AOSP Harness Paired Worktrees & Recovery Manifest**: Support paired AOSP Harness worktree isolation, rebasing, and `recovery-manifest`-backed release/recovery verification.
- **Desktop Pair Mode Highlighting**: Streamline Drove UI surfaces and highlight Pair mode in the desktop app.

#### Bug Fixes

- **Codex CLI Wayland Clipboard & OSC 52**: Drop inherited `DISPLAY` for Codex PTY sessions on Wayland compositors lacking `data-control` (probing through the child environment with bounded I/O), and add end-to-end OSC 52 clipboard tests with parameterized text MIME support.

## v2.0.54

### 中文

#### 新增功能

- **Core 远程网关与 Android 自适应客户端（M0–M5）**：新增 `h2 gateway` CLI/RPC 与 WebSocket 网关认证配对能力，并新增 `herdr-android` 手机/平板自适应客户端（支持扫码配对、会话/终端、Drove 仪表盘、文件浏览与 Diff 查看）。
- **Drove 治理增强与隔离变基**：支持暖工作区复用保留忽略缓存、评审缺席时暂留作者交付与恢复、工作树内隔离变基（`h2 drove rebase`）、`since-read` 按路径过滤与评审导航、mid-flight 规范版本化、Coord 中途状态感知以及工作树治理与交付上下文展示，并新增离线多任务 DAG 评测框架。
- **Pair `--from-dirty` 快照派单与绑定诊断**：支持 `--from-dirty` 从主工作区未提交改动创建隔离快照派单，首次绑定时针对脏主工作区提供清晰引导；绑定与工作区隔离失败时在面板与弹窗中直接透出诊断信息。

#### 问题修复

- **Pair 恢复会话注入与评审状态恢复**：为恢复的 CLI 会话注入 Hook 与 `--no-daemon`、在回退启动中保留全局 Hook 并跳过非交互子命令；评审器拉起恢复后自动清除错误状态，切换回提交模式时自动刷新快照工作树。

### English

#### New Features

- **Core Remote Gateway & Adaptive Android Client (M0–M5)**: Add `h2 gateway` CLI/RPC and WebSocket gateway pairing/authentication, alongside the `herdr-android` phone/tablet client supporting QR pairing, agent/terminal sessions, Drove dashboard, file explorer, and diff viewer.
- **Drove Governance & Isolated Rebase**: Reuse warm checkouts without wiping ignored caches, hold author deliveries during reviewer outages, support isolated worktree rebasing (`h2 drove rebase`), path-filtered `since-read` and review navigation, mid-flight spec revisioning, mid-turn coordinator awareness, sanitized worktree governance context, and an offline multi-task DAG evaluation harness.
- **Pair `--from-dirty` Snapshot Dispatch & Bind Diagnostics**: Add `--from-dirty` snapshot dispatch with dirty-owner guidance on fresh bindings, and surface bind and workspace isolation failures directly in the Pair panel and dialog.

#### Bug Fixes

- **Pair Resumed Launch Hooks & Reviewer Recovery**: Instrument resumed CLI launches with hooks and `--no-daemon`, preserve global hooks in fallback launches while skipping non-interactive subcommands, clear error status after reviewer spawn recovers, and refresh snapshot worktrees when switching back to commit mode.

## v2.0.53

### 中文

#### 新增功能

- **自定义 Worktree 名称与批量合入 / 关闭弹窗**：新建智能体/终端（`tab.new`、`terminal.run`、`agent.run`）支持自定义 `worktree_name`；Agents 面板与工作区支持显示子 Worktree 合入状态徽标、批量合入摘要 UI 及工作区关闭确认弹窗，并禁止在非 Git 目录下创建 Worktree。
- **表格按单元格阅读顺序划词选择**：在 Markdown/HTML 表格中支持按单元格阅读顺序（reading-order）的跨列、跨行拖拽划词，避免拖选后半列时误选中前置列内容。

#### 问题修复

- **Worktree 移除与关联智能体清理健壮性**：当外部或守护进程已提前清理目标 Worktree 或关联智能体时，移除弹窗与 `agent.purge` 自动容错并完成后续清理。
- **新建菜单工作目录跟随与 Handoff 列表滚动**：新建智能体与空间默认跟随当前前台终端目录（若前台为会话 Worktree 则自动回到源工作区创建新 Worktree）；修复 Handoff 发送上下文目标列表无法鼠标滚轮滚动的问题。

### English

#### New Features

- **Custom Worktree Name, Close Dialog & Batch Merge UI**: Support custom `worktree_name` for session isolation across `tab.new`, `terminal.run`, and `agent.run`; add child worktree merge status badges, batch merge summary UI, and a workspace close confirmation dialog, while disabling worktree creation outside Git repositories.
- **Cell-Scoped Reading-Order Table Selection**: Add cell-scoped reading-order drag selection for Markdown/HTML tables so multi-line selections in later columns exclude preceding columns.

#### Bug Fixes

- **Resilient Worktree Removal & Agent Purge**: Handle already-removed worktrees in the remove dialog and treat already-gone agents as purged during confirmed removal.
- **Foreground Terminal CWD & Handoff Wheel Scroll**: Follow the foreground terminal's working directory when launching agents or creating spaces (falling back to the origin checkout when inside a session worktree), and allow mouse-wheel scrolling in the Handoff send-context target list.

## v2.0.52

### 中文

#### 新增功能

- **智能体清单子 Worktree 嵌套与合入弹窗**：在智能体清单中将子 Worktree（含会话级 worktree）缩进挂载到对应主工作区下方，并为每个子 Worktree 提供「合入 / Merge」按钮；点击弹出合入对话框，支持在主工作区新建智能体（可选 ACP/CLI、智能体类型、模型与思考强度）或向已有主工作区智能体下发合入任务。
- **Pair 托管恢复与派单/诊断增强**：分别提示 Hook 连接失败和自定义配置，统计绑定确认及首次派单；变基后保留原提交的验收记录，新候选需要重新核验。Pair 面板分开展示启动来源、协作提示、主会话确认和派单记录，托管恢复后重新确认绑定并保留自定义通知和设置。

#### 问题修复

- **新建空 Git 仓库工作区识别修复**：修复刚执行 `git init` 尚无任何提交（unborn HEAD）的新仓被误判为非 Git 仓库、从而在智能体清单中被父目录工作区吞并的 Bug，并在终端新启动智能体时自动重探测仓库状态。
- **ACP Agent / 闪念编辑框文本选择修复**：修复编辑框在 AI 润色和撤销操作后无法正常选择文本的问题。
- **Pair 手动终端主会话拦截**：在普通终端中手动启动的主智能体无法添加或启动副手，提示点击 Herdr2 标签栏的「+」新建智能体会话后再添加副手，已有绑定仍可查看和解绑。

### English

#### New Features

- **Nested Child Worktrees & Merge Dialog in Agents List**: Nest child worktrees (including session worktrees) under their parent workspace in the Agents list, and add a **Merge** button on each child worktree to open a merge dialog supporting either launching a new main-workspace agent (with ACP/CLI mode, agent, model, and reasoning effort selection) or dispatching the merge task to an existing main-workspace agent.
- **Pair Managed Recovery, Dispatch Tracking & Diagnostics**: Distinguish hook connection failures from custom settings and report binding confirmations and first dispatches; rebasing preserves checks for the old commit and requires a fresh assessment of the new candidate. The Pair panel shows launch source, instruction delivery, main confirmation, and dispatch separately, renewing confirmation on managed recovery while respecting custom notifications and settings.

#### Bug Fixes

- **Unborn Git Repo Workspace Detection**: Fix `folder_info()` failing on newly initialized Git repositories with zero commits (unborn `HEAD`), which previously caused agents in new repos to be misattributed to a parent workspace, and re-probe repo status when an agent starts inside a terminal.
- **Composer Text Selection After Polish & Undo**: Preserve and restore text selection behavior in the ACP Agent / Flash Note composer across AI polish and undo.
- **Pair Manual Shell Main Guard**: Block adding or starting workers from agents launched manually in an interactive shell, directing users to click **+ (New agent or terminal)** in Herdr2 to start a managed agent session while keeping existing bindings inspectable and unbindable.

## v2.0.51

### 中文

#### 新增功能

- **会话级 Worktree 无感自动隔离与一键合回**：`agent.run` / `terminal.run` 及桌面端新建菜单（`tab.new`）支持 `worktree: auto | always | off` 与仓库级 `git config herdr2.sessionWorktree`。`auto` 在主目录空闲干净时零开销直连主目录，存在并发活跃会话或未提交改动时自动分配独立 `herdr2/session/<tag>` worktree；新增 `worktree.preflight` / `worktree.merge` RPC 与 `h2 worktree preflight|merge` CLI、桌面端「合回主分支」入口及安全 GC（仅回收干净且已合入的 worktree，绝不误删未合入改动）。
- **无副作用合并预检与 Pair 隔离变基**：新增基于 `git merge-tree --write-tree` 的纯内存预检诊断与隔离 worktree 变基引擎；新增 `pair.rebase` RPC / `h2 pair rebase [--delegate]` / MCP `action: "rebase"` 与桌面端变基入口，当 `pair merge` 命中 stale base 时支持一键在隔离 worktree 内变基或将冲突直接交回原副手解决。

#### 问题修复

- **RPC 递归调度栈溢出修复**：在 `rpc.rs` 为 `methods!` 宏按分支装箱（`dispatch_box`），消除递归 `api::dispatch` 在 debug 模式下的栈帧溢出风险。

### English

#### New Features

- **Seamless Session Worktree Auto-Isolation & Merge-Back**: `agent.run`, `terminal.run`, and the desktop new menu (`tab.new`) now support `worktree: auto | always | off` and repo-level `git config herdr2.sessionWorktree`. `auto` uses the main directory directly when idle and clean, or automatically isolates into a `herdr2/session/<tag>` worktree when concurrent sessions or uncommitted changes are present. Added `worktree.preflight` / `worktree.merge` RPCs, `h2 worktree preflight|merge` CLI, desktop merge-back action, and safe GC that only cleans up merged and clean worktrees.
- **Side-Effect-Free Merge Preflight & Isolated Pair Rebase**: Added in-memory `git merge-tree --write-tree` preflight diagnostics and an isolated worktree rebase engine; added `pair.rebase` RPC, `h2 pair rebase [--delegate]`, MCP `action: "rebase"`, and desktop rebase controls so stale-base `pair merge` blocks can be cleanly rebased or delegated back to the sub-agent on conflict.

#### Bug Fixes

- **RPC Dispatch Stack Overflow Fix**: Boxed per-arm `methods!` dispatch (`dispatch_box`) in `rpc.rs` to prevent recursive `api::dispatch` stack overflow in debug builds.

## v2.0.50

### 中文

#### 新增功能

- **Pair 分工与自主决策**：主 Agent 根据实际任务决定分工和审查。`pair plan` 和 MCP `plan` 继续接受旧参数，改为返回精简状态。读取旧建议字段的脚本需迁移到 `binding.activeTask` 和 `binding.reviewerEnabled`。`inspect` 保留删除和审查意见标记，移除文件名风险标签。
- **Pair 状态与无钩子兜底**：精简状态直接透传 `bindingEpoch`、`fullSpecInjectedEpoch`、`bindNotice` 与 `totalDispatches`，区分指令已返回与实际派单，旧字段缺失时省略。Pair 面板兼容 `t6p` 等实际终端地址，在等待首次派单时提示手动启动的 Codex 可能未加载 Herdr2 钩子，并提供只复制绑定检查指令的按钮。主会话指南与 Pair 技能补充主动检查绑定的兜底，恢复“Planning alone authorizes no edits”提示。

#### 问题修复

- **对话视图清屏与陈旧会话自愈**：识别终端手动输入的 `/clear`、`/new`、`/reset` 与 Codex 会话切换，阻止清屏后回放 160 行旧 scrollback，`#peek` 切换视图时即时清旧重载；新增陈旧 pin 自动自愈，修复无钩子 `codex resume` 在进程内切换新 rollout 后闪念回复漏展示的问题，并忽略焦点/鼠标 CSI 转义序列对输入门控的干扰。
- **Pair 副手/审查员状态收敛**：将 `pair.role` 为 `sub` / `reviewer` 的子 Agent 严格收敛为「空闲 / 运行 / 已完成」三态，抑制对话式 `blocked` 状态及简报权限项，并在状态菜单隐藏「待确认」。
- **闪念自动保存**：在输入、编辑标题、失焦、增删条目、图片变更、AI 润色及关闭弹窗时自动落盘草稿，并在界面显示轻量「已自动保存」状态。

### English

#### New Features

- **Pair Workflow & Delegation**: Main assesses the task and chooses delegation and review. CLI and MCP `plan` still accept legacy arguments and now return compact status. Migrate scripts reading recommendations to `binding.activeTask` and `binding.reviewerEnabled`. Inspect retains deletion and review markers and drops filename risk labels.
- **Pair Status & No-Hook Fallback**: Compact status passes through `bindingEpoch`, `fullSpecInjectedEpoch`, `bindNotice` and `totalDispatches` to separate returned instructions from actual dispatches, omitting legacy missing fields. The Pair dialog accepts real terminal addresses such as `t6p`, warns that manually started Codex sessions may lack Herdr2 hooks while waiting, and offers a copy-only binding check button. Main-session guidance and the Pair skill add a proactive binding check fallback, and the "Planning alone authorizes no edits" notice is restored.

#### Bug Fixes

- **Conversation View Reset & Stale Pin Self-Heal**: Detect viewer-typed `/clear`, `/new`, `/reset` and Codex session switches, stop replaying stale 160-line scrollback after clear, and refresh immediately on `#peek` view toggles; add stale pinned transcript self-healing so hookless `codex resume` sessions that switch rollouts in-process surface flash-note replies, and ignore focus/mouse CSI escapes in PTY input gating.
- **Pair Sub-Agent / Reviewer Status Convergence**: Restrict `pair.role` `sub` and `reviewer` agents to `idle` / `working` / `done`, suppress conversational `blocked` states and briefing permission items, and hide the "Blocked" menu item.
- **Flash Note Auto-Save**: Auto-save draft notes on input/title edits, blur, item/image changes, AI polish, and dialog close with a quiet "Auto-saved" indicator.

## v2.0.49

### 中文

#### 新增功能

- **CodeBuddy 接入与桌面端支持**：新增 CodeBuddy 终端/转录适配器、程序预设、图标与桌面端新建菜单集成。
- **Pair 重启恢复与工作流加固**：新增副手跨重启恢复（`pair::resume`）、分支交付隔离与尝试历史记录、回滚校验及更清晰的提示词与状态统计。
- **工作区协议 v1（Workspace Provider v1）**：Pair 和 Drove 的外部工作区隔离与合入统一使用已授权的工作区协议 v1，移除直接调用旧版 Harness 的入口。升级前请处理待合入任务，升级模板后将 `harness:check` 改为 `provider:check`。文件范围按实际逻辑路径匹配，保留 `aosp/` 前缀。

### English

#### New Features

- **CodeBuddy Support & Desktop Integration**: Added CodeBuddy PTY/transcript adapters, program presets, icon, and desktop new-menu integration.
- **Pair Reboot Resume & Workflow Hardening**: Added cross-reboot sub-agent resume (`pair::resume`), branch delivery isolation, attempt tracking, rollback validation, and clearer prompts/telemetry.
- **Workspace Provider v1**: Pair and Drove now require an authorized workspace provider v1 for external isolation and integration. Resolve pending tasks before upgrading older Harness templates and replace `harness:check` with `provider:check`. File scopes preserve literal `aosp/` prefixes.

## v2.0.48

### 中文

#### 新增功能

- **Pair 独立回执通道与异步通知**：新增独立的 `h2 pair` 回执通道、持久化任务修订记录（task revisions）以及 `--no-wait` / `--wake-main` 异步通知（支持重启恢复）。
- **Pair 状态与上下文恢复**：新增实时耗时统计、CLI 页脚噪声过滤、模型来源追踪、回合中绑定通知及 `/compact` 后上下文恢复。
- **Drove 轮次与验证策略**：新增轮次差异与回退（`round diff` / `revert-round`）、检出目录保留/GC/恢复 CLI（`drove worktrees`）、`verifyMode` 验证策略及受限上下文隔离。
- **桌面端 Pair 任务卡片**：更新 Pair 任务卡片 UI 展示状态与回执信息。

#### 问题修复

- **Pair Worktree 非破坏性切换**：切换 Git 检出分支时不再执行 `git clean`，新增冲突/规则暴露防护与只读回滚预览，并修复 Qoder 启动与权限问题。

### English

#### New Features

- **Pair Receipt Channel & Async Notices**: Added an independent `h2 pair` receipt channel, persistent task revisions, and `--no-wait` / `--wake-main` async notices with restart recovery.
- **Pair Status & Context Recovery**: Added live elapsed timing, CLI footer noise filtering, model provenance, mid-turn bind notices, and post-compact recovery.
- **Drove Rounds & Verification Policies**: Added round diff/revert (`revert-round`), checkout retention/GC/recovery CLI (`drove worktrees`), `verifyMode` policies, and restricted context isolation.
- **Desktop Pair Task Card**: Updated the Pair task card UI to reflect status and receipt details.

#### Bug Fixes

- **Pair Non-Destructive Worktree Switching**: Switched Git checkouts without running `git clean`, added collision/rule-exposure guards and read-only rollback preview, and fixed Qoder startup/permission handling.

## v2.0.47

### 中文

#### 新增功能

- **Pair Worktree 治理与零丢失保护**：新增 worktree 保留策略与恢复引用（`pair.worktrees` / `gc` / `recovery` / `refs`）、延迟检出（lazy checkout），以及桌面端告警提示 UI。
- **Pair 工作流优化**：在 `/clear` 与 `/compact` 后自动重新注入完整上下文，支持复用已有副手进行 `explore` 探索。
- **Drove 编排优化**：新增 `workerCheck` 与 `verifyMode` 策略、`inspect --compact/--section/--since-read`、严格文件范围限制（`strictFiles`）、规划诊断、受限审查员模式、统计汇总及并行探索能力。
- **Flash Note 图片附件与空间隔离**：Flash Note 支持持久化图片附件与 `tab.new --image` 调度，并隔离托管 worktree 的桌面空间路由。

#### 问题修复

- **PTY `/clear` 会话与记录重置**：修复在 Core、Claude 与 Peek 之间执行 PTY `/clear` 时未正确重置转录与会话亲和度的问题。
- **Pair 未修改回滚解绑**：修复未产生文件改动时执行回滚未能正确解绑副手的问题。

### English

#### New Features

- **Pair Worktree Governance**: Added zero-data-loss retention and recovery refs (`pair.worktrees` / `gc` / `recovery` / `refs`), lazy checkout, and Desktop alert UI.
- **Pair Workflow Optimizations**: Added full context re-injection on `/clear` and `/compact`, and worker-reusing `explore`.
- **Drove Orchestration Optimizations**: Added `workerCheck` and `verifyMode` policies, `inspect --compact/--section/--since-read`, `strictFiles`, plan diagnostics, restricted reviewer mode, stats, and parallel explore.
- **Flash Note Images & Space Isolation**: Added persistent image attachments in Flash Note with `tab.new --image` dispatch, and isolated managed worktree space routing on Desktop.

#### Bug Fixes

- **PTY `/clear` Session Reset**: Fixed PTY `/clear` transcript and session affinity reset across Core, Claude, and Peek.
- **Pair Unedited Rollback Unbind**: Fixed rollback failing to unbind the worker when no files were modified.

## v2.0.46

### 中文

#### 新增功能

- **Pair 交付与环境探索优化**：精简 Pair 交付与接管流程，在 UI 和状态输出中区分 CLI Hook 进度，并新增 `explore_env` 只读环境探索支持。
- **Drove 接管、回滚预览与增量检查**：新增任务接管与验证能力、安全回滚预览（`--dry-run` / `--expected-tree`）、增量检查（`--since-read`）以及非栈式批量重放。
- **桌面端与 Digest 体验改进**：保留后台聊天 Mod 温热状态，隐藏专用 Pair/Drove 工作区，改进 Peek 滚动状态与 Mermaid 图表布局；新增标题锚点（`title_anchors`）和语言偏好以抑制语义标题抖动，并对 UI 侧 Digest 拉取进行节流。

#### 问题修复

- **Pair CLI 与重启恢复**：修复 CLI 副手启动确认框恢复与外部 Provider 差异统计缺失问题；重启恢复时先执行 `attach_all` 再运行 `pair.reconcile_startup`，清理已失效的 CLI 副手/审查员记录，并在侧边栏保留带 Pair 标签的主会话。
- **Drove 验证证据校验**：拒绝空的测试过滤条件，并对验证输出进行证据分级，防止零测试或无效过滤误判通过。
- **Codex Fork 修复**：保留标准的 `rollout-YYYY-MM-DDTHH-MM-SS-<uuid>.jsonl` 文件名前缀并重写 `session_meta.payload.session_id`。

### English

#### New Features

- **Pair Delivery & Environment Exploration**: Streamlined Pair delivery and takeover workflows, distinguished CLI hook progress in UI/status output, and added `explore_env` support.
- **Drove Takeover, Rollback Preview & Incremental Inspect**: Added task takeover/verify, safe rollback preview (`--dry-run` / `--expected-tree`), incremental inspect (`--since-read`), and off-stack batch replay.
- **Desktop & Digest Improvements**: Retained warm background chat mods, hid dedicated Pair/Drove spaces, improved Peek scroll state and Mermaid diagram layout, and added `title_anchors` / `preferred_digest_language` with UI digest fetch throttling to reduce title jitter.

#### Bug Fixes

- **Pair CLI & Reboot Restore**: Fixed CLI startup dialog resumption and populated external provider diff stats; ordered `attach_all` before `pair.reconcile_startup` on reboot, cleaned dead kept CLI sub/reviewer records, and kept main sessions with pair labels visible in the sidebar.
- **Drove Verification Evidence**: Rejected empty test filters and classified verification evidence to prevent zero-test false passes.
- **Codex Fork**: Preserved the canonical `rollout-YYYY-MM-DDTHH-MM-SS-<uuid>.jsonl` filename prefix and rewrote `session_meta.payload.session_id`.

## v2.0.45

### 中文

#### 新增功能

- Pair 和 Drove 共用工作区协议 v1。外部工具可通过 `.herdr2/workspace-provider` 提供隔离、差异、合入与回滚。新版入口需授权主目录。多仓响应改为 `providerRepos`、`providerBase`、`providerHash` 和 `providerReverts`，预检返回 `isExternal`。
- Pair 从固定的 Git 提交读取审查差异，省去本地补丁文件。已绑定新版 AOSP Harness 的 Pair 与 Drove 按多仓清单确认合入和回滚，支持本地源码与 Buildlink 远端源码。
- Pair 主会话接管时保留副手和审查员进程与对话记录，接管结束后新任务可复用这两个会话。
- 桌面端会话列表支持双击直接恢复，右键菜单新增「恢复会话」；支持 CLI 自动挂载工作区。
- Peek 提问卡片支持编号多问题分步展示与键盘焦点步进；新增机器向导支持结构化 SSH 字段与密码文件 askpass 登录。

#### 问题修复

- 修复设置界面手动录制快捷键时在渲染阶段调用 `cx.notify()` 导致的报错，并拦截保留组合键。
- 修复 `herdr2` 与 `herdr2-core` 二进制路径解析，避免误解析并提升 IM 多路复用路由稳定性。

### English

#### New Features

- Pair and Drove share workspace provider v1. Authorize the owner root before using `.herdr2/workspace-provider`. Multi-repository responses use `providerRepos`, `providerBase`, `providerHash` and `providerReverts`. Preflight returns `isExternal`.
- Pair reads review diffs from pinned Git commits without writing local patches. Pair and Drove can approve and revert a multi-repository manifest with a compatible AOSP Harness, locally or through Buildlink.
- Pair retains worker and reviewer processes and conversations during Main takeover so later tasks can reuse both sessions.
- The desktop Sessions panel supports double-click to resume directly and adds a "Resume session" context menu action, alongside CLI auto-mount support.
- Peek splits numbered multi-questions into an interactive question card with keyboard focus stepping, and machine setup supports structured SSH fields and password-file askpass login.

#### Bug Fixes

- Fixed the render-phase `cx.notify()` error when recording custom keyboard shortcuts in Settings and guarded reserved key chords.
- Fixed safe resolution between core and desktop binaries and improved IM mux routing reliability.

## v2.0.44

### 中文

- Pair 新增 `plan` 分工建议、`explore` 只读调查、`inspect` 候选复核和 `stats` 按任务计量。只读调查需要 Linux bwrap 和启用沙盒的 ACP 副手。复核记录不会批准合入。

- Pair 主会话接管时保留副手和审查员进程。展开主会话仍可查看两者的对话，接管结束后新任务可复用这两个会话。

- 左侧「工作区」隐藏 Pair 副手专用的工作区。在「Agents」中展开主会话仍可查看副手。

- Pair 的 `dispatch` 和 `status` 支持 `--compact`，减少主会话重复读取的内容。用 `h2 pair result --id ID --section verify` 按派单查看验证记录，也可单独读取审查、文件列表和外部材料。

- Drove 可按计划授权重试、修复和拆分任务。支持跨重启确认提醒、会话接管和批次续办。增量摘要显示依赖瓶颈、重试和成本。

- Drove 新增长任务恢复摘要、按失败记录重试和风险分级批量审批。批量审批默认关闭，合入中断会列出各项结果。

- Drove 计划支持 `goal.autoComplete: true`。任务和审批结束后，Core 自动执行 Run 验证，通过后完成 Run。用 `h2 drove wait RUN --now` 查看当前待办。验证失败或中断时保留现场，等待主控处理。

- Drove 的 `merge`、`merged`、`reject` 和 `rollback` 现在必须传入检查差异时的 `--candidate`。回滚已合入任务后，Core 会清除旧验收记录、列出失效的下游任务并保留独立任务的结果。

- Drove 支持 `plan --dry-run` 预览依赖。计划与批量追加会先校验整张图，重复任务、缺失引用或循环依赖会阻止整批提交。`when` 和 `foreachFrom` 自动等待来源任务。`exec` 会校验结构化输出，并支持内联 `review`。

- Drove 在临时 Git 工作树中验证任务、合并前重放结果和整个 Run。新增的临时文件会随工作树清理。验证期间源文件变化时，Run 保持未完成。

- Pair 对话框分开展示副手状态和任务进度。可对比累计、本轮和实时差异，接管后重新验证，并区分已应用但未提交的改动与已合入的提交。聊天中的 `/pair rollback` 会先显示预览。

- Pair 回滚预览会列出当前隔离目录的改动和已知撤销冲突。桌面确认丢弃时会再次比对预览。用 `pair unbind --keep-sub` 解绑后，副手可以继续使用原工作目录，审查员会停止。

- Pair 分仓库保存外部审查补丁。用 `pair diff --external-repo` 逐仓库核对，缺失或变更的材料会阻止批准。新增受限 ACP 审查模式，要求目标机器启用 Linux bwrap 和沙盒。默认模式按提示只读并检查本地改动。

- Pair 从候选提交创建临时验证工作区。主会话可用 `pair takeover` 接管失败或被拒绝的任务，修正后用 `pair verify` 重新验收，再显式合入。
- Pair 返工时只撤销本轮越界修改，保留先前成果。派发记录通过 `taskId` 关联，审查交还主会话后切换任务需显式使用 `--new-task`。后台派发收尾失败会记录原因，可在排除故障后重试。

- 桌面端新增「并排」模式，左侧显示实时终端，右侧显示同一会话的结构化对话。拖动分隔线可调整宽度，双击恢复等宽。
- Pair 和 Drove 默认继承当前工作区的本地修改。快照合入和回滚只处理实际增量，保留分支和暂存区。Pair 跨任务复用健康的副手和审查员，Drove 并行任务共享基线。
- Pair 和 Drove 刷新 Git 工作区后会提示基线变化。失败时保存可恢复的修改，复用前检查上下文用量。可通过 `herdr2.workerCache` 为每个工作区独立保留构建缓存。
- 主 Agent 和架构师可用 `h2 pair diff --live`、`h2 drove diff TASK --live` 查看工作区当前修改。每轮上下文提示改动路径与潜在冲突，`h2 drove diff --all` 汇总各任务。
- Verify 每轮独立执行。验证或审查后的额外改动会阻止合入。Drove 等待确认期间暂停依赖任务，写回开始后拒绝取消。

### English

- Pair adds `plan` for delegation advice, `explore` for read-only investigation, `inspect` for candidate review and `stats` for task usage. Investigations require Linux bwrap and a sandboxed ACP worker. Read receipts never grant merge approval.

- Pair keeps the worker and reviewer running during Main takeover. Expand the main session to read both conversations. Later tasks can reuse both sessions.

- The Spaces sidebar hides dedicated Pair worker spaces. Expand the main session in Agents to see the worker.

- Pair `dispatch` and `status` support `--compact` to reduce repeated output in the main session. Use `h2 pair result --id ID --section verify` to inspect a retained check, or request the review, files or external evidence separately.

- Drove supports opt-in recovery steps, durable reminders, coordinator takeover and resumable approvals. Incremental recaps include dependency bottlenecks, retries and costs.

- Drove adds bounded Run recaps, attempt-specific retries and explicit, risk-limited batch approvals. Batches default to off and report partial results on failure.

- Drove plans can opt into `goal.autoComplete: true` to verify and finish a Run after tasks and approvals settle. Use `h2 drove wait RUN --now` to see outstanding decisions. Failed or interrupted checks remain visible for explicit recovery.

- Drove now requires the reviewed `--candidate` on `merge`, `merged`, `reject` and `rollback`. Reverting a landing clears the Run verification proof and lists invalidated dependents while preserving independent results.

- Preview a Drove graph with `plan --dry-run`. Plans and batch additions reject duplicate keys, missing references and cycles before publishing any tasks. Both `when` and `foreachFrom` wait for their sources. Exec tasks validate structured output and support inline review.

- Drove verifies tasks, replayed candidates and Runs in disposable Git worktrees. Temporary build products are discarded. A source change during verification prevents Run completion.

- The Pair dialog separates worker status from task progress. Compare cumulative, per-round and live changes, verify Main edits after takeover and distinguish uncommitted changes from landed commits. Chat opens a preview for `/pair rollback`.

- Pair rollback previews now show live checkout changes and known revert conflicts. The desktop rechecks the preview before discarding edits. `pair unbind --keep-sub` stops the reviewer and keeps the worker's checkout available until it exits.

- Pair keeps external patches separate from local candidates. Inspect each repository with `pair diff --external-repo`. Missing or changed evidence blocks approval. Optional restricted ACP review requires Linux bwrap and the sandbox on the target host. The default uses read-only instructions and local change checks.

- Pair checks each candidate in a disposable Git checkout. Use `pair takeover` to retain failed or rejected work, then `pair verify` to validate Main edits before explicit integration.
- Pair restores only the current round’s out-of-scope edits. Rework shares a `taskId`. After review hands work back to the main session, use `--new-task` for unrelated work. Failed background dispatches record the error so you can retry after fixing the cause.

- The desktop app can show a live terminal and its structured chat side by side in one pane. Drag the divider to resize or double-click it to restore equal widths.
- Pair and Drove inherit local edits by default. Snapshot merges and rollbacks preserve the branch and index. Pair reuses healthy workers and reviewers across tasks. Parallel Drove tasks share a baseline.
- Pair and Drove report baseline changes, save eligible edits on failure and check context usage before reuse. Enable `herdr2.workerCache` for per-checkout build caches.
- Owners can inspect current work with `h2 pair diff --live` and `h2 drove diff TASK --live`. Turn context flags changed paths and possible conflicts. Use `h2 drove diff --all` for a run summary.
- Verify runs independently. Changes after verification or review block integration. Drove holds dependent tasks until approval and refuses cancellation once integration starts.

## v2.0.43

### 中文

**多机 Cron 聚合与跨端任务路由**
- **多机定时任务聚合与定向派发**：支持桌面端 Cron 面板聚合展示多台主机任务（`machines.js`、`runs_pane.js`），并在 Core RPC / CLI / MCP 及 `crates/herdr-proto` Mux 路由层支持按目标主机路由任务与拉取执行记录；`flash-note` 同步支持目标主机关联。

**Pair 与 Drove 统一补丁协议**
- **可插拔 `PatchProvider` 与截断标记**：重构并统一 Pair 与 Drove 的补丁协议，抽象可插拔 `PatchProvider`（移除旧 `worker_patch_aosp.rs` 专用分支），在补丁体积超限时补充明确截断标记并完善审查员只读校验与单测覆盖。

**IM 守护进程加固与 PTY 进度/问答解析**
- **IM Daemon 启动与重连加固**：新增后台 20s 周期监督与连接唤醒（poke-on-connect）、Core 未就绪时的 Mux 连接重试、诊断日志持久化，以及避免 Core 重启期间重复拉起 `im-daemon` 的等待与环境变量清理逻辑。
- **PTY 进度桥接与问答卡片解析**：增强 IM 桥接中的 PTY 进度推送与飞书卡片渲染，并在 `pty_transcript` 新增 `question` 模块解析终端交互式提问。

**内置 Agent 与 VS Code 协同插件增强**
- **新增 Qoder CN（`qoderclicn`）内置支持**：跨 `herdr-core`、`herdr-app` 与 `drove-web` 完整接入 Qoder CN 预设、模型目录、会话发现、权限与 Handoff/Cron 支持。
- **VS Code 协同插件体验优化**：`herdr-vscode` 支持动态解析 WSL 发行版与 Windows 编辑器回退路径；Review 默认发送至当前活跃 Agent 并新增单条批注 Thread 快捷操作。

### English

**Multi-Machine Cron Aggregation & Machine-Scoped Routing**
- **Cross-machine cron management**: Added multi-machine cron task aggregation and run history panes (`machines.js`, `runs_pane.js`) in the desktop Cron mod, backed by machine-scoped Core RPC/CLI/MCP and `herdr-proto` Mux routing; added machine targeting support in `flash-note`.

**Unified Pair & Drove Patch Protocol**
- **Pluggable `PatchProvider` & truncation markers**: Unified Pair and Drove patch capture/export behind a pluggable `PatchProvider` abstraction (replacing legacy `worker_patch_aosp.rs`), added explicit truncation markers on oversized diffs, and expanded reviewer and patch-guard test coverage.

**IM Daemon Hardening & PTY Progress / Question Parsing**
- **Resilient IM daemon startup**: Added a 20s background supervisor with poke-on-connect wakeups, mux connect retries when core is starting, persistent diagnostics logging, and restart coordination + env-var stripping to prevent duplicate `im-daemon` instances.
- **PTY progress bridging & interactive questions**: Enhanced PTY progress bridging and Feishu card rendering in the IM bridge, and added `pty_transcript::question` parsing for interactive terminal prompts.

**Built-in Agent & VS Code Extension Improvements**
- **Built-in Qoder CN (`qoderclicn`) support**: Added first-class Qoder CN presets, discovery, permissions, handoff/cron, and UI catalog integration across `herdr-core`, `herdr-app`, and `drove-web`.
- **VS Code companion polish**: Resolved WSL distros dynamically with Windows editor fallbacks when jumping from desktop; updated `herdr-vscode` review sending to target the active agent by default and added per-thread actions.

## v2.0.42

### 中文

**Drove 与 Pair 补丁协议重构（AOSP 多仓与远端工作树）**
- **多仓与远端补丁采集协议**：Drove（`h2 drove worker patch-init/patch-export`）与 Pair（`h2 pair patch record/export`）支持跨多仓库、符号链接 AOSP 工作树以及 Harness / Buildlink 远端工作区，提供 `--stdin` 管道导入、`--append` 增量合并、`--no-changes` 显式声明与 `missing_patch` / `patch_guard` 门禁校验。
- **审查员只读隔离与产物链路修复**：统一 Pair 与 Drove 审查员的 Prompt 级只读约束及根目录提示（Reviewer root hints），向沙箱审查员暴露 `.patch` 产物路径、保留尾部换行符以兼容 `git apply`，并修复评审拒绝时的 `complete` 放行守卫与 AI 裁决兜底。
- **Pair 心跳、超时与校验模式控制**：新增 TUI/ACP 实时进度心跳、Cursor 身份锁与宿主 Token 遥测；`h2 pair dispatch` 新增 `--verify-timeout`（`verifyTimeoutSec`）、零测试校验守卫以及按次派发 `--review <auto|force|skip>` 模式。

**ACP 运行时与 MCP 兼容性**
- **恢复 Claude 全局 MCP 与工具延迟加载**：停止覆盖 Claude `ENABLE_TOOL_SEARCH` 以保证通过 Magpie 正常使用 MCP 延迟加载，并停止屏蔽 Claude ACP Worker/Sub-agent 的用户全局 MCP 服务；新增 Codex/DSH 工作区兼容适配（`workspace_quirks`）。

**桌面端模型目录、状态仲裁与 IM 桥接**
- **模型目录与状态推断**：补全 Grok/Cursor 模型目录发现与共享 `model_picker.js`，支持从缓存探测中刷新已安装状态；拆分 `terminal/status_infer.rs` 与 `foreground_tests.rs`，优化 Windows Git Bash 前台进程探测与 PTY 状态仲裁。
- **IM 桥接与 CoreMux 优化**：移除 `pair/loop_guard` 冗余模块，重构 IM `pty_watch`/`uplink` 流式回复保真与多端点路由；刷新 `docs/commands.md` CLI 参考文档。

### English

**Drove & Pair Patch Protocol Overhaul (Multi-Repo & AOSP Support)**
- **Multi-repo & remote worktree patch capture**: Added `h2 drove worker patch-init/patch-export` and `h2 pair patch record/export` with support for symlinked AOSP multi-repo layouts, Harness / Buildlink remote worktrees, `--stdin` piping, `--append` merging, explicit `--no-changes` declaration, and `missing_patch` / `patch_guard` verification gates.
- **Reviewer isolation & patch artifact fixes**: Unified prompt-level read-only reviewer constraints and root hints across Pair and Drove, exposed `.patch` artifacts to sandboxed reviewers, preserved trailing newlines for `git apply`, and guarded `complete` against rejected reviews with AI verdict salvage.
- **Pair heartbeats, verify timeout & per-dispatch review modes**: Added live TUI/ACP progress heartbeats, Cursor identity lock, and agent-host token telemetry; added `--verify-timeout` (`verifyTimeoutSec`), a zero-test verify guard, and `--review <auto|force|skip>` per-dispatch controls.

**ACP Runtime & MCP Compatibility**
- **Claude global MCP & lazy tool loading**: Stopped overriding `ENABLE_TOOL_SEARCH` so MCP lazy loading works via Magpie, stopped blocking user global MCP servers on Claude ACP workers and sub-agents, and added Codex/DSH workspace quirks handling (`workspace_quirks.rs`).

**Desktop Model Catalog, Status Arbitration & IM Bridge**
- **Model picker & status inference**: Completed Grok/Cursor model catalog discovery and shared `model_picker.js` with live installed-status refresh; extracted `terminal/status_infer.rs` and `foreground_tests.rs`, improving Windows Git Bash foreground detection and PTY status arbitration.
- **IM bridge & CoreMux**: Removed redundant `pair/loop_guard`, refactored IM `pty_watch`/`uplink` streaming reply preservation and multi-endpoint routing, and refreshed `docs/commands.md`.

## v2.0.41

### 中文

**VS Code 协同插件与外部编辑器联动**
- **新增 `herdr-vscode` 协同插件与桌面端一键跳转**：支持从 Herdr2 工作区/文件一键跳转至 VS Code、Cursor、Windsurf、Trae 等外部编辑器（覆盖 Local、WSL 与 Remote-SSH 端点），并在外部编辑器中提供检查点时间轴、Diff、单文件还原、Review 草稿回传与 AI Commit 生成。

**主从协同与审查员体验提升（Pair & Reviewer）**
- **支持预启动审查员与弹窗自适应滚动**：`h2 pair bind` 新增 `--spawn-reviewer`（`spawnReviewer`）支持按需预热审查员会话；Pair 配置弹窗支持随视口高度纵向滚动。
- **副手关闭重加流程对齐与 P0/P1/P2 修复**：修复关闭副手后重新添加时的竞态与标签同步问题，使其与首次添加流程完全一致；修复审查员校验、遥测与 Cron 运行器相关边界问题。

**问题修复（Issues #7–#10）**
- **ACP 选择题卡片与模型探测（#7, #8）**：新增三层 ACP 选择题识别模型（`question_model.js`）及 Cursor/Grok 模型列表探测与共享目录合并（`agent_catalog.js`）。
- **Windows 前台进程探测与多工作区终端保留（#9, #10）**：优化 Windows Git Bash / 包装脚本前台进程识别，并在工作区切换时保留未休眠的 PTY Agent 视图与实时状态。

### English

**VS Code Companion Extension & External Editor Jump**
- **`herdr-vscode` extension & one-click jump**: Added the `herdr-vscode` companion extension and desktop jump integration for VS Code, Cursor, Windsurf, and Trae across Local, WSL, and Remote-SSH endpoints, with checkpoint timeline, diff inspection, single-file restore, review drafts, and AI commit generation.

**Pair Mode & Reviewer Improvements**
- **Pre-spawning reviewer & scrollable Pair dialog**: Added `h2 pair bind --spawn-reviewer` (`spawnReviewer`) to warm reviewer sessions on demand and made the Pair dialog vertically scrollable on compact viewports.
- **Re-bind parity & P0/P1/P2 fixes**: Fixed race conditions and label synchronization when re-adding a paired sub-agent after closing so it matches the first-bind flow, alongside reviewer verification, telemetry, and cron runner fixes.

**Issue Fixes (#7–#10)**
- **ACP choice cards & model catalog (#7, #8)**: Added 3-tier ACP choice card detection (`question_model.js`) and fixed Cursor/Grok CLI model probing with shared live catalog merging (`agent_catalog.js`).
- **Windows foreground detection & space-switch retention (#9, #10)**: Improved Windows Git Bash and wrapper script foreground detection, and added `window/term_retention.rs` to preserve unparked PTY agent views and live status across space switches.

## v2.0.40

### 中文

**主从协同独立审查员（Pair Reviewer）**
- **独立只读审查员 Agent**：`h2 pair bind` / `pair_dispatch` 新增可选独立只读审查员（`--reviewer`、`--reviewer-kind`、`--review-rounds 1..=5`、`--no-reviewer`、`--new-task`），在 `--verify` 通过后自动按任务说明与检查点 Diff 进行沙箱只读审查并给出结构化 `verdict` / `findings`，达到上限后自动熔断交还主会话处理。
- **桌面端审查状态与生命周期对齐**：Pair 配置弹窗新增审查员配置卡片与 `reviewerTotalUsage` 统计，主窗格胶囊、侧栏嵌套行与历史记录展示审查徽标与 findings；关闭审查员仅清理 `pair.reviewer.*` 标签而不解绑副手，关闭主 Agent 时同步级联关闭副手与审查员且不进入回收站。

**定时任务与设置体验**
- **任务按工作区分组与目标跳转**：Tasks 面板支持按打开的工作区折叠分组（`#6`），运行历史新增执行目标（Run Target）状态徽标与点击跳转聚焦。
- **未安装 Agent 过滤**：`h2 skill install` / `ai-install` / `sync` 与 Settings 各选择器自动跳过未安装的 Agent（`#5`），避免生成无效默认目录。

**构建与发布**
- **Windows 安装包 CI 与锁文件**：新增 GitHub Actions Windows Inno Setup 安装包构建工作流，并补齐 `crates/herdr-proto/Cargo.lock`。

### English

**Pair Mode Independent Reviewer**
- **Strictly read-only Reviewer agent**: Added optional independent read-only reviewer support (`--reviewer`, `--reviewer-kind`, `--review-rounds 1..=5`, `--no-reviewer`, `--new-task`) to `h2 pair bind` and `pair_dispatch`; automatically audits verified dispatches against the task spec and checkpoint diff, returns structured `verdict` / `findings`, and trips an N-round circuit breaker back to the main agent.
- **Desktop Reviewer UI & lifecycle**: Added the Reviewer configuration card and `reviewerTotalUsage` telemetry to the Pair dialog, review badges/findings to pane pills, nested sidebar rows, and dispatch history; closing the reviewer clears only `pair.reviewer.*` labels without unbinding the sub-agent, while closing the main agent cascades to both pair children without entering the Recycle Bin.

**Tasks (Cron), Settings & Skills**
- **Workspace grouping & run-target jump**: Grouped Tasks by open workspace (`#6`) and added live run-target badges and click-to-focus jumping in Run History.
- **Skip uninstalled agents**: Skipped undetected agents in `h2 skill install` / `ai-install` / `sync` and hid uninstalled agents across Settings pickers (`#5`).

**CI & Packaging**
- **Windows installer workflow & lockfile**: Added GitHub Actions workflow for the Windows Inno Setup installer and committed `crates/herdr-proto/Cargo.lock`.

## v2.0.39

### 中文

**多端直连与远程协同（CoreMux & IM）**
- **多端点 CoreMux 共享直连与原生 `im-daemon`**：支持本机、WSL 与 SSH 多端点共享直连，远端 `im.*` 调用经由 `$/im_uplink` 直连路由，并支持远端文件浏览器。
- **飞书回复与流式保真**：飞书回复头新增工作路径（`工作路径`）字段，`/agents` 展示类型/模型/思考强度与回收站 Agent；切换或新消息抢占时完整保留已渲染的流式回复内容。
- **定时任务 IM 通知**：支持为定时任务配置 `always` / `failure` / `off` 的执行后自动 IM 通知。

**桌面端与交互体验**
- **ACP 输入预测与代码块复制**：ACP 模式支持同时展示 3 条上下文预测提示、Ghost Text 自动换行补全，以及嵌套 Markdown 代码块一键复制按钮。
- **空闲驻留与工作区管理**：新增内存感知 LRU 空闲 Agent 自动休眠与快速恢复；关闭最后一个 Agent 时自动关闭对应工作区并完善设置面板滚动解耦。

**会话追踪与稳定性**
- **实时 `agy` 进程锁探测**：CLI 会话转录优先通过进程锁探测实时会话 ID，避免 `/clear` 或 `/new` 后误用旧会话。
- **发布与运行时修复**：新增 Windows Inno Setup 安装包（`Herdr2-Setup-*-windows-x86_64.exe`）构建；修复嵌套 RPC 派发导致 `cron run-trash` 栈溢出的问题。

### English

**Multi-Endpoint CoreMux & IM**
- **Shared multi-endpoint CoreMux & standalone `im-daemon`**: Direct connections across local, WSL, and SSH endpoints with `$/im_uplink` routing for remote `im.*` calls and remote channel-FS file browsing.
- **Feishu reply fidelity & `/agents` details**: Added working path (`工作路径`) to Feishu reply headers, type/model/effort and trash agents to `/agents`, and preserved rendered streaming body across displaced turns.
- **Post-run cron IM notifications**: Added automatic IM notifications (`always` / `failure` / `off`) for scheduled cron runs.

**Desktop & UI**
- **ACP composer & Peek upgrades**: Display all 3 predicted prompts simultaneously in ACP composer, wrap inline-completion ghost text across visual lines, and add a Copy button to nested Markdown code blocks.
- **Idle parking & workspace lifecycle**: Added memory-aware LRU idle parking with fast restore, automatic workspace close when the last agent closes, and decoupled settings scrolling.

**Session Tracking & Stability**
- **Live `agy` process lock probing**: Prefer live process lock probes for pinned CLI session IDs across in-process `/clear` and `/new`.
- **Packaging & runtime fixes**: Added Windows Inno Setup installer (`Herdr2-Setup-*-windows-x86_64.exe`) packaging and boxed RPC dispatch futures to prevent stack overflow during nested `cron run-trash` calls.

## v2.0.38

### 中文

**主从双 Agent 协同（Pair Mode）**
- **副手后台 CLI 模式与无硬性超时保证**：新增 Pair 后台 CLI 协同支持；只要副手仍在工作中就不设硬性执行时间上限，并修复副手底座 P1–P6 问题。
- **状态与交互对齐**：对齐 `pair` CLI / `elapsedMs` 墙钟计时与桌面端防抢焦处理，恢复 Cursor 预设与图标。

**桌面端与状态检测**
- **修复智能体清单闪烁**：定位并修复清单区域高频下移闪动问题。
- **修复 `trust this folder` 误报**：消除终端/窗口状态识别中的误报问题。

### English

**Pair Mode**
- **Background CLI mode & unbounded active execution**: Added Pair background CLI mode support, removed hard execution timeouts while sub-agents are actively working, and fixed P1–P6 sub-agent runtime issues.
- **CLI, timing & focus alignment**: Aligned `pair` CLI behavior, wall-clock `elapsedMs` reporting, and desktop focus-stealing prevention; restored the Cursor preset and icon.

**Desktop & Status Detection**
- **Agent list flicker fix**: Eliminated high-frequency downward flicker in the agents list.
- **Trust-folder false positive fix**: Fixed false-positive `trust this folder` detection in terminal/window status tracking.

## v2.0.37

### 中文

**主从双 Agent 协同（Pair Mode）**
- **1-to-1 Master/Sub-Agent 协同**：支持 CLI / ACP 主 Agent 与无头 ACP 副手结对（`h2 pair`、`h2_pair` MCP 工具、`PairDialog` 弹窗、`/pair` 斜杠命令及侧边栏嵌套展示）。
- **全生命周期与无感注入**：支持默认立即启动与 `--lazy` 懒启动、WarmPool 热复用、空闲 TTL 休眠、主会话关闭自动清理副手、每轮无感 `<h2-pair>` 上下文注入及 `dsh-tui` 适配。
- **安全护栏与增量回滚**：支持隐藏 Git Ref 快照与 GC、`verify_failed` 独立校验与两轮熔断保护、一键安全回滚及 Token 用量统计；模型选择升级为下拉列表并支持 Fast 模式，移除旧版 Cursor 预设。

**AI 与交互**
- **上下文提示预测**：为 ACP 幽灵文本补全与 CLI 弹窗新增上下文感知的 Prompt 预测能力。
- **Files 与 Changes**：Markdown 分屏视图支持双向垂直滚动同步；Changes 面板支持完整 Git Log 分页历史、多行提交信息完整渲染及向上拖拽调整边界。
- **IM 桥梁**：优化 CLI 输出渲染、`/send` / `@id` 直达路由、`/new` 路径支持与交互式会话卡片。

**构建与发布**
- 打包 UI 热更新包前校验所有 UI JS 模块的严格 ES Module 语法。

### English

**Pair Mode (1-to-1 Master/Sub-Agent)**
- **Master/Sub-Agent pairing**: Pair CLI or ACP main sessions with headless ACP sub-agents (`h2 pair`, `h2_pair` MCP tool, `PairDialog`, `/pair` slash command, and nested sidebar display).
- **Lifecycle & invisible per-turn injection**: Eager and `--lazy` bind modes, WarmPool reuse, idle TTL hibernation, automatic sub-agent teardown when main closes, invisible `<h2-pair>` per-turn injection, and `dsh-tui` support.
- **Guardrails & surgical rollback**: Hidden Git Ref checkpoints with GC, independent `verify_failed` & 2-round circuit breaker, one-click rollback, token telemetry, dropdown model picker with fast-mode support, and removal of the legacy Cursor preset.

**AI & UI**
- **Contextual prompt prediction**: Added context-aware prompt prediction for ACP ghost text and CLI popup.
- **Files & Changes**: Bidirectional vertical scroll sync in Markdown split-pane view; full git log pagination, untruncated multi-line commit rendering, and upward boundary resize in Changes.
- **IM Bridge**: Improved CLI output rendering, direct `/send` / `@id` routing, `/new` path support, and interactive session cards.

**Release & Tooling**
- Validate strict ES module syntax across all UI JS modules before packing UI OTA bundles.

## v2.0.36

### 中文

**任务与调度**
- **Cron 定时任务升级为 Tasks 面板**：支持 ACP 与 CLI Agent 的手动调度、任务唯一编号、Agent 编排，以及自然语言 / AI 帮你优化计划表达式；运行结束时自动关闭空闲 Agent 目标。
- **Flash Note 转为手动任务**，并细化聚焦 Agent 的定向投递与运行清理。

**IM 与飞书**
- 修复飞书扫码登录与 WebSocket 连接问题，支持解析内联 data: URL 图片，IM 界面聚焦飞书场景；新增 IM 执行默认项，预设切换时自动切换绑定 Agent。

**Peek 与文件**
- 修复中文 / Windows 路径链接、数学公式渲染与链接气泡提示；Files 树新增右键操作。

**更新通道**
- 应用内自动更新与安装脚本的默认地址切换至 `github.com/yuandaimaahao/herdr2`。

### English

**Tasks & Scheduling**
- **Cron scheduled tasks became the Tasks panel**: manual scheduling for ACP and CLI agents, unique task numbers, agent orchestration, and natural-language / AI schedule optimization; idle agent targets are closed on run cleanup.
- **Flash notes became manual tasks**, with refined focused-agent targeting and run cleanup.

**IM & Feishu**
- Fixed Feishu QR scan sign-in and WebSocket connection, decode inline data: URL images, and focus the IM UI on Feishu; added IM execution defaults that switch the bound agent on preset change.

**Peek & Files**
- Fixed Chinese / Windows path links, math rendering, and link tooltips; added Files tree context actions.

**Update Channel**
- The in-app auto-update and install scripts now default to `github.com/yuandaimaahao/herdr2`.

## v2.0.35

- **Files**: Add inline expanded annotation cards (view zones) directly beneath annotated single lines and multi-line ranges inside the `gpui-kit` source code editor across source files, Markdown source mode, and the left pane of Markdown split view, with click-to-edit/delete and automatic line tracking.
- **Workspaces**: Validate active agent directories in `sync_locked_space_folders()` and `Model::space_name()` so stale inherited `sp.folder` values automatically heal to the workspace agents' active directory instead of locking workspaces to the wrong project name.

## v2.0.34

- **Files**: Merge standalone Annotation view into the syntax-highlighted source editor via inline gutter markers and line-range highlights (`gpui-kit` Editor), and add side-by-side Markdown split view (source left, live preview right); keep clicked file links opening inside Herdr2 with right-click / toolbar actions (`files.open_external`, `files.reveal`) for system default apps and file managers.
- **Checkpoints**: Preserve independent turn snapshots and prompt tracking across queued follow-ups while background commands run, report explicit non-Git workspace diagnostics in `checkpoint.list` / `h2 checkpoint ls` and the checkpoints mod, and display original user prompts alongside AI milestone labels with `#session_turn` badges and pre-repo explanations.
- **UI & Menus**: Widen ACP permission context menus to 340px and omit empty shortcut spacers so long permission labels stay readable without truncation.

## v2.0.33

#### 中文

**UI 与交互优化**
- **优化 ACP 能力栏单行布局并自动隐藏不可用的 Fast 选项**：
  - 将 `Peek` 底部 ACP 能力栏改为单行不换行布局，固定 `effort` 与 `fast` 宽度并支持 `model` 与权限选项自适应省略，避免窄分屏下换两行。
  - 当当前模型、接口或套餐不支持 `fast` 模式时（带不可用标记、提示文本或无可用开启项），自动隐藏 `fast` 选项。
- **修复 ACP 权限选择弹出页说明文字被截断的问题**：
  - 放宽权限与配置弹出页宽度至 `380px`，移除选项说明与顶部说明的 `.truncate()` 截断并支持自动换行与动态行高估算，确保长权限解释完整显示不被裁切。
- **调整 Drove 设置中候选行「+ 备注」按钮位置**：
  - 在 Drove 角色候选的「擅长任务」行中，保持「+ 添加 / 管理」按钮固定于标签之前，将「+ 备注」按钮移至已选擅长任务标签之后，界面排列更自然紧凑。

---

#### English

**UI Improvements**
- **Single-Row ACP Capability Bar & Auto-Hide Unsupported Fast Option**:
  - Updated the ACP capability bar (`acp-cfg-bar`) in Peek to stay on a single row without wrapping, keeping compact pills fixed while gracefully truncating `model` and permission labels in narrow panes.
  - Filtered out `fast` / `fast-mode` options in `normalizeConfigOptions` when flagged unavailable or unsupported by the active model/API provider/plan.
- **Full Multiline Descriptions in ACP Permission Popovers**:
  - Widened ACP config/permission popovers to `380px`, replaced truncated descriptions with wrapped multiline layout (`whitespace_normal`), and estimated wrapped line heights so full permission explanations remain readable without clipping.
- **Repositioned Candidate `+ Note` Button in Drove Settings**:
  - Kept the `+ Add / Manage` strength picker anchored before selected strength chips while placing the `+ Note` trigger after the chips for cleaner layout flow.

## v2.0.32

#### 中文

**新增功能与性能优化**
- **ACP Agent 原生交互式提问卡片与状态收敛**：
  - Core 新增 ACP `elicitation.form` 能力支持、`agent.answer` RPC、`h2 answer` 命令及 `h2_answer` MCP 工具，并在回合结束时自动收尾仍处于等待/进行中的悬挂提问工具。
  - Peek 对话流中以静态问号图标独立展示 `Asking "..."` 行，底部输入区切换为带快捷键与自定义输入的蓝框交互式提问卡片；提问发出后及等待回答期间停止外层与内层旋转动画。
- **ACP Agent 冷启动全面加速（预热待命进程池与启动链路优化）**：
  - 针对 `agy`、`cursor-agent` 等慢启动适配器新增 Warm Standby Pool（预热待命进程池，基于 `H2_AGENT_ID_FILE` 延迟绑定身份），同时拆分为快（6 并发）/ 慢（3 并发）恢复信号量分桶。
  - 修复 `async_start` 提前改写 `npx -y` 导致锁死路径的问题，跳过冗余 `session/set_config_option` RPC 并缓存协议方言，并发/复用 Turn 0 checkpoint，缓存 `program_env()` 并补充慢启动分阶段日志。
- **Markdown 预览超宽 Mermaid 图支持常驻横向滚动与拖拽平移**：
  - 扩展 `gpui-kit` `ScrollHandle` 像素级偏移接口，在右侧 `Files` 预览与 `Peek` 对话预览中为超宽 Mermaid 图表启用常驻横向滚动条与鼠标按住左右拖拽平移。
- **终端切换目录启动 Agent 自动归属工作区并锁定活跃工作区名称**：
  - 当工作区已有开启的 Agent 时固定锁定其名称与规范目录，不因工作区内普通终端 `cd` 切换目录而漂移；在 A 工作区终端 `cd` 到路径 B 并启动 Agent C 时，自动创建/匹配 B 工作区并迁移归属到 B。

**问题修复**
- **修复未用 ACP Agent 移入回收站后新建 Agent 卡死并自动关闭消失的问题**：
  - 移入回收站时自动休眠并清理未用/启动中 ACP 底层子进程与 MCP 锁，区分 `starting` 与 `working` 状态，支持启动期按 `Esc`/停止按钮即时中止，并在启动失败或超时时保留面板与诊断信息。
- **修复智能体清单「速览」按钮状态与计数不同步问题**：
  - 将 `briefing.away` 改为内存态并在每次 `publish()` 时按实时状态对账清理，统一 `summarizeBriefingButtonState` 聚合父子 Agent 状态，并在终端退出 CLI Agent 回到普通 shell 时清空残留状态。
- **修复 CLI Agent 按向上键（`↑`）恢复历史输入后触发润色快捷键误报「没有输入信息」的问题**：
  - 优化 `Vt::active_prompt_rows` 高视口捕获与 `inspect_cli_input_box` 光标锚定，完整兼容 `History N/M`、`╭─` 四面框（ZCode / OpenCode）、多行状态栏与多段缩进列表。

---

#### English

**New Features & Performance Improvements**
- **ACP Interactive Elicitation Question Card & Spinner Settlement**:
  - Added ACP `elicitation.form` capability, `agent.answer` RPC, `h2 answer` CLI, and `h2_answer` MCP tool, and settled hanging waiting/in-progress tools when turns finish.
  - Rendered standalone `Asking "..."` rows with a static icon (`circle-help.svg`) and a blue-bordered interactive question card in Peek, stopping outer/inner spinners once a question is presented.
- **ACP Startup Acceleration (Warm Standby Pool & Spawn Pipeline Optimization)**:
  - Added a Warm Standby Pool (`warm_pool.rs`) for slow-starting adapters (`agy`, `cursor-agent`, etc.) with deferred `H2_AGENT_ID_FILE` binding, and split daemon recovery semaphores into fast (6) / slow (3) buckets.
  - Fixed `async_start` prematurely rewriting `argv` to `npx -y`, skipped redundant `set_config_option` RPCs with adapter quirk caching, parallelized/cached Turn 0 checkpoints, cached `program_env()`, and added phased spawn timing logs.
- **Horizontal Scrollbar & Drag-to-Pan for Wide Mermaid Diagrams**:
  - Extended `gpui-kit` `ScrollHandle` with pixel-offset APIs and added always-visible horizontal scrollbars plus mouse drag-to-pan for wide Mermaid diagrams in both `Files` and `Peek` Markdown previews.
- **Workspace Name Locking & Auto-Routing Agents Launched After Terminal `cd`**:
  - Locked space folders/names whenever a workspace has active agents so terminal `cd` no longer shifts workspace identity; launching an agent after `cd` into path B now creates/matches workspace B and relocates the agent there.

**Bug Fixes**
- **Fixed Trashed Unused ACP Agents Causing New Agents to Hang, Spin, and Vanish**:
  - Parked and terminated unused (`turn == 0`) or `starting` ACP subprocesses on trash, separated `starting` from `working` in the UI, enabled immediate `Esc`/stop cancellation during startup, and kept failed panes with diagnostic cards instead of auto-closing.
- **Fixed Agents Sidebar Briefing Button State & Count Desync**:
  - Reconciled ephemeral `briefing.away` state on every `publish()`, unified `summarizeBriefingButtonState` across parent/child agents, and cleared stale PTY agent status when returning to a shell.
- **Fixed `prompt.polish` Reporting Empty Input After Recalling CLI History with Up Arrow**:
  - Fixed `Vt::active_prompt_rows` and `inspect_cli_input_box` to handle tall viewports, `History N/M` and 4-sided `╭─` borders (ZCode / OpenCode), multi-line status bars, and indented Codex lists.

## v2.0.31

#### 中文

**文案与体验优化**
- **修正 Drove 角色候选顺位「主选 / 备」误导性文案与用户手册**：
  - 将 Drove 设置页候选顺序徽章由 `#1 主选 / #2 备`（英文 `#1 Main / #2`）调整为 `#1 默认 / #2 / #3`（英文 `#1 Default / #2 / #3`），补充悬停提示明确说明配置了「擅长任务」或「选人备注」时其他候选也会被主动优先派单。
  - 同步更新设置页角色说明与用户手册（`docs/user-guide/05-drove-orchestration.md`），清晰传达「优先按选人备注与擅长任务择优匹配，未命中、额度耗尽或重试时按 `#1 → #2 → #3…` 顺位兜底」的真实路由语义。

---

#### English

**Improvements**
- **Clarified Drove Candidate Priority Labels & Documentation (`#1 Default / #2 / #3`)**:
  - Updated Drove Settings candidate priority badges from `#1 Main / #2` (`#1 主选 / #2 备`) to `#1 Default / #2 / #3` (`#1 默认 / #2 / #3`) with a tooltip explaining that candidates with matching `strengths` or routing `note` are prioritized even when listed at `#2` or `#3`.
  - Updated the Drove Settings role overview and user guide (`docs/user-guide/05-drove-orchestration.md`) to accurately reflect priority matching by notes/strengths with `#1 → #2 → #3…` fallback order.

## v2.0.30

#### 中文

**新增功能**
- **CLI 对话视图与 ACP Agent 支持 Mermaid 图表渲染**：
  - 为 `peek` mod 引入纯 JS Mermaid → SVG 渲染引擎（`mermaid_svg.js`、`svg_utils.js`），在 ACP Agent 与 CLI 结构化对话视图中自动将 `mermaid` 代码块渲染为可缩放交互卡片。
  - 支持流式输出防抖（未闭合围栏保留源码提示「生成中…」）、缩放调节（`−` / `100%` / `+`）、预览/源码切换、一键复制源码及语法报错时自动回退源码显示。

**问题修复**
- **修复 Drove 设置中配置「擅长任务」时悬浮窗位移/跳动的问题**：
  - 将「+ 添加 / 管理」与「+ 备注」触发按钮固定排在动态标签列表之前并统一高度，避免选中任务或自动换行时触发器坐标漂移。
  - 修正悬浮窗 `Popup` 锚点为 `top_left` 并锁定可滚动容器高度，调整「任务类型列表」与「已选擅长任务」布局顺序及固定宽度勾选图标，搭配乐观更新与并发保存合并，确保连续点击勾选时悬浮窗与选项位置完全稳定。

---

#### English

**New Features**
- **Mermaid Diagram Rendering in CLI Conversation View & ACP Agent Peek**:
  - Added the pure-JS Mermaid-to-SVG renderer (`mermaid_svg.js`, `svg_utils.js`) to the `peek` mod to render fenced `mermaid` code blocks in both ACP Agent and structured CLI conversation replies.
  - Supports streaming fence debouncing (keeping source while unclosed), zoom controls (`-` / `100%` / `+`), preview/source toggle, one-click source copy, and automatic fallback to raw code on parse errors.

**Bug Fixes**
- **Fixed Popover Shifting When Selecting Drove Agent Strengths in Settings**:
  - Anchored the `+ Add / Manage` and `+ Note` triggers ahead of the wrapping tag pills with uniform row height so adding tags or wrapping lines never shifts the trigger coordinates.
  - Switched the `Popup` anchor to `top_left` with a fixed-height scrollable container, placed the task list above selected tags with fixed-width checkmark slots, and added optimistic UI updates with coalesced saves so the popover and items stay completely stationary during rapid selections.

## v2.0.29

#### 中文

**行为优化**
- **统一 CLI Agent 与普通终端下的「会话（`Sessions`）」面板体验，支持全类型会话聚合**：
  - Core 侧 `session.list` / `h2 session ls` 新增 `--agent all` 及缺省全类型会话聚合能力，单次请求即可汇总当前工作区下各 CLI Agent（Claude Code、Codex、Antigravity、Cursor、ZCode 等）的历史会话，并按 `(agent, session_id)` 去重与时间排序。
  - 桌面端「会话」面板在 CLI Agent 标签页与普通终端标签页保持完全一致的筛选胶囊栏（默认选中「全部」+ 各 Agent 图标及计数胶囊），混合展示所有类型历史会话并在每张卡片标注所属 Agent 图标、名称与对应的恢复命令。

---

#### English

**Improvements**
- **Unified `Sessions` Panel Across CLI Agent & Terminal Tabs with All-Agent Aggregation**:
  - Added `--agent all` and default all-agent aggregation to Core `session.list` / `h2 session ls`, merging historical workspace sessions across installed CLI agents (Claude Code, Codex, Antigravity, Cursor, ZCode, etc.) with `(agent, session_id)` deduplication and recency sorting.
  - Unified the desktop `Sessions` panel UI across CLI Agent and regular terminal tabs with the shared filter bar (`All` selected by default alongside per-agent icon & count pills), displaying mixed-agent history cards with per-session agent badges and agent-specific full-access resume commands.

## v2.0.28

#### 中文

**行为优化与功能增强**
- **优化「会话（`Sessions`）」面板交互、视觉排版与普通终端支持**：
  - 放开普通终端（`zsh` / `bash` / `pwsh` / `cmd` 等）的标签栏「会话」面板入口（仅 ACP 标签页隐藏），在普通终端下展示已安装的 CLI Agent 快捷图标栏及带图标下拉选择器，可随时切换查看不同 Agent 在当前目录下的历史会话。
  - 重构为单行紧凑顶栏与双行会话列表（自动清洗内部信封前缀、当前会话标记与友好时间），支持上下分割线拖拽调节高度并持久化；移除易遮挡右键菜单的浮动提示框，并在对话详情中默认折叠思考过程与工具调用，提供代码块排版与一键复制恢复命令。
- **调整 Drove 默认 AI 策略并修复串行任务预检边界**：
  - 将 Drove 设置中的默认策略更新为：写冲突策略 `auto_worktree`（自动隔离工作树）、提问分诊模式 `draft`（生成草稿）、死循环检测 `steer_once`（自动纠偏一次），同步更新 OpenRPC Schema、设置页兜底默认值及 `drove-web` Mock。
  - 修复在默认开启 `auto_worktree` 下，`maxConcurrency <= 1` 或分次 `drove add` 构成严格串行依赖链时误触发 `worktree_not_ready` 的预检问题。

---

#### English

**Improvements & Enhancements**
- **Redesigned `Sessions` Panel UI & Added CLI Agent Picker for Regular Terminals**:
  - Enabled the `Sessions` panel entry on regular terminal tabs (hidden only on ACP tabs), featuring an installed CLI agent quick-switch pill bar and icon dropdown selector to browse workspace history across any CLI agent.
  - Streamlined the layout into a compact single-row header, clean two-line session list (stripping internal envelope prefixes, eliminating overlapping hover tooltips), resizable split height (`v_resizable`), and readable conversation view with collapsed thought/tool groups, formatted code blocks, and one-click resume command copy.
- **Updated Default Drove AI Policies & Fixed Serial Task Worktree Preflight**:
  - Updated Drove AI policy defaults to `conflictPolicy: "auto_worktree"`, `questionMode: "draft"`, and `loopDetect: "steer_once"` across Core config/OpenRPC schema, Settings fallback defaults, and `drove-web` mock state.
  - Fixed `tasks_need_worktree_preflight` falsely reporting `worktree_not_ready` when `maxConcurrency <= 1` or incremental `drove add` calls form a strictly serial dependency chain.

## v2.0.27

#### 中文

**新增功能**
- **新增工作区 CLI 智能体会话历史面板（`Sessions`）与 `h2 session ls|read`**：
  - Core 新增 `session.list`、`session.read` API 及 `h2 session ls|read` 命令（支持本地与远程 SSH 主机），按当前工作区与 CLI 智能体类型（Claude Code、Codex、Antigravity、Cursor、ZCode、OpenCode 等）发现历史会话、读取结构化对话内容，并生成带全权限参数的恢复命令。
  - 桌面端右侧栏新增「会话（`sessions`）」面板，当当前标签页聚焦或包含交互式 CLI 智能体时自动在标签栏显示入口并同步上下文；支持浏览与搜索历史对话详情、一键在当前或新窗格继续会话，并通过右键菜单复制恢复命令或会话 ID。

---

#### English

**New Features**
- **Workspace CLI Agent Historical Sessions Panel (`Sessions`) & `h2 session ls|read`**:
  - Added `session.list` and `session.read` RPC methods plus `h2 session ls|read` CLI commands (supporting both local and remote SSH machines) to discover workspace-scoped historical CLI agent sessions (Claude Code, Codex, Antigravity, Cursor, ZCode, OpenCode, and more), load structured transcripts, and generate full-access resume commands.
  - Added the right-hand `sessions` panel in the desktop app with contextual tab-bar visibility for active CLI agent tabs, structured conversation browsing, one-click resume in the current or a new pane, and context-menu actions to copy full-access resume commands or session IDs.

## v2.0.26

#### 中文

**状态管理与 AI 仲裁重构**
- **手动修改智能体状态后，产生新的具体操作自动恢复实时识别**：
  - Core 与 App 侧协同对齐手动状态水位线与解除条件：查看、切页、滚动、窗口聚焦、未提交草稿及空回车均保持手动锁定；一旦发生提示词提交、审批/拒绝、TUI 交互确认、`Ctrl+C`/中断、收件箱触发或检查点回滚等实际操作，立即解除手动锁定并交回协议 + VT + AI 实时跟踪。
- **「待确认（`blocked`）」严格门控并补齐全部交互解锁链路**：
  - 仅在用户实际提交回复、审批/拒绝权限请求、在底部 TUI 交互框按确认键（`Enter`/`Space`/`y`/`n`/数字键/`Esc`/`Ctrl+C`）或中断/回滚时解除 `blocked` 锁定。
  - 注册并打通 `agent.approve`、`agent.deny`、`agent.interrupt` 命令及 Peek / Briefing / 侧栏等所有交互目标跟踪。
- **强化 AI 状态仲裁与多组件状态展示**：
  - 在 ACP 轮次结束落盘前执行 Core AI 纳米级状态仲裁（取消轮次自动跳过），消除 `Working -> Done -> Needs you` 的二次状态闪烁；为 `pty_status` 注入最近一次用户指令 `last_user_prompt` 并生成简明状态原因摘要。
  - 统一输出 `status_source` / `status_kind` / `status_reason` 元数据，并在侧边栏、简报悬浮提示、窗格顶栏、Peek 顶栏与标签栏直观呈现待确认原因、手动标识及点击状态胶囊切换能力。

---

#### English

**State Management & AI Arbitration Refactor**
- **Auto-Resume Real-Time Status Tracking After Concrete Operations Following Manual Overrides**:
  - Core and App coordinate manual override watermarks and release gates so passive inspection, tab switching, scrolling, focus changes, unsubmitted drafts, and empty Enter keep the manual lock, while concrete operations (prompt submission, permission approval/denial, TUI prompt confirmation, interrupt/`Ctrl+C`, inbox dispatch, or checkpoint rollback) cleanly restore live protocol + VT + AI tracking.
- **Strict `blocked` Gating & Complete Interactive Action Paths**:
  - `blocked` holds now clear only on actual user actions (reply submission, permission approval/denial, TUI confirmation keys `Enter`/`Space`/`y`/`n`/`1-9`/`Esc`/`Ctrl+C`, interrupt, or rollback).
  - Registered and wired `agent.approve`, `agent.deny`, and `agent.interrupt` commands along with full `h2_interaction_target` tracking across Peek, Briefing, inbox, review, and rollback flows.
- **Improved AI Status Arbitration & Unified Multi-Surface Status Presentation**:
  - Added pre-finish ACP turn AI arbitration (skipped on cancelled turns) to eliminate `Working -> Done -> Needs you` flicker, injected `last_user_prompt` context into `pty_status`, and surfaced concise status reason summaries.
  - Exposed unified `status_source`, `status_kind`, and `status_reason` metadata across `agents()`, `panes()`, and `terminals()`, with updated status pills, tooltips, manual badges, and direct status switching across sidebar, briefing, pane header, Peek, and tabs.

## v2.0.25

#### 中文

**行为优化**
- **收紧「待确认（`blocked`）」状态解锁规则，仅在提交非空提示词或手动修改状态后变更**：
  - 终端内仅在输入框存在非空提示词（含键盘键入、中文 IME、粘贴及历史回溯文本）并按回车提交时才推进提交水位并解除「待确认」锁定；仅打字未提交、`Shift+Enter` 换行、空回车、方向键/退格、点击聚焦或重绘均不再提前改写状态。
  - Peek / 侧栏 / `h2` 交互侧仅响应提示词提交（`h2 send` / `h2 inbox send` / `agent.send` / `agent.send_review` / `handoff`）及用户手动修改状态（`agent.status`），不再因底层 `turn` 自增、中断或非提交类按键误解锁。

---

#### English

**Improvements**
- **Tightened "Needs You" (`blocked`) Release Rules to Require Prompt Submission or Manual Status Change**:
  - Terminal `blocked` holds now unlock only when a non-empty prompt (typed, IME-committed, pasted, or history-recalled in the input box) is actually submitted, or when the user manually changes the agent status; typing without submitting, `Shift+Enter` newlines, bare Enter, navigation keys, focus/resize, and TUI redraws no longer clear `blocked`.
  - Restricted JS mod interaction unlock signals to prompt submission commands (`h2 send` / `h2 inbox send`) alongside explicit `agent.send`, `agent.send_review`, `handoff`, and manual `agent.status` updates.

## v2.0.24

#### 中文

**变更与移除**
- **移除已弃用的 Gemini CLI（`gemini` / `@google/gemini-cli`）支持**：
  - 从 Core 内置 ACP 预设、Drove 默认角色回退与探针缓存、Handoff/AI 推荐、PTY 转录以及桌面端「智能体与 ACP」目录和各启动入口移除 `gemini`，并自动裁剪历史探针缓存中的过期项。
  - 完整保留 **Antigravity (`agy`)**（含 `~/.gemini/skills`、`~/.gemini/commands`、`~/.gemini/antigravity*`）以及各厂商的 `gemini-*` 模型配置。

**问题修复**
- **修复未安装 GitHub Copilot CLI 时因 VS Code 占位垫片导致的误检测与 ACP 探针报错**：
  - 在 Core 与 App（本机及远程 SSH 的 POSIX/fish/Windows/PowerShell 检测）中自动跳过 VS Code 放置在 `PATH` 的 `copilot-shim`（含符号链接目标，如 `/usr/bin/copilot -> /usr/share/code/bin/copilot-shim/copilot`），同时若 `PATH` 后续目录装有真实的 `copilot` CLI 仍可正常命中。
- **左侧智能体清单手动修改状态后保持锁定，不再被程序或 AI 改写**：
  - 用户在状态菜单手动设置 `idle` / `working` / `blocked` / `done` 后，不再因键盘输入、发送消息、新轮次、OSC 7501 上报或子智能体汇报而自动释放，并完全跳过 VT 推断与 AI 状态分类，直到用户主动切回「自动识别」或 CLI 智能体退出回到普通 shell。
- **修复「待确认（`blocked`）」状态在进入智能体时闪烁消失后又闪回的问题**：
  - 新增「待确认」状态锁定（`BlockedHold`）：智能体一旦判定为 `blocked`，在用户真正与该智能体对话（终端键盘/粘贴输入、Peek/侧栏发送消息或审批/拒绝/中断、`turn` 推进）或手动修改状态之前，切入聚焦、窗口缩放、鼠标点击/滚动、TUI 局部重绘与列表刷新均不再清除或重判其内部与左侧清单状态。

---

#### English

**Removals**
- **Removed Deprecated Gemini CLI (`gemini` / `@google/gemini-cli`) Support**:
  - Removed the deprecated `gemini` built-in ACP preset, Drove probe/fallback entries, Handoff/AI preset references, PTY transcript provider, and desktop Settings / launcher entries, while pruning stale cached probe entries.
  - Fully preserved **Antigravity (`agy`)** (`~/.gemini/skills`, `~/.gemini/commands`, `~/.gemini/antigravity*`) and `gemini-*` model slugs across providers.

**Bug Fixes**
- **Fixed False-Positive Copilot CLI Detection from VS Code's `copilot-shim` Stub**:
  - Skipped VS Code's placeholder `copilot-shim` path segment (including symlink targets such as `/usr/bin/copilot -> /usr/share/code/bin/copilot-shim/copilot`) across `herdr-core` binary/skill resolution and `herdr-app` local/remote shell detection (POSIX, fish, Windows PATH, and PowerShell), while continuing `PATH` lookup when a real `copilot` binary is installed later on `PATH`.
- **Preserved Manual Agent Status Overrides Without Automatic Program/AI Rewrites**:
  - Removed automatic clearing of `herdr.status` / `manual_status` on keystrokes, prompt sends, permission resolutions, turns, OSC 7501 updates, or child notes, and skipped VT/AI status detection while manually locked until the user explicitly switches back to "Auto detect" or the CLI agent exits to shell.
- **Fixed "Needs You" (`blocked`) Status Flickering When Entering an Agent**:
  - Added a `BlockedHold` latch so once an agent is judged `blocked`, its internal and sidebar status stays locked across focus, resize, clicks, scrolling, TUI redraws, and list refreshes—without re-running VT detection or AI classification—until the user actually converses with the agent (terminal input, Peek/CLI send/approve/deny/interrupt, new turn) or manually changes its status.

## v2.0.23

#### 中文

**问题修复**
- **修复桌面端已升级到最新版但 `herdr2-core` 落后时误报「已是最新版本」且无法升级的严重问题**：
  - 修复 Linux `.deb`（`/opt/herdr2/herdr2-core`）等只读目录安装的内置 `herdr2-core` 在 `herdr2-app` 已是最新（`app.ready == null`）时因 `installed_by = "system package manager"` 被更新检测过滤，导致顶部更新按钮隐藏、检查更新误显示「已是最新版本」且无法单独升级 Core 的缺陷。
  - 新增 Linux 独立内置 Core 提权原子替换路径（`pkexec` 校验并原子替换 `/opt/herdr2/herdr2-core` 后执行 `h2 server restart` 无中断热重启，保留所有运行中终端并同步已安装 Skill 与远程 SSH 主机），并支持 macOS 内置 Helper 独立升级。
  - 每次检查更新前主动刷新实时 `server.status` 与磁盘二进制版本，统一规范版本号比对；启动连接或点击更新时若磁盘上的 `herdr2-core` 二进制已高于当前运行守护进程，自动无中断热重启切换，无需重复下载或提权。
  - 当桌面端已是最新但由外部包管理器（如 Homebrew / Nix / mise）托管的 `herdr2-core` 仍有新版本时，检查更新弹窗与本机状态行明确提示 Core 可升级版本、升级命令与「AI 更新」入口，不再误报「已是最新版本」。

---

#### English

**Bug Fixes**
- **Fixed False "Already Up to Date" Locking Out `herdr2-core` Upgrades When `herdr2-app` Is Already Latest**:
  - Fixed a critical bug on Linux `.deb` (`/opt/herdr2/herdr2-core`) and other root-owned bundled installs where `herdr2-core` reported `installed_by = "system package manager"` and was suppressed as soon as `herdr2-app` reached the latest version (`app.ready == null`), hiding the top-right Update button, falsely reporting "Already Up to Date", and blocking standalone Core upgrades.
  - Added a standalone Linux elevated atomic swap path (`pkexec` + verified atomic replace of bundled `/opt/herdr2/herdr2-core` + zero-downtime `h2 server restart`, keeping all terminals alive and syncing installed skills and SSH remote hosts), plus safe standalone macOS bundled helper updates.
  - Refreshed live `server.status` and on-disk core binary versions before update checks with normalized semver comparison, and automatically hot-restarted stale running `h2` daemons on startup or update when the on-disk binary is already newer (with no download or elevation prompt).
  - Updated Settings and the Update modal so externally managed cores (Homebrew / Nix / mise) with a newer release never falsely show "Already Up to Date", instead displaying the available Core version, upgrade command, and AI Update option.

## v2.0.22

#### 中文

**新增功能**
- **AI 优先的「待确认 (`blocked`)」与「已完成 (`done`)」智能状态仲裁**：
  - 升级 Core AI（`AiTaskTier::Nano` + 共享 KV-Cache 前缀 + 本地 0-token 缓存）状态判准并在送检前剥离代码块：仅当 Agent 真正向用户提出澄清问题、等待方案拍板或授权时才判定为 **待确认 (`blocked`)**；若任务已完成（即便末尾包含编号修改总结、自问自答或「如有问题请告诉我」「需要我顺便提交吗？」等礼貌性附带提议），统一判定为 **已完成 (`done`)**。
  - ACP 回合结束先落 **已完成**，经 AI 确认存在真实提问后再升为 **待确认**（显式提问工具调用如 `AskUserQuestion` 除外），消除启发式误判导致的红标与提示音误闪；AI 不可用时自动平滑回退到收紧后的本地规则。
  - 桌面端 PTY 静默 AI 仲裁提速（静默延迟由 2s 缩短至 1s，冷却由 5s 缩短至 1.5s），等待 AI 判定期间对模糊文本保持完成态不提前闪红。

**问题修复**
- **消除本地规则对「待确认」的误报（无 AI 配置时同样准确）**：
  - 收紧 ACP 文本启发式规则，不再把「编号总结列表 + 确认/方案/选项」宽泛误判为待确认，仅匹配末尾连续候选项且紧邻明确提问/选择引导语，并补齐中英文礼貌结语及附带提议排除规则。
  - 修复 PTY 屏幕底部已回到空闲输入提示符（如 `❯ ` / `› ` + `? for shortcuts`）时，历史滚动区里的编号输入（`❯ 1. ...`）、Codex 圆点（`● 1. ...`）或 Diff 代码中的 `(y/n)` 被误判为交互式确认弹窗的问题。
- **修复「已完成」状态漏标与误清除**：
  - 修复非 OSC 7501 终端（如 `h2 send` 触发或快速完成的回合）因 `allow_digest` 过滤条件偏差导致漏标 `mark_unseen`（「已完成」）的问题，新增 `acknowledged_output_at` 防止用户已读后被晚到的异步 AI 结果重复标回未读。
  - 修复后台自动挂载非聚焦面板及单按修饰键误清除当前「已完成」状态的问题，以及 `ai.briefing` 对未读完成态的识别。

---

#### English

**New Features**
- **AI-First "Needs You (`blocked`)" vs "Done (`done`)" Status Arbitration**:
  - Refined Core AI (`AiTaskTier::Nano` + shared KV-cache prefix + local 0-token cache) classification and stripped fenced code blocks before inspection: agents transition to **Needs you (`blocked`)** only when genuinely asking a clarifying question, awaiting a decision, or requesting authorization; completed tasks—even with numbered change summaries, rhetorical notes, or polite follow-up offers (e.g., "let me know if you want me to commit")—settle cleanly as **Done (`done`)**.
  - Completed ACP turns now land in `done` first and promote to `blocked` only when AI confirms a real user question (while explicit question tools such as `AskUserQuestion` block immediately), eliminating heuristic false-alarm badges and sounds with automatic fallback to tightened local rules if AI is unavailable.
  - Accelerated desktop PTY quiet-screen AI arbitration (1s quiet delay, 1.5s cooldown) without prematurely flashing `blocked` while awaiting AI confirmation.

**Bug Fixes**
- **Eliminated False-Positive `blocked` Detections in Local Rules (Even Without Core AI)**:
  - Narrowed ACP text heuristics so numbered summary lists mentioning words like "confirm" or "options" no longer falsely trigger `blocked`, matching only trailing candidate lists directly paired with explicit question/choice prompts alongside expanded Chinese/English polite sign-off exclusions.
  - Prevented PTY tail inference from misclassifying historical scrollback numbered lines (`❯ 1. ...`), Codex bullets (`● 1. ...`), or `(y/n)` inside code diffs as interactive confirmation dialogs when an idle prompt (`❯ ` / `› ` + `? for shortcuts`) is already active at the bottom of the screen.
- **Fixed Missed & Prematurely Cleared `done` States**:
  - Fixed `allow_digest` filtering out `raw_state == "done"` on non-OSC 7501 terminals (preventing missed `mark_unseen` badges) and tracked `acknowledged_output_at` so late async AI results never re-mark an already-read terminal as unread.
  - Fixed background attachment of unfocused panes and modifier-only keypresses clearing `done`, and fixed `ai.briefing` recognition of unread `done` agents.

## v2.0.21

#### 中文

**新增功能**
- **设置页「Skills」与「智能体与 ACP」全面对齐**：
  - 后端 `skill status` / 安装逻辑扩展覆盖全部已支持智能体（`claude`、`codex`、`agy`、`gemini`、`cursor`、`opencode`、`kimi`、`hermes`、`zcode`、`glm`、`dsh`、`qoder`、`grok`、`trae` 等），准确区分已安装 CLI 与仅存在配置目录并补充常见 CLI 安装路径扫描；共享目录（如 `agy`/`gemini` 的 `~/.gemini/skills`、`glm` 的 `~/.agents/skills`）不再误判未安装的 Agent，批量安装自动按目录去重。
  - 前端 Skills 页面接入与「智能体与 ACP」一致的图标、名称和排序（已装 CLI → 仅配置目录 → 未安装），新增 **已检测到 (N) / 全部 (M)** 筛选栏（默认聚焦已检测到），并在切换至 Skills 时同步参考同主机 Agent 检测结果。
- **`ai.complete` 支持可配置 `timeoutSecs`**：新增 `timeoutSecs` 参数（默认 30s、上限 120s）并同步更新 OpenRPC Schema。

**问题修复**
- **彻底修复「AI 智能安装 Skill 输入具体要求后报错」的多个根因**：
  - 解除前端 30s 与后端 20s 过短超时限制：前端 `aiInstallSkills` 超时提升至 120s（`status`/`install` 提升至 60s）并补齐成功/失败 Toast；后端 `skill ai-install` 调整为 `timeoutSecs: 60`、`maxTokens: 2048`，防止 Agent 列表变多后规划 JSON 被 1024 token 截断。
  - 提升参数解析与 AI 规划鲁棒性：`--query` 启用 `allow_hyphen_values = true` 避免 `-` 开头的需求触发 CLI 参数报错（前端同步清理换行符）；兼容模型输出中的 `null` 字段、`$HOME` / `${HOME}` / `%USERPROFILE%` 及 Windows 混合斜杠路径；远端 `status` 补全 `homeConfigDirs`；当用户输入显式筛选/排除要求时不再静默回退覆盖无关 Agent，且单目录写入失败不会中断其余目录安装。

---

#### English

**New Features**
- **Settings → Skills Aligned with Agents & ACP**:
  - Expanded backend `skill status` / installer detection across all supported agents (`claude`, `codex`, `agy`, `gemini`, `cursor`, `opencode`, `kimi`, `hermes`, `zcode`, `glm`, `dsh`, `qoder`, `grok`, `trae`, etc.), distinguishing installed CLIs from config-only directories while scanning common user CLI bin paths; avoided false positives on shared skill directories (e.g., `~/.gemini/skills`, `~/.agents/skills`) and deduplicated batch installs by physical directory.
  - Aligned the Settings → Skills UI icons, display names, and sorting (installed CLI → config-only → not installed) with **Agents & ACP**, added **Detected (N) / All (M)** filter tabs (defaulting to detected), and synchronized host detection state when entering Skills.
- **Configurable `timeoutSecs` for `ai.complete`**: Added an optional `timeoutSecs` parameter (default 30s, max 120s) and updated the OpenRPC schema.

**Bug Fixes**
- **Fixed Errors When Providing Custom Requirements to AI Skill Install**:
  - Raised tight timeouts and token caps: increased frontend `aiInstallSkills` timeout to 120s (`status`/`install` to 60s) with explicit success/failure toasts, and updated `skill ai-install` to request `timeoutSecs: 60` and `maxTokens: 2048` so larger agent lists no longer truncate JSON plans.
  - Hardened CLI argument parsing and AI plan execution: enabled `allow_hyphen_values = true` on `--query` (handling `-`-prefixed instructions and sanitizing newlines), handled `null` fields and `$HOME`/`${HOME}`/`%USERPROFILE%`/mixed Windows slashes in AI outputs, returned full `homeConfigDirs` from remote hosts, respected explicit user filtering/exclusion without silently falling back to unrelated agents, and isolated per-directory write failures so other targets still succeed.

## v2.0.20

#### 中文

**新增功能**
- **更新操作自动同步已安装 Skill (`h2 skill sync`)**：
  - 新增 `h2 skill sync` 命令（支持 `--on <MACHINE>` 远程同步）及自定义安装目录持久化记录（`skill_targets.json`），仅原地更新已存在且内容发生变化的内置 Skill，不创建未安装 Agent 目录、不补写未安装子集，重复执行完全幂等。
  - `h2 update`、`h2 machine update` / `machine add --install`、桌面端全渠道更新（Core、App、UI 热更新、外部安装包升级重启、SSH 远端同步）以及 `install.sh` / `install.ps1` 安装脚本现均自动同步已安装 Skill，无需手动进入设置页更新。
- **托管 ACP 适配器版本检测与设置页交互重设计**：
  - `adapter.status` 新增 `--refresh` 参数（轻量拉取 ~75 KB Registry 清单并返回 `latest_version` / `update_available`）；`adapter.update` 先比对本地 `meta.json` 版本号，已是最新时直接返回 `up_to_date`，避免重复下载 ~235 MB 大包或将健康独立二进制误降级为 npm。
  - 「设置 → 智能体与 ACP」彻底拆分「检查 ACP 更新」与「发现新版本才展示更新按钮」：单行按实际状态区分绿色 **已是最新** / 橙色 **可更新**（仅此时出现主按钮 **更新至 vX.Y.Z**）/ 红色 **更新失败 + 重试更新**；顶部批量按钮区分 **检查 ACP 更新**、**更新可用 ACP (N)**、**安装缺失 ACP (N)** 与 **按需下载其余 ACP (N)**，所有结果均提供清晰 Toast 反馈。

**问题修复**
- **彻底修复右上角按钮点击更新报 `checksum mismatch`**：
  - 桌面端触发更新（`start_update` / `start_ui_update`）在下载前强制拉取带 `Cache-Control: no-cache` 的实时 `*-latest.json` 清单，若遇远端滚动发布导致校验不匹配则自动等待 1 秒重拉清单并重试一次（覆盖 App、内置 Core 与 UI Bundle）。
  - `h2 update` 与 `h2 machine update` 在 GitHub 扁平滚动 Release（`ota-latest`）上始终以 `core-latest.json` 为准，避免读取已被新归档覆盖的历史 `core-<v>-manifest.json` 并在校验不匹配时自动重试。
  - CI 发布工作流新增共享 `herdr2-ota-publish` 并发串行锁，正式版 Tag 提交自动跳过重复的 `ota-update.yml` 发布，并将 `gh release upload` 调整为先上传压缩包与安装脚本、最后上传 `*-latest.json` 清单，消除发布窗口期的半更新竞态。
- **对齐 ACP 适配器前端超时并修复错误行重装参数**：前端 `adapter.install` / `adapter.update` 超时由 240s 提升至 600s，并修复异常行点击「重装」未传递 `--force` 的问题。

---

#### English

**New Features**
- **Automatic Skill Sync During Updates (`h2 skill sync`)**:
  - Added `h2 skill sync` (with `--on <MACHINE>` remote support) and persistent custom target tracking (`skill_targets.json`) to idempotently update only already-installed bundled Skills whose contents changed, without creating directories for uninstalled agents or adding uninstalled subsets.
  - Wired automatic Skill sync into `h2 update`, `h2 machine update` / `machine add --install`, all desktop app update channels (Core, App, UI hot-update, post-installer relaunch, SSH remote sync), and `install.sh` / `install.ps1` installers so users no longer need to update Skills manually in Settings.
- **ACP Adapter Version Checking & Settings UI Redesign**:
  - Added `adapter.status --refresh` to fetch the lightweight ~75 KB Registry manifest (`latest_version`, `update_available`) without downloading archives, and updated `adapter.update` to compare local `meta.json` versions first—returning `up_to_date` when current instead of re-downloading ~235 MB packages or downgrading healthy standalone binaries to npm.
  - Redesigned **Settings → Agents & ACP** to separate **Check ACP Updates** from actual upgrade actions: rows now show **Up to date** (no misleading update button), **Update available** (with **Update to vX.Y.Z**), or **Update failed** (inline error + **Retry**); top batch actions distinguish **Check ACP Updates**, **Update Available ACP (N)**, **Install Missing ACP (N)**, and optional **Download Remaining ACP (N)** with clear toast feedback.

**Bug Fixes**
- **Fixed `checksum mismatch` When Updating from the Top-Right Update Button**:
  - Forced desktop updates (`start_update` / `start_ui_update`) to fetch fresh `*-latest.json` manifests with `Cache-Control: no-cache` before downloading, with an automatic 1-second refresh-and-retry on transient rolling-release checksum mismatches across App, bundled Core, and UI Bundle downloads.
  - Fixed `h2 update` and `h2 machine update` on flat rolling GitHub `ota-latest` releases to always resolve from `core-latest.json` (preventing stale historical `core-<v>-manifest.json` hashes from mismatching rolled archives) and retry once on transient checksum mismatches.
  - Added a shared `herdr2-ota-publish` CI concurrency lock across `ota-update.yml` and `release.yml`, skipped duplicate `ota-update.yml` runs on version-tagged release commits, and ordered `gh release upload` to publish archives and scripts before `*-latest.json` manifests.
- **Aligned ACP Adapter UI Timeouts & Reinstall Flag**: Raised frontend `adapter.install` / `adapter.update` timeouts from 240s to 600s and fixed missing `--force` when clicking **Reinstall** on failed adapter rows.

## v2.0.19

#### 中文

**新增功能**
- **ACP 未登录状态统一识别与一键「终端登录」**：
  - ACP 传输层自动解析 `-32000` 鉴权错误中的 `data.authMethods` 并过滤 `@agentclientprotocol/sdk` 冗余 `stderr` 回显；探测层新增 `pi` 本地模型解析（`~/.pi/agent/settings.json` 与 `models.json`）及 Windows `USERPROFILE` 目录优先级对齐。
  - 设置页、欢迎页与 ACP 会话页统一区分「需登录」与真实适配器故障，为未登录智能体提供一键 **终端登录** 入口（支持 `pi`、`claude`、`cursor-agent`、`codex` 等），不再误导重装适配器。
- **AI 异常排查体验增强**：按模型能力自动解析思考强度变体（不向无档位模型拼接非法后缀），AI 排查启动的 Agent 独立归属目标主机的 Home（`~`）工作区，跨平台远程主机亦正确显示为 `~`。

**问题修复**
- **修复 Windows 下 Cursor CLI 多行提示词截断**：Git Bash 包装脚本在无原生 `.exe` 时优先调用 `.ps1`（`pwsh`/`powershell`），`cmd.exe` 检测到换行符时自动改走 PowerShell 包装，避免批处理参数在首个换行处截断多行 UTF-8 提示词。
- **Drove 编排引擎多项实测核心修复**：
  - 静态 `foreach` 与动态 `foreachFrom` 现递归替换 `exec`（`cmd`/`program`/`args`/`env`）、`spec`（含 `verify`）、`files` 与 `cache` 全字段中的 `{{item}}`。
  - 过滤并发 Worktree 合并导致的 Reviewer / Breaker 越权误判，并为 Breaker 补齐作者私有 Worktree 只读基线校验与时段/备注偏好筛选。
  - `isolation: worktree` 触发 `handoff_to_coordinator` 或等待用户裁决时自动安全同步候选改动至 `run.cwd` 并止损收敛，防止代码丢失与无效重试 `drove_finish`。
  - 修复 Linux `bwrap` 沙箱 NVM 多版本 `PATH` 注入（遵循 `~/.nvm/alias/default` 并补齐其余 Node 版本路径）。
  - 完善 Run 自动收口守卫与 `retry` / `edit` 自动重激活；支持跨 `foreachFrom` 模板节点级联重开与 `h2 drove retry` 遵循上游依赖就绪度。
  - 收紧 MCP `drove_ask` 单次轮询至 45s（兼容 `cursor-agent` 60s 硬超时）并按 `(attempt_id, question)` 幂等去重；`task_enrich` / `run_briefing` 切至 `Nano` 低思考档位并支持空正文截断自动扩容重试；修复 `h2 drove settings --compact` 列表展示与 `h2 ls` 的 `drove.display` 展示。
- **修复托管 ACP 适配器优先级、远程安装超时与待确认对话状态**：
  - 托管适配器目录现优先于 `PATH` 解析以确保 `h2 adapter update` 立即生效；远程 `adapter.install` / `adapter.update` RPC 超时延长至 `+900s` 以兼容大体积独立适配器包下载。
  - 修复 PTY 提交非空提示词后从 `blocked` 立即切回 `working`、允许直接回复 `blocked (question)` 状态的 ACP/PTY 智能体而无需 `--force`/`--steer`，并跳过已有待处理队列消息的回合后提问仲裁。

---

#### English

**New Features**
- **Unified ACP Login-Required Detection & One-Click "Sign In"**:
  - Parsed `data.authMethods` from ACP `-32000` authentication errors in the transport layer while suppressing noisy `@agentclientprotocol/sdk` stderr echoes; added `pi` local model discovery (`~/.pi/agent/settings.json` and `models.json`) and aligned Windows `USERPROFILE` home directory precedence.
  - Settings, Welcome, and ACP session views now distinguish **Login Required** (amber) from true adapter failures and offer a one-click **Sign In** terminal action (`pi`, `claude`, `cursor-agent`, `codex`, etc.) instead of misleading adapter reinstall buttons.
- **Improved AI Troubleshooting & Home (`~`) Workspace Isolation**: Automatically resolves supported reasoning-effort model variants without appending invalid suffixes, isolates AI troubleshooting sessions into the target host's dedicated Home (`~`) workspace, and displays remote Unix home paths consistently as `~`.

**Bug Fixes**
- **Fixed Multiline Prompt Truncation for Cursor CLI on Windows**: Updated Git Bash command wrappers to prefer `.ps1` (`pwsh`/`powershell`) over `.cmd`/`.bat` when no native `.exe` exists, and routed `cmd.exe` multiline arguments through PowerShell so multiline UTF-8 prompts are delivered intact.
- **Drove Orchestration Reliability Fixes**:
  - Recursively expanded `{{item}}` across `exec` (`cmd`/`program`/`args`/`env`), `spec` (including `verify`), `files`, and `cache` for both static `foreach` and dynamic `foreachFrom`.
  - Filtered concurrent sibling worktree merges out of Reviewer/Breaker scope checks, added read-only baseline validation on author worktrees for Breakers, and aligned Breaker candidate routing preferences.
  - Preserved worktree candidate edits into `run.cwd` when `handoff_to_coordinator` or user-decision gates fire, preventing lost work and redundant `drove_finish` retries.
  - Fixed Linux `bwrap` sandbox `PATH` injection for multi-version NVM installs (respecting `~/.nvm/alias/default` plus installed Node version paths).
  - Hardened Run auto-completion guards and automatic reactivation on `retry`/`edit`, supported cascading reopens across `foreachFrom` template barriers, and made `h2 drove retry` respect upstream dependency readiness.
  - Tightened MCP `drove_ask` polling to 45s (avoiding `cursor-agent` 60s timeouts) with `(attempt_id, question)` deduplication, moved `task_enrich`/`run_briefing` to `AiTaskTier::Nano` with empty-body length-truncation retries, and fixed `h2 drove settings --compact` & `h2 ls` detail display.
- **Fixed Managed ACP Adapter Precedence, Remote Install Timeout & Blocked-Question Replies**:
  - Prioritized managed adapter binaries over `PATH` so `h2 adapter update` takes effect immediately, and extended remote `adapter.install`/`adapter.update` RPC deadlines to `+900s` for large standalone adapter archives.
  - Transitioned PTY agents immediately from `blocked` to `working` upon non-empty prompt submission, allowed replying directly to `blocked (question)` ACP/PTY agents without `--force`/`--steer`, and skipped post-turn question arbitration when inbox messages are already queued.

## v2.0.18

#### 中文

**新增功能**
- **设置页「智能体 (Agents)」全生命周期管理升级**：
  - 新增分类筛选视图（**全部 / 已安装 / 未安装 / 需处理**），统一展示每个智能体的 CLI 安装状态、ACP 协议状态（隔离托管 / CLI 内置 / 自定义 `config.toml` / 不支持）、可用模型数以及安装/探测异常状态。
  - 新增 **一键安装 CLI**（在所选本机或远程主机终端执行官方安装命令）、**AI 安装**（针对无静态单行命令的智能体由已装 AI 协助安装）、逐行 **一键安装 / 更新 / 重装 ACP 适配器** 以及按单个异常智能体聚焦排查的 **AI 处理异常** 入口。
- **`knownAgents({ on, refresh: true })` 强制实时刷新**：新增 `refresh` 参数支持跳过 60 秒安装缓存，在新装 CLI 或修复环境后立即识别最新状态。

**问题修复**
- **优化异常排查与状态刷新体验**：支持针对单个异常智能体聚焦启动 AI 排查，并确保点击刷新或完成安装后立即同步最新 CLI 与 ACP 适配器状态。

---

#### English

**New Features**
- **Settings → Agents Full-Lifecycle Management Overhaul**:
  - Added filter tabs (**All / Installed / Not Installed / Action Needed**) showing live CLI availability, ACP status (`Managed` / `Built-in` / `Custom config.toml` / `Not supported`), model counts, and install/probe error states for every agent.
  - Added one-click **Install CLI** (runs the official installer in a terminal on the selected local or SSH remote host), **AI Install** (launches an installed AI agent when no static one-liner exists), per-agent **Install / Update / Reinstall ACP** actions, and focused single-agent **Fix with AI** troubleshooting.
- **Force-Refresh for `knownAgents({ on, refresh: true })`**: Added an optional `refresh` flag in `herdr-app` (`mods.rs` / `herdr.d.ts`) to bypass the 60-second installation cache and detect newly installed CLIs immediately.

**Bug Fixes**
- **Improved Agent Troubleshooting & Refresh Reliability**: Added single-agent focus mode for AI troubleshooting and ensured manual refresh / post-install checks immediately reflect newly installed CLIs and ACP adapters.

## v2.0.17

#### 中文

**新增功能**
- **Drove 编排引擎七项核心升级**：
  - **极简强 Schema Worker MCP (`h2 mcp --profile drove-worker`)**：为 Drove Worker 自动注入仅含 `drove_finish`、`drove_ask`、`drove_context` 的轻量 MCP 服务，动态嵌入任务 `outputSchema` 并保留 CLI 兜底。
  - **双层角色权限护栏**：`readonly` / `scoped_write` Worker 新增毫秒级 Pre-Tool 事前拦截（`decide_drove_worker_permission` + 零 RPC 的 `h2 drove worker check-path` / `guard-hook`）与事后基线复核，不阻塞在人工审批。
  - **热上下文分叉 (`forkFrom`) 与原地会话切模容灾 (`h2 drove route --in-place`)**：支持从协调器或上游任务热分叉上下文（同家族原生 JSONL 分叉 + 跨厂商自动提炼）；遇到 429/限流/配额耗尽时可在同适配器内原地热切模型，保留 Worktree 改动与已读上下文。
  - **`#ref` 指针按需读取与共享契约板**：大体积上游 `result.data` 自动折叠为 `@task:<key>#data` 指针与摘要，新增 `#contract:<seq>` 频道契约发布/订阅与 `jsonPath` 局部切片读取。
  - **对抗式破坏性证伪审查 (`review.mode: breaker | hybrid`)**：在临时隔离 Worktree 中锁定生产代码只读、仅允许编写破坏性测试，经 Daemon 独立重跑 `verifyCmd` 复现失败才触发打回，支持 `keepRegressionTests` 保留回归测试。
  - **可溯源态势简报与 Drove Web 顶部简报栏 (`RunBriefing`)**：3 秒防抖自动刷新全局进度与阻塞风险，带确定性引用校验器剥离无据断言，Web UI 顶部提供可点击跳转的引用徽章。
  - **动态改图与无级联取消**：新增 `h2 drove edit`（`PATCH /api/tasks/<id>`，含 DAG 环检测）与 `h2 drove cancel <task> --skip-ok`（剥离下游依赖而不触发级联跳过）。
- **TRAE CLI 预设、桌面端 Agents 设置与自定义适配器配置**：新增 `trae`（TRAE CLI）预设与图标、设置页独立 `agents` 分区、`adapter.config.set` RPC/CLI 以及多项输入/菜单/工作区体验优化。

**问题修复**
- **Drove 调度、存储与并发集成十项可靠性修复**：
  - 完成门禁阶段豁免 `TurnFinished` / Stall 误杀，落地 `task.timeout_sec` 墙钟超时熔断并先结算 `FailureKind::Timeout` 再停机以支持自动重试；剔除 `worker ask` 挂起与只读独立 Reviewer 避免卡死并发槽位。
  - `state.json` 改为 200ms 防抖合并落盘并为非活跃 Worker 内存 Transcript 增加 LRU 淘汰；引入隔离临时 `GIT_INDEX_FILE` 快照避免污染主仓索引；Worktree 基线漂移无冲突合入后自动复跑 `verify` 并在语义冲突时回滚刷新；新增 Reviewer 并发限流与只读防篡改校验、Warm Worker 上下文膨胀自动退役与 `RunBudget` 预算熔断恢复，并修复流式估算输出 Token 统计为 0 的缺陷。
- **修复 macOS 应用包内置 `h2` 与 OTA 升级同步**：macOS 打包与 OTA 流程现统一将 `h2` 嵌入 `Herdr2.app/Contents/Helpers/h2` 并独立签名，应用内 OTA 升级自动保留/同步更新内置 `h2` 避免断链。

---

#### English

**New Features**
- **Seven Major Drove Orchestration Upgrades**:
  - **Minimal Schema-Driven Worker MCP (`h2 mcp --profile drove-worker`)**: Automatically injects a lightweight 3-tool MCP (`drove_finish`, `drove_ask`, `drove_context`) with dynamic task `outputSchema` embedding while keeping CLI fallback intact.
  - **Two-Layer Role Permission Guardrails**: Enforces millisecond-level pre-tool permission filtering (`decide_drove_worker_permission` plus zero-RPC `h2 drove worker check-path` / `guard-hook`) for `readonly` / `scoped_write` workers alongside post-hoc baseline verification.
  - **Hot Context Forking (`forkFrom`) & In-Place Model Failover (`h2 drove route --in-place`)**: Forks warm context from the coordinator or upstream tasks (native JSONL fork or cross-provider distilled handoff) and hot-swaps models in-place on 429/quota exhaustion without losing worktree edits or context.
  - **`#ref` On-Demand Data Pointers & Shared Contract Board**: Collapses oversized upstream `result.data` into `@task:<key>#data` pointers with `jsonPath` slicing and adds `#contract:<seq>` pub/sub contract channels.
  - **Adversarial Falsification Review (`review.mode: breaker | hybrid`)**: Runs breaker reviews in a temporary isolated worktree (production code read-only, tests writable) and only rejects when the daemon independently reproduces a non-zero `verifyCmd` exit, with optional `keepRegressionTests`.
  - **Grounded RunBriefing & Drove Web Overview Bar**: Debounced AI status briefings with deterministic citation verification (stripping ungrounded claims) rendered in the Drove Web UI overview bar with clickable jump badges.
  - **Live DAG Editing & Non-Cascading Cancel**: Added `h2 drove edit` (`PATCH /api/tasks/<id>` with cycle detection) and `h2 drove cancel <task> --skip-ok`.
- **TRAE CLI Preset, Settings Agents Section & Adapter Configuration**: Added the `trae` (TRAE CLI) preset and icon, dedicated `agents` Settings section, `adapter.config.set` RPC/CLI, and QuickJS input/menu/workspace UX improvements.

**Bug Fixes**
- **Ten Drove Reliability, Storage & Concurrency Fixes**:
  - Exempted synchronous completion gates from premature `TurnFinished`/stall kills, enforced `task.timeout_sec` wall-clock timeouts (recording `FailureKind::Timeout` before stopping so auto-retry works), and excluded `worker ask` waiters and standalone reviewers from `max_concurrency` slot counts.
  - Added 200ms debounced `state.json` flushing with LRU worker transcript eviction, isolated temporary `GIT_INDEX_FILE` snapshots, post-merge semantic `verify` with automatic rollback/refresh on diverged worktrees, per-run reviewer concurrency limits with read-only tamper checks, warm-worker context bloat retirement, `RunBudget` soft/hard circuit breakers, and fixed streaming output token estimation.
- **Fixed macOS Bundled `h2` Packaging & OTA Preservation**: Embedded and signed `Herdr2.app/Contents/Helpers/h2` across macOS release and OTA packages and preserved/upgraded bundled `h2` cleanly during in-app macOS OTA swaps.

## v2.0.16

#### 中文

**新增功能**
- **托管式 ACP 适配器注册表与自动安装 (`h2 adapter status|install|update`)**：新增 `AdapterManager`、`adapter.status` / `adapter.install` / `adapter.update` RPC 与 `h2 adapter` CLI（支持 `config.toml` 配置 `auto_install_adapters` 与 `acp_registry_url`）；从官方 ACP Registry 下载独立二进制（校验 SHA-256）隔离安装至 `~/.local/share/herdr2/adapters/`（Windows 为 `%LOCALAPPDATA%\herdr2\adapters\`），不可达时自动回退隔离 `npm install --prefix`，检测到配套 CLI（`claude`、`codex`、`pi`、`glm`）支持后台自动安装，并在设置页 Drove 面板新增一键安装/更新适配器状态栏。
- **ACP 与 PTY 提问/待确认状态智能识别与区分**：结合确定性规则与 Core AI 仲裁（`status.rs`、`ai/terminal_state.rs`、`terminal.rs`），自动识别 ACP 回合结束或静默 PTY 终端输出中向用户提问、给出选项或等待确认工具调用的场景，准确标记为 `blocked`（「待确认 / Needs you」），并在 Peek 视图中与权限审批（「待审批 / Needs approval」）清晰区分。

**问题修复**
- **修复 Changes / Checkpoints Diff 视图删除行前缀显示误导性 `+` 号**：Diff 视图现按标准 Git 风格清晰展示删除行 `-` 与新增行 `+`，不再在行号槽位显示易混淆的 `+` 评论提示符号。
- **修复非 OSC 7501 PTY 终端跳过「已完成 (done)」状态的问题**：修复 `turn == 0` 且带 `herdr.seen="0"` 标签的 PTY 终端在任务结束后直接从 `working` 跳到 `idle` 的问题，确保在用户查看前始终保持 `done` 状态并支持 AI 快速完成补标（`mark_unseen`）。
- **修复后台刷新误将未读「已完成」状态清为空闲**：窗口后台状态同步改用 `sync_without_marking_seen`，仅在用户主动切换、点击或聚焦对应 Agent 时才将 `done` 标记为已读（`idle`）。

---

#### English

**New Features**
- **Managed ACP Adapter Registry & Auto-Installer (`h2 adapter status|install|update`)**: Added `AdapterManager`, `adapter.status` / `adapter.install` / `adapter.update` RPCs, the `h2 adapter` CLI, and `auto_install_adapters` / `acp_registry_url` settings in `config.toml`. Downloads SHA-256 verified standalone binaries from the official ACP Registry into isolated `~/.local/share/herdr2/adapters/` (`%LOCALAPPDATA%\herdr2\adapters\` on Windows) with isolated `npm install --prefix` fallback, supports background auto-install for detected companion CLIs (`claude`, `codex`, `pi`, `glm`), and adds a one-click **Managed ACP Adapters** bar in Settings → Drove.
- **Smarter ACP & PTY User-Question / Confirmation Detection**: Added deterministic + Core AI-assisted arbitration (`status.rs`, `ai/terminal_state.rs`, `terminal.rs`) to detect when a completed ACP turn or quiet PTY screen stops to ask a question, present choices, or await a question tool, surfacing it as `blocked` (`Needs you`) distinct from permission approvals (`Needs approval`) in Peek.

**Bug Fixes**
- **Fixed Misleading `+` Gutter Marker on Removed Lines in Changes / Checkpoints Diffs**: Diff views now render standard git-style `-` for removed lines and `+` for added lines without a misleading `+` comment-gutter marker.
- **Fixed Non-7501 PTY Terminals Skipping `done` Status**: Fixed PTY terminals with `turn == 0` and `herdr.seen="0"` jumping directly from `working` to `idle` upon completion, keeping them in `done` until viewed and supporting AI-detected fast completion via `mark_unseen`.
- **Fixed Background UI Syncs Prematurely Clearing Unread `done` Status**: Background window syncs now use `sync_without_marking_seen` so `done` only clears to `idle` when the user actively views or interacts with the agent.

## v2.0.15

#### 中文

**问题修复**
- **修复设置页 Drove 等滚动视图下方出现跟随滚动的 1px 白色横线**：修复 GPUI `Window::cover_bounds` 在处理空裁剪遮罩时对小数设备像素坐标同时执行 `floor` 与 `ceil` 导致零高度遮罩被扩展成 1dp 可见条带的问题，并在文本绘制阶段跳过空 `content_mask`；彻底消除 `overflow_hidden` 圆角卡片滚出弹窗视口后在设置页下方泄漏横线的视觉异常，同时新增 GPU 像素级回归测试。
- **修复 Windows 下 Drove 探测继承 WSL UNC 目录导致异常与 ACP 报错信息不全**：`drove.probe` 现优先选择本地非 UNC 的主目录/临时目录作为无头探测工作目录，避免 Windows `.cmd` 包装器与 ACP 适配器在 `\\wsl.localhost\...` 路径下启动失败；同时扩展 ACP JSON-RPC 错误解析以提取 `details` / `error` / `reason` 及结构化错误字段，并精简设置页探测异常卡片（移除冗余 AI 诊断流程，保留直接用 Agent 修复入口）。

---

#### English

**Bug Fixes**
- **Fixed 1px White Horizontal Line Leaking Below Settings → Drove While Scrolling**: Fixed GPUI's `Window::cover_bounds` expanding collapsed zero-height/zero-width intersected content masks at fractional device-pixel coordinates into a 1dp visible strip via `floor`/`ceil`, and skipped empty `content_mask` regions during text line painting. Nested `overflow_hidden` cards scrolled past modal/scroll viewports no longer bleed outside the clip, verified with a GPU pixel readback regression test.
- **Fixed Windows UNC Probe CWD & Enriched ACP Error Details**: Selected a stable local non-UNC home/temp working directory for headless `drove.probe` runs so Windows `.cmd` shims and ACP adapters no longer fail when `herdr2 serve` starts from a `\\wsl.localhost\...` share; expanded ACP JSON-RPC error formatting to surface `details` / `error` / `reason` and structured payloads; and streamlined Drove probe error cards by removing the redundant AI diagnose flow in favor of direct **Fix with Agent**.

## v2.0.14

#### 中文

**新增功能**
- **设置页「AI 辅助更新」支持自选 Agent / 模型 / 推理强度**：点击设置页更新区块或弹窗中的 **AI 辅助更新** 时，现可展开面板自由选择本机 Agent、模型及推理强度后再启动更新任务，并自动探测本机可用模型与能力选项。

**问题修复**
- **修复 Windows 后台进程/打开浏览器导致的终端窗口闪现**：Windows 下打开 Drove Web UI 改为直接调用 Win32 `ShellExecuteW`（替代 `cmd /C start`），同时为 Windows 子进程与 ACP Agent 默认注入 `AGY_CLI_DISABLE_AUTO_UPDATE=true`（尊重用户显式配置），彻底消除后台自动更新器或命令壳导致的 Windows Terminal / conhost 闪窗，并将 `herdr-app` 的无窗调用审计测试扩展至全部子目录。
- **修复 Windows 下 Codex PTY 启动因 `-c notify=[...]` 转义导致失败**：`pty_adapters` 将 Windows 路径（含 `\\?\` 与 `\\?\UNC\`）规范化为正斜杠并使用 TOML 单引号字面量数组，同时 `platform::windows::quote` 对包含单引号的参数自动加双引号保护，避免 PowerShell 5.1、`cmd.exe` 与 Git Bash / MSYS2 吞掉引号或折叠反斜杠。
- **修复 Windows 已保存默认 Shell 未安装导致新建标签页/工作区失败**：当配置中保存的 Windows 默认 Shell（如 `pwsh`、`git-bash`）在当前环境未安装时，自动刷新检测并优雅回退到 `auto`，设置页同时明确标注 `未安装 · 自动回退`。
- **修复 `~` 主目录展开与远程 SSH 终端默认工作目录问题**：`herdr-core` 支持自动展开 `~` / `~/` / `~\` 并在远程 `terminal.run` 时正确传递 `from_afar`；桌面端在新建本地/远程工作区、启动 AI 更新或 Drove 异常修复终端时规范化主目录请求，不再误用错误目录。

---

#### English

**New Features**
- **Agent / Model / Effort Picker for AI-Assisted Updates**: Clicking **AI Update** in Settings or the Update modal now opens an inline configuration panel to pick the local agent, model, and reasoning effort (with automatic local agent/model discovery) before launching the update session.

**Bug Fixes**
- **Fixed Transient Windows Console / Terminal Window Flashes**: Switched Windows browser launches in Drove from `cmd /C start` to native Win32 `ShellExecuteW`, defaulted `AGY_CLI_DISABLE_AUTO_UPDATE=true` (unless explicitly overridden by the user) on Windows child processes and ACP agents to stop background auto-updaters from flashing detached consoles, and extended `herdr-app`'s `CREATE_NO_WINDOW` spawn audit recursively across all subdirectories.
- **Fixed Windows Codex PTY Launch Failure from `-c notify=[...]` Quoting**: Normalized Windows executable paths (including `\\?\` and `\\?\UNC\`) to forward slashes using single-quoted TOML literal strings in `codex_notify_override`, and updated `platform::windows::quote` to double-quote arguments containing `'` so PowerShell 5.1, `cmd.exe`, and MSYS2/Git Bash preserve the notify array intact.
- **Fixed Missing Configured Windows Default Shell Fallback**: Gracefully fall back from an uninstalled saved Windows default shell (e.g. `pwsh` or `git-bash`) to `"auto"` (after refreshing live PATH), while Settings clearly marks the saved choice as `missing (auto)`.
- **Fixed `~` Home Directory Expansion & Remote SSH Terminal CWD**: Expanded `~` / `~/` / `~\` to the user's home directory in `herdr-core`, propagated `from_afar` in `terminal_run`, and normalized explicit `~` / empty folder requests in the desktop app so local and remote workspaces/fix terminals always start in the right home directory.

## v2.0.13

#### 中文

**新增功能**
- **本机与 SSH 远程主机一键同步更新**：`h2 update` 与桌面端右上角更新按钮现已支持同步升级本机（App / UI / Core）与所有已配置的 SSH 远程主机 `herdr2-core`（远程主机并发升级、互不阻塞、保持运行中终端存活）；设置页「更新」面板新增本机与全部 SSH 远程主机状态列表（`Up to date` / `needs_update` / `Updating…`）。
- **设置页 AI 辅助从 GitHub 更新**：设置页更新区块与更新弹窗新增 **AI 辅助更新** 入口；当手动/自动更新因代理、TLS 证书、权限或网络受限失败时，可一键拉起本地 Coding Agent 自动诊断并从 GitHub Releases 安全下载安装最新版本。
- **Drove 异常排查弹窗支持自选 Agent / 模型 / 推理强度**：在 Drove 探测异常卡片点击 **让 Agent 排查修复** 时，可自由选择用于排查的 Agent、模型及推理强度后再启动排查标签页。
- **Windows 本地 Shell 实时检测与按需展示**：桌面端实时读取 Windows 注册表系统/用户 `PATH` 并通过 `window().shells` 暴露本机实际已安装的 Shell（PowerShell / pwsh / Git Bash / CMD），新建菜单自动过滤未安装的本地 Shell，新安装 Shell 无需重启应用即可识别。

**问题修复**
- **修复 Drove ACP 并发探测超时与错误缓存滞留**：`drove.probe` 改为两阶段受控并发探测（首轮并发 4 / 45s 超时，少量超时 Agent 自动以并发 2 重试，总预算 135s），避免冷启动与缓存争抢导致假超时并保留底层 `setup_session` 报错细节；此外，当某个 ACP Agent 正常启动或恢复成功时，自动清除并持久化移除该 Agent 的历史探测报错。
- **修复 Agents 侧边栏重复显示设备名**：移除行尾在已有设备分组/标签情况下重复展示的机器名文本，界面更简洁。

---

#### English

**New Features**
- **Unified Local + SSH Remote Auto-Sync Updates**: `h2 update` and the desktop top-right Update button now automatically sync updates across this computer (App / UI / Core) and all configured non-temporary SSH remote hosts in parallel (keeping running terminals alive and reporting unreachable hosts independently). Settings → Updates now displays live status rows (`Up to date` / `needs_update` / `Updating…`) for local and all SSH remote hosts.
- **AI-Assisted GitHub Update Fallback**: Added an **AI Update** action in Settings and the Update modal so if automatic/manual updates fail due to proxy, TLS, permission, or network issues, a local coding agent can be launched with full diagnostic context to fetch, verify (SHA-256), and install the latest GitHub release safely.
- **Agent / Model / Effort Picker for Drove Probe Remediation**: Launching **Fix with Agent** from Drove probe error cards now lets you select the remediation agent, model, and reasoning effort before opening the fix tab.
- **Live Windows Installed Shell Discovery**: Reads the live Windows System + User registry `PATH` (merged with process `PATH`) to expose installed local shells via `window().shells`, filtering the New Menu to shells actually installed on the machine without requiring an app restart.

**Bug Fixes**
- **Fixed Drove ACP Probe Contention Timeouts & Stale Error Caches**: Reworked `drove.probe` into a two-phase bounded-concurrency pipeline (wave 1: concurrency 4, 45s timeout; automatic wave 2 retry at concurrency 2 for small timeout batches within a 135s budget) while preserving inner `setup_session` diagnostics (`handshake_timeout`). Successfully starting or recovering an ACP agent now automatically clears and persists removal of its cached probe error.
- **Fixed Duplicate Machine Label in Agents Sidebar**: Removed the redundant trailing machine name on agent rows where device headers/badges already identify the host.

## v2.0.12

#### 中文

**新增功能**
- **Drove ACP 探测异常 AI 诊断 (`drove.probe.ai_diagnose`)**：新增 `drove.probe.ai_diagnose` RPC 与 `h2 drove probe-ai-diagnose` CLI，调用已配置的 Core AI 助手分析 ACP Agent 探测失败原因，区分「守护进程缺少代理/环境导致的误报」与真实安装/认证问题，并给出可执行修复命令。
- **设置页一键排查与终端执行**：Drove 探测异常卡片新增 **AI 诊断 (AI Diagnose)**、**让 Agent 排查修复 (Fix with Agent)** 以及带命令安全校验的 **在终端运行 (Run in Terminal)** 按钮，支持远程机器异常自动回退本机 AI 诊断并自动定位目标机器工作区。
- **Windows 终端实时工作目录同步 (OSC 7 / OSC 9;9)**：`ghostty-vt` 与 `herdr-core` 新增 `OPT_PWD_CHANGED` / `DATA_PWD` 钩子与路径解析，自动为交互式 `cmd.exe`（OSC 9;9）和 Git Bash（OSC 7）注入实时目录上报。
- **未命名工作区跟随活跃标签页目录**：未手动命名的工作区（Spaces 侧边栏与窗口标题）现在优先跟随当前活跃标签页中聚焦终端的实时目录，不再固定于首个终端。

**问题修复**
- **修复 Windows 下 Git Bash 嵌套包装层前景检测失真**：前景进程探测现可穿透 `Git\bin\bash.exe -> Git\usr\bin\bash.exe` 包装层，空闲时准确保持在 Shell 根状态，运行子程序（如 `claude.exe`）时准确识别前台程序。
- **修复 Windows ACP Agent 子进程隔离与终止**：Windows ACP 进程改为挂起启动（`CREATE_SUSPENDED`）并先绑定关闭即清理的 Job Object 再恢复执行，补齐 `signal_agent` 强制终止，避免子进程残留。
- **修复 Windows `.cmd`/`.bat` 执行与中文 GBK 输出截断**：批处理 Shim 优先通过 `COMSPEC` / `SystemRoot` 解析 `cmd.exe`，子进程 stdout/stderr 补充 Windows ANSI 代码页（`CP_ACP` / GBK）回退解码，避免非 UTF-8 诊断输出中断 ACP 通信。
- **修复 Windows 守护进程 PATH、PowerShell 7 与 Claude ACP 兼容问题**：自动补齐常见用户 CLI 目录（`.local\bin`、`.bun\bin`、`.cargo\bin`、`scoop\shims`、`npm`、`Volta\bin`、`pnpm`），支持 Microsoft Store / MSIX App Execution Alias（如 `WindowsApps\pwsh.exe`），优化终端启动报错提示，并为 Windows Claude ACP 自动注入 `CLAUDE_CODE_GIT_BASH_PATH` 与 `bypassPermissions` 默认回退。
- **修复 Windows 跨平台构建图标缺失**：Linux 交叉编译 Windows 桌面端（`herdr-app/build.rs`）通过 `llvm-rc` / `windres` 嵌入 `herdr-app.ico`，并在 Release 归档、Inno Setup 安装包、OTA 升级及本机热同步中统一携带 `herdr2.ico`。

---

#### English

**New Features**
- **AI Diagnostics for Drove ACP Probe Errors (`drove.probe.ai_diagnose`)**: Added the `drove.probe.ai_diagnose` RPC and `h2 drove probe-ai-diagnose` CLI to analyze ACP agent probe failures with Core AI, distinguishing daemon environment/proxy false positives from real setup or auth issues and proposing actionable remediation commands.
- **Guided Remediation Actions in Settings**: Added **AI Diagnose**, **Fix with Agent**, and safety-validated **Run in Terminal** actions on Drove probe error cards, with automatic local-AI fallback for older/unconfigured remote daemons and automatic targeting of the selected machine's workspace.
- **Windows Live Terminal CWD Tracking (OSC 7 / OSC 9;9)**: Added `OPT_PWD_CHANGED` / `DATA_PWD` hooks in `ghostty-vt` and OSC 7 / OSC 9;9 directory parsing in `herdr-core`, automatically injecting live CWD reporting for interactive Windows `cmd.exe` and Git Bash shells.
- **Active-Tab Workspace Naming**: Unnamed workspaces (`Model::space_name` and the Spaces sidebar) now follow the active tab's focused terminal folder instead of staying pinned to the first terminal.

**Bug Fixes**
- **Fixed Windows Git Bash Nested Wrapper Foreground Detection**: Foreground process resolution now walks through `Git\bin\bash.exe -> Git\usr\bin\bash.exe` wrappers so idle prompts remain at shell root while inner programs (e.g., `claude.exe`) are detected accurately.
- **Fixed Windows ACP Subprocess Containment & Termination**: Spawn Windows ACP agents suspended (`CREATE_SUSPENDED`), attach a kill-on-close Job Object before resuming, and implement `signal_agent` termination to prevent orphaned subprocesses.
- **Fixed Windows Batch Shim Resolution & Non-UTF-8 Output Decoding**: Resolve `cmd.exe` via `COMSPEC` / `SystemRoot` for `.cmd`/`.bat` shims and add Windows active code page (`CP_ACP`, e.g., GBK/CP936) fallback decoding so child stdout/stderr never truncates or breaks ACP framing.
- **Fixed Windows Daemon PATH, PowerShell 7 & Claude ACP Quirks**: Augment Windows daemon `PATH` with common user CLI directories (`.local\bin`, `.bun\bin`, `.cargo\bin`, `scoop\shims`, `npm`, `Volta\bin`, `pnpm`), recognize Windows Store / MSIX App Execution Aliases (e.g., `pwsh.exe`), improve terminal spawn error messages, and auto-populate `CLAUDE_CODE_GIT_BASH_PATH` plus `bypassPermissions` fallback for Claude ACP.
- **Fixed Missing Windows App Icon on Cross-Builds & Packaging**: Embed `herdr-app.ico` during Linux-to-Windows cross-builds (`llvm-rc` / `windres`) and bundle `herdr2.ico` across Windows release archives, Inno Setup installers, OTA updates, and local hot-sync.

## v2.0.11

### Features
- **Agents Sidebar Device Grouping**: Group workspaces by device (`This computer` / `本机` first, then remote machines alphabetically) in the left Agents sidebar with clear device headers, icons, connection dots, dividers, and per-device fold/unfold (including urgent status rollup when folded and compact rail headers when collapsed).
- **Device Badges in Priority & Pinned Views**: Show explicit device tags (`Local` / `本机` and remote machine names) on rows in Priority and Pinned views when remote devices are present, making identically named workspaces across devices easy to tell apart.
- **Automated Release Notes**: Generate GitHub Release notes and concise in-app OTA update summaries automatically from `CHANGELOG.md`, annotated tag messages, or categorized commit history.
