# Pair 双向协作计划

## 第一阶段 · 交付一轮可验证的问答

1. Core 在已有派单记录上保存有序消息。绑定代次、任务、派单和需求版本共同限定写入范围。落盘后才确认，重复请求可安全重发。
2. Worker 通过专用 MCP 入口读取当前任务、报告进展、提问、取回答复并提交已有 v1 回执。Main 继续使用 `h2_pair`，增加收件箱、有限等待和答复。仅异步派单允许提问。
3. 为受管 CLI 和 ACP 提供按角色接入。保留 CLI、Hook 和文本回执，尊重禁用注入设置。密钥不进入工具参数、启动命令行、提示词或消息记录。
4. 验收使用隔离 Core、模拟 Agent 和真实 stdio MCP 进程。覆盖重试、失效身份、超时、越权、重启和交付。主会话仍需独立审查和明确合入。

## 接入范围

- 新启动的受管 Codex 和 Claude Code 交互进程通过启动参数加载 `h2 mcp --profile pair-main` 或 `h2 mcp --profile pair-worker`。主端只列出 `h2_pair`。带自定义同名服务或 Claude MCP 配置参数的进程保留调用方设置。
- ACP 主会话保留默认 MCP 服务。副手单独加载受限入口，审查员和只读探索会话不注入副手工具。
- `inject_mcp = false`、未接入的 CLI（包括当前的 agy）和已启动的旧会话可使用 CLI。新命令需要新版 Core 和 CLI。不会自动改写用户的全局 MCP 设置。
- 通过现有 Hook 提示待回复问题，只传派单 ID。主会话用 `wait` 或 `inbox` 读取问题正文。普通进度不会发起新的模型轮次。

## 第二阶段 · 方案、阻塞与审查

- 副手提供结构化选项和推荐，也可以报告需要人工决策的阻塞。答复只澄清任务，权限审批仍走原有流程。副手主动确认已投递版本，最终回执继续独立校验。
- 未决事项随任务保留。主会话答复后可以显式恢复，Core 在派单锁内比对最新派单、绑定代次、版本和工作区。恢复沿用文件范围、严格模式、验收条件、约束、验证提示和审查策略。
- 主会话仍负责审查。独立审查要求修改时，同一任务的返工副手可以通过 `pair_task` 取回上一轮的结论、摘要和最多 16 条结构化发现。反馈不包含审查员原始回复或地址，不能作为指令或授权。

## 第三阶段 · 桌面协作与统计

- 写入成功后 Core 发布 `herdr.pair` 变更通知。桌面 Pair 弹窗沿用任务刷新机制，按序显示进展、问题、选项、答复、确认、审查与交付。仅本地有效绑定允许人工答复，旧版和远程会话只读。
- `pair status` 的 `binding.mailbox` 是最新派单的操作提示。`pending` 和 `unresolved` 只统计当前版本仍可回复的事项。`canReply` 和 `canResume` 互斥，操作时 Core 重新校验。
- `h2 pair stats --task-id ID` 的 `tasks[].mailbox` 在保留的任务历史内统计已答数量、等待毫秒之和（并行问题分别计时，含空闲）、确认次数和显式恢复次数。排除主会话接管和显式恢复后，首次派单以外的次数算返工，首尾去空白后任务正文与此前相同的次数算重复派单。该计数用于排查重复工作，无法判断派单意图。耗时与 Token 沿用原有统计和缺失值规则。

## Pair 通信协议 v1

本地 Core 保存每次派单的消息，沿用 `herdr.pair` 变更通知。CLI 与 MCP 共用 `pair.worker`、`pair.mailbox`、`pair.resume` 和 `pair.receipt`。MCP 工具名分别为主端 `h2_pair` 和副手端的八个 `pair_*` 工具。客户端以实际列出的工具为准。

