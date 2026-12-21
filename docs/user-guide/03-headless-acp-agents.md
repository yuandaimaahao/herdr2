# 03. 无头 ACP 智能体、权限控制与 Pair 副手

> 本篇是 Herdr2 的核心亮点：带你掌握内置无头 ACP 智能体预设与托管适配器管理、结构化对话视图、串行收件箱（Inbox）与实时插话（`--steer`）、权限与交互提问卡片审批、**`/pair` 主从 1v1 双 Agent 协同模式**，以及内置 11 工具 MCP 父子智能体树。

---

## 1. 什么是无头 ACP 智能体？

Herdr2 引入了 **ACP（Agent Client Protocol v1）无头运行时**：
- **纯结构化 NDJSON 通信**：`h2` 通过标准输入/输出直接与 Agent 交换结构化 JSON-RPC 消息（文本块、工具调用卡片、图片/文件附件、配置选项、权限请求与交互提问表单），**不分配 PTY，不注入任何 `TERM*` 环境变量**，彻底杜绝终端控制符污染。
- **独立编号与精准状态机**：每个无头智能体获得独立地址 `a1`, `a2`, ...，拥有精准状态机（`starting` → `working` / `blocked` / `idle` / `done` / `exited`），后台还内置了**热备池（Warm Standby Pool，`warm_pool.rs`）**为冷启动较慢的适配器（如 `agy`）提前预热进程，实现秒级开聊。
- **内置 Agent 预设开箱即用**：

| 预设名 | 对应工具 / 生态 | 预设名 | 对应工具 / 生态 |
| --- | --- | --- | --- |
| `claude` | Claude Code | `codex` | OpenAI Codex |
| `agy` | Antigravity（别名 `antigravity`） | `cursor` | Cursor（别名 `cursor-agent`） |
| `grok` | Grok CLI | `opencode` | OpenCode |
| `copilot` | GitHub Copilot CLI | `kimi` | Kimi CLI |
| `qwen` | Qwen Code | `pi` | Pi Agent |
| `hermes` | Hermes | `dsh` | DeepSeek Harness |
| `glm` | GLM Agent | `zcode` | ZCode |
| `trae` | TRAE CLI | `qodercn` | Qoder CN（别名 `qoder-cn`） |
| `codebuddy` | CodeBuddy（别名 `codebuddy-code`、`cbc`） | | |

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

**先通过 Herdr2 启动主智能体**。点击标签栏的「+」（新建智能体或终端），选择智能体，再在新会话里添加副手。在普通终端里手动输入命令（如 `codex resume`）启动的主智能体可能缺少 Pair 钩子，因此不能绑定或启动副手。此时 `h2 pair status --compact` 会返回 `manualCliMain: true`。已有绑定仍可查看和解绑。

1. **桌面端一键绑定**：在由 Herdr2 启动的受支持原生 CLI 主会话（`claude`、`codex`、`antigravity`、`zcode`、`codebuddy`、`dsh-tui`）或无头 ACP 主会话窗格顶栏，点击 **`+ 副手`** 按钮弹出 `PairDialog`——下拉选择副手的 Agent 预设、具体模型、思考强度与 **Fast 极速模式开关**；绑定后顶栏会实时统计副手累计消耗的 **Token 与估算 USD 费用**，副手节点自动折叠挂在左侧 `Agents` 列表主会话下方。
2. **对话内 `/pair` 驱动**：确认已执行 `h2 skill install --all` 注入 `pair` 技能后，直接在主会话里输入 `/pair`（或在需求中让主 Agent 委派副手执行），主 Agent 就会自动承担「架构师 + Reviewer」，把明确的实现与补测试任务通过 `h2 pair dispatch` / `h2_pair` 派给副手。

讨论方案期间也可以添加副手。主 Agent 会在下一次收到 Pair 上下文时看到绑定，首次派单前会持续收到提示。确认开始实施后，主 Agent 决定分工。派单时会把已商定的目标、约束和验收条件交给副手。绑定本身不会中断当前回答或自动启动编码。可在任务卡或 `h2 pair status` 中查看实际派单记录。

**Codex CLI 的 Pair 提示**。首次绑定时，Core 会在下一条用户消息中附上完整的协作规则。手动或自动压缩后，Core 会在同一会话的下一条有效用户消息中补发一次完整规则，之后恢复短提醒。标题生成等内部请求不消耗这次机会。压缩会保留副手和在途任务。使用 `/clear` 后，当 Core 收到新的会话 ID 时，会回收旧副手并补发一次完整规则。待验收的候选和隔离工作区仍保留，下一次普通调查可以在原目录启动新副手。

若发送新消息后面板仍在等待钩子，请在 Codex 的 `/hooks` 中核对 `UserPromptSubmit`（`checkpoint hook --source codex --phase pre`）、`PostCompact`（`checkpoint hook --source codex --phase postcompact`）和 `PostToolUse`（`checkpoint hook --source codex --phase posttool`）的路径与参数。确认命令可信后再启用。Herdr2 通过启动参数注入钩子，保留显式指定的同名钩子，不会自动授予信任或改写 Codex 配置。

如果面板显示 Hook 无法连接 Core，请先在原会话运行 `h2 pair status --compact`。连接恢复后核对工作目录、副手和已有任务，避免重复派单。若只提示发现自定义配置，说明本轮还没观察到投递。发送过消息后再检查当前 CLI 是否加载了相应钩子，保留自己的配置。

