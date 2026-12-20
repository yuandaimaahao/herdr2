# Herdr2 2.1.0 CLI + Skill 通信协议与流程优化计划

## 1. 计划定位

2.1.0 的核心工作是重新设计 Agent 之间、Agent 与 Core 之间、用户界面与会话之间的通信协议和通信流程。

产品主路径统一为：

```text
CLI Agent
  └── Herdr2 Skill
        └── h2 CLI
              └── Herdr2 Core
                    ├── 持久消息和事件
                    ├── CLI Holder / PTY
                    ├── Pair
                    ├── Checkpoint
                    ├── Handoff
                    ├── Core AI
                    └── 远程控制与定时任务
```

2.1.0 是一次 breaking release。运行时只保留 CLI Agent、`h2` CLI 和 Skill。ACP 与 MCP 从产品和运行时中移除。

本计划重点描述通信协议、状态机、消息投递和恢复流程。视图、安装和 AI 能力都必须建立在同一套通信基础之上。

## 2. 已确认的产品决策

### 2.1 CLI 是唯一的 Agent 执行入口

Herdr2 只托管原生 CLI Agent。每个 Agent 只有一个会话，由一个 CLI 进程、一个终端地址、一个工作目录和一条持久事件记录组成。

### 2.2 Agent 能力统一走 CLI + Skill

Agent 通过 Skill 学习调用 `h2` CLI。Skill 负责说明流程、选择命令、解释字段和提醒约束。Core 负责状态转移、权限、投递、校验、恢复和交付。

Skill 不能成为安全边界。Core 不能信任自由文本中的完成声明，关键操作必须有结构化 CLI 回执。

### 2.3 ACP 和 MCP 完全移除

2.1.0 不提供 ACP Agent、ACP Adapter、ACP Registry、ACP 会话、MCP Server、MCP 自动注入或 MCP 配置入口。

需要删除的范围包括：

- `h2 mcp` 命令
- MCP 相关 Profile、启动参数和配置项
- ACP 内部的 MCP 连接
- Pair 的 MCP 工具
- MCP 相关测试、设置项、帮助文本和用户指南

用户自己维护的第三方 MCP 配置不由 Herdr2 自动删除。Herdr2 只处理自己生成的旧配置，并提供迁移提示。

### 2.4 同一个 CLI 会话提供两种视图

- **处理视图**。展示原生终端和完整 CLI TUI。
- **对话视图**。展示同一会话的结构化事件和消息流。

两种视图共享消息队列、状态、工作目录、工作树、快照和历史。视图切换不能创建第二个 Agent，也不能绕过 Core 发送输入。

### 2.5 Pair 只保留 CLI Worker

Pair 主 Agent 和副手都使用 CLI。副手通过 Skill 调用 `h2 pair` 命令提交进度、问题、阻塞和完成回执。

Pair 是一个带验收和交付的任务协议。它不依赖自由文本，也不依赖另一个 Agent 直接操作当前 Agent 的 PTY。

## 3. 通信架构

### 3.1 四层职责

#### 第一层是 Agent CLI 层

CLI Agent 负责思考、调用 Shell、修改工作区和输出结果。它通过 Skill 知道何时调用 `h2`。

#### 第二层是 `h2` 命令层

`h2` 是 Agent 和 Core 之间的稳定控制面。它负责参数校验、身份识别、JSON 输出、错误码和命令行兼容性。

#### 第三层是 Core 通信层

Core 负责持久消息、事件日志、收件箱、任务状态、权限、投递、重试、取消、恢复和审计。

#### 第四层是 CLI Holder / PTY 层

Holder 管理 CLI 进程、输入队列、终端输出和进程恢复。Core 通过 Holder 在安全边界把已确认的消息送入目标 CLI。

Agent 之间不直接共享 stdin、PTY、临时文件或未受控的网络端口。

### 3.2 Core 是唯一的事实来源

所有命令先由 Core 记录，再决定是否投递。所有结果先由 Core 接收，再生成对其他客户端可见的事件。

事件顺序不能依赖某个 UI 的读取速度。关闭窗口、断开 SSH 或切换视图都不能丢失已经接受的消息。

