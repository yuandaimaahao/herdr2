# Herdr2 作用与使用指南

**Herdr2** 是一套采用**“工作区真终端 + 后台无头 ACP 智能体”混合双平面架构**的 AI 编程工作台与多智能体编排底座，包含：
- **`h2` / `herdr2`（Core 守护进程与 CLI，130 个 OpenRPC 方法）**：同时管理交互式人类工作区终端（`t1`, `t2`, ...）、后台无头 ACP 智能体（`a1`, `a2`, ...）、`/pair` 主从 1v1 副手、定时任务（`cron`）、飞书等原生 IM 机器人（`im`）、隐藏 Git Ref 快照、全局 Core AI 与 Drove DAG 编排引擎；
- **`Herdr2`（`herdr2` / `herdr2-app` 桌面端，108 条窗口命令）**：基于 GPUI 与 `libghostty-vt` 的原生多 Space/Tab/分屏桌面客户端，内置 29 个可热重载 JS Mods、3 个 Frame 屏幕与右侧 5+1 研发面板。

---

## 1. Herdr2 解决什么问题：混合架构设计

原版 Herdr 将人类界面与子 Agent 统统塞进 PTY/ConPTY：当主 Agent 批量派生子 Agent 时，要么弹出一堆终端窗格打扰人，要么只能通过抓终端屏幕字符启发式猜测子 Agent 的运行状态、审批阻塞与完成时机。

**Herdr2 的解法：按职责拆分为两条正交通道**：

| 维度 | 人类工作区终端 (`t1`, `t2`, ...) | 后台无头智能体 (`a1`, `a2`, ...) |
|---|---|---|
| 启动方式 | `Herdr2` UI（`New space` / `New tab` / `Split` / `+` 菜单 `Terminal` 或 CLI 工具）、`terminal.run` | `h2 run`、`h2 pair bind`、内置 MCP 工具 `h2_run` / `h2_pair`、RPC `agent.run` |
| 底层传输 | 本地 PTY / Windows ConPTY + `holder` 守护 + `libghostty-vt` | **纯无头 ACP（stdio JSON-RPC 2.0 / NDJSON）** |
| 子进程环境 | 完整终端环境（`TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=ghostty`, `H2_TERMINAL_ID`） | **无终端环境（`ClientCapabilities { fs: false, terminal: false }`，剥离 `TERM*` 与 `H2_TERMINAL_*`，注入 `H2_AGENT_ID`）** |
| 桌面界面表现 | 作为 Space / Tab / Split 窗格直接呈现，支持原地润色（`Ctrl+Alt+P`）与预测弹窗（`Ctrl+Alt+G`） | **默认静默运行在左侧 `Agents` 树下，可点击 `Peek` 结构化对话或按需挂载为 Tab/分屏** |
| 编排与协作方式 | 人类直接在终端或其运行的 CLI（如 `claude`、`codex`、`agy`、`zcode`）中工作；CLI 通过 `$H2_TERMINAL_ID` 调用 `h2` / `h2 pair` 调度子 Agent | 串行 Inbox 队列 + `--steer` 抢占插话 + 权限与交互提问仲裁（`approve` / `deny` / `answer`）+ 11 类结构化 Transcript（`h2 read`） |

---

## 2. 与原版 Herdr 零冲突并存布局

Herdr2 与原版 Herdr（`herdr-app` + `hc`）使用完全隔离的可执行文件名、配置目录、状态路径、管道/套接字、环境变量与开始菜单入口，可长期同时运行：

