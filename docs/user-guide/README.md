# Herdr2 用户使用手册（User Guide）

欢迎来到 **Herdr2** 用户使用手册！

**Herdr2** 是一款面向现代 AI 辅助软件工程的 **CLI 智能体工作台与编排运行时**：它把**原生 CLI Agent（Ghostty/PTY 真终端）**、**终端/对话双视图与共享 Core 队列**、**`/pair` 主从 1v1 CLI 副手协同**、**Git 快照与上下文接力**、**定时任务与飞书 IM 桥接**以及**多智能体 DAG 编排引擎（Drove）**统一到同一个高性能原生窗口与后台守护进程（`h2`）之中。2.1.0 起统一为 **CLI + Skill**，并提供 `h2 migration` 迁移旧 ACP/MCP 数据。

> [!TIP]
> 本系列文档中的所有操作流程均已在独立沙盒环境中实际复现，配图均为 Herdr2 桌面端（GPUI）与 Drove Web 的真实运行截图。

---

## 一句话理解 Herdr2

- **关闭窗口，一切照常运行**：所有 CLI 会话终端（`t*`）都托管在后台守护进程 `h2` 的持久 holder 中，重启窗口、升级 UI 甚至断开 SSH 都不会中断正在跑的编译或 Agent 会话。
- **终端、对话与主从副手，各取所长**：需要原生 TUI 手感、交互式 Shell 或 Claude Code / Codex / Antigravity / ZCode CLI 时用**终端视图**；需要结构化卡片、Core 事件流与共享输入队列时切到同一会话的**对话视图**；想让主 Agent 专注架构审查、把编码和修单测委派出去时，一键开启 **`/pair` 主从 1v1 CLI 副手**。
- **全局 Core AI 中枢：「润色输入」与「上下文预测」**：内置轻量级全局 AI 控制面，支撑**终端原地「润色输入（`Ctrl+Alt+P`）」**、**「上下文提示词预测 / 补全（`Ctrl+Alt+G`）」**、CLI 状态精准仲裁、实时 Diff 生成提交说明、接力摘要与故障定位。
- **上下文可继承、改动可回滚、研发面板齐全**：支持跨 Agent/跨模型的**接力（Handoff）、分叉（Fork）、旁路（Side-chat）与发送上下文**，基于隐藏 Git Ref 的**轮次快照（Checkpoints）**，以及右侧 **5+1 研发面板（文件 · 变更 · 快照 · 会话 · 任务 + 旁路）**。
- **从单兵到军团，桌面到手机无缝衔接**：内置单守护进程编排器 **Drove**（先 Plan 再 `/drove`）调度异构审查工程小队；内置**飞书 / Lark 扫码桥接（`h2 im`）**让你离开工位也能在手机上收发消息与点按卡片审批。

> [!IMPORTANT]
> **上手第一件事：务必配置全局 Core AI 能力！**
> Core AI 是 Herdr2 的**核心神经中枢**，而非可选插件。未配置 Core AI 时，**润色输入（终端/对话视图/闪念）**、**上下文提示词预测（`Ctrl+Alt+G`）**、**CLI 终端语义状态仲裁**、**AI 生成提交说明**、**定时任务时间计划优化**、**接力智能推荐与摘要**、**Catch-up 回归简报**、**快照故障定位**及 **Drove 编排辅助**等核心体验都将无法启用。首次启动欢迎向导（或「设置 → AI 助手」）中只需填入任意 OpenAI 兼容接口（推荐 DeepSeek 官方 API，或本地 Ollama/vLLM），花费极低即可解锁全部核心能力。

---

## 文档目录与阅读路线