### 3.3 通信对象

协议至少需要定义以下对象。

#### Session

表示一个长期存在的 CLI 会话。

- `session_id`
- `terminal_id`
- `agent_kind`
- `cwd`
- `machine`
- `process_state`
- `last_seen_seq`
- `created_at`
- `updated_at`

#### Message

表示一次发送给 Agent 或 Core 的意图。

- `message_id`
- `session_id`
- `sender`
- `recipient`
- `kind`
- `body`
- `reply_to`
- `task_id`
- `turn_id`
- `idempotency_key`
- `created_at`
- `expires_at`

#### Event

表示已经发生并被 Core 接受的事实。

- `event_id`
- `session_id`
- `source`
- `kind`
- `seq`
- `message_id`
- `task_id`
- `turn_id`
- `payload`
- `created_at`

#### Task

表示一个需要跟踪、验证和交付的工作单元。Pair 使用 Task 管理副手工作。

- `task_id`
- `task_version`
- `owner`
- `worker`
- `objective`
- `acceptance`
- `constraints`
- `files`
- `verify`
- `status`
- `created_at`
- `updated_at`

#### Artifact

表示较大的上下文或结果，例如 Diff、日志、报告、截图和验证输出。

- `artifact_id`
- `kind`
- `path_or_ref`
- `sha256`
- `size`
- `owner`
- `created_at`
- `expires_at`

正文较长时使用 Artifact 引用，消息只携带摘要和引用。

## 4. 消息协议设计

### 4.1 消息 Envelope

建议所有 CLI 写操作都归一化为一个 Envelope。字段名称可以在实现阶段根据现有 RPC 风格调整，但语义必须保持稳定。

```json
{
  "message_id": "msg_123",
  "session_id": "t7",
  "sender": "t7",
  "recipient": "t8",
  "kind": "task.dispatch",
  "task_id": "task_123",
  "task_version": 0,
  "turn_id": null,
  "reply_to": null,
  "idempotency_key": "dispatch:task_123:v0",
  "body": {},
  "artifact_refs": [],
  "created_at": "...",
  "expires_at": null
}
```

### 4.2 Command 和 Event 分离

Command 表示请求，Event 表示已经接受的事实。两者不能共用一个含义模糊的状态字段。

常用 Command 包括：

- `message.send`
- `message.reply`
- `task.dispatch`
- `task.steer`
- `task.cancel`
- `task.interrupt`
- `task.ack`
- `task.finish`
- `task.merge`
- `task.rollback`
- `session.read`
- `session.wait`

常用 Event 包括：

- `message.accepted`
- `message.queued`
- `message.delivered`
- `message.rejected`
- `turn.started`
- `turn.progress`
- `turn.output`
- `turn.waiting_input`
- `task.blocked`
- `task.completed`
- `task.failed`
- `task.cancelled`
- `session.restarted`

### 4.3 回执分层

发送方不能只获得一个 `success`。通信至少分为以下阶段：

1. **accepted**。Core 已校验参数并持久化请求。
2. **queued**。请求进入目标会话的收件箱。
3. **delivered**。Holder 已将消息交给目标 CLI 的输入边界。
4. **started**。目标 CLI 已开始处理本轮输入。
5. **progress**。目标会话报告了可识别的进展。
6. **completed**。目标 CLI 完成本轮并提交结果。
7. **verified**。Core 或主 Agent 完成了要求的验证。
8. **merged**。候选已经合入目标工作区。

发送超时只代表当前客户端没有等到回执，不能自动推断请求失败。发送方应使用 `message_id` 或 `task_id` 查询最终状态。

### 4.4 投递语义

采用“至少一次投递，加幂等去重”的语义。

- Core 先持久化 Message，再尝试投递
- Holder 可能因为重启重复请求投递
- 目标会话使用 `message_id` 和 `idempotency_key` 去重
- 已完成的消息重复读取时返回原回执
- Core 不承诺端到端严格一次执行
- 破坏性命令必须由任务版本和人工验收进一步保护

### 4.5 顺序语义