| 组件 | 平台 | 原版 Herdr | Herdr2（本项目） |
|---|---|---|---|
| 核心运行时 CLI | Linux / macOS / WSL2 | `~/.local/bin/hc`（`herdr-core`） | `~/.local/bin/h2`（`herdr2`） |
| 核心运行时 CLI | Windows | `%LOCALAPPDATA%\Programs\herdr-core\hc.exe` | `%LOCALAPPDATA%\Programs\h2\h2.exe`（含 `herdr2-core.exe` 与 `conpty/`） |
| 核心状态目录 | Linux / Windows | `~/.local/state/herdr-core/` | `~/.local/state/herdr2/` / `%LOCALAPPDATA%\herdr2\` |
| 核心配置与模板 | Linux / Windows | `~/.config/herdr/` | `~/.config/herdr2/`（Windows: `%APPDATA%\herdr2\`） |
| 核心环境变量前缀 | 全平台 | `HC_*`（`HC_AGENT_ID` / `HC_TERMINAL_ID`） | `H2_*`（`H2_AGENT_ID` / `H2_TERMINAL_ID` / `H2_SESSION` / `H2_SOCKET`） |
| 桌面端二进制 | Windows / Linux | `herdr-app.exe` / `herdr-app` | `herdr2.exe`（含 `herdr2-app.exe`） / `herdr2` |
| 桌面端安装目录 | Windows | `%LOCALAPPDATA%\Programs\herdr-app\` | `%LOCALAPPDATA%\Programs\herdr2\` |
| 桌面端配置 Home | Linux / Windows | `~/.config/herdr-app`（`HERDR_APP_HOME`） | `~/.config/herdr2-app`（`HERDR2_APP_HOME`） |
| 控制 Socket / 文档键 | 全平台 | `herdr-app.sock` / `"herdr-app"` | `herdr2-app.sock` / `"herdr2-app"` |
| Windows 窗口与快捷方式 | Windows | `"Herdr"` / `Herdr.lnk` | `"Herdr2"` / `Herdr2.lnk` |

---

## 3. 桌面工作台使用（`Herdr2` GUI 与控制 CLI）

### 3.1 打开终端、交互式 Agent 与右侧 5+1 面板

启动 `herdr2`（Windows 开始菜单点击 **Herdr2**）：

- **新建工作区（Space） / 标签页（Tab） / 分屏（Split）**：默认在真实 PTY/ConPTY 中启动本机 Shell（Linux/macOS 默认交互 Shell，Windows 为 `powershell.exe`），由 `libghostty-vt` 渲染与 `holder` 托管；顶部 Tab 栏支持左右拖拽换序与滚轮切换，关闭桌面窗口后终端仍在后台存活，重新打开窗口即无缝接回。
- **`+` 菜单（`new-menu`）与智能体管理（`设置 → 智能体与 ACP`）**：
  - 点击 **`Terminal`**：在当前 Space 打开一个新的真实终端标签页；
  - 点击 **`Start an agent`** 下方已安装工具（源自 `defaults/programs.json`，覆盖 Claude Code、Codex、Antigravity (`agy`)、Grok、OpenCode、Copilot、Kimi、Qwen、Pi、Hermes、DeepSeek Harness (`dsh`)、GLM、ZCode、TRAE CLI、Amp、Kiro、Qoder、Crush 等）：直接在真实终端标签页内以完整权限参数启动对应交互式 CLI（Windows 下自动附带 `powershell.exe -ExecutionPolicy Bypass` 确保 `.ps1` / `.cmd` 垫片稳定拉起），可在 `~/.config/herdr2-app/programs.json` 按条目覆写；
  - 在 **`设置 → 智能体与 ACP`** 中支持按 `全部 / 已安装 / 未安装 / 需处理` 筛选，一键安装 CLI、完成鉴权登录（`Sign In`）、安装/升级 `~/.local/share/herdr2/adapters/` 托管 ACP 适配器或调用 **AI 一键修复**。
- **右侧 5+1 研发面板与左下闪念清单**：
  - 右上角固定 **文件**（语法高亮编辑 + 行内展开批注卡、Markdown 双向同步分屏与交互式 Mermaid 图表 `Ctrl+Shift+M`）、**变更**（实时 Diff + AI 生成 Commit + 可拖拽调高的完整分页 Git Log）、**快照**（隐藏 Git Ref 轮次 Diff 与回滚）、**会话**（跨已安装 CLI 聚合历史对话一键恢复）、**任务**（手动与自然语言/Cron 定时编排）五大面板，外加可从窗格顶栏呼出的只读 **旁路讨论（Side Chat）**；
  - 左下角 **闪念清单** 支持**闪念组**、回收站、AI 润色派单及一键 **「转为任务」**。
- **左下角 `Agents` 状态面板（AI 优先仲裁与快捷控制）**：
  - **交互式 CLI Agent（`t*`）**：保留 `OSC 7501` 最高优先级；未发送 `7501` 时结合终端活动与 Core AI 优先精准仲裁 `blocked`（待确认，配合 `BlockedHold` 防闪烁）与 `done`（已完成）。
  - **ZCode CLI（`zcode`）**：首次从 Herdr2 启动时幂等注入 checkpoint hooks 至 `~/.zcode/cli/config.json`，每轮对话自动留存隐藏 Git Ref 快照并支持回滚后以 `zcode --resume` 续跑。
  - **无头 ACP Agent（`a*` / `wsl/a*`）与 Pair 副手**：点击无头 ACP 行打开结构化对话浮层（ACP Peek），展示消息气泡、可折叠推理与工具卡片、交互式 Mermaid 图表（`Ctrl+Shift+M`）、红框权限审批卡、蓝框提问回答卡（`Asking "..."`），以及支持行内幽灵文本预测（`Ctrl+Alt+G` / `Tab`）与模型热切换的底部输入栏。
  - **手动校准状态**：点击任意 Agent 左侧状态圆点或右键菜单可手动锁定状态（`Idle` / `Working` / `Needs you` / `Done` / `Auto detect`）；当用户在该会话发起下一次实质操作时，会自动解锁恢复 `Auto detect`。

### 3.2 `herdr2` 窗口控制命令（共 108 条）

可通过 `herdr2` CLI 或脚本远程编排已打开的 `Herdr2` 桌面窗口：

```sh
herdr2 ls                     # 列出当前窗口的 spaces、tabs、panes (t*) 与无头 headless_agents (a*)
herdr2 status                 # 查看当前焦点、布局、缩放与 mod 加载错误
herdr2 commands               # 列出全部 108 条窗口命令（无需窗口已启动）
herdr2 --skill                # 打印面向 AI Agent 的桌面控制手册