移除副手会停止 Pair 提示和派单。若之前投递过完整规则，下一次有效提示最多收到一次解绑通知。检查点和会话恢复仍会使用这些钩子。Codex 按进程加载，Claude Code 等使用 Herdr2 管理的配置文件，Antigravity 和 ZCode 还使用用户级注册。无需清理项目文件或删除共享配置。

面板显示“已向 CLI 返回 Pair 提示”说明 Core 已响应钩子，实际派单以任务记录为准。也可以点击“复制实施请求”，核对内容后粘贴到主会话发送。复制操作不会修改 Codex 设置或提交消息。

通过 Herdr2 创建的会话若仍在等待钩子，可点击“复制绑定检查”，把只要求主会话运行 `h2 pair status --compact` 核实绑定并报告已有任务的提示粘贴到主会话；该提示不授权编码、不派单，复制按钮也不会发送消息或修改设置。

主会话可从 `h2 pair status --compact` 核对 `binding.cwd`、副手和已有任务，随后用 `h2 pair acknowledge --notice-id <binding.awareness.noticeId 的值>` 确认当前绑定。面板分别显示启动来源、最近一次回调、主 Agent 确认和派单。确认不会启动副手或授权编码。通过查询确认后，面板仍可能显示等待 Hook。旧版 Core 缺少确认字段时，不能据此判断是否已确认。

保留的托管会话在电脑重启后可能立即恢复，也可能在打开标签页时唤醒。恢复新进程或压缩上下文后需要重新确认，旧回执失效。如果面板显示原对话恢复失败，请先核对已有任务和待合入内容，再解绑并在新对话添加副手。普通终端里手动运行的 CLI 即使被自动恢复，也不能据此启动副手。

#### 副手如何向主会话提问

在本机新启动的受管 Codex 和 Claude Code 交互会话中，Herdr2 尝试以启动参数接入 Pair MCP。主端使用 `h2_pair`，副手使用 `pair_task`、`pair_progress`、`pair_ack`、`pair_ask`、`pair_propose`、`pair_blocked`、`pair_inbox` 和 `pair_finish`。ACP 副手使用同一组工具。已有进程不会热加载。配置 `inject_mcp = false` 可关闭自动注入。自定义 MCP 启动参数、暂不支持会话级注入的 CLI（如 agy）或工具不可用时，继续使用 CLI。

主会话异步派单后，可以边工作边收取问题。例如以下命令中的 ID、版本和问题编号来自实际派单和收件箱。

```sh
h2 pair dispatch --no-wait '检查接口兼容性并补充测试'
h2 pair wait --id dp_1 --after 0
h2 pair reply --id dp_1 --task-rev 0 --reply-to q1 '保留旧接口'
h2 pair inbox --id dp_1
```

副手可以给出多个方案并推荐其中一个。打开 Pair 弹窗的「任务时间线」，查看未决问题、等待时间、Token 用量和历史审查意见。在本机选择方案或输入答复，点击「提交答复」。主会话也可通过 `h2 pair reply` 添加 `--selected '选项原文'` 作出选择。双方共用同一条记录，不要重复提交。

副手仍在执行时会从收件箱读取答复。如果副手已暂停，答复不会自动唤醒它。由主会话确认 `h2 pair status --compact` 中 `binding.mailbox.canResume` 为 true，再用 `h2 pair resume --id dp_1 --task-rev 0` 在原工作区续做。之后用返回的新派单 ID 查询进展。运行 `h2 pair stats --task-id dp_1` 可查看整个任务的统计。

同步派单期间主会话正在等待结果，副手无法发起需要答复的问题。超时不会取消任务。答复用于澄清，改变要求请用 `steer`。副手提交回执后，主会话仍需检查结果和差异。详见[通信协议](../pair-mcp-plan.md)。

### 6.2 副手的工作区与任务生命周期

#### 非 Git 根目录中的多仓库项目

从非 Git 项目根目录启动 Agent 时，Core 会按项目目录递归发现独立 Git 仓库。可以用 `h2 workspace repos --cwd <项目目录>` 查看每个仓库的逻辑名称、根路径、分支、HEAD 和未提交文件。桌面端 Changes 和工作区状态栏复用同一查询，并按仓库汇总变更。项目根目录本身仍然不是 Git 仓库，因此提交和 Worktree 隔离仍按仓库分别处理。Agent 轮次 Checkpoint 会记录逐仓快照 ref、基线 HEAD 和文件统计，跨仓库 diff 与带确认的逐仓回滚也会复用这些记录；无修改的空轮次复用上一轮各仓 ref，轮次开始前也会保存逐仓 pre-turn 基线。Pair 目前不会为这类非 Git 多仓根目录创建聚合隔离工作区：绑定或派单会在创建工作区前明确返回不支持聚合 commit-mode、snapshot/merge refs 的能力错误，不会留下半成品 worktree；请从单个子仓库绑定 Pair，或继续使用 Changes 和 Checkpoints。不要把在项目根目录执行 `git init` 当作绕过方式。需要显式跨仓库提交时，可使用 `h2 workspace commit --cwd <项目目录> --selection A1:相对路径 --selection A2:相对路径 --message <说明>`（JSON/RPC `workspace.commit`）：每仓只对选中的仓库内路径执行带 `--` 的 `git add -A` 与 `git commit`，dry-run 只校验不落盘，逐仓返回 attempted/succeeded/failed、阶段与错误；空选择、重复或越界路径及 Git 根目录会被拒绝。