每个 Session 维护单调递增的 `seq`。同一会话内的事件按 `seq` 排序。

跨会话消息不使用全局强顺序，依靠：

- `created_at`
- `reply_to`
- `task_id`
- `turn_id`
- 发送方和接收方的独立序列

当客户端发现序列缺口时，调用 `h2 read --after <seq>` 补读，不能用当前屏幕内容猜测遗漏事件。

### 4.6 取消和中断

取消必须区分三个阶段：

- 尚未投递。可以从收件箱删除或标记取消。
- 已投递但未开始。请求 Holder 在安全边界丢弃。
- 已开始执行。向 CLI 发送中断请求，并由 Core 记录中断结果。

取消操作本身也要有 `command_id`、回执和最终状态。重复取消返回已有结果，不生成第二次中断。

## 5. 通信流程

### 5.1 普通 Agent 消息

```text
发送方 CLI
  1. h2 send 生成 message_id 和幂等键
  2. Core 校验身份、目标和权限
  3. Core 持久化 message.accepted
  4. Core 写入目标收件箱并生成 message.queued
  5. Holder 在安全输入边界取出消息
  6. Core 生成 message.delivered
  7. 目标 CLI 开始新回合
  8. Core 记录 turn.started、turn.output 和最终回执
  9. 发送方用 h2 wait 或 h2 read 获取结果
```

消息发送不能依赖目标 Agent 正好处于空闲状态。目标忙碌时进入有序 Inbox，除非使用明确的 `steer` 或 `interrupt` 命令。

### 5.2 Pair 派单

```text
主 Agent
  1. h2 pair status --compact
  2. 创建 task.dispatch，包含目标、验收、约束和验证命令
  3. Core 固化 task_version=0
  4. Core 写入副手 Inbox
  5. 副手 CLI 收到任务并通过 Skill 读取 Pair 规则
  6. 副手发送 task.ack 或 task.blocked
  7. 副手执行工作并发送 task.progress
  8. 副手执行验证并发送 task.finish
  9. Core 检查身份、版本、工作区和回执
 10. 主 Agent 读取 Diff、验证和累计结果
 11. 主 Agent 执行 merge、reject、rework 或 takeover
```

派单和绑定分开。绑定不会自动派单，派单不会自动合入。

### 5.3 副手提问

```text
副手
  1. 生成 question 消息和 question_id
  2. Core 将任务切换为 waiting_reply
  3. 主 Agent 通过 h2 pair wait 或 UI 看到问题
  4. 主 Agent 发送 reply，必须引用 question_id
  5. Core 校验任务版本和回复目标
  6. 副手恢复原任务
```

问题回复不能改变任务目标。改变目标必须使用 `task.steer`，并生成新的任务版本。

### 5.4 任务变更

任务要求采用单调递增版本。

- `append` 在当前版本后增加要求
- `correct` 修改指定版本
- `replace` 替换指定版本
- 已经被替换的版本不能再次修改
- 副手完成时必须声明实现了哪个版本
- Core 发现副手落后时阻止自动合入

### 5.5 中断和恢复

```text
主 Agent 或用户
  1. 发送 task.interrupt 或 session.interrupt
  2. Core 记录请求并分配 command_id
  3. Holder 在安全边界向目标 CLI 发出中断
  4. CLI 返回 interrupted、continued 或 unknown
  5. Core 冻结本轮最终状态
  6. 用户通过 h2 read 查看中断前后的输出
  7. 继续执行时创建新的 turn_id
```

如果 CLI 没有可靠的中断回执，状态必须标记为 `unknown`，等待用户或下一次状态探测确认，不能直接标记为成功取消。

### 5.6 进程重启和恢复

```text
Core 重启或 CLI 退出
  1. Core 保留未完成的 Message、Task 和 Event
  2. 新进程使用相同 session_id 重新注册
  3. Holder 报告进程和工作目录状态
  4. Core 扫描未确认的投递
  5. 对每条消息按幂等键查询是否已执行
  6. 未执行消息重新入队
  7. 已执行消息补发最终回执
  8. 无法判断的消息进入 recovery_required
```