# 远程驱动窗口动作
herdr2 do space.new --name api --folder ~/repo/api
herdr2 do tab.new --name "shell"
herdr2 do tab.new --name "Claude Code" --argv '["claude", "--dangerously-skip-permissions"]'
herdr2 do pane.split --direction right
herdr2 do terminal.peek --terminal wsl/a6   # 弹出交互式 ACP 对话与审批面板
herdr2 do agent.status --terminal wsl/t13 --status idle   # 手动覆盖 Agent 状态（--status auto 恢复自动识别）
herdr2 do app.language --language zh-CN                 # 实时切换桌面界面语言（"en" 英文 / "zh-CN" 简体中文）
herdr2 shot /tmp/herdr2.png   # 截取当前 GPUI 窗口渲染帧
```

---

## 4. `h2` CLI 核心工作流（无头 ACP、Pair 副手与混合终端控制）

```mermaid
flowchart LR
    T["工作区终端 / 主会话 (t1 / a0)"] -->|"1. 派生子 Agent 或绑定 Pair 副手<br/>h2 run --bg / h2 pair dispatch"| A["ACP Agent (a1)<br/>无终端 / stdio NDJSON"]
    A -->|"2. 等待状态变化或读输出<br/>h2 wait a1 / h2 read a1"| T
    A -->|"遇到权限或提问挂起<br/>status == blocked"| B{"审批 / 作答"}
    B -->|"h2 approve / deny / answer a1"| A
    T -->|"3. 续发任务 / 插话 / 回滚<br/>h2 send --steer / h2 pair rollback"| A
```

### 4.1 检查守护进程、技能注入与全机升级

```sh
h2 --version
h2 server status
h2 server restart        # 重启守护进程时保留 kept 的终端 holder 与 --keep ACP 会话

# 注入全部 5 个内置配套 Skills（herdr2 / drove / drove-add / drove-setup / pair）
h2 skill install --all
h2 skill status

# 升级本机 h2 核心（升级完成后自动执行 h2 skill sync 同步已安装技能）
h2 update

h2 ls                    # 混合树状视图：分别展示 live 的 ACP Agents (a*) 与 Terminals (t*)
h2 ls --all --json       # JSON 格式，包含已结束条目与远端机器状态
h2 events                # 实时订阅生命周期与结构化 transcript / status 事件流（NDJSON）
```

### 4.2 派生无头 ACP 智能体（`h2 run`）与托管适配器（`h2 adapter`）

内置 **14 种 `--agent` 预设**（`BUILTIN_PRESETS`）：

- `claude`（Claude Code）
- `codex`（OpenAI Codex）
- `agy` / `antigravity`（Antigravity，享受后台 `WarmPool` 热备冷启动加速）
- `grok`（Grok CLI）
- `opencode`（OpenCode）
- `copilot`（GitHub Copilot CLI）
- `kimi`（Kimi CLI）
- `qwen`（Qwen Code）
- `pi`（Pi Agent）
- `hermes`（Hermes）
- `dsh`（DeepSeek Harness）
- `glm`（GLM Agent）
- `zcode`（ZCode）
- `trae`（TRAE CLI）

```sh
# 检查并自动安装/更新托管 ACP 适配器（存放于 ~/.local/share/herdr2/adapters/）
h2 adapter status
h2 adapter install --detected
h2 adapter update

