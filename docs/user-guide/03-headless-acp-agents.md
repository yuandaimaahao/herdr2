# 03. CLI 会话、双视图与 Pair 副手

> 2.1.0 起，Herdr2 的产品主路径统一为 **原生 CLI Agent + Herdr2 Skill + `h2` CLI**。每个 Agent 只有一个 CLI 会话：它同时拥有原生**终端视图**和结构化**对话视图**，两者共享同一个 Core 输入队列和持久事件历史。ACP 与 MCP 已从运行时移除；旧 ACP 会话与旧 MCP 配置通过 `h2 migration` 只读归档或确认后清理。

---

## 1. 2.1.0 架构：CLI 是唯一的 Agent 执行入口

```text
CLI Agent
  └── Herdr2 Skill（herdr2 / pair）
        └── h2 CLI
              └── Herdr2 Core
                    ├── 持久消息与事件（message / task / artifact）
                    ├── CLI Holder / PTY（t*）
                    ├── 终端视图 / 对话视图
                    ├── Pair CLI Worker
                    ├── Checkpoint / Handoff
                    ├── Core AI
                    └── 远程控制与定时任务
```

- **一个会话，一套事实来源**：每个会话对应一个终端地址（如 `t1`）、一个 CLI 进程、一个工作目录和一条持久事件记录。Core 是唯一事实来源，视图不通过抓取终端画面推断状态。
- **两个视图，同一个队列**：终端视图展示原生 CLI TUI；对话视图把 `h2 message read` 的 Core 事件投影为消息、任务、问题、回执与 Artifact 卡片。发送、取消、中断、重试都进入同一个 Core 队列，切换视图不会创建第二个 Agent。
- **ACP 与 MCP 已移除**：2.1.0 不再提供 ACP Agent 预设、ACP Adapter/Registry、MCP Server、MCP 自动注入或 MCP 配置入口；`h2 mcp` 返回稳定的 `removed` 错误。Herdr2 不会修改用户自己维护的第三方 MCP 配置。

---

## 2. 启动与连接 CLI 会话

### 2.1 桌面端启动

1. 点击顶部标签栏的 **`+`**（或按 `Ctrl+Alt+N`），选择已安装的 CLI Agent（Claude Code、Codex、Antigravity、ZCode、OpenCode 等）。
2. 在「启动智能体」中选择初始视图：
   - **终端视图**：完整原生 CLI TUI，保留键盘、斜杠命令、选择/复制/粘贴与交互式输入；
   - **对话视图**：结构化卡片界面，直接展示 Core 事件流与共享输入队列。
3. 也可通过 `tab.new {agent, view?}` 指定 `view: "terminal"` 或 `view: "conversation"`（旧别名 `processing` 会归一化为终端视图）。

### 2.2 用 `h2` CLI 管理与操作

```bash
# 查看当前托管的终端/CLI 会话
h2 ls
h2 get t1

# 读取终端屏幕或会话记录
h2 read t1
h2 read --last t1

# 向会话发送提示词（进入与终端视图共享的队列）
h2 send t1 "检查 src/pricing.py 的折扣边界条件并补充单测"

# 查看/修改排队消息
h2 inbox ls t1
h2 send --steer t1 "先停一下，保持旧接口兼容"
h2 interrupt --json t1

# 附着到后台终端（Ctrl-\ 再按 d 脱离且不终止进程）
h2 attach t1
```

安装或更新配套 Skills：

```bash
h2 skill status
h2 skill install --all
h2 skill sync
```

Skill 文件声明 `skill_version` 与 `min_core_version`；`h2 skill status` 会提示缺失或过旧版本，同时保持基础 CLI 命令可用。

---

## 3. 对话视图：Core 事件流投影

对话视图从 `h2 message read --session <addr> --after <seq> --json` 读取持久事件流，投影为结构化卡片，而不是从某一次屏幕截图推断状态。

```bash
h2 message read --session t1 --after 0 --json
```

每张卡片展示：

- `event_id` 与 `seq`（以及原始事件类型 `kind`）
- 来源（`source`）与目标（`target` / recipient）
- 任务与回合（`task_id` / `task_version` / `turn_id`）
- 当前 `status`（如 `accepted`、`queued`、`delivered`、`started`、`completed`、`failed`、`cancelled`、`unknown`、`recovery_required`）
- 发生时间与未读标记
- 是否可继续操作

支持的卡片与操作：

| 卡片 | 来源 | 可用操作 |
| --- | --- | --- |
| 消息 | `message.accepted` / `message.queued` | 取消、中断、重试 |
| 问题 | `kind=question` 的消息/事件 | 取消、中断、重试（按状态） |
| 任务 | `task.*` / `pair.*` 事件 | 查看状态、回合与版本 |
| 回执 | `message.delivered`、`turn.started`、`message.completed/failed/cancelled/unknown/recovery_required/recovered/acknowledged` | 查看状态；按状态可重试/中断 |
| Artifact | `artifact.created` 或携带 `artifact_refs` | 查看 Artifact（`h2 artifact read <id>`） |