- **工作区与副手启动**。手动绑定和自动绑定默认都立即准备隔离工作区并启动 ACP 副手（`a*`）或 CLI 副手（`t*`），`binding.status` 明确区分 `starting` / `awaiting_user` / `ready` / `error`。CLI 的目录信任、登录或权限确认会保留在副手终端中并在 `startupMessage` 中提示，ACP 握手、认证或初始化失败会记录为 `error` 与 `lastError` 并支持重试。非 Git 多仓根目录绑定时，Core 会预检并为每个独立仓库准备一个 Core 拥有的任务分支 worktree（预检聚合 checkout），副手直接在该稳定根目录启动；首次正式 commit 派单复用该已验证 checkout，干净解绑时释放，脏或未验证状态会 fail-closed 并提示。多仓只读 `explore` 仍不支持。`--lazy` 仅作为高级弃用选项保留给旧脚本；如果要求立即启动审查员，Core 会提前准备工作区。受限调查使用独立的临时工作区。
- **空闲休眠**。副手和审查员默认空闲满 **30 分钟** 后可自动休眠，内存充足时会继续运行。绑定时传 `--idle-ttl 0` 可关闭 Pair 的空闲休眠。下次派发会按需重新启动已休眠的 Agent。关闭主会话会一并回收两者。
- **派单前检查主仓**。普通 Git 项目默认用提交交付。主 Agent 先核对当前分支、暂存区和工作区。提交可确认归属的修改、为明确的编译产物补充 `.gitignore` 前，先告知用户，再按路径提交。遇到密钥、归属不明、并发修改或同一文件分开暂存时，保留原状并先确认。Core 不代为暂存、提交或推送。主仓有未提交或未忽略的文件、处于分离 HEAD 或正在合并、变基时，派单会被拦截。
- **副手交付提交**。首次正式派单从主分支 HEAD 建立 `herdr2/task/<taskId>`，副手在独立 worktree 提交本轮修改，并在回执的 `head` 中填写完整 SHA。候选的 `commit` 就是副手提交，`branch` 标识任务分支。Core 检查提交链、回执和工作区。交付后工作区必须干净。
- **验收与返工**。主 Agent 检查累计差异和验证结果，核对 SHA 后执行 `pair merge`。两边仍在预期分支和提交、工作区都干净时，主分支直接快进。主分支已前进或出现冲突时需重新核对。验收不通过用 `pair reject`，再次派单让副手在原分支追加修复提交，保留已交付历史。
- **副手自行验证**。副手自行选择并运行检查，`--check` 与 `--verify` 可提供命令提示。Core 不执行这些命令，也不会自动重试。`workerCheck.status` 为 `passed`、`failed` 或 `skipped`，`summary` 记录命令和结果或跳过原因。未报告和跳过均不计为通过。明确失败时返回 `verify_failed`，保留现场，跳过审查并阻止合入。若范围清理改变了已测内容，原通过结果会标为跳过。
- **返工与审查上限**。连续两次验证失败、超时或执行出错会提示主 Agent 评估继续返工或接管。独立审查达到上限后，Core 会阻止继续派发这项任务。换一条用户消息、修改文件列表或重置副手都不会解除限制。切换到无关任务时用 `--new-task`，已有 `pending` 需要先处理。
- **回滚**。先用 `pair rollback --dry-run` 预览。提交模式下，合入前确认回滚会结束任务并保留任务分支，副手有未提交工作时拒绝操作。合入后对整条提交链生成一次反向提交，包括早期返工轮次。后续改动冲突或手动混合合入需要人工处理。

需要让新任务继承未提交文件时，先用 `git config --local herdr2.pairDelivery snapshots` 选择旧快照流程。用 `git config --local herdr2.pairDelivery commits` 恢复提交交付。配置只影响新任务，返工、接管和回滚沿用原模式，升级前的旧记录按快照处理。Provider 和 Drove 保持原流程。

快照流程和 Drove 使用 `herdr2.workspaceBase`。默认的 `auto` 在有本地改动时使用快照，工作区干净时使用 HEAD。`git config herdr2.workspaceBase head` 只使用提交版本，`git config herdr2.workspaceBase snapshot` 始终使用快照，`git config --unset herdr2.workspaceBase` 取消仓库覆盖。快照取文件在磁盘上的内容，工作区版本会覆盖同一文件的暂存版本。Git 忽略的未跟踪文件、本地新增或改动的符号链接、常见密钥文件名、部分缓存和超过 16 MiB 的本地文件改动不会带入。文件名过滤无法识别源码里的秘密，敏感仓库可选 `head`。

#### 普通 Git 项目切换任务时会保留什么

同一绑定开始新任务或在空闲时执行普通调查，Pair 会在副手目录内切换源码基线。切换不会运行 `git clean`。与目标文件不冲突的 Git 忽略文件会留在原处，例如已忽略的 `node_modules`、`dist`、`*.tsbuildinfo`、`zig-pkg` 和本地配置。正常切换无需先把它们移出目录。是否需要重装依赖或重建产物由项目工具判断。

