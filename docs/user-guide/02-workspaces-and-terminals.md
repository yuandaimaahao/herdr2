# 02. 工作区、终端与研发面板

> 本篇详细介绍如何用「工作区 → 标签页 → 分栏」高效组织多项目并发开发，掌握 Ghostty 真终端与 `h2` 托管机制，并用透右侧 **5 大研发面板（文件 · 变更 · 快照 · 会话 · 任务）** 与左下角 **闪念清单**。

---

## 1. 三级组织模型：工作区、标签页与分栏

Herdr2 将日常研发上下文划分为清晰的三层结构：

| 层级 | 职责 | 命名规则 | 典型用法 |
| --- | --- | --- | --- |
| **工作区（Space）** | 对应一个项目仓库或服务目录（归属于某台主机） | 未手动命名时自动跟随首个终端所在仓库/目录名；按 `Shift+F2` 重命名后固定 | `order-service`、`docs-lab`、`prod-server/api` |
| **标签页（Tab）** | 工作区内的一个子任务上下文 | 默认按序号 `1, 2, ...`；按 `F2` 重命名 | `dev-shell`、`tests`、`refactor-agent` |
| **分栏（Pane）** | 标签页内的并排/上下视图卡片 | 支持同时混排真终端、ACP 对话与 Mod 面板 | 左边写代码/跑服务，右边跑单测或看日志 |

### 1.1 分栏操作与自由重组

在任意标签页中，按 **`Ctrl+Shift+O`** 向右分栏，或按 **`Ctrl+Shift+E`** 向下分栏；每个分栏自带独立卡片标题栏（显示 Shell/程序名、当前路径、Git 状态以及 `+ 副手` / `润色` / `预测` 等操作），点击顶部抓手还可以直接拖曳互换位置或合并分栏。

![左右分栏终端实战](./images/04-split-terminals.png)

> [!TIP]
> 观察上图顶部标签页 `dev-shell`：分栏后标签会自动标出 `合并 2` 徽标，表示该标签内包含 2 个并发窗格；如果某一个窗格需要临时放大全屏查看长日志，按 **`Ctrl+Shift+Z`** 即可一键缩放聚焦，再按一次恢复分栏。

### 1.2 核心快捷键速查

| 操作 | 默认快捷键（Linux/Windows） | 对应命令（`herdr2 do`） |
| --- | --- | --- |
| 新建工作区 / 切换工作区 1–9 | `Ctrl+Shift+N` / `Alt+1..9` | `space.new` / `space.select` |
| 重命名当前工作区 | `Shift+F2` | `space.rename` |
| 新建标签页 / 关闭标签页 | `Ctrl+Shift+T` / `Ctrl+Shift+W` | `tab.new` / `tab.close` |
| 切换标签页 1–9 / 前后切换 | `Ctrl+1..9` / `Alt+[`、`Alt+]` | `tab.select` / `tab.prev`、`tab.next` |
| 重命名当前标签页 | `F2` | `tab.rename` |
| 向右分栏 / 向下分栏 | `Ctrl+Shift+O` / `Ctrl+Shift+E` | `pane.split` |
| 窗格间焦点移动 | `Alt+H/J/K/L` 或 `Alt+方向键` | `pane.go` |
| 与相邻窗格交换位置 | `Alt+Shift+H/J/K/L` | `pane.swap` |
| 缩放/还原当前窗格 | `Ctrl+Shift+Z` | `pane.zoom` |
| 关闭当前窗格 | `Ctrl+Shift+X` | `pane.close` |
| 终端内搜索 / 复制 / 粘贴 | `Ctrl+Shift+F` / `Ctrl+Shift+C` / `Ctrl+Shift+V` | `terminal.search` / `copy` / `paste` |
| AI 润色输入 / 反悔恢复原稿 | `Ctrl+Alt+P` / `Ctrl+Alt+U`（macOS 用 `Cmd`） | `prompt.polish` / `prompt.polish_undo` |
| 上下文提示词预测 / 草稿补全 | `Ctrl+Alt+G`（macOS `Cmd+Alt+G`） | `prompt.predict` |
| 切换交互式 Mermaid 图表预览 | `Ctrl+Shift+M`（文件面板 / ACP & CLI Peek） | — |
| 折叠/展开左侧边栏 | `Ctrl+Shift+B` | `layout.toggle` (`sidebar`) |
| 命令面板 / 设置 / 快捷键帮助 | `Ctrl+Shift+P` / `Ctrl+,` / `Ctrl+Shift+/` | `app.palette` / `app.settings` / `app.help` |