### 3.1 共享队列命令

对话视图与终端视图使用同一个 Core 输入队列：

```bash
# 发送消息（默认允许排队；不可用时保持 queued）
h2 message send --session t1 --recipient t1 --kind message.send --allow-queue --json -- "检查测试失败原因"

# 取消尚未开始的消息
h2 message cancel --session t1 --id msg_123 --json

# 中断已开始的回合（无法确认结果时记录为 unknown）
h2 message interrupt --session t1 --id msg_123 --json

# 读取回执/事件或等待完成
h2 message wait --session t1 --id msg_123 --timeout 60
h2 message ack --session t1 --id msg_123 --status delivered
```

- 消息在安全输入边界投递到 CLI PTY；忙碌时会进入有序收件箱并在空闲时排空。
- 大消息体会外置为 Artifact，用 `h2 artifact read <id>` 读取。
- 相同幂等键重复提交会返回原消息与回执，不会重复执行写入。
- 若对话视图的 Core 事件流为空或解析失败，会自动降级显示原有 transcript / 原始输出，并提供 **「终端视图」** 跳转按钮（`terminal.view`）。序列缺口会提示重新加载完整历史。
- 桌面端发送/取消/中断优先走 `h2 message send/cancel/interrupt`；队列不可用时优雅降级到原终端输入通道。

---

## 4. 终端视图：原生 CLI TUI

终端视图完整保留 CLI 的原生交互体验：

- 键盘输入、斜杠命令、选择、复制/粘贴、图片/文件附件；
- 交互式权限确认、登录、提问与启动对话框；
- 原生 TUI 状态由 Core 结合 CLI 适配器、终端输出与 Core AI 仲裁识别。

切换方式：

- 快捷键 `Ctrl+Shift+M`（`terminal.view:toggle`）；
- 窗格右键菜单选择 **「结构化对话视图」** 或 **「终端与对话并排」**；
- 命令 `herdr2 do terminal.view --view peek|terminal|split|toggle`。

分屏模式下左侧为实时终端、右侧为同一会话的对话视图；拖动分隔线调整宽度，双击恢复等宽。两边的输入、中断和排队始终落在同一个 Core 会话上。

---

## 5. 细粒度控制与协作

### 5.1 中断、插话与收件箱

```bash
h2 inbox ls t1
h2 send --steer t1 "先停一下，不要改 pricing.py 的函数签名"
h2 interrupt --json t1
```

### 5.2 任务、Artifact 与回执

```bash
# 创建版本化任务（乐观锁版本号）
h2 task dispatch --worker t2 --objective "fix the parser" \
  --accept "cargo test -p herdr2" --verify "cargo test -p herdr2"

h2 task update --session t1 --id task_123 --version 0 --status progress \
  --body '{"summary":"定位完成"}'

# 大上下文/日志/补丁外置为 Artifact
h2 artifact create --kind diff --path_or_ref patch.diff --content '$(cat patch.diff)'
h2 artifact read artifact_123
```

任务版本是乐观锁；过期版本会被拒绝。问题使用 `kind=question` 与 `reply_to`，回复只回答该问题；修改目标会创建新的任务版本。

### 5.3 错误分类与恢复

稳定错误类别与 CLI 退出码：

| 错误类别 | 退出码 | 说明 |
| --- | --- | --- |
| `invalid_params` | 6 | 参数非法 |
| `not_found` | 3 | 目标/消息/任务不存在 |
| `permission_denied` | 12 | 权限不足 |
| `session_unavailable` | 13 | 会话不可用 |
| `stale_version` | 14 | 任务版本过期 |
| `duplicate_request` | 15 | 重复请求 |
| `delivery_unknown` | 16 | 投递结果未知 |
| `task_blocked` | 17 | 任务阻塞 |
| `verification_failed` | 18 | 验证失败 |
| `merge_conflict` | 19 | 合并冲突 |
| `recovery_required` | 20 | 需要显式恢复 |

Core 在重启后保留消息、任务与事件；不确定的投递会变为 `recovery_required`，先检查证据再显式恢复：

```bash
h2 message recover --session t1 --id msg_123 --action requeue|confirm|discard
```

---

## 6. Pair Mode：CLI 主从 1v1 协同（`/pair` / `h2 pair`）

Pair 只保留 **CLI Worker**：主会话与副手都是原生 CLI 会话，通过 `h2 pair` 与 `h2 task` 协作，不再使用 MCP 工具。

### 6.1 绑定与派单

**先通过 Herdr2 启动主智能体**。点击标签栏「+」（新建智能体或终端），选择智能体，再在新会话里添加副手。普通终端里手动运行的 CLI 主会话可能缺少 Pair 钩子，`h2 pair status --compact` 会返回 `manualCliMain: true`。