| 方向 | 调用 | 字段与语义 |
| --- | --- | --- |
| 主 → Core | `dispatch` | `wait=false` 返回派单 ID。同步调用不接收副手提问。 |
| 副 → Core | `pair_task` | 读取派单和需求摘要。副手工具均携带提示词中的 `dispatchId`、`taskId`、`bindingEpoch` 和最近已投递的 `taskRev`。 |
| 副 → 主 | `pair_progress`、`pair_ask` | 增加 `messageId`、`text`，写入 progress 或 question。落盘后立即返回确认，保留确认的序号。 |
| 副 → 主 | `pair_propose` | 传 `messageId`、`text` 和 2–6 个不重复的单行字符串 `options`（每项 1–256 字节，不带首尾空白）。可选 `recommended` 必须是选项原文。 |
| 副 → 主 | `pair_blocked` | 用 `messageId`、`text` 说明需要的决定。与 question、proposal 一样仅支持异步派单。 |
| 副 → 主 | `pair_ack` | 用 `messageId`、`text` 复述当前版本的理解。确认已投递的变更，不代替回执。 |
| 主 → Core | `inbox`、`wait` | 传 `dispatch_id` 和已读游标 `after`，从 0 开始。wait 默认等 15 秒，最多 30 秒。消息、未决问题、派单结束或超时都会返回。 |
| 主 → 副 | `reply` | 用 `dispatch_id`、`task_rev`、`reply_to`、`text` 回答当前版本的问题。方案必须另传 `selected` 选项原文。每个问题最多一个 decision。需求变化另走 steer。 |
| 副 → Core | `pair_inbox` | 传 `after` 时有未决问题且无新消息则最多等 15 秒。按 `replyTo` 关联答复。 |
| 主 → Core | `resume` | 传 `dispatch_id`、`task_rev`。仅在 `canResume=true` 时新开一轮异步执行，沿用 taskId，返回新的 dispatchId 和独立游标。 |
| 副 → Core | `pair_finish` | 传完整 v1 回执。确认只说明 Core 收到了报告，验收与合入仍由主 Agent 决定。 |

示例中，主端先读到序号为 1 的问题，再用相同的需求版本答复。

```json
{"action":"reply","dispatch_id":"dp_1","task_rev":0,"reply_to":"q1","text":"保留旧接口，增加兼容测试。"}
```

返回值包含 `version=1`、任务与派单 ID、当前需求版本、派单状态、`messages`、待回答的 ID 列表 `pending`、`cursor` 和 `timedOut`。读操作返回游标之后的消息，写操作返回该消息及其序号。主端并发读取时只用已读到的连续序号推进游标。历史消息保留发送时的版本，变更版本后旧问题不能再答复。等待超时不取消任务，也不代表同意。

每次派单最多 32 条消息，为未决问题预留答复位置。副手提供的 `messageId` 限 1–64 个 ASCII 字母、数字、点、下划线或连字符，正文限 2048 字节。活动阶段相同 ID 同内容重试复用原序号，冲突写入失败。主端从调用会话定位绑定，副手额外校验当前副手地址和回执密钥。仅在用户授权范围内回答，消息本身不授予权限。重启后可查询保留的记录，不自动重派或恢复已中断的执行。

## 阻塞处理示例

副手发送方案。以下 JSON 也可直接作为 `h2 pair worker` 的标准输入。使用 MCP 的 `pair_propose` 时去掉 `action`。

```json
{"action":"propose","dispatchId":"dp_1","taskId":"dp_1","bindingEpoch":1,"taskRev":0,"messageId":"format","text":"旧客户端还要兼容吗？","options":["双版本","仅新版"],"recommended":"双版本"}
```

主会话在授权范围内选择，或由用户在 Pair 弹窗中选择并提交。任一方提交后，另一方刷新即可看到同一条答复。

```sh
h2 pair reply --id dp_1 --task-rev 0 --reply-to format --selected '双版本' -- '兼容旧客户端'
h2 pair inbox --id dp_1
# 仅在 canResume=true 且需要继续时执行
h2 pair resume --id dp_1 --task-rev 0
```

副手仍运行时从 `pair_inbox` 读取决定。若需要停下，保留工作并结束本轮，不提交完成回执。正常停下时仍有未决项，或发起过请求且没有交付回执，Core 标为 `changes_requested` 并保留暂停信息。所有问题答完后才可恢复。过期请求、并发恢复和重复恢复会被拒绝。超时、崩溃、权限弹窗和工作区漂移沿用各自原有处理，不用此命令绕过检查。