恢复流程不能重复执行可能有破坏性的命令。状态不确定时必须要求主 Agent 查看证据。

### 5.7 大上下文和附件

消息超过界限时，Core 先创建 Artifact，再发送引用。

发送方收到：

- 摘要
- Artifact ID
- 文件或 Diff 引用
- SHA-256
- 大小
- 读取权限和过期时间

接收方使用 `h2 read --artifact <id>` 获取内容。上下文引用必须与任务和工作区绑定，避免把另一会话的文件误传给 Agent。

## 6. `h2` CLI 契约

### 6.1 统一命令

通信相关的核心入口包括：

- `h2 ls`
- `h2 read`
- `h2 send`
- `h2 wait`
- `h2 handoff`
- `h2 checkpoint`
- `h2 pair`
- `h2 ai`

Pair 重点命令包括：

- `h2 pair status`
- `h2 pair bind`
- `h2 pair dispatch`
- `h2 pair wait`
- `h2 pair reply`
- `h2 pair steer`
- `h2 pair result`
- `h2 pair diff`
- `h2 pair merge`
- `h2 pair rollback`
- `h2 pair takeover`
- `h2 pair finish`

### 6.2 输出模式

每个读取和写入命令都应提供：

- 默认人类可读模式
- `--json` 完整机器模式
- `--compact` 有界摘要模式
- `--after` 增量读取
- `--id` 精确读取
- 稳定退出码
- 结构化错误类型

默认输出不能返回整个会话历史。状态查询只返回状态和下一步操作，完整内容通过 ID 或分段读取获得。

### 6.3 错误分类

建议统一错误类别：

- `invalid_params`
- `not_found`
- `permission_denied`
- `session_unavailable`
- `stale_version`
- `duplicate_request`
- `delivery_unknown`
- `task_blocked`
- `verification_failed`
- `merge_conflict`
- `recovery_required`

错误输出必须包含可读摘要、机器类别、相关 ID 和下一步建议。

## 7. Skill 的通信流程说明

### 7.1 `herdr2` Skill

负责：

- 识别当前 Session
- 查询 Agent 和终端状态
- 发送、读取和等待消息
- 读取 Artifact、Diff 和 Checkpoint
- 使用 `h2 ai` 请求润色、摘要和诊断

### 7.2 `pair` Skill

负责：

- 绑定前检查主会话、目录和分支
- 派单前写清目标、验收、范围和验证
- 只用任务 ID 查询状态
- 通过 `question_id` 回复问题
- 使用任务版本处理要求变化
- 完成后发送结构化回执
- 合入前检查候选、Diff 和验证结果

### 7.3 Skill 的版本和兼容

Skill 需要携带版本号和支持的 Core 能力范围。Core 发现 Skill 过旧时，返回更新提示和可继续使用的基础命令。

Skill 的说明不能替代 Core 校验。Core 必须拒绝缺失身份、过期版本、越界工作区和重复幂等键。

## 8. 对话视图和处理视图

### 8.1 事件投影

对话视图从 Core 事件流生成，不从某一次屏幕截图推断状态。

每个消息卡片应显示：

- `event_id` 和 `seq`
- 来源和目标
- 任务和回合
- 当前状态
- 发生时间
- 是否已读
- 是否可继续操作

### 8.2 处理视图

处理视图展示原生 CLI TUI，保留完整键盘、斜杠命令、选择、复制、粘贴和交互式输入。

### 8.3 输入一致性

两个视图使用同一个 Core 输入队列。停止、继续、中断、重试和发送都必须生成可追踪的 Command 和 Event。

如果对话视图解析失败，显示原始输出并提供跳转处理视图的入口。

## 9. Pair 优化

### 9.1 任务状态和进程状态分离

副手进程可以处于 idle，任务仍然可能等待验收。任务可以处于 ready_review，副手进程已经退出。

Pair UI 必须分别显示：

- Worker 进程状态
- 当前任务状态
- 最近事件
- 未读问题
- 验证状态
- 候选和工作区状态

### 9.2 验收流程

主 Agent 必须检查：