```bash
# 查看绑定与状态（compact 输出适合自动化）
h2 pair status --compact

# 绑定 CLI 副手（默认 --kind cli；legacy --kind acp 仅保留解析兼容）
h2 pair bind --kind cli --agent codex --sandbox false

# 派单（同步等待，或 --no-wait 异步）
h2 pair dispatch --stdin --compact --acceptance "通过测试" <<'EOF'
修复解析器的边界条件并补充回归测试
EOF

h2 pair dispatch --no-wait "检查接口兼容性并补充测试"
h2 pair wait --id dp_1 --after 0
h2 pair result --id dp_1 --section verify
h2 pair diff --id dp_1
h2 pair merge --id dp_1 --candidate <digest>
```

### 6.2 副手提问与暂停/恢复

副手通过 CLI Worker 协议汇报进展、提问、给方案、报告阻塞并提交结构化回执：

```bash
# 副手侧：读取任务、汇报进展、提问、确认需求、提交回执
printf '{"action":"task","dispatchId":"dp_1","taskId":"dp_1","taskRev":0,"bindingEpoch":1}\n' \
  | "$H2_BIN" --json pair worker

printf '{"action":"ask","dispatchId":"dp_1","taskId":"dp_1","taskRev":0,"bindingEpoch":1,"messageId":"q1","text":"保留旧字段吗？"}\n' \
  | "$H2_BIN" --json pair worker

printf '{"version":1,"complete":true,"dispatchId":"dp_1","taskId":"dp_1","bindingEpoch":1,"taskRev":0,"changed":true,"workerCheck":{"status":"passed","summary":"..."}}\n' \
  | "$H2_BIN" --json pair receipt
```

主会话侧异步收取问题并答复：

```bash
h2 pair wait --id dp_1 --after 0
h2 pair reply --id dp_1 --task-rev 0 --reply-to q1 "保留旧接口"
h2 pair inbox --id dp_1
# 副手暂停后，显式恢复
h2 pair resume --id dp_1 --task-rev 0
h2 pair stats --task-id dp_1
```

- 方案选择使用 `--selected '选项原文'`；答复只澄清当前问题，改变要求请使用 `steer`。
- 同步派单期间副手不能向主会话提问；超时不会取消任务。
- 副手在独立任务分支/隔离 worktree 中提交，主会话在合入前核对 `workerCheck`、审查意见与累计 diff；缺失或跳过的检查不算通过。
- 子副手不能递归绑定或派单；主会话可从 `h2 pair status --compact` 核对 `binding.awareness.noticeId`，再运行 `h2 pair acknowledge --notice-id <ID>` 确认绑定通知（不授权编码）。

---

## 7. 旧 ACP / MCP 迁移

2.1.0 不再运行新的 ACP 或 MCP 会话：

1. 启动新版本时检测旧配置与旧 ACP 会话；
2. 旧 ACP 会话历史数据只读归档，可导出为 Markdown 或 JSON；
3. 旧 `inject_mcp` 等配置给一次性迁移提示；
4. Herdr2 自己生成的旧 MCP 配置允许用户确认后清理（写入备份），`h2 mcp` 返回明确的 `removed` 错误；
5. 新建、恢复和 Pair 全部走 CLI + Skill；
6. **用户自己维护的第三方 MCP 配置不会被 Herdr2 自动删除或修改。**

```bash
# 查看归档的旧 ACP 会话、旧配置键、Herdr2 自生成 MCP 条目与第三方 MCP 数量
h2 migration status --compact

# 导出某个旧 ACP 会话
h2 migration export --id <ID> --format md|json [--out <PATH>]

# 预览/确认清理 Herdr2 自生成的 MCP 条目（只动自生成条目）
h2 migration clean-mcp
h2 migration clean-mcp --confirm

# 关闭一次性迁移提示
h2 migration dismiss
```

桌面端 **设置 → CLI 智能体** 页也提供同一迁移卡片：展示一次性提示、只读 ACP 会话列表、Markdown/JSON 导出以及预览/确认清理按钮，并明确标注第三方 MCP 配置不受影响。

---

## 8. 常见问题

- **为什么没有 ACP 选项了？** 2.1.0 统一为 CLI Agent；在新建菜单选择智能体后，选择「终端视图」或「对话视图」即可。
- **对话视图空白或解析失败？** 会自动降级显示原有 transcript/原始输出；点击「终端视图」回到原生 CLI TUI。
- **消息显示 unknown / recovery_required？** 先查看事件与证据，再决定是否重试或使用 `h2 message recover`；不要盲目重复破坏性操作。
- **旧 ACP 会话去哪了？** 已只读归档，可用 `h2 migration status` 查看、`h2 migration export` 导出。
- **第三方 MCP 会被删吗？** 不会。`h2 migration clean-mcp` 只处理 Herdr2 自生成条目，并保留备份路径。

---

**上一篇**：[← 02. 工作区、终端与研发面板](./02-workspaces-and-terminals.md) ｜ **下一篇**：[04. 全局 Core AI、润色与预测、接力与快照 →](./04-handoff-checkpoints-and-ai.md)