| 篇目 | 文档 | 核心主题 | 适合人群 |
| --- | --- | --- | --- |
| **01** | [安装、快速上手与界面导览](./01-getting-started.md) | 多平台安装、5 个配套 Skills 注入、CLI 会话架构、**必配 Core AI 欢迎向导**、主界面 5 大区域、原生 CLI + 润色/预测与双视图实战 | 所有新用户 |
| **02** | [工作区、终端与研发面板](./02-workspaces-and-terminals.md) | 工作区/标签页/分栏、快捷键速查、Ghostty 真终端与 `h2` 托管、终端/对话双视图、**文件（Markdown 分屏 + Mermaid）/ 变更（Git Log）/ 会话 / 任务（Cron）面板**、闪念组与转为任务 | 日常开发用户 |
| **03** | [CLI 会话、双视图与 Pair 副手](./03-headless-acp-agents.md) | **CLI + Skill 统一入口**、Core 事件流对话卡片、终端/对话双视图共享队列、`h2 message/task/artifact`、**`/pair` 主从 1v1 CLI 副手**、`h2 migration` 旧 ACP/MCP 迁移 | AI 编码主力用户 |
| **04** | [全局 Core AI、润色与预测、接力与快照](./04-handoff-checkpoints-and-ai.md) | **全局 Core AI 必配指南**、**AI 润色输入（`Ctrl+Alt+P`）**、**上下文提示词预测与草稿补全（`Ctrl+Alt+G`）**、接力 / 分叉 / 旁路 / 发送上下文、隐藏 Git Ref 快照与故障定位 | 所有用户（强烈推荐） |
| **05** | [Drove 多智能体 DAG 编排](./05-drove-orchestration.md) | 桌面端角色一键配置、**先 Plan 再 `/drove` 编排**、`/drove-add` 热追加、`static \| breaker \| hybrid` 异构审查与熔断协议、Drove Web 7 大工作台全览 | 复杂任务与多 Agent 协作 |
| **06** | [远程主机、飞书 IM 机器人、深度定制与自动化自检](./06-remote-customization-and-qa.md) | SSH 多机联邦与并行升级、**飞书 / Lark 扫码桥接（`h2 im`）**、三套内置布局与 29 个 Mods 热重载定制、隔离沙盒 AI 自动化 QA 测试（20 项特性 / 98 用例） | 高级用户与贡献者 |

---

## 核心概念速查表

| 术语 | 标识符 / 位置 | 说明 |
| --- | --- | --- |
| **`h2`（herdr-core）** | 后台守护进程 + CLI | 负责托管所有 CLI 会话 PTY、持久通信协议（message/task/artifact）、Pair CLI 副手、定时任务、IM 机器人、快照、Core AI、迁移工具与 Drove 编排引擎。 |
| **`Herdr2`（herdr-app）** | 原生桌面窗口（GPUI） | `h2` 的高性能 GPU 桌面客户端，负责工作区、分栏、终端/对话双视图、右侧 5+1 研发面板与迁移卡片。 |
| **交互式终端** | `t1`, `t2`, ... | 托管在 `holder` 中的真 PTY 终端，桌面端用 `libghostty-vt` 渲染，可随时 `attach`（`Ctrl-\ d` 脱离）或远程操控。 |
| **CLI 会话（双视图）** | `t1`, `t2`, ... | 托管在 `holder` 中的原生 CLI 会话，同一会话可切换终端视图与对话视图，共享 Core 输入队列与持久事件历史。 |
| **Pair 副手（Pair Mode）** | `/pair` / 窗格顶栏 `+ 副手` / `h2 pair` | 与主 CLI 会话 1v1 绑定的专属 CLI Worker，支持版本化任务、提问/回复/暂停恢复、结构化回执、独立审查与隔离 worktree。 |
| **工作区（Space）** | 左侧边栏顶部 | 按项目目录（及所属主机）组织的独立工作上下文，内含多个标签页（Tab）、分栏（Pane）与右侧研发面板。 |
| **快照（Checkpoint）** | 右侧「快照」面板 / `h2 checkpoint` | 存于隐藏 Git Ref 下的无污染工作区树快照，不修改正常 Git 分支和提交历史。 |
| **任务（Tasks / Cron）** | 右侧「任务」面板 / `h2 cron` | 支持手动触发、自然语言计划与 5 段式 Cron 的 CLI 定时任务编排器（带 `#1` 编号与历史回收站）。 |
| **Drove** | `h2 drove` / `http://127.0.0.1:7799` | 原生多智能体 DAG 编排器，自动调度多角色 Worker、执行验证门禁与异构破坏性/静态审查。 |
| **旧 ACP/MCP 迁移** | `h2 migration` / 设置 → CLI 智能体 | 只读归档旧 ACP 会话并导出 Markdown/JSON，一次性提示旧 `inject_mcp`，确认后仅清理 Herdr2 自生成 MCP 条目，绝不修改第三方 MCP 配置。 |

---

## 推荐上手顺序

![Herdr2 推荐学习与上手路线](./images/diagram-learning-roadmap.svg)

准备好了吗？让我们从 **[第 01 篇：安装、快速上手与界面导览](./01-getting-started.md)** 开始。
