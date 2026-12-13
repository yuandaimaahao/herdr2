# 03. 无头 ACP 智能体、权限控制与 Pair 副手

> 本篇是 Herdr2 的核心亮点：带你掌握 14 种无头 ACP 智能体预设与托管适配器管理、结构化对话视图、串行收件箱（Inbox）与实时插话（`--steer`）、权限与交互提问卡片审批、**`/pair` 主从 1v1 双 Agent 协同模式**，以及内置 11 工具 MCP 父子智能体树。

---

## 1. 什么是无头 ACP 智能体？

Herdr2 引入了 **ACP（Agent Client Protocol v1）无头运行时**：
- **纯结构化 NDJSON 通信**：`h2` 通过标准输入/输出直接与 Agent 交换结构化 JSON-RPC 消息（文本块、工具调用卡片、图片/文件附件、配置选项、权限请求与交互提问表单），**不分配 PTY，不注入任何 `TERM*` 环境变量**，彻底杜绝终端控制符污染。
- **独立编号与精准状态机**：每个无头智能体获得独立地址 `a1`, `a2`, ...，拥有精准状态机（`starting` → `working` / `blocked` / `idle` / `done` / `exited`），后台还内置了**热备池（Warm Standby Pool，`warm_pool.rs`）**为冷启动较慢的适配器（如 `agy`）提前预热进程，实现秒级开聊。
- **14 种内置 Agent 预设开箱即用**：

| 预设名 | 对应工具 / 生态 | 预设名 | 对应工具 / 生态 |
| --- | --- | --- | --- |
| `claude` | Claude Code | `codex` | OpenAI Codex |
| `agy` | Antigravity（别名 `antigravity`） | `grok` | Grok CLI |
| `opencode` | OpenCode | `copilot` | GitHub Copilot CLI |
| `kimi` | Kimi CLI | `qwen` | Qwen Code |
| `pi` | Pi Agent | `hermes` | Hermes |
| `dsh` | DeepSeek Harness | `glm` | GLM Agent |
| `zcode` | ZCode | `trae` | TRAE CLI |

### 在「设置 → 智能体与 ACP」一站式管理 CLI 与托管适配器

无需手动折腾各个 Agent 的 ACP 桥接包安装或登录问题——打开 **`设置 → 智能体与 ACP（Agents & ACP）`**：
- **四档状态筛选**：支持按 `全部 / 已安装 / 未安装 / 需处理（All / Installed / Not Installed / Action Needed）` 一眼找出缺依赖或未登录的工具；
- **一键安装与登录**：支持一键 **安装 CLI / AI 安装**；遇到 `auth_required` 鉴权提示时直接点击 **登录（Sign In）** 完成授权；
- **托管 ACP 适配器（Managed Adapters）**：统一将官方注册表适配器独立管理在 `~/.local/share/herdr2/adapters/` 下，支持一键 **检查更新 / 安装 / 更新 / 重装**，遇到环境异常还可点 **AI 一键修复（Fix with AI）**。

命令行下也可通过 `h2 adapter` 直接检查与更新：

```bash
h2 adapter status               # 查看所有内置预设的 CLI 与托管 ACP 适配器状态及版本
h2 adapter install --detected   # 为本机已检测到的编码 CLI 自动下载安装托管 ACP 适配器
h2 adapter update               # 刷新官方注册表并将托管适配器升级至最新版
```

---

## 2. 两种启动方式：桌面端与 CLI

### 方式 A：在桌面端一键新建
1. 点击顶部标签栏右侧的 **`+`** 按钮（或按 `Ctrl+Alt+N`），从下拉菜单中选择任意已安装的 Agent 预设，选择以 **ACP 对话** 模式启动。
2. 也可以在启动时直接指定初始模型与思考强度（Reasoning Effort）。

### 方式 B：用 `h2 run` 从命令行或脚本派生

```bash
# 前台运行一个一次性任务，执行完打印最终回复
h2 run --agent claude --cwd /path/to/repo --prompt "分析 src/pricing.py 中的折扣边界条件"

# 后台常驻启动（推荐用于多任务并发），立即可返回地址如 a1
h2 run --bg --name coder-pricing --agent codex --cwd /path/to/repo \
  --permissions approve-reads \
  --prompt "补充 MAX_DISCOUNT_CENTS 单元测试并跑通 pytest"

# 查看智能体详细状态、最新回复或阻塞等待完成
h2 get a1
h2 read --last a1
h2 wait a1
```

> [!TIP]
> 在命令行里通过 `h2 run --bg` 启动的智能体会**自动出现在桌面端左下角「智能体」列表**中；你可以随时点击它「速览（Peek）」，或点击「保留为标签页（`terminal.keep`）」把它提升到主工作区标签栏中全屏对话。