提交模式下，已结束任务的分支仍可在 Git 中查看。新任务沿用干净的副手目录，切到从主仓最新 HEAD 建立的新分支。副手有未提交修改时，先核对并解决，Core 不会清空目录。旧快照流程会先为可保存的修改建立恢复点。若主仓开始跟踪副手已有的同名忽略文件，切换会暂停并提示冲突路径。

如果新基线删除、重排或反转 `.gitignore` 规则，旧产物可能出现在下一任务的候选中。Pair 会检查受影响目录里是否有忽略项，有就暂停切换。这个判断偏保守，报错列出的文件可能仍受其他规则保护。只在原文件末尾追加普通忽略规则时可以继续切换。

#### Pair 在本机和远端 AOSP 上如何交付代码

Pair 和 Drove 使用同一套[工作区协议](../workspace-provider-v1.md)。如果工程提供 `.herdr2/workspace-provider`，先审查入口，再把主目录的绝对物理路径加入 Core 配置目录的 `workspace-providers.json` 数组。普通 Git 无需配置。旧版 Harness 请先用原版本处理待合入任务，再升级模板并授权 v1 入口。

混合工作区的 Pair 卡片逐仓展示本机或远端、执行后端、可选 profile 以及提交范围。查看 `candidate.providerRepos` 核对完整标识。只在本机仓直接用 Git，远端仓按提供者提示操作。位置、后端或 profile 变化时应保留隔离目录并检查配置。旧提供者的 Buildlink 位置仍可识别。


普通 Git 任务从固定的候选提交生成差异，无需传递本地补丁。完成本机 AOSP 或 Buildlink 绑定后，在已授权的主 Harness 目录运行 `./.herdr2/workspace-provider '{"version":1,"op":"preflight"}'` 检查工作区。通过后在这个目录启动主会话。Pair 自动为 feature 的各个子仓准备隔离目录。副手只编辑分配到的工作区，返工沿用这个目录。远端 Git 对象保存在源码机。

CLI 副手等待启动确认时，派单返回 `blocked` 和 `pendingPermission`。先用 `h2 read <副手地址>` 核对目录和选项。只有提供允许选项且已获授权时，才运行 `h2 approve <副手地址>` 继续原派单。用 `h2 deny <副手地址>` 拒绝。遇到无法识别的选项时，取消本轮并在终端处理弹窗后再试。通过 `h2 pair status` 跟踪原 `dispatchId`。任务记录中的 `dispatched` 表示已创建派单，`submitted` 表示已向副手提交提示。两者都不代表已收到完成回执。若启动或授权在发送前中止，回执状态为 `not_submitted`，这次错误不会增加副手连续失败次数。

桌面端任务卡分别列出耗时、回执、副手自验、独立验证和审查。副手自验通过时仍要核对独立验证是否执行。当前副手与派单匹配时，卡片会区分绑定请求的模型与 CLI 状态栏或 ACP 配置中观测到的模型。这些信息不能证明后端实际模型或计费。

```bash
h2 pair dispatch "修复侧栏状态恢复，并补充测试"
h2 pair diff --id "$ID" --path frameworks/base
h2 pair diff --id "$ID"
h2 pair merge --id "$ID" --candidate "$DIGEST"
```

`ID` 取派单返回的 `dispatchId`，`DIGEST` 取同轮 `candidate.commit` 的完整清单摘要。各仓实际提交在 `candidate.providerRepos`。返工时可先用 `diff --attempt` 检查本轮，再检查累计差异。使用 `--strict-files` 时，路径从仓名开始，累计越界会保留现场并阻止交付。合入前保持正式仓干净，分支和基线不变。多仓操作中断后先核对各仓 HEAD，回滚前用 `h2 pair rollback --dry-run` 预览。

新版 Harness 的副手只在隔离子仓的 `aosp_branch` 上逐仓线性 `git commit`，交付前保持干净，不可自行切分支、`merge` 或 `push`。已授权的主入口可以代理 Core 创建的配对会话，无需单独信任会话内的程序。内层 Pair 合入先落到配对分支，最后从会话合回主仓。

如副手中断，先看 `h2 pair diff --live`。支持恢复清单的入口可保留暂存和未提交内容，再派单或用 `h2 pair takeover` 接管。确认放弃前用 `h2 pair rollback --dry-run` 取得最新指纹。若正式分支前移且入口支持变基，运行 `h2 pair rebase --id "$ID"`，重新审查差异并用新的清单摘要合入。冲突时原候选保留，可拒绝后返工。

此模式的 `provider:check` 只核验候选和隔离树。若派单附带可选 `verification: {"target":"services","required":["build","deploy","device-check","feature-check"]}`（或其子集），该要求不授予设备或编译权限，并会在返工、变基、恢复及主会话接管 `takeover`/`finish` 直至合入全链路保留；Provider（含 `paired.route`）需在 `capabilities` 中声明 `verification` 并通过 `op=verification` 返回匹配 `target`/`candidate`、非空 `buildId`、`fresh=true`、`sourceRestored=true` 且全部必选检查为 `PASS` 的证据，缺失或过期时禁止合入或落地（补齐证据后可重试），主 Agent 可通过 `result --section verify` 查询 `verificationResult`（与自述 `workerCheck` 分离）。副手也可通过 `pair_progress` 上报可选结构化 `stage`（如 `building`/`deploying`/`testing`/`ready_for_review`）供桌面时间线展示。仅在明确授权时使用 `./bin/harness worktree build|test --target <target>` 或合入后的 `./bin/harness candidate build --id "$DIGEST" --run debug --command "$BUILD_CMD"`。