# 1) 前台运行并等待首轮完成（不打开任何终端窗格）
h2 run --agent claude --cwd /path/to/repo --prompt "只分析 Cargo.toml 依赖问题，不要改文件"

# 2) 后台启动并发起任务（推荐用于多 Agent 编排）
h2 run --bg --name reviewer --cwd /path/to/repo --agent codex \
  --prompt "审查 src/main.rs 的错误处理并发回总结"

# 3) 使用自定义无终端 ACP 适配命令或从 ~/.config/herdr2/templates/*.md 模板启动
h2 run --bg --name custom -- python3 ./my_acp_agent.py
h2 templates
h2 run --bg --name audit security-review "重点检查 auth 模块"
```

### 4.3 队列发送、插话（Steer）、权限审批与交互提问作答（`answer`）

```sh
# 队列发送与抢占插话 (--steer)
h2 send reviewer "顺便检查 tests/ 下是否缺少断言"
h2 send reviewer --steer "停下！需求变更为保留旧接口兼容性"

# 查看对话与详细状态
h2 read reviewer                # 完整结构化对话文本
h2 read reviewer --last         # 仅最新一轮最终回复
h2 get reviewer                 # 状态、轮次、queued_count、pending_permission 与 pending_question

# 权限审批与交互式提问作答（当 status 为 blocked 时）
h2 approve reviewer
h2 approve reviewer --option allow_once
h2 deny reviewer
h2 answer reviewer --answer "保持旧版字段向后兼容"
h2 answer reviewer --cancel

# 运行时热切模型、思考强度、Fast 模式与权限模式
h2 config reviewer --id model --value gpt-5.4
h2 config reviewer --id reasoning_effort --value high
h2 config reviewer --id fast-mode --bool true
h2 config reviewer --id mode --value dangerously-skip-permissions
```

### 4.4 Pair Mode 主从 1v1 双 Agent 协同（`/pair` / `h2 pair`）

在主 CLI（`claude`、`codex`、`antigravity`、`zcode`、`dsh-tui`）或无头 ACP 会话中绑定专属 ACP 副手（也可点击窗格顶栏 **`+ 副手`** 按钮配置预设、模型与 Fast 模式，实时查看副手 Token/USD 用量）：

```sh
# 绑定副手（默认立即拉起并分配 a* 地址；加 --lazy 可延迟至首次 dispatch 启动）
h2 pair bind --agent codex --fast true
h2 pair status

# 委派编码任务（自动捕获前后隐藏 Git Ref 快照，跑独立 --verify，连续 2 轮不达标自动熔断回主会话）
h2 pair dispatch "补齐限流器并发单测并修复边界溢出" \
  --files src/rate_limit.rs,tests/rate_limit_test.rs \
  --verify "cargo test rate_limit"

# 查看副手工作区当前改动。每次执行读取一次
h2 pair diff --live
# 审阅候选补丁、中途纠偏、回滚或解除绑定
h2 pair diff
h2 pair steer "请使用原子计数替代互斥锁"
h2 pair rollback
h2 pair unbind
```

### 4.5 对工作区 PTY 终端 (`t*`)、历史会话与定时任务的命令行操作

```sh
# PTY 终端交互（attach 后按 Ctrl-\ 再按 d 脱离）
h2 read t1 --lines 40
h2 send t1 "cargo test --locked"
h2 keys t1 ctrl+c
h2 attach t1
h2 put t1 ./artifact.png

# 跨已安装 CLI Agent 浏览工作区历史会话并生成全权限恢复命令
h2 session ls --cwd /path/to/repo
h2 session read <session_id> --cwd /path/to/repo --agent claude