---

## 3. 结构化 ACP 对话视图详解

当你在主工作区打开一个 ACP 智能体标签页时，界面呈现为清爽的结构化对话视图：

![无头 ACP 结构化对话视图与智能体列表](./images/08-acp-chat-and-agents.png)

这张图集中展示了 ACP 视图的 4 处高频交互：

1. **顶部会话工具条**：
   - 左侧显示 `ACP` 徽标、智能体地址（如 `a1`）与工作目录，下方一行实时显示当前摘要与 Git 分支变更数。
   - 右侧提供 **`+ 副手`（Pair）** 以及四大上下文协作动作：**旁路**（侧边追问不污染主对话）、**分叉**（从当前进度克隆独立会话）、**接力**（跨 Agent/跨模型交棒）、**发送上下文**，外加计时器、回收站和关闭按钮。
2. **结构化消息、工具卡片与交互式 Mermaid**：
   - 用户提示词与 Agent 回复以气泡清晰区分，工具执行（如上图的 `>_ git status -s`）自动渲染为可折叠卡片，文件路径（如 `src/pricing.py`）可直接点击在右侧「文件」面板中打开；若回复包含 Mermaid 图表，按 **`Ctrl+Shift+M`** 即可切换缩放/拖拽预览。
   - 每轮对话下方自带复制与 **「从此轮分叉」** 快捷按钮，随时回到任意一轮开启新分支探索！
3. **底部富输入区、行内预测与热切换参数栏**：
   - 无需重启会话，直接在输入框左下角实时切换：**模型**、**思考强度（低 / 中 / 高 / 极高）**、**Fast 极速模式** 与 **权限策略**。
   - 输入框内支持按 **`Ctrl+Alt+G`** 呼出行内幽灵文本预测/补全（`Tab` 采纳），右下角支持**粘贴/添加图片与文件附件**以及点击 **「润色」**（`Ctrl+Alt+P`）。
4. **左下角「智能体」监控面板**：
   - 实时同步所有会话的状态、耗时和阻塞告警；支持点击状态圆点手动锁定状态（当你在会话中发出下一条实质操作时会自动解锁恢复智能检测）。

### 用 CLI 运行时热切换配置

同样的参数切换也可以通过 `h2 config` 脚本化完成：

```bash
# 查看该智能体支持的全部可调配置项（模型、思考深度、模式等）
h2 config a1 --list

# 实时切换模型与思考强度
h2 config a1 --id model --value claude-sonnet-4-5
h2 config a1 --id reasoning_effort --value high
h2 config a1 --id fast-mode --bool true
```

---

## 4. 串行收件箱（Inbox）与实时插话（`--steer`）

当一个 ACP 智能体正在执行耗时任务（状态为 `working`）时，你不必干等它跑完再发下一条消息：

- **默认排队（串行 Inbox）**：直接发送新消息（桌面输入框发送，或运行 `h2 send a1 "顺便检查 README"`），消息会自动进入该智能体的**串行收件箱**；当前轮次结束后，`h2` 会自动按序投递下一条，确保不会发生并发状态错乱。
- **紧急插话（`--steer` 抢占）**：如果发现 Agent 走偏了，需要立刻打断当前轮次并改方向，只需执行：

```bash
# 查看排队中的收件箱消息
h2 inbox ls a1

# 立即取消当前正在执行的轮次，并抢占投递新指令
h2 send --steer a1 "先停一下，不要改 pricing.py 的函数签名，保持向后兼容！"
```

---

## 5. 细粒度权限仲裁与交互式提问卡片（`approve` / `deny` / `answer`）

在让 AI 自主改代码或跑命令时，安全边界至关重要。Herdr2 为每个 ACP 智能体提供 4 档可配的权限仲裁策略（启动时通过 `--permissions` 指定）：

| 策略值 | 行为说明 | 适用场景 |
| --- | --- | --- |
| `approve-all` | 自动放行所有读/写/执行请求 | 隔离 Worktree、可信沙盒任务 |
| `approve-reads` | 自动放行只读操作；**写入文件或执行命令时自动阻塞并等待人工审批** | 日常本地开发（推荐默认） |
| `ask` | 所有工具调用均阻塞等待审批 | 高敏感目录或首次试用新工具 |
| `deny-all` | 自动拒绝所有需要权限的工具调用 | 纯问答、只读分析与安全审计 |

### 5.1 权限阻塞与红框行内审批卡片

当智能体触发需要人工审批的操作（例如在 `approve-reads` 模式下请求编辑 `output.txt`）时，它会立即进入 **`blocked`（待确认）** 状态，左下角智能体列表和标签栏亮起红色 **`待确认`** 告警，对话流内弹出红框**行内审批卡片**：