> [!NOTE]
> 所有快捷键都可在「设置 → 快捷键」中可视化修改，或直接编辑 `~/.config/herdr2-app/keys.json`（即 `$HERDR2_APP_HOME/keys.json`，保存后即时热生效）。

---

## 2. Ghostty 真终端与 `h2` 后台托管

桌面端里的每个终端窗格本质上都是 `h2` 托管的一个真实 PTY 会话（编号 `t1`, `t2`, ...），由内置的 **`libghostty-vt`** 引擎提供 GPU 加速渲染：
- 完整支持 24-bit TrueColor、现代 Shell 提示符（Starship/Oh My Zsh）、Vim/Neovim、tmux/htop 与剪贴板图片粘贴（`Ctrl+V` 在远程终端上甚至会自动把剪贴板图片传成远端临时文件）。
- 终端输出中出现的活跃终端/智能体地址（如 `a1`、`t2`、`devbox/a3`），按住 **`Ctrl+左键`**（macOS `Cmd+左键`）即可原地**速览（Peek）**该会话。

### 并排查看同一会话的终端与对话

将鼠标移到终端窗格标题栏，点击 **「并排」**，或右键点击窗格，选择 **「终端与对话并排」**。左侧是实时终端，右侧是同一会话的结构化对话。可以在左侧处理 CLI 的交互提示，同时在右侧查看回复和编辑草稿。普通 Shell 没有对话记录时，右侧会显示终端快照。

拖动中间的分隔线调整宽度，双击恢复等宽。点击标题栏的 **「终端」** 或 **「对话视图」** 即可回到单视图。也可以用 `herdr2 do terminal.view --view split` 打开并排模式。无头 ACP 会话没有终端，因此只提供对话视图。

### 用 `h2` CLI 控制后台终端与执行命令

除了直接在桌面敲命令，你或你的 AI Agent 还可以通过 `h2` 命令行执行非 Agent 命令或操控已打开的 PTY 终端（注：`h2 run` 专用于启动无头 ACP 智能体 `a*`）：

```bash
# 直接执行一次性非 Agent 命令（精确捕获 stdout/stderr 与退出码）
h2 exec --cwd /path/to/repo -- cargo test --locked

# 在桌面窗口新建一个持久 PTY 终端标签页跑长驻服务（或直接在已有终端中运行）
herdr2 do tab.new '{"name":"dev-server","argv":["npm","run","dev"]}'

# 查看所有终端（t*）与智能体（a*）列表
h2 ls

# 向指定终端发送文本或命名按键（例如 enter / ctrl+c）
h2 send t1 "git status -s"
h2 keys t1 ctrl+c

# 读取终端屏幕或滚动历史快照
h2 read t1

# 实时附着（attach）到某个后台终端；按 Ctrl-\ 再按 d（Ctrl-\ d）脱离且不终止进程
h2 attach t1

# 结束指定终端及其派生的子智能体
h2 kill t1
```

如果把终端标记为 `keep`（桌面端打开的终端窗格默认已开启 `keep: true`），即使遇到守护进程重启，Herdr2 也会在原目录为你保留相同的地址与工作区结构。

---

## 3. 右侧「文件（Files）」面板：语法高亮编辑、行内批注与 Markdown / Mermaid 双屏

主窗口右上角并排固定了 **5 个工作区研发面板开关**（`文件` · `变更` · `快照` · `会话` · `任务`，外加可从任意会话顶栏呼出的第 6 个只读面板 **`旁路` Side Chat**；其中「快照」与「旁路」详见 [第 04 篇](./04-handoff-checkpoints-and-ai.md)）。