- 累计 Diff
- 本轮 Diff
- 副手回执
- 验证命令和结果
- 工作区和分支
- 文件范围
- 任务版本

通过后才允许合入。失败时支持返工、接管和回滚。

### 9.3 CLI 特有问题

实现阶段重点处理：

- CLI 登录、目录信任和权限弹窗
- 输入队列竞争
- 进程退出和自动恢复
- 输出无法结构化时的降级
- Worker 忘记回执
- 主会话关闭后的 Worker 生命周期
- 长任务休眠和重新唤醒
- 非 Git 和多仓库工作区

## 10. 安装、更新和设置

安装或更新 Herdr2 时自动检测常见 CLI，并同步：

- `herdr2` Skill
- `pair` Skill

设置页提供“安装或更新 Herdr2 Skills”按钮。更新只维护 Herdr2 自己安装的 Skill，不修改 Agent 的第三方配置、不写入 MCP 配置、不注入隐藏参数。

每个 Agent 显示：

- 已安装
- 可更新
- 未检测到
- 安装失败
- 需要重新打开会话

## 11. Core AI 规划

Core AI 使用经过授权和脱敏的通信上下文，辅助：

- 输入润色
- 上下文预测
- 长对话摘要
- 会话切换简报
- 错误和测试失败解释
- Pair 任务拆解和验收标准生成
- Handoff 摘要
- Diff 和快照诊断
- 提交说明
- 相关 Skill 推荐

AI 不直接批准权限、不直接合入候选、不直接删除文件、不直接改变任务状态。涉及写入、权限、回滚和合入时，AI 只生成可审查建议。

## 12. ACP 和 MCP 迁移

2.1.0 不继续运行新的 ACP 或 MCP 会话。

建议迁移行为如下：

1. 启动新版本时检测旧配置和旧会话
2. 旧 ACP 会话保留历史数据，标记为只读或归档
3. 旧会话提供导出或摘要能力
4. 旧 `inject_mcp` 等配置只给出一次迁移提示
5. Herdr2 自己生成的 MCP 配置允许用户确认后清理
6. `h2 mcp` 返回明确的移除错误
7. 新建、恢复和 Pair 全部走 CLI + Skill

用户自己维护的第三方 MCP 配置不由 Herdr2 自动删除。

## 13. 实施阶段

### 阶段 0  协议基线

- 固定 Session、Message、Event、Task 和 Artifact 的字段语义
- 固定 Command 与 Event 的区分
- 固定回执阶段、错误类别和退出码
- 固定幂等、顺序、取消和恢复语义
- 列出现有 CLI、Core、App、Pair 和 Skill 的调用链

### 阶段 1  Core 通信内核

- 持久化 Message 和 Event
- 实现收件箱、Outbox、增量读取和回执查询
- 实现幂等去重、序列缺口检测和恢复扫描
- 实现取消、中断、超时和 unknown 状态
- 完成 Artifact 引用和有界输出

### 阶段 2  `h2` CLI 契约

- 统一命令参数、JSON、精简输出和退出码
- 实现消息、等待、回复和按 ID 查询
- 实现 Pair 的派单、提问、版本、验收和交付命令
- 增加重复请求、过期版本、投递未知和恢复场景测试

### 阶段 3  CLI Holder 和会话恢复

- 明确输入边界和投递安全点
- 记录 CLI 进程和回合状态
- 实现进程重启后的 Session 注册和消息恢复
- 验证重复投递不会重复执行破坏性命令

### 阶段 4  Skill 和 Pair 流程

- 编写 `herdr2` 和 `pair` Skill
- 将通信状态机写入 Skill 操作流程
- 实现 CLI Worker 的结构化回执
- 完成 Pair 的提问、阻塞、验证、审查、回滚和接管

### 阶段 5  两种视图

- 从 Event 流生成对话视图
- 完善消息、任务、问题、回执和 Diff 卡片
- 保留原生处理视图
- 支持分屏、切换、未读和原始输出降级

### 阶段 6  Core AI 和迁移