# 自然语言 / Cron 定时任务与 AI 时间计划优化
h2 cron optimize-schedule "每个工作日早上9点半"
h2 cron create "工作日 9:30" "运行回归检查并汇总异常" --name morning-check --agent claude --cwd /repo
h2 cron ls
h2 cron run "#1"
```

---

## 5. 内置 MCP、飞书 IM 机器人与跨机联邦

### 5.1 自动注入的 `h2 mcp` 工具集（11 + 3 工具）

默认配置下（`inject_mcp = true`），`h2` 在启动普通 ACP 会话时自动注入包含 **11 个工具**的标准 `herdr2` MCP 服务（而对 Drove 派生的专项 Worker 则自动切换为 `drove-worker` Profile，仅注入 `drove_finish`、`drove_ask`、`drove_context` **3 个工具**）：

| MCP 工具名 | 作用 | 等价 CLI |
|---|---|---|
| `h2_run` | 派生无头 ACP 子 Agent | `h2 run` |
| `h2_send` | 向指定 Agent 或终端发送消息（支持 `steer` 抢占） | `h2 send` |
| `h2_wait` | 等待目标 Agent/终端或子代状态变化（`children: "any" \| "all"`） | `h2 wait` |
| `h2_read` | 读取 Agent 结构化回答（支持轮次切片）或终端屏幕输出 | `h2 read` |
| `h2_handoff` | 跨会话接力、分叉（支持 Worktree）、旁路或转发上下文 | `h2 handoff` |
| `h2_ls` | 列出当前活跃/历史 Agents 与 Terminals 列表 | `h2 ls` |
| `h2_approve` | 批准处于 `blocked` 状态的子 Agent 权限请求 | `h2 approve` |
| `h2_deny` | 拒绝处于 `blocked` 状态的子 Agent 权限请求 | `h2 deny` |
| `h2_answer` | 回答或取消处于 `blocked` 状态的子 Agent 交互式提问 | `h2 answer` |
| `h2_cron` | 创建、查询、触发或管理定时与手动 Agent 任务 | `h2 cron` |
| `h2_pair` | 管理主会话的 1v1 Pair 副手绑定、派单、Diff 审阅与回滚 | `h2 pair` |

### 5.2 飞书 / Lark 等 IM 机器人远程桥接（`设置 → IM 机器人` / `h2 im`）

桌面端 **「设置 → IM 机器人」** 提供 **飞书 / Lark 扫码一键创建应用**（底层基于飞书官方 WS 长连接，零公网 IP / 零内网穿透），支持 Card 2.0 权限审批卡与问题卡片、流式回复、行内 `data:` 图片解码、首位发信人自动白名单，以及在手机上发送 `/sessions`、`/use <id>`、`@a1 <msg>`、`/send <id> <msg>`、`/new <prompt> [@workspace|/path] [#preset]`、`/diff`、`/stop` 远程操控（Core `h2 im` 同时支持 `feishu`、`wechat`、`qq`、`telegram`）：

```sh
h2 im add feishu --name work-bot
h2 im login work-bot       # 手机飞书扫码一键创建并连接机器人
h2 im status
h2 im allowlist work-bot
```

### 5.3 非 Agent 工具与跨机 SSH 联邦

```sh
# 1) 直接执行单次命令（捕获精确 stdout/stderr 与退出码）
h2 exec --cwd /repo -- cargo test --locked

# 2) 文件原子读写与精准替换
h2 file read src/main.rs --offset 1 --limit 80
echo "hello" | h2 file write /tmp/note.txt
h2 file edit src/config.toml --old 'ask' --new 'approve-reads'

# 3) 跨机器 SSH 联邦
h2 machine add zzh@gpu-server --name gpu
h2 run --on gpu --bg --name trainer --agent claude --prompt "跑一轮基线评估"
h2 ls
h2 send gpu/trainer "检查显存"
```

---

## 6. 配置文件参考

### 6.1 Core 运行时配置 `~/.config/herdr2/config.toml`（Windows: `%APPDATA%\herdr2\config.toml`）

```toml
# ACP 子 Agent 默认权限策略: approve-reads (默认) | approve-all | deny-all | ask
default_permissions = "approve-reads"

# 是否向 ACP 会话自动注入内置 `h2 mcp` 服务（默认 true）
inject_mcp = true

# 父子状态通知与 <h2> 信封开关（默认 true）
notes = true

# PTY 终端父级投递静默延迟秒数（默认 3）与草稿避让秒数（默认 60）
notes_quiet = 3.0
draft_wait = 60.0

# `h2 wait` 默认单次检查超时秒数（默认 180）
wait_timeout = 180.0

# 覆盖或新增自定义 ACP Agent 预设命令
[agents]
claude = ["claude-agent-acp"]
my-local-agent = ["python3", "/opt/agents/my_acp.py", "--stdio"]
```

### 6.2 桌面端配置 `~/.config/herdr2-app/settings.json`

`Herdr2` 桌面设置由界面与配置共同维护（修改自动热重载）：

```json
{
  "language": "zh-CN",
  "zoom": 1.2,
  "font_ligatures": false,
  "terminal_line_height": 1.0,
  "terminal_cell_width": 1.0,
  "terminal_scroll_speed": 1.0,
  "minimum_contrast": 1.0,
  "telemetry": false,
  "sounds": {
    "enabled": true
  }
}
```