#### 审查权限和外部补丁

桌面 Pair 设置里可以为审查员选择权限。默认的「按提示只读」允许工具调用，Core 在审查后检查本地改动。该检查无法阻止远端写入。选择「受限 ACP」或在绑定时传入 `--reviewer-access restricted`，需要 ACP 审查员、`--sandbox true` 和目标 Linux 主机上可用的 bwrap。Core 只批准读取、检索和思考类 ACP 权限请求，拒绝编辑、执行命令和未知请求，并将主仓库与隔离工作区以只读方式挂载。条件不满足时绑定失败。

也可以在对话框输入 `/pair bind codex --reviewer claude --reviewer-access restricted`。用 `/pair diff --external-repo NAME` 查看指定仓库的文件统计，完整补丁可通过下方 CLI 命令读取。

受限模式只控制发给 Core 的权限请求和上述本地挂载。适配器自行发起的网络访问、远端账号权限和工作区外的文件仍需单独管理。构建和测试由副手执行。

本地修改由 Core 自动固定。涉及外部仓库时，副手在每个仓库生成本轮差异，使用与回执 `repos` 一致的标识导入。后续批次加 `--append`。

```bash
h2 pair patch export --id "$ID" --source remote/api --from-file api.patch
h2 pair patch export --id "$ID" --source remote/ui --from-file ui.patch --append
h2 pair diff --id "$ID" --external-repo remote/api
```

主会话用 `externalPatches` 核对各批次的来源、基线（如有）、文件、SHA-256 和截断状态。缺失、截断或内容变化时检查 `evidenceIssues`，重新派发并补齐材料。混合任务的普通 `pair diff` 展示本地候选。合入和回滚只作用于受管的本地仓库。各远端仓库的验证、合入和撤销须分别确认。

#### 返工时如何保留已有修改

Pair 对话框顶部将副手进程和任务分开展示。副手空闲时，任务仍可能待合入。查看 `h2 --json pair status` 的 `binding.activeTask`，按 `phase`、`round` 和 `nextActions` 选择操作。执行中可用 `h2 pair steer --id "$ID" "补充指令"`，等待回复时先核对机器和目标 Agent。返工时，若有“本轮差异”，可用 `h2 pair diff --id "$ID" --attempt` 查看本轮开始至固定候选的变化。合入前还应核对累计差异和外部材料。

接管后，在「智能体」中展开主会话，仍可查看副手和审查员的对话。请在卡片所示机器的隔离目录中修改，提交模式下先在任务分支提交，再验证并点击「完成并合入」。界面显示“已应用到工作区，尚未提交”时仍需自行提交。对话框里的 `/pair rollback` 会先预览，确认前请核对目标和影响文件。若操作过期，先刷新并重新核对。旧版 Core 缺少任务信息时仅提供兼容入口。

`pair status --compact` 中，`binding.latest.elapsedMs` 在派单执行期间随查询更新，结束后固定。精简结果会直接透传 `binding.bindingEpoch`、`binding.fullSpecInjectedEpoch`、`binding.bindNotice`、`binding.activeDispatchId` 和 `binding.totalDispatches`：比较 `fullSpecInjectedEpoch >= bindingEpoch` 可确认 Core 已向 CLI 返回完整指令，但这不代表模型已读或已经派单；`binding.bindNotice` 为 `armed` 或 `queued` 时表示提醒仍待投递；实际派单次数和进行中的派单以 `binding.totalDispatches` 与 `binding.activeDispatchId` 为准。旧版数据缺少这些字段时会省略，不会写成 `0` 或 `false`。完整状态中的 `binding.spec.model` 是请求值。若有 `binding.subModel`，可查看副手协议配置或 CLI 状态栏显示的模型及来源。该值不能确认后端路由或计费。

首次派发的 `dispatchId` 也是任务的 `taskId`（非 Git 多仓立即绑定时，首次正式派发沿用预检 checkout 创建的任务 ID 与任务分支）。返工会产生新的 `dispatchId`，沿用同一 `taskId`。例如首轮修改 A 和 B，退回后只需修改 B，可以传 `--strict-files --files B`。提交模式下再改 A 会阻止交付，需追加修复。旧快照流程会恢复越界修改，可查看 `revertedUnhintedFiles`。`pair diff --attempt` 查看本轮差异，最终仍要核对 `pair diff` 中 A 和 B 的累计变化。严格模式使用相对路径或通配符。若绑定在 `pkg/`，可写 `src/foo.txt` 或 `pkg/src/foo.txt`。

后台执行失败时，用 `h2 --json pair status` 查看 `binding.lastError` 和最新派发记录。排除故障后在原工作区重试。新版本移除了 Pair 的 `--auto-fix`、`--verify-timeout` 和 `pair verify`，请同步升级客户端和目标 Core。历史验证结果仍可查看。

#### 主会话接管与直接交付