点击右上角的 **「文件」** 按钮，右侧会滑出当前工作区的项目文件浏览器与编辑器：

![右侧文件面板与语法高亮预览](./images/05-files-panel.png)

核心能力：
- **目录树懒加载 + 完整文件管理**：修改过的文件直接标注 `M` / `A` 等 Git 状态；右键或命令支持直接在树内**新建文件（`files.new_file`）**、**新建文件夹（`files.new_folder`）**、**重命名（`files.rename`）**、**删除（`files.delete`）**、**用外部默认程序打开（`files.open_external`）** 以及 **在系统文件管理器中定位（`files.reveal`）**。
- **`gpui-kit` 语法高亮编辑与行内展开批注卡**：点击终端或对话里的文件路径链接（如 `src/pricing.py:22`），或执行 `herdr2 do files.open '{"path":"...","line":22}'`，会自动定位并高亮目标行。审阅代码时可在任意行添加批注——编辑器支持**行号侧栏标记（Gutter Markers）与行内展开式批注卡片**，攒好多处修改意见后一键批量发送给当前活跃的 Agent（`agent.send_review`）精准修复。
- **Markdown 左右分屏（双向垂直滚动同步）与交互式 Mermaid 图表**：打开 `.md` 文档时支持**源码与渲染预览左右分屏并双向同步垂直滚动**，内置数学公式排版与**交互式 Mermaid 图表渲染器**——图表支持放大/缩小、预览/源码一键切换、底部横向滚动条与鼠标按住拖拽平移。
  > **小技巧**：同样的交互式 Mermaid 图表能力也内置在 **ACP 对话与结构化 CLI `Peek` 视图**中，遇到含流程图/时序图的回复按 **`Ctrl+Shift+M`** 即可原地切换交互式图表预览！

---

## 4. 右侧「变更（Changes）」面板：实时 Git Diff、AI 提交与完整分页 Git Log

点击右上角的 **「变更」** 按钮，即可查看当前 Git 仓库的工作区改动与提交历史：

![右侧变更面板与 Git Diff](./images/06-changes-panel.png)

核心能力：
- **文件级汇总与双视图 Diff**：顶部展示当前分支与 HEAD Commit（如 `main 8021761`），按「已暂存 / 未暂存 / 未跟踪」分组列出所有变更文件与 `+N / -M` 统计，右上角支持一键切换 **`直接（Unified）` / `分栏（Split）`** Diff 对比。
- **行级评审反馈**：在 Diff 视图中直接批注某几行改动，将结构化评审意见（文件路径 + 行号 + 意见）直接投喂给正在协作的 Agent。
- **底部提交框 + AI 生成提交说明**：无需切回终端手敲 `git commit -m`，直接输入提交说明，或点击右侧 **「AI 生成」** 按钮让全局 Core AI 根据真实 Diff 起草规范的 Commit Message，确认后点击「提交」即可。
- **完整分页 Git Log 历史**：面板下方集成 Git 提交历史列表，**支持按住分隔条向上拖拽自由调高高度**、分页加载更早的历史记录，并**完整展示未截断的多行 Commit Message**，回溯仓库演进无需再敲 `git log`。

---

## 5. 右侧「会话（Sessions）」面板：跨 CLI 聚合历史对话与一键恢复

平时在同一个项目里既用过 Claude Code，也跑过 Codex、Antigravity 或 ZCode，过几天想找回上次讨论过某个模块的历史会话继续聊？

点击右上角的 **「会话」** 按钮（无论是 CLI Agent 标签页还是普通 Shell 标签页均可随时打开）：
- **全量跨工具扫描（`--agent all`）**：自动扫描并聚合当前工作区目录下**本机所有已安装 CLI Agent** 的历史会话记录，按时间倒序排列并标注工具类型、摘要与轮次。
- **结构化预览与一键恢复**：点击任意历史条目即可展开结构化对话预览，确认是目标上下文后，一键选择在**当前窗格**或**新建窗格**中带全权限参数无缝 Resume 继续对话。