![ACP 权限阻塞与行内审批卡片](./images/10-acp-permission-blocked.png)

你可以根据信任级别一键点击 **`Allow once`**、**`Allow always`**、**`Reject once` / `拒绝`** 或 **`dangerously-skip-permissions`**，也可以通过 CLI 或飞书卡片远程审批：

```bash
h2 get a2        # 查看待审批请求详情
h2 approve a2    # 放行
h2 deny a2       # 拒绝
```

### 5.2 ACP 交互式提问卡片（`elicitation.form` / `h2 answer`）

除了工具权限审批，当 ACP 智能体在规划或编码途中通过标准 `elicitation.form` 向你发起澄清提问（如确认接口选型或边界行为）时：
- 会话同样进入 `blocked` 状态，侧栏摘要清晰标注 **`Asking "..."`**；
- 对话视图内直接渲染醒目的**蓝框交互式问题卡片**，支持点选预设单选/多选项或输入自由文本补充说明；
- 在命令行、父 Agent 脚本或自动化流水线中，可直接通过 **`h2 answer`**（或内置 MCP `h2_answer`）作答：

```bash
# 直接传入选项文本、序号或自定义回复内容
h2 answer a2 --answer "保持兼容旧版 JSON 字段，新增可选字段"

# 若为多字段结构化表单，可传 JSON；或直接取消该提问
h2 answer a2 --content '{"strategy":"backward_compatible"}'
h2 answer a2 --cancel
```

---

## 6. Pair Mode：主从 1v1 双 Agent 协同（`/pair` / `h2 pair`）

在日常单兵开发中，很多人喜欢用一个推理能力极强的主模型（如 Claude Opus / Antigravity / Codex 高思考档）聊架构和把关代码，但如果让同一个主会话把所有样板代码、多文件机械重构、补单测和编译修错循环全干完，既容易撑爆主会话上下文窗口，又白白消耗昂贵额度。

**Pair Mode（主从 1v1 副手模式）** 专为此而生：让你保持**唯一的人机对话窗口不变**，为主会话绑定一个专属的后台无头 ACP 副手（`a*`），形成 **「主 Agent 架构把关 + 副手编码实干」** 的黄金双人组。

### 6.1 如何开启与使用 Pair 副手？

1. **桌面端一键绑定**：在任意受支持的原生 CLI 主会话（`claude`、`codex`、`antigravity`、`zcode`、`dsh-tui`）或无头 ACP 主会话窗格顶栏，点击 **`+ 副手`** 按钮弹出 `PairDialog`——下拉选择副手的 Agent 预设、具体模型、思考强度与 **Fast 极速模式开关**；绑定后顶栏会实时统计副手累计消耗的 **Token 与估算 USD 费用**，副手节点自动折叠挂在左侧 `Agents` 列表主会话下方。
2. **对话内 `/pair` 驱动**：确认已执行 `h2 skill install --all` 注入 `pair` 技能后，直接在主会话里输入 `/pair`（或在需求中让主 Agent 委派副手执行），主 Agent 就会自动承担「架构师 + Reviewer」，把明确的实现与补测试任务通过 `h2 pair dispatch` / `h2_pair` 派给副手。

### 6.2 Pair 模式的五大工程机制

- **热备秒开与空闲自动休眠**：默认绑定时立即拉起副手进程并分配 `a*` 地址（优先复用 `WarmPool` 热备池；传 `--lazy` 可延迟到首次派单再启动）；每轮自动向主会话注入隐式 `<h2-pair>` 状态与调用协议提示。副手空闲满 **`1800s`（30 分钟）** 自动休眠释放内存，下次 `dispatch` 无感唤醒；关闭主会话时副手自动联动回收。
- **副手在独立 worktree 中工作**。新任务默认继承主工作区当前文件，包括已暂存、未暂存及普通未跟踪文件。返工沿用原基线。合入、回滚或取消后，只要进程健康且目录有效，下一次派单就复用原副手和审查员，原地刷新隔离目录。返工保留已有修改，待合入的候选会阻止新任务覆盖。用 `h2 pair status` 查看 `subAddr` 和 `reviewerAddr`。Core 在 Verify 前固定候选提交，执行独立验证和可选审查。收到 `pending` 后，主 Agent 检查差异并决定是否合入。
- **独立 `--verify` 验收门禁**：支持在 `dispatch` 时指定独立验收命令（如 `--verify "cargo test rate_limit"`），守护进程在副手交单后自动实跑校验，未通过时明确标记 `verify_failed` 连同报错输出一并返回给主 Agent。
- **2 轮返工自动熔断（Circuit Breaker）**：同一子任务若连续委派 **2 轮** 仍未通过验收，自动触发熔断并升级回主 Agent 亲自接管修复（或回滚重拆方案），杜绝主从之间无效拉锯死循环。
- **回滚副手改动**。合入前丢弃候选改动。快照合入只写回副手增量，保留 HEAD 和暂存区。回滚时如果涉及的文件已被再次修改，Core 会拒绝整次操作。独立提交仍通过 `git revert` 撤销。手动混合提交需要主 Agent 自行撤销。仅旧派单支持 `--force` 恢复完整快照。