审查达到上限、验证失败或已经拒绝候选时，主会话可以接管最近一次派发。若仍有权限请求或进程在写入，先处理阻塞。接管会保留隔离工作区，让副手和审查员保持空闲。接管结束后，在同一绑定上派发新任务会复用仍可用的进程。原有的空闲休眠和手动重置规则仍然生效。使用 `--on <机器名>` 时，下面的每条命令都应指定同一台机器，返回的路径也属于该机器。

```bash
h2 --json pair takeover
# 在返回的 execCwd 中继续修改，提交模式下先在任务分支提交，再运行检查
h2 --json pair finish
```

两条命令默认作用于当前任务，也可用 `--id` 指定最新派发，`finish` 还可用 `--task-id` 指定任务。MCP 对应 `takeover` 和 `finish`。完成时直接合入，无需再次审查、等待审批或另行合并。无改动返回 `done`，快进返回 `merged`，仅应用到工作区返回 `applied`。若出现 `manual_required`，处理冲突后重试，或手动合入并用 `h2 pair merged --id ID --commit SHA` 登记。

接管期间无法派发新任务，重置副手也会保留接管状态。可通过 `h2 --json pair status` 查看 `binding.takeover` 及恢复引用。

放弃接管前，先运行 `h2 pair rollback --dry-run`，核对尚未固定的改动，再用 `h2 pair rollback --id "$DISPATCH_ID" --expected-tree "$TREE"` 确认。预览后若文件发生变化，需要重新预览。

#### 减少主会话读取的内容

给副手派发编码任务时，加上 `--compact` 可以省去副手长回复、补丁和验证日志。轮询时用 `h2 pair status --compact` 查看 `binding.activeTask` 和 `binding.latest`，避免重复读取历史。原命令不加参数时输出保持不变。需要副手的原始回复时，派发时就要使用完整输出，历史记录不保存该回复。

```bash
h2 pair dispatch --compact --verify 'cargo test rate_limit' '补充 rate_limit 的边界测试'
h2 pair status --compact
# ID 取自本次返回的 dispatchId，返工后要使用新 ID
h2 pair result --id "$ID" --section verify
h2 pair result --id "$ID" --section review
h2 pair result --id "$ID" --section files
h2 pair result --id "$ID" --section evidence
h2 pair diff --id "$ID"
```

`result` 只读取当前绑定保留的指定派单，默认返回摘要。记录已淘汰、解绑或 ID 错误时会报错。ACP 主会话在 `h2_pair` 的 `dispatch` 或 `status` 中传 `compact: true`，读取详情时传 `action: "result"`、`dispatch_id` 和 `section`。

`--section verify` 返回副手自验 `workerCheck` 和旧版记录中的 `verify`。出现越界计数时查 `files`，涉及外部仓库时查 `evidence` 并逐仓库核对补丁。返工可先看 `diff --attempt`，合入前仍须审阅累计差异。大改动可先查文件列表，再用 `diff --id "$ID" --path 路径` 逐个检查。

#### 选择分工和只读调查

```bash
h2 pair status --compact
h2 pair explore '请求经过哪些函数到达限流判断？请列出入口和关键分支。'
```

主 Agent 根据需求、代码行为和验证条件决定分工。例如，只改权限模块的注释可以直接完成。改动锁的获取顺序时，即使只改一行，也值得检查并发风险并考虑独立审查。范围不清楚时可用 `explore` 调查。

对于多步骤或多模块的大任务，不要把一个完整计划一次性全部派给副手。先用 `h2 pair explore` 摸清模块接缝和切片边界，再把任务拆成小而完整、可独立验证的切片依次派发（每个切片约 1-6 个文件或一个能编译并通过针对性检查的连贯改动），例如按「类型/数据结构 -> 核心逻辑 -> CLI/API/UI 接线 -> 集成测试与文档」顺序推进，每次合入已验收的切片后再派下一个。派单时写明接口契约、不变量和本切片明确不触碰的范围，让副手保持专注；相关改动只需保持在当前切片能编译并通过测试的范围内。

`status --compact` 展示当前绑定和最近一次派单。查看 `binding.activeTask.phase` 和 `binding.activeTask.nextActions` 了解任务阶段和可用操作。`binding.reviewerEnabled` 表示是否配置并启用审查员，`binding.takeover` 标识主 Agent 已接管的任务。先处理待授权请求、提问和待验收候选。连续失败后由主 Agent 判断如何处理，审查达到上限后同一任务必须由主 Agent 接手才能继续。

旧命令 `h2 pair plan` 和 MCP 的 `plan` 仍可调用，返回与精简状态相同的结构。旧参数 `--risk`、`--files`、`--verify` 和 `--new-task` 在这个入口不生效。原来读取 `action`、`riskSignals` 或 `needsReviewer` 的脚本需改用上述状态字段。派单命令的文件范围、检查提示和切换任务选项仍然有效。

`explore` 默认使用 `--mode worker`，复用已绑定的 CLI 或 ACP 副手及其对话上下文。副手空闲时，Core 会按仓库策略刷新隔离工作区。如果已有待验收或返工的代码，副手会直接调查这些代码，保留原有基线和修改。调查不会创建候选，也不会改变派单次数、返工轮次或审查状态。副手忙碌或主会话已接管时，请等待当前操作结束。