- 接入通信上下文摘要、诊断、润色和 Pair 规划
- 迁移旧 ACP / MCP 配置和历史
- 更新文档、Skill、QA Catalog 和 ChangeLog
- 完成隔离环境和跨平台验证

## 14. 验收标准

### 14.1 通信协议

- 每个写入请求都有唯一 `message_id` 和幂等键
- 每个已接受请求都有可查询的最终状态
- 消息状态能区分 accepted、queued、delivered、started、completed 和 unknown
- 同一 Session 的 Event `seq` 单调递增
- 客户端能通过 `--after` 补读序列缺口
- 重复命令不会重复创建任务或执行破坏性操作
- 取消、中断、超时和恢复都有明确回执
- 大上下文通过 Artifact 引用传递

### 14.2 通信流程

- 普通消息能从 `h2 send` 进入目标 Inbox 并获得回执
- 忙碌目标不会丢消息或覆盖当前输入
- Pair 派单、提问、回复、版本变更和完成形成闭环
- Worker 退出或 Core 重启后未完成任务可以恢复
- 无法判断是否执行的命令进入 `recovery_required`
- 主 Agent 可以从消息 ID、任务 ID 和事件序号重建完整过程

### 14.3 产品能力

- 新建 Agent 只进入 CLI 会话
- 处理视图保留原生 CLI 体验
- 对话视图从同一 Event 流展示结构化历史
- 两种视图共享同一个输入队列
- Agent 只通过 Skill 和 `h2` CLI 使用 Herdr2 能力
- Pair 只使用 CLI Worker
- 新版本不提供 ACP 或 MCP 入口

### 14.4 工程能力

- Active code、CLI 帮助、设置和用户手册中不再提供 ACP 或 MCP 功能
- `h2 mcp` 不再作为有效命令
- Core、App、Skill、QA 和文档接口保持一致
- 关键命令有 JSON、精简输出和错误路径测试
- 不修改用户正在运行的真实会话进行验证

## 15. 风险和处理

| 风险 | 处理方式 |
| --- | --- |
| CLI 输出无法可靠结构化 | 保留原始终端，事件解析失败时允许视图降级 |
| Skill 被 Agent 忽略 | Core 校验身份、版本、回执、任务和工作区 |
| 消息重复投递 | 幂等键、Message 去重和任务版本校验 |
| 事件顺序错乱 | Session 序列、缺口检测和增量补读 |
| CLI 权限弹窗阻塞 Worker | 展示 Worker 终端和待处理状态，保留恢复操作 |
| 中断结果未知 | 使用 unknown 和 recovery_required，禁止自动推断成功 |
| 上下文过长 | 摘要、Artifact、Diff 引用和按 ID 读取 |
| 进程重启导致重复执行 | Outbox、幂等查询和恢复扫描 |
| 旧 ACP 会话无法继续 | 保留历史、只读归档和导出能力 |
| 用户配置被破坏 | 只维护 Herdr2 自己的 Skill 和配置，写入前校验并可回滚 |
| Core AI 误判状态 | AI 只提供建议，状态和权限由确定性规则决定 |

## 16. 实现前需要最终确认的事项

1. 首批正式支持的 CLI 清单和最低版本
2. 旧 ACP 会话采用只读、归档还是完整导出
3. CLI 输出适配器的优先级和统一事件字段
4. CLI Worker 的默认权限和沙盒策略
5. Pair Worker 回执命令的最终名称和 JSON Schema
6. `h2` CLI 稳定退出码和错误类别清单
7. 消息和 Artifact 的保留、清理和过期策略
8. 对话视图默认打开方式

## 17. 完成定义

当用户从 Herdr2 打开一个原生 CLI Agent，并通过已安装的 Skill 调用 `h2` 完成消息、Pair、快照和 AI 辅助流程时，所有通信都经过 Core 的持久协议和状态机。通信具备可追踪回执、幂等、顺序、取消、恢复和审计能力。

整个链路不需要 ACP、不需要 MCP、不需要额外协议配置。处理视图提供原生 CLI 体验，对话视图提供同一通信事件流的结构化管理，Core 负责可靠的状态、权限、恢复和交付。