对应的 `h2 session` CLI 命令同样适合在终端快速检索：

```bash
# 列出当前工作区所有已安装 CLI Agent 的历史会话及恢复命令
h2 session ls --cwd /path/to/repo

# 按指定 CLI 类型过滤并读取某条历史会话的结构化内容
h2 session ls --cwd /path/to/repo --agent claude
h2 session read <session_id> --cwd /path/to/repo --agent claude
```

---

## 6. 右侧「任务（Tasks）」面板：手动与自然语言定时编排（`h2 cron`）

点击右上角的 **「任务」** 按钮（对应内置 `cron` Mod 与 `h2 cron` / `h2_cron` MCP），可以把重复性的代码巡检、每日回归、依赖审计或待办开发沉淀为可自动调度的工程任务：

- **手动任务 + 自然语言 / Cron 定时任务**：
  - 既可以创建随时点击运行的**手动任务**，也可以直接输入**中英文自然语言时间计划**（如 `'每天早上9点'`、`'工作日 9:30'`、`'每30分钟'`、`'10分钟后'`、`'every monday 9am'`）或标准 5 段式 Cron（`'0 9 * * *'`）；
  - 点击 **「AI 优化」**（或运行 `h2 cron optimize-schedule`），Core AI 会自动校验并规范化你的自然语言时间描述与时区规则。
- **`#1` 唯一短编号与 ACP / CLI 双平面执行**：
  - 每个任务自动分配简洁的唯一编号（如 `#1`、`#2`），支持派发给无头 ACP 智能体（`--kind acp`，默认无人值守自动放行或按策略控制）或交互式 CLI（`--kind cli`），也支持复用固定热会话（`--reuse-session`）、携带上次运行输出（`--continuity`）或串联上游任务结果（`--context-from`）；
  - 未勾选保留会话时，任务每次临时派生的空闲目标会话会在归档清理时**自动关闭回收**，不会在侧栏堆积僵尸进程。
- **完整 Markdown 报告归档与运行历史回收站**：每次触发的执行记录与完整输出自动归档保存；历史记录支持移入**回收站**、随时还原或彻底清空。

```bash
# 创建一个工作日早上 9:30 自动跑无头 ACP 巡检的定时任务
h2 cron create "工作日 9:30" "检查昨天的提交是否有潜在并发退化并输出简报" \
  --name daily-audit --kind acp --agent claude --cwd /path/to/repo

# 查看任务列表与调度器状态，或按 #1 编号立即手动触发一次
h2 cron ls
h2 cron run "#1"

# 查看最近执行历史、读取归档报告或查看历史回收站
h2 cron runs
h2 cron output "#1"
h2 cron runs --trash
```

---

## 7. 闪念清单（Flash Notes）：闪念组、回收站与一键「转为任务」

在开发过程中突然想到一个边界 Case、一个待补测试或一条重构点子，但手头正在排查另一个问题？

看看左下角的 **「闪念清单」**：
1. **闪念组（Flash Note Groups）与持久化**：点击 `+` 随手记下想法，支持创建多个**闪念组**按模块或迭代归类整理，误删的闪念条目可从内置**回收站**随时找回。
2. **AI 润色与即时派单**：当某个 Agent 空闲下来时，可先点「AI 润色」把一句话灵感扩写成清晰的工程指令，再一键派发给指定在线 Agent。
3. **一键「转为任务（Convert to Task）」**：如果某条闪念适合排期执行或反复运行，直接点击条目上的 **「转为任务」**，即可一键将它转化为右侧 **「任务（Tasks）」** 面板中的手动任务，后续随时触发或加上定时计划。

---

**上一篇**：[← 01. 安装、快速上手与界面导览](./01-getting-started.md) ｜ **下一篇**：[03. 无头 ACP 智能体、权限控制与 Pair 副手 →](./03-headless-acp-agents.md)