普通模式通过提示要求副手只读，副手仍有原来的工具权限。Core 会在调查前后检查隔离工作区。如果文件变化，Core 会丢弃报告并保留现场。错误中会给出隔离目录和能确认的变更路径。先检查该目录，尤其是尚无派单记录的首次调查。CLI 没有会话记录时，Core 会尝试从终端提取本轮的最终报告。无法确认来源或报告无效时，调查失败。需要系统强制只读时，使用 `h2 pair explore --mode restricted '问题'`。此模式要求 Linux、bwrap 和启用沙盒的 ACP 绑定。它使用独立的 ACP 进程和只读工作树，读取主工作区基线。两种模式访问外部服务时都应使用只读凭据。

报告包含模式、基线提交、摘要、调用链、相对当前目录的文件路径与行号、依据和未决问题。普通模式还返回隔离工作区路径 `worktree`。Core 会检查引用的文件和行号，结论仍需你核实。

#### 异步结果提醒

使用 `h2 pair dispatch --no-wait` 后保存派单 ID。支持的主会话会在下一个安全钩子或下一轮对话收到最近一次派单的 `async-result` 提醒。提醒包含派单 ID 和状态，不包含副手的原始输出。它不代表用户授权或验收通过。

默认不自动开启新对话。允许额外一次 ACP 主会话调用时，可以同时加 `--wake-main`。主会话正在工作时，提醒排在当前轮之后。遇到权限确认、提问、已有排队消息或会话未连接时，不强行唤醒。终端主会话不接受该选项。重启后不会为补发通知重新派单。错过提醒时，用 `h2 pair result --id ID --section task` 补读阶段记录，用 `--section summary` 核对结果和验收证据。

#### 确认副手已提交报告

提交模式交付代码时，两种回执都要提供 `head`，值为任务分支上 `git rev-parse HEAD` 的完整输出。缺失或不符会阻止验收。派单包含版本 1 的身份字段且允许执行本地命令时，副手可将完整 JSON 通过标准输入交给 `"$H2_BIN" pair receipt`。保留派单身份，补充 `changed`、`repos`、`targets` 和含状态、摘要的 `workerCheck`，总计不超过 16 KiB。追加要求后填写最新送达的 `taskRev`。无需查看、复制或保存环境密钥。确认丢失时只重传同一份报告，收到确认后用自然语言总结。没有该能力或命令权限时仍使用独立一行的 `<pair-result>`。

Main 在 `h2 pair result --id ID --section summary` 的 `acceptance.receipt.ack` 中核对回执。运行中的 `recorded` 表示报告已保存，仍要等待候选固定和收尾。两份报告冲突时需核对实际改动和检查结果。中断后先查看保留的工作，再决定是否重派。自检、独立验证和主验收分别记录。

#### 纠正要求和恢复任务

`h2 pair dispatch --no-wait` 返回派单 ID 和任务 ID。先将两者分别保存为 `ID` 和 `TASK_ID`。返工会更换派单 ID。下例假设任务仍在执行且尚未追加过要求。

```bash
h2 pair steer --id "$ID" --rev-task-id "$TASK_ID" '补充两个边界用例'
h2 pair steer --id "$ID" --rev-task-id "$TASK_ID" --rev-kind replace --target-version 1 '改为覆盖三个边界用例'
h2 pair result --id "$ID" --section task
```

默认追加要求。`correct` 或 `replace` 要指定被改写的版本，0 表示原目标。核对返回的 `taskVersion` 后再发下一条。目标已被替换或任务身份不符都会报错。MCP 使用 `revision.kind`、`revision.target_version` 和 `revision.task_id`。旧 Core 未声明这些字段时请用普通补充消息明确说明变更。

`status --compact` 的 `binding.taskRecord` 显示版本、未确认修订和最近阶段。收到 Pair 变化事件后可重读，按任务 ID 与阶段序号 `sequence` 去重。连续同类阶段可能合并，逐条交付情况以 `revisions` 为准。送达只表示消息已发给副手。回执中的 `taskRev` 表示副手确认到哪个版本，需求是否实现仍由主会话验收。

压缩、返工或接管后，先读任务记录中的有效目标、约束、验收条件和历次检查，再按派单 ID 查看审查结论和累计差异。每个绑定最多保留 4 个任务记录，每个记录最多 32 条修订、24 条进度。旧版本或超出保留窗口时请核对原始需求。记录会截断文本并过滤部分常见敏感值，切勿在指令中粘贴密钥。

#### 记住已读范围和查看消耗

```bash
h2 pair inspect --id "$ID"
# 核对后使用 identity.commit，存在外部补丁时再加 --evidence-digest "$DIGEST"
h2 pair inspect --id "$ID" --candidate "$SHA"
h2 pair stats --task-id "$TASK_ID"
```

`inspect` 面向最新未合入的本地候选。首次返回 `full`。已读标记只绑定该任务、派单、基线、候选提交、树和外部证据摘要。返工后用新 ID 查询，`incremental` 对比上次读过的树，包含撤销的改动。同一候选再查为 `unchanged`。跨任务、基线或外部证据变化、旧树不可用时回到全量。发现工作树漂移或证据不完整时停止确认。若 `truncated` 为真，按路径查 `pair diff`，外部仓库用 `--external-repo` 单独检查。合入前仍核对累计差异、副手自验和审查结论，按最新 ID 和 SHA 显式合入。

`navigation` 优先列出涉及删除或审查意见的路径，最多 100 项。引用行号可能来自上轮。若 `completeLocalPatch` 为真，读完该累计补丁就无需再取一次同一候选的本地 diff。外部补丁、截断和二进制内容仍需单独核对。已读标记没有批准权限。