Pair 和 Drove 共用仓库的 Git 配置。默认的 `auto` 在有本地改动时使用快照，工作区干净时使用 HEAD。`git config herdr2.workspaceBase head` 只使用提交版本，`git config herdr2.workspaceBase snapshot` 始终使用快照，`git config --unset herdr2.workspaceBase` 取消仓库覆盖。快照取文件在磁盘上的内容，工作区版本会覆盖同一文件的暂存版本。Git 忽略的未跟踪文件、本地新增或改动的符号链接、常见密钥文件名、部分缓存和超过 16 MiB 的本地文件改动不会带入。文件名过滤无法识别源码里的秘密，敏感仓库可选 `head`。

### 6.3 常用 `h2 pair` CLI 命令参考

```bash
# 为当前主会话绑定一个 Codex 无头副手（开启 Fast 模式）
h2 pair bind --agent codex --fast true

# 查看当前配对状态、累计用量与最近派单记录
h2 pair status

# 委派具体编码与单测任务，并附带独立验收命令
h2 pair dispatch "实现令牌桶限流中间件并补齐边界单测" \
  --files src/rate_limit.rs,tests/rate_limit_test.rs \
  --acceptance "全部限流单测通过，不破坏现有中间件签名" \
  --verify "cargo test rate_limit"

# 主 Agent 每轮会看到简短的改动摘要。按需检查副手当前工作区，可加 --path 过滤
h2 pair diff --live

# 查看固定的候选差异，再根据实际情况选一条操作
h2 pair diff
h2 pair merge --candidate <候选提交SHA>  # 确认合入，保留无关的本地改动
h2 pair reject                           # 保留工作区，下轮继续修改
h2 pair merged --commit <实际提交SHA>    # 主 Agent 手动解决冲突并验证后登记
h2 pair rollback --dry-run               # 先预览丢弃或撤销范围
h2 pair rollback

# 清空副手上下文（保留绑定关系，下次派单全新拉起）或解除绑定
h2 pair reset
h2 pair unbind
```

---

## 7. 内置 `h2 mcp` 与父子智能体树

Herdr2 内置了标准 MCP 服务器 **`h2 mcp`**。当 `inject_mcp = true`（默认开启）时，任何由 `h2` 启动的智能体都会自动获得一套包含 **11 个工具**的标准协同工具集（注：Drove 派生的专项 Worker 会按需切换为极简 3 工具 `drove-worker` Profile：`drove_finish`、`drove_ask`、`drove_context`）：

| MCP 工具 | 用途 |
| --- | --- |
| `h2_run` | 启动一个无头子 ACP 智能体，自动记录当前会话为 `parent` |
| `h2_send` | 给子智能体或终端发消息（支持排队或 `steer` 抢占） |
| `h2_wait` | 阻塞等待目标或子智能体完成当前轮次 / 进入 `blocked` 状态 |
| `h2_read` | 读取子智能体的结构化回复（支持按轮次范围切片）或终端输出 |
| `h2_handoff` | 将上下文接力、分叉、旁路或转发给其他智能体 |
| `h2_ls` | 列出当前作用域下的活跃终端与子智能体 |
| `h2_approve` / `h2_deny` | 替处于 `blocked` 的子智能体放行或拒绝工具权限请求 |
| `h2_answer` | 回答或取消处于 `blocked` 的子智能体发出的交互式提问表单 |
| `h2_cron` | 创建、查询、触发或管理定时与手动 Agent 任务 |
| `h2_pair` | 在 ACP 主会话内绑定、派单（`dispatch`）、审阅 Diff 或回滚 1v1 Pair 副手 |

> [!TIP]
> **为什么在左侧边栏暂时没看到新派生的子智能体或 Pair 副手？**
> Herdr2 会自动识别 `parent` 血缘关系，把子智能体折叠归类在父节点下方（显示子代计数），**点击父节点左侧的展开箭头**即可展开完整的父子智能体树；点击任意子智能体即可速览其结构化对话。

---

**上一篇**：[← 02. 工作区、终端与研发面板](./02-workspaces-and-terminals.md) ｜ **下一篇**：[04. 全局 Core AI、润色与预测、接力与快照 →](./04-handoff-checkpoints-and-ai.md)