`stats` 省略任务 ID 时显示当前绑定保留的全部任务。按派单 ID 去重，同一任务多次尝试完成只算一次接管。角色分别统计输入、输出、缓存读取、观测上下文最大值、正向增量与已上报美元费用。每项的 `missing` 和 `missingRate` 给出缺测数和比例，无法区分缺测的旧版零值按缺测处理。费用是已知小计。主 ACP 在发起派单的整轮结束后入账，同一轮跨任务用量列入 `sharedMainAcrossBinding`。终端仅统计派单期间已定位日志的新增用量和可读上下文。Core AI 只计当前派单内有响应的网络请求。`metrics.exploreAcrossBinding` 单列整个绑定最近 32 次调查，查询单任务时也不把调查费归到该任务。每轮的 `checkoutMs` 单列准备工作区的时间，`decisionLatencyMs` 包括主会话离开的时间。任务级 `collaboration` 区分自报、独立验证、退回和主验收。只有有明确主审决定且保留首轮记录的任务进入首轮验收率。费用覆盖不完整时，每个验收任务的费用显示为空。完整用户耗时、工具补读、压缩次数和模型账单须额外记录。

MCP 使用 `status` 并传 `compact: true` 查看状态。`explore` 用 `task` 和可选 `mode`（`worker` 默认，`restricted`），`inspect` 用 `dispatch_id`、`candidate`、`evidence_digest`，`stats` 可传 `task_id`。

### 6.3 常用 `h2 pair` CLI 命令参考

每次派单交付**一个可独立验证的结果**。主会话说明预期行为、涉及模块、约束和验收标准，副手自行定位实现、调用方和测试。默认无需列出文件。已知入口时可用 `--files` 提供线索，需要限制修改范围时再加 `--strict-files`。

```bash
# 为当前主会话绑定一个 Codex 无头副手（开启 Fast 模式）
h2 pair bind --agent codex --fast true

# 查看当前配对状态、累计用量与最近派单记录
h2 pair status

# 委派一个完整可验证的结果，可选附带副手检查命令（文件清单可选）
h2 pair dispatch "实现令牌桶限流中间件并补齐边界单测" \
  --acceptance "超出限额返回 HTTP 429，额度恢复后允许请求，保持中间件签名不变" \
  --verify "cargo test rate_limit"

# 主 Agent 每轮会看到简短的改动摘要。按需检查副手当前工作区，可加 --path 过滤
h2 pair diff --live

# 查看固定的候选差异，再根据实际情况选一条操作
h2 pair diff
h2 pair merge --id "$ID" --candidate "$SHA"  # 核对候选后快进到已审查的提交
h2 pair reject                           # 保留工作区，下轮继续修改
h2 pair merged --commit <实际提交SHA>    # 主 Agent 手动解决冲突并验证后登记
h2 pair rollback --dry-run               # 先预览丢弃或撤销范围
h2 pair rollback --id "$ID" --expected-tree "$DIGEST"  # 丢弃时使用本次预览的 expectedTree
h2 pair rollback --id "$ID"              # 已合入时按预览撤销

# 清空副手上下文（保留绑定关系，下次派单全新拉起）或解除绑定
h2 pair reset
h2 pair unbind
h2 pair unbind --keep-sub                # 保留运行中的副手，停止审查员
```

合入前确认回滚时带上派发 ID 和预览返回的校验值。候选或工作区变化后先核对现场。旧快照模式的丢弃预览还列出清理范围，务必确认其中的本地和忽略文件。已合入时先处理 `conflicts`，执行时 Git 会再次检查。

只有副手还在运行且没有活动派发时才能用 `--keep-sub`。解绑后，关闭主会话不会终止这个副手。副手退出后，Core 确认没有其他会话使用该目录，再按快照规则保存可恢复的改动并清理。忽略文件、敏感文件和大文件等可能被排除，退出前请另行保存。用 `git for-each-ref 'refs/herdr2/recovery/kept_*'` 查看保留的引用，核对并恢复所需内容后用 `git update-ref -d <完整引用名>` 清理。

---

## 7. 内置 `h2 mcp` 与父子智能体树

Herdr2 内置了标准 MCP 服务器 **`h2 mcp`**。当 `inject_mcp = true`（默认开启）时，普通 ACP 主会话默认使用标准协同工具集。受管 CLI 和 Pair 副手的专属工具见上文（注：Drove 派生的专项 Worker 会按需切换为极简 3 工具 `drove-worker` Profile：`drove_finish`、`drove_ask`、`drove_context`）：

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
> 左侧「工作区」会隐藏副手单独使用或与审查员共用的工作区。只要其中还有普通终端或其他窗格，该工作区就会显示。
>
> Herdr2 会自动识别 `parent` 血缘关系，把子智能体折叠归类在父节点下方（显示子代计数），**点击父节点左侧的展开箭头**即可展开完整的父子智能体树；点击任意子智能体即可速览其结构化对话。

---

**上一篇**：[← 02. 工作区、终端与研发面板](./02-workspaces-and-terminals.md) ｜ **下一篇**：[04. 全局 Core AI、润色与预测、接力与快照 →](./04-handoff-checkpoints-and-ai.md)
