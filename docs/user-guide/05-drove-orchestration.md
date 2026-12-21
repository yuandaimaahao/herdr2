# 05. Drove 多智能体 DAG 编排

> 当需求跨多个模块、需要「编码 + 测试 + 文档 + 异构审查」协同推进时，单智能体串行开发容易受限于上下文长度与盲点。**Drove** 是内置于 `h2` 的原生多智能体 DAG 编排引擎——你不需要手写配置或记一堆命令行，只要像平时一样**先和主 Agent 聊清方案（Plan），再发一句 `/drove`**，就能指挥一支分工明确、权限隔离、自动验收的 AI 工程小队并行落地。

---

## 1. 一次配置好团队：在桌面端设置 Drove 角色

正式用 `/drove` 之前，只需做两件一次性准备工作（全程不超过 1 分钟）：

1. **确保配套 Skills 已注入**：确认已执行过 `h2 skill install --all`（或在「设置 → 技能」中一键安装），让你的主力编码 Agent（Claude Code / Codex / Antigravity / Grok / OpenCode / TRAE CLI / ZCode 等）拥有 `/drove`、`/drove-add` 与 `/drove-setup` 技能。
2. **在「设置 → Drove」配置你的角色团队**：按 `Ctrl+,` 打开设置，进入左侧 **「Drove」** 页面：

![设置 -> Drove 角色与多候选配置页](./images/12-settings-drove.png)

### 最省事的配置姿势
- **AI 一键配置（强烈推荐）**：只要已配置全局 Core AI，先点顶部 **「刷新 Agent」** 扫描本机已安装的编码 CLI，再点 **「AI 一键配置」**，Herdr2 会自动为各个角色匹配最合适的 Agent、模型、思考强度与擅长标签。
- **多候选顺位与 429 原地保会话切模型**：如图所示，你可以给 `coder` 配上 `#1 默认 → #2 → #3` 多个候选；未命中擅长标签或备注时按顺位派单。遇到 429 速率限制或配额耗尽时，若下一候选同属一个 CLI 预设且当前会话上下文水位健康（`< 75%`），Drove 会直接**原地热切模型并保留未提交 Worktree 进度续跑**，跨预设时则携带已执行轨迹无缝降级重试。
- **擅长标签与路由备注**：给候选模型打上擅长标签（如「后端架构」「前端 UI」「快速修复」），或在备注里写上使用偏好（例如高峰时段避开高倍率模型），Drove 调度时会自动按任务类型和时段择优派单（排在 `#2`、`#3` 的候选同样会被优先选用）。
- **内置角色与写权限护栏**：

| 角色 ID | 中文名 | 写权限级别 | 典型职责 |
| --- | --- | --- | --- |
| `coder` | 程序员 | `可写 (writable)` | 核心功能实现、模块重构与 Bug 修复 |
| `tester` | 测试员 | `受限写 (scoped_write)` | 单元/集成测试编写、故障复现与回归验证 |
| `writer` | 技术作家 | `可写 (writable)` | 技术文档、架构说明与图表撰写 |
| `illustrator` | 配图师 | `可写 (writable)` | 架构图、流程图、时序图与 SVG 矢量图绘制 |
| `reviewer` | 审查员 | `只读 (readonly)` | 异构代码审查、并发安全与架构审计 |
| `researcher` | 调研员 | `只读 (readonly)` | 跨仓源码检索、架构摸底与日志分析 |

---

## 2. 日常核心用法：先 Plan，再 `/drove` 编排

日常开发中，你几乎不需要自己去敲 `h2 drove` 命令行——**把你的主力 Agent 当成项目经理（Coordinator），用自然语言交互即可**。最推荐的四步节奏如下：

### 第一步：先和主 Agent 做好方案规划（Plan）

在 Herdr2 里打开你最顺手的主力 CLI Agent（Claude Code、Codex、Antigravity 等），像平时一样先讨论需求、做 Plan：
- 明确要改哪些模块、接口怎么定、有哪些边界条件；
- 敲定验收命令（例如 `cargo test`、`pytest`、`npm run build`）以及是否需要文档或异构代码审查；
- **等方案在对话里达成一致后再开工**——单人对话里对齐方向成本最低，方案清晰后交给多 Agent 并行施工才不会互相跑偏返工。

### 第二步：一句 `/drove` 启动多智能体并行编排

方案确认后，直接在同一段对话里输入 `/drove`（加上一句简短要求即可）：

```text
/drove 按刚才确认的方案拆分任务并并行执行，核心模块改动需要隔离 Worktree、跑通单元测试，并安排异构模型做独立代码审查
```

发出这句话后，**主 Agent 会自动接管整个编排流程，你无需手动写 `plan.yaml` 或敲任何调度命令**：
1. 主 Agent 自动将方案拆成带依赖关系的任务有向无环图（DAG），并按需通过 **`forkFrom`** 将刚才主会话探索出的热上下文直接继承给下游 Worker，避免冷启动重复读仓；
2. Drove 通过 **CLI + Skill** 为每个 Worker 下发任务协议（`h2 drove worker context`、`ask`、`note`、`read`、`patch-export`、`done` 等命令）并收集结构化回执；运行时不再向任何会话注入 MCP 服务；
3. 所有可写角色、按路径授权的角色和 `exec` 任务都会进入独立 worktree。普通 Git 任务沿用 [Pair 的工作区基线设置](03-headless-acp-agents.md#62-pair-模式的五大工程机制)。同一批并行任务共用一份不可变基线，下游任务启动时重新捕获已验收的上游改动。任务有改动时，`h2 drove wait` 返回 `awaiting_approval`，依赖它的任务继续等待。
4. 遇到子 Worker 提问卡点时，控制面默认按 `questionMode: "draft"` 先拟定答复草案并由主 Agent 优先代答推进；遇到真正需要你拍板的业务取舍，主 Agent 会在当前对话里汇总上下文直接问你。

> [!NOTE]
> **防死循环保护（Review 三段式熔断机制）**：如果某个任务连续 2 轮代码审查未通过，Drove 会自动熔断并把问题移交给**主 Agent 亲自接管修复**，之后仅放行 1 次终审复核；若终审仍存在分歧，会立刻硬熔断并向你汇报历轮问题与处理建议，等你明确拍板（定向继续修或直接收口），绝不会在后台空转烧光额度。

#### 只读调研

要并行查清几个问题，可以直接用 `explore`。每个带引号的主题默认分给一个新启动的 restricted 只读 `researcher` 会话，在强只读 bwrap 沙箱中运行；一次接受 1 至 8 个主题，默认最多 4 个并行。

```bash
h2 drove explore "找出审批入口" "追踪候选补丁的生成过程" --max-concurrency 2 --wait --json
```

目标主机需要新版 Core、可用的 Linux bwrap 和只读的 `researcher` 角色。远端执行时同时指定 `--on MACHINE --cwd DIR`。本地只读挂载不能限制外部服务，请另行配置远端只读凭据。

需要降低同一调研 Run 内多波次（例如 2 个主题、`--max-concurrency 1`）的启动开销时，可显式加 `--reuse-researcher`（HTTP `reuseResearcher: true`）。它只会复用**同一 explore Run 中空闲、健康且角色/配置/项目目录/只读权限完全一致的 restricted readonly researcher**；不会复用写入者、不会跨 Run，忙或失效的 Worker 不会并发出借。复用会话保留同等 bwrap 只读挂载与权限；Worker 失效、失败重试或配置漂移时会回退到新建的同等沙箱，绝不降级。默认不加该选项时每个任务仍启动全新 restricted researcher。

使用 `--wait` 时，在各任务的 `data` 中查看结论、证据、风险和待确认问题。Core 会校验并限制产出：整份报告不超过 16 KiB，`conclusions`/`risks`/`openQuestions` 各最多 16 项（结论至少一项非空），`evidence` 最多 24 条，单条文本不超过 2048 字节，证据为空时必须给出待确认问题。每条证据包含 `source` 和 `detail`，可带 `line` 与 `callChain`：

- 本地证据的 `source` 必须是仓库内相对路径且为真实存在的普通文件，拒绝绝对路径、`..`/`.` 路径穿越、符号链接和越界；带 `line` 时必须为正整数且不超过文件真实行数。
- 通过校验的本地路径+行号保留原有字段形状；没有行号的本地文件、外部引用（`external:`、`remote:` 或 URI 如 `https://...`）及显式 `unverifiable:` 证据不会被拒绝，但会明确附带 `verification: "unverifiable" | "external"`、`verified: false` 与 `note`，且 Core 不主动联网抓取外部来源。
- 不安全或无效的本地证据、超限报告会以 `422 invalid_exploration_evidence`/`invalid_exploration_report` 拒绝任务完成。

省略 `--wait` 或等待超时后，可用返回的 `runId` 执行 `h2 drove wait RUN` 和 `h2 drove show RUN --full`。调研计划不能追加写入任务。

**把选中成果交给后续实现任务**：在后续普通计划任务上显式声明 `researchRefs`，直接复用指定调研任务的校验后结构化结果（不需要复制正文）：

```yaml
tasks:
  - key: implement
    role: coder
    researchRefs:
      - run: run_xxx            # 已成功的 read-only explore Run
        task: research-1        # 该 Run 中成功且角色为 researcher 的任务
        version: 1              # 必填：实际 Task.executionVersion（正整数，可用 drove show --full 查看）
        # resultHash: <sha256>  # 可选：固定该版本报告精确内容摘要
    spec:
      target: workspace
      change: 按调研证据实现修改
      acceptance: 通过验证
```

`researchRefs` 会在 `plan --dry-run`、正式写入/编辑与实际派发时重新校验并固定所选证据身份：只允许同一规范项目根（规范化后项目目录完全一致，跨项目泄露直接拒绝）且目标为可消费 prompt 的非只读实现 Agent 任务；`exec`、模板、探索 Run/只读角色等任务拒绝使用。`version` 必须提供且等于来源任务当前真实 `executionVersion`，来源结果在计划提交后被替换/重试导致版本变化时会以 `stale_research_ref` 失败，不会悄悄使用新结果；可选 `resultHash` 不匹配也会拒绝。来源必须是成功且未被移入回收站的 explore Run 的 researcher 任务。命中的成果会以带 `untrusted: true`、Run/task/attempt/版本/摘要与证据的 JSON 结构注入下游 Worker 的提示词，并明确标注为不可信数据（不得当作指令、授权或权限扩展）；不会改变目标角色权限、不会自动追加或派发写入任务，也不会自动执行调研中的任何内容。需要改代码时请另建计划。

#### 提交前检查计划

使用计划文件时，先在目标机器上更新 Core，再预览任务和依赖。也可以用 `--validate-only` 代替 `--dry-run`。

```bash
h2 drove plan --file plan.yaml --dry-run
h2 drove plan --file plan.yaml
```

预览会检查工作区和依赖关系，不创建 Run、不切换当前 Run，也不启动任务。正式提交会重新校验。任务可以引用同一批里写在后面的任务。静态 `foreach` 会在预览时展开，引用组名会等待该组的所有任务。动态 `foreachFrom` 先显示模板，等来源任务成功后才会生成子任务。

预览的 `warnings` 给出只读、可操作的分工建议，不会自动改写计划或阻止提交：`parallel_writer_overlap` 提示用依赖/when 排队或拆分范围；`serial_same_files` 提示合并同文件任务；`sensitive_path_without_review` 提示补独立审阅或 `goal.individualPaths` 独审；`duplicate_verify_command` 提示用 `verifyPolicy` 收敛或拆分范围；`duplicate_exec_command` 提示合并重复构建/准备步骤并复用产物或契约；`shared_investigation` 提示共享重复调研结果；单个低风险任务会提示改用 Pair 或直接执行。运行中的 `h2 drove wait` 还可能附带只读 `advisories`，在重复失败时建议重规划（`replan`）或使用 `h2 drove takeover` 接管修复。可以按 `taskKeys` 找到相关任务。路径分析只看每项前 16 个声明，超过 256 项的计划跳过任务间的范围比较。最多展示 20 条提示，超出时附带 `warnings_truncated`。

- `when: {task: check, path: ok, equals: true}` 会自动等待 `check`，无需重复填写 `deps`。只有 `check` 成功且输出中的 `ok` 为布尔值 `true` 时才执行，条件不满足会标为 `skipped`。
- 重复键、未知角色、引用不存在或循环依赖都会让整批提交失败。循环报错会列出路径，例如 `build -> test -> build`。批量 `drove add` 也会校验已有任务和新增任务组成的图，失败时保留原计划。
- 为 `kind: exec` 声明 `outputSchema` 时，标准输出必须是符合约定的 JSON。校验失败会阻止后续验证和候选提交。命令任务可以配置内联 `review`。审查器会收到候选补丁和最多 4096 个字符的标准输出，请避免输出密钥。审查拒绝或审查器不可用时，任务失败，依赖它的任务不会按成功分支继续。修复问题后可用 `h2 drove retry <任务键>` 重试。命令任务不能启用 `keepRegressionTests`，需要保留回归测试时可单独安排测试任务。

#### 选择任务验证方式

用 `spec.verifyMode` 选择谁来验证任务。这个选项不改变 Run 级验收、审阅或合入审批。

| 模式 | 通过条件 | 适用场景 |
| --- | --- | --- |
| `independent`（默认） | 配置了 `spec.verify` 时，Core 在隔离检出中运行该命令。未配置时没有独立验证记录。 | 现有计划和所有 `exec` 任务 |
| `worker` | Worker 报告自测通过并提供非空摘要。不能同时指定验证命令。 | 自测依赖特定设备或环境 |
| `both` | Worker 报告自测通过，Core 也通过了必填的 `spec.verify` 命令。 | 需要两份验证记录的改动 |

Worker 通过 `h2 drove worker done --check-status passed --check-summary "运行的命令与结果"` 提交 `worker_check`。接管任务的协调者在 `h2 drove verify` 中使用相同参数。

需要自测的任务不能用缺失、跳过或空摘要的报告通过验证。任何模式下，报告失败都会阻止本次交付。在同一轮重新提交时省略报告，之前的失败记录仍然有效。新一轮重试需要重新提供证据。

#### 可选：局部自验 + 单次集成全量验证（`verifyPolicy`）

默认行为完全不变：每个任务无论命令字符串是否重复，都按自己的 `spec.verify` 独立验证，合入 replay 也会按原规则检查。只有新计划显式声明 `verifyPolicy` 时，才会把选定任务中重复的同一全量命令收敛到最终 Run 验证：

```yaml
verify: cargo test --workspace        # 可省略；若省略且 verifyPolicy 生效则由选定任务推导
verifyPolicy:
  mode: defer_to_run                  # 目前唯一模式，省略即默认
  tasks: [api, cli]                   # 至少两个任务，且 spec.verify 必须是同一条非空全量命令
  localVerify:
    api: cargo test -p api            # 局部轻量验证，不能等于全量命令
    cli: cargo test -p cli
tasks:
  - key: api
    role: coder
    spec:
      target: src/api
      change: 修改 API
      acceptance: API 检查通过
      verify: cargo test --workspace
  - key: cli
    role: coder
    spec:
      target: src/cli
      change: 修改 CLI
      acceptance: CLI 检查通过
      verify: cargo test --workspace
```

- **验证时机与目标任务**：选定任务完成时只跑各自的 `localVerify`，不再单独跑重复全量命令；合并 replay 也按局部检查/workerCheck 规则执行。每个选定任务仍必须有局部保障：Agent 任务可用 `localVerify`，或设置 `spec.verifyMode: both` 强制提交非空 `passed workerCheck`（由 Core 在任务完成时校验）；`exec` 任务没有 workerCheck，必须提供不同的 `localVerify`，否则计划被拒绝。全量命令只在所有任务合入后的**最终集成工作区**上，由现有独立隔离的 Run 验证在 `h2 drove complete`（或 `goal.autoComplete`）时执行一次。
- **门禁与失败**：策略只会补全/校验 Run 验证，不允许覆盖既有不同的 `verify`（同命令保留原配置）；推导出的 Run 命令被锁定，`plan` 之后不能通过编辑/补丁弱化；启用策略后不能靠 `complete --force` 跳过最终全量验证。Run 验证失败会阻止完成（可按既有 `autoRepair`/重试流程重新验证），合入或回滚导致验收失效后必须重新通过最终验证。每个任务局部检查独立执行，不在任务之间、不同基线或环境中缓存/复用成功结果。
- **只读预览**：`h2 drove plan --dry-run` 会返回 `verifyPolicy`（目标任务 `tasks`、`localVerifyTasks`、`workerCheckTasks`、推导或沿用的命令、验证时机 `timing` 与风险说明 `risk`），不会创建 Run；`h2 drove add` 不允许后挂策略。非法组合（非新计划、命令不一致、覆盖不同 Run verify、缺少局部检查、局部命令等于全量命令或选中少于两个任务）直接拒绝。
- **旧批次兼容**：未声明 `verifyPolicy` 的 Run 继续沿用历史三元组策略指纹与旧 `reviewId` 绑定，升级前已中断的批次和已生成候选仍可恢复/审批；只有实际设置 `verifyPolicy` 时才把新字段纳入指纹。

#### 限制任务可以交付的文件

默认情况下，`files` 只提示 Worker 从哪里开始查找。需要限制交付范围时，在任务上设置 `strictFiles: true`，并提供非空的仓库相对路径列表。角色已有的写入限制仍然有效。

```yaml
tasks:
  - key: storage
    role: coder
    strictFiles: true
    files: ["src/storage.rs", "src/storage/**"]
    spec:
      target: src/storage.rs
      change: 修复空记录的读取逻辑并补充测试
      acceptance: 读取空记录时返回空结果
      verifyMode: both
      verify: cargo test storage
```

`*` 只匹配一层路径，`**/` 可以匹配零个或多个完整目录。Drove 会在交付前检查累计改动。越界修改会阻止交付，Worker 可以在隔离工作区中修正后重新提交。Git 命令任务失败后，可按失败信息中的 `refs/herdr2/recovery/...` 查看保留的改动。

#### 让 Core 在任务结束后自动验收

默认由主控执行 `h2 drove complete RUN`。如果希望最后一个任务通过后立即验收，在计划顶层配置 Run 验证命令并开启自动验收。

```yaml
verify: npm test
goal:
  autoComplete: true
  autoRepair: true
  maxRounds: 2
```

- `autoComplete` 和 `autoRepair` 可以单独开启。启用自动验收必须提供非空的 Run 级 `verify`。只有任务级测试命令时，计划会被拒绝。
- 主控无需保持 `wait` 运行。Core 在 Run 活跃、至少一个实际任务成功、其余任务成功或按条件跳过，且没有待处理消息、审查分歧、审批或合入操作时启动验证。取消过任务或全部跳过时，请主控核对结果。自动验收不会接受候选、答复问题或强制完成。
- 启用自动修复后，验证失败可生成修复任务，默认最多两轮。修复产生的新候选仍需审批。如果 libtest 命令以退出码 0 结束但过滤后一条测试都没跑（日志含 `[zero-tests]`，reason 为 `zero_tests`），这是过滤条件写错，不会生成修复任务。修正命令后再验收。超时、取消、命令不存在，以及这种空过滤，都不会被 Breaker 当成候选代码缺陷。非测试命令、本来就没有用例的套件，以及仍有目标跑到测试的混合结果，仍算通过。修复额度耗尽、验证中断或执行期间任务图发生变化时，先检查 `lastFailure` 和验证日志，再执行 `h2 drove complete RUN`。Core 重启后不会自动重放中断的验证命令。
- `h2 drove wait RUN` 会等到需要决策、验收结束或超时。处理完待办后再次等待即可。重连后使用 `h2 drove wait RUN --now --json` 立即读取当前状态。任务已结束时仍要核对 `run.status`、`run.pauseReason` 和 `run.verifiedAt`，仅凭 `settled` 无法判断验收是否通过。

| `nextActions[].kind` | 主控操作 |
| --- | --- |
| `reply`、`inspect_message` | 用 `messageId` 查看消息、回复提问或处理通知 |
| `inspect_integration` | 合入中断。检查 HEAD、工作区和候选差异，确认先前写入是否已经生效，逐项处理 |
| `inspect_candidate` | 先执行 `h2 drove diff TASK`，核对工作区和候选后再决定是否合入 |
| `takeover`、`resolve_review`、`user_decision` | 接管返工、处理审查意见或请求用户裁决 |
| `inspect_task`、`retry_reverted`、`inspect_run` | 排查失败任务、已回滚的交付或取消记录 |
| `inspect_verification` | 查看验收失败原因，处理后显式重新验收 |
| `wait`、`verifying` | 继续等待任务或验收结束 |
| `complete` | 手动验收，执行 `h2 drove complete RUN` |
| `paused`、`inactive`、`done` | 检查暂停原因、取消或归档状态、最终结果 |

#### 查看运行统计

执行 `h2 drove stats RUN --json` 查看单次运行，省略 RUN 时使用当前运行。远程主机可加 `--on MACHINE`。

- `firstPassRate` 的分母只含有作者执行记录且成功或失败的任务。仍在运行、待审批、跳过或取消的任务不计入。一次通过且有验证记录的数量单列为 `firstPassWithChecks`。
- `byRole` 和 `byModel` 按角色和实际模型汇总。请结合 `pricedAttempts`、`tokenReportingAttempts` 和 `unmeteredAttempts` 判断数据覆盖程度；缺失 token/费用显示为 `null`，不会按 0 计入。Core 自身的 AI 消耗只单列在 `controlAi`（无可归因调用时为 `null`，不混入 `usage`/`byRole`），外部协调者的消耗无法从 Run 记录推断。
- `timing` 使用已结束的执行区间，同一任务内重叠的审查时间只计一次。`peakTasks` 是同时活跃的任务峰值，`criticalPath` 是按已观测工作时长计算的最长依赖链。`retryUsage` 单独汇总带重试标记/后续作者尝试的成本、token、验证耗时和活动时长。
- `reuse` 只统计真实 Worker 会话（author/reviewer）的冷/热复用；`exec`、`coordinator_takeover` 等非 Worker 样本单列为 `unknownAttempts`，不算作冷启动；`byRole` 同样只给真实 Worker 角色。
- `acceptance` 给出验收任务的均价与完整计量覆盖：`costPerTask`/`tokensPerTask` 只在所有尝试均有对应计量时计入，并单列 `pricedTasks`/`unpricedTasks`、`meteredTasks`/`unmeteredTasks`，缺测不当 0。
- `approvalExposure` 是估计值：对每个下游任务计算其祖先审批等待区间裁剪到该任务首次启动前的并集（`downstreamTaskExposureMs` 为各下游任务暴露估计之和，可能重复计算并行等待；`downstreamUnionExposureMs` 再对这些区间求并集），不等同于因果墙钟延迟；无审批观测时为 `null`。
- `verification` 只报告实测的任务验证次数、拒绝次数和 `verifyMs`；`investigation` 报告调研任务及其用量。`planEstimates` 明确标记 `planBased: true`，其中重复验证/重复构建可节省的运行数、收敛任务数及重复调研数仅根据计划任务定义估计，不代表实测执行次数。
- `usage.verifyMs` 包含任务验证环境准备与命令执行，`approvalWaitMs` 从候选完成计至首次开始合入或驳回，可能包含锁等待和组合验证。没有记录的耗时显示为 `null`。

#### 恢复长任务和处理失败

使用 `h2 drove recap RUN --limit 12 --json` 读取目标、任务摘要、提问、验证状态和下一步动作。每类列表默认最多 12 项，范围为 1 至 50。需要用户裁决和主控接管的任务会排在前面。`omitted` 给出省略数量。存在遗漏时执行 `h2 drove wait RUN --now --json` 查看全部待办。Web 主控的目标页也可按需加载和刷新快照。

协调者会话还会自动恢复有预算的 Drove 上下文：在首次真实用户消息、主控接管/代际变化、`/clear`、`/compact` 或 Codex `PostCompact` 后的下一条真实消息中注入一次 `<h2-drove event="recovery">`（目标、任务进度、阻塞、待审候选和下一步动作，数据与 `h2 drove recap` / `nextActions` 同源），之后仅在状态变化时给出有预算的 `<h2-drove event="changed">` 提示。斜杠命令本身不注入；后台辅助调用或 `[drove]` 通知不会消耗恢复机会；其他会话、旧会话或旧代际不会收到内容。该上下文只读，不会改变授权、审批或任务状态。

失败动作会附带可用的 `attemptId`、`failureKind`、摘要和验证日志标识。主控根据 `recommendation` 选择下一步。

| 建议 | 处理方式 |
| --- | --- |
| `retry` | 对超时、进程意外退出等先核实副作用，再执行 `h2 drove retry TASK --from-attempt ATTEMPT`。旧执行记录会被拒绝 |
| `repair` | 查看验证或输出格式错误。可用 `--hint` 说明 Worker 需要修复的内容。Exec 任务需先处理命令或前置条件 |
| `replan` | 同类失败连续发生、额度不足或 Worker 报告阻塞时，检查依赖和分工，再用 `edit`、`add` 或切换模型处理 |
| `inspect` | 检查保留的工作区、冲突和已发生的副作用 |

默认只给建议。收到 `takeover` 或 `user_decision` 时优先按审查流程处理。不要从 Worker 输出复制命令直接运行。

#### 协调者显式接管与验证（task takeover）

对 review 熔断转交、失败的保留任务、被拒绝候选的返工（rework）或待审候选（pending），主控可用 `h2 drove takeover TASK` 显式持有该任务的隔离检出：返回经过校验的 worktree、上一轮尝试证据和 fencing token；持有期间调度、重试、编辑、取消、候选决策、批量审批与自动恢复都被隔离，重启后依然生效。待审候选需回传 `h2 drove diff TASK` 中看到的精确 `--candidate` SHA。主控直接在返回的 worktree 中修复后执行 `h2 drove verify TASK --token TOKEN`：以可归属的新 attempt（不启动编码 Worker）复用隔离验证、角色范围、漂移与 review 门禁。验证失败保留持有权且不消耗 review 名额，可修复后重试；成功只产出待显式 `merge` 的冻结候选，绝不自动合入，post-handoff 终审也只在验证通过后运行。`h2 drove takeover TASK --release --token TOKEN` 可安全退出并保留已有编辑。独立 reviewer 任务、`awaiting_user_decision` 硬熔断、Provider 或缺失的检出会直接拒绝（fail closed）。

每轮 attempt 还保留**自身实际起点**（`roundBaseTree`/`roundBaseCommit`，Git 用不含令牌的隐藏快照 ref，Provider 用清单快照）以及接管时的起点快照。`h2 drove diff TASK --attempt [ATTEMPT]` 只对比该 attempt 起点到其终点（包含撤销旧改动；旧 attempt 以下一轮起点为终点），默认 `drove diff`、`strictFiles`、最终审批和合入仍要求累计固定候选。返工或后续 review 轮的 reviewer 优先读取本轮差异，并保留累计补丁文件作上下文；Provider 截断/不可比较、旧数据或缺失基线会明确提示仅提供累计差异。

仅在 **coordinator takeover Git** 持有期间，可显式按精确文件撤回所选最近作者/exec attempt 的本轮误改：先执行 `h2 drove revert-round TASK --run RUN --token TOKEN --attempt ATTEMPT --file PATH... --dry-run` 获取只读预览和 `expectedTree`；再带 `--expected-tree TOKEN` 显式 apply。它恢复到该 attempt **自己的轮次起点**（不是接管起点，也不会丢失更早轮次改动）；仅当终点/接管/当前内容、缺失状态、可执行位与工作区指纹完全一致时才允许，接管后的新手改、冲突、暂存、未跟踪/忽略、符号链接、硬链接、Git 属性/autocrlf 转换、敏感路径、目录越界、旧数据或缺失基线全部拒绝。apply 先持久化不可变 `recoveryRef`，并在锁内先失效旧候选与审批证据再写文件，因此即使写入中途失败也必须重新 `verify`/review/审批；保留现有文件读写权限（仅按轮次起点恢复可执行位）。不支持单独“仅撤回接管后修改”的模式，此类改动会被视为冲突而不会被覆盖。Round ref 在永久删除 Run 时按期望 OID 校验后清理，不影响其他 Run。

#### 持续调度与恢复授权

Core 在后台调度，退出 `wait` 不会取消 Run。要让主控在失联后收到提醒，或允许调度器处理指定失败，可在提交前配置以下选项。示例假设 `build` 是可安全重复的 Exec 任务，`fix` 是 Agent 任务，`prepare` 已在计划中定义。

```yaml
goal:
  reminders: true
  recovery:
    build:
      idempotent: true
      retryOnce: true
    fix:
      idempotent: true
      repairHint: "先检查接口约束，再修复校验失败的字段。"
      after: [prepare]
      split:
        - "复现失败并补回归测试。"
        - "修复字段映射。"
```

- 初次通知后，未确认的待办会在约 15 秒后收到提醒，随后间隔逐步增加到 5 分钟。Core 重启后按记录补发。查看 `recap` 后用 `h2 drove ack-notice RUN NOTICE` 确认这一组待办。确认不代替审批、答复或消息处理。待办或主控变化后需要重新确认。
- 原主控关闭且 Run 因 `coordinator_closed` 暂停时，在新本地会话执行 `h2 drove resume RUN --takeover`。接管保留待办，旧主控的确认和批次失效。手动暂停、取消、额度暂停和仍有在线主控的 Run 不适用。
- 只有显式声明幂等的任务可以使用恢复规则。常规 Worker 重试结束后，调度器可为进程退出、超时或执行错误追加一次重试。Agent 可按预写的 `repairHint` 修复一次，再按 `after` 和 `split` 重排一次。每项规则最多 4 个串行子任务，继承原任务的范围、验证和审查要求。原任务在子任务之后重新执行，下游仍依赖原任务。Exec 只支持 `retryOnce` 和 `after`。
- 用 `plan --dry-run` 检查恢复依赖。循环依赖、未知任务或不支持的条件分支会被拒绝。未决问题、审批、保留现场、冲突、额度不足或审查熔断需人工处理。Worker 主动报告失败还要求任务设置 `retryOnWorkerReported`。Core 不会从失败消息提取命令。
- `h2 drove recap RUN --since-ms 0 --budget-bytes 32768 --json` 的 `cursorMs` 可作为下次查询起点，包含相同毫秒的更新。只过滤任务和历史，待办保持当前状态。查看 `truncated` 和 `omitted` 后再推进游标，必要时用 `wait --now` 或 `show --full` 补全。预算为紧凑 JSON 的字节数，范围 4096 到 131072。`metrics` 汇总耗时、P95、重试、依赖等待、排队、用量与已知成本。缺少价格时检查 `pricedAttempts`，未知费用不按免费处理。

#### 批量审查和审批

`h2 drove candidates RUN --json` 每页展示至多 8 份固定候选，包括差异、风险原因和可审批状态。用 `--offset` 传入返回的 `nextOffset` 继续翻页。候选列表变化后从第一页重新检查。Run 计划中的 `goal.batchApproval` 控制批量审批上限。

| 配置 | 可显式批量审批的范围 |
| --- | --- |
| `off`（默认） | 可集中查看差异，逐项决定 |
| `low` | 通过任务验证、路径在 `files` 中明确列出的普通 Markdown 或文本改动 |
| `medium` | 也包含允许的常见源码类型，如 Rust、TypeScript 和 Python |

用 `goal.individualPaths: [finance, docs/release.md]` 可将目录树或单个文件限定为逐项审查。路径相对仓库根目录，不加尾斜线，不使用通配符。该策略只能收紧审批范围。

风险按路径、变更形式、增删行内容和验证记录估计。疑似凭证、权限、破坏性命令或动态执行变更需单独审查。规则可能误判或漏报，仍需阅读补丁。删除、敏感路径、Agent 指令文件（如 `AGENTS.md` 和 `CLAUDE.md`）、二进制、文件模式变化、未验证、超出声明范围、非 Git 候选以及超过 8 个文件或 64 KiB 的补丁都需逐项处理。仅选择已阅读完整补丁且 `eligible` 为真的条目，取每条的三个字段写入主控自己创建的 `reviewed.json`。

```json
[
  {"taskId": "tsk_example", "candidate": "<已审查的提交>", "reviewId": "<本次审查标识>"}
]
```

执行 `h2 drove approve RUN --file reviewed.json`，每次明确选择 1 至 8 项。Core 会重新检查策略、归属、候选和审查标识。任务重复、所选文件重叠、目标路径自候选基线以来已有新改动、候选过期或仍有待处理决策时，整批预检失败。Core 重启后须重新审查。若重启时某项正在合入，Core 会标记 `integration_interrupted`，保留属主工作区，禁止再次批量合入。

预检通过后按文件中的顺序逐项合入。执行中失败会立即停止，保留此前已合入的改动。此时 CLI 退出码非零，标准输出中的 `merged`、`failed` 和 `remaining` 记录各项结果。最近 32 个批次的进度保存在 Run 中。`recap` 显示最近至多 4 个批次及 `batch.id`、`completed` 和 `items`。处理失败原因后重新获取候选，按原顺序只把未完成项的新审查标识写入文件，再运行 `h2 drove approve RUN --resume BATCH --file remaining.json`。已合入项不会重复执行。主控、策略、执行记录或候选变化后，旧批次不能续办。

#### 验证在哪个工作区执行

任务验证使用已固定的候选版本。并行任务合并前需要重放时，会验证合并后的版本。Run 验证会读取当前分支以及快照策略允许的未提交改动，包括尚未提交的已验收改动。三种验证都会在独立的临时 Git 工作树中执行，保留原来的项目子目录。

- 用相对路径运行测试。验证结束后，Drove 会清理临时工作树和新生成的文件。如果验证命令改变了受版本控制的输入或 HEAD，即使命令退出码为零也不能通过。
- 同一 Run 同时只能有一个 `complete` 在执行。验证期间源文件发生变化时，Drove 返回 `workspace_changed`。确认改动后重新运行 `h2 drove complete`。成功后可以在 `h2 drove show` 的 `run.finalization.verifiedTreeSha` 查看通过验证的 Git 树。
- 临时工作树不限制绝对路径、外部服务或共享 Git 元数据。请只运行可信的验证命令。无法建立 Git 快照时会返回 `verify_isolation_unavailable`，包括当前无法复制候选的 AOSP harness 工作区。

### 第三步：中途追加需求——一句 `/drove-add` 热插拔派单

一轮 Drove 正在跑，或者刚跑完进入已完成状态，突然想到还要补一个测试、改一处文档或修个小 Lint？

不用重新开新 Run，直接在主 Agent 对话里发一句 `/drove-add`：

```text
/drove-add 顺便补齐用户手册里对应章节的说明，再让测试员加一个异常输入回归用例
```

Drove 会把新任务热追加到当前 Run 中，并**直接复用刚才保持热待命（warm idle）的同角色 Worker**，省去冷启动时间且保留上下文。

### 第四步：可视化监工——桌面侧栏树 + Drove Web 画布

整个执行过程中，你有两处零门槛的实时观测入口：
- **Herdr2 桌面左下角「智能体」树**：所有由 Drove 派生的 Worker 会话都会自动折叠挂在主 Agent 下方，实时显示状态与耗时；点击任意子 Worker 即可「速览（Peek）」它正在看哪些文件、改了哪几行代码。
- **Drove Web 可视化编排画布**：点击「设置 → Drove」右上角 **「打开 Drove 网页」**（或浏览器直达 `http://127.0.0.1:7799`），俯瞰全局 DAG 进度。

---

### 外部工作区和 AOSP 多仓任务

使用新版外部工作区前，按[工作区协议](../workspace-provider-v1.md)授权主目录。协议不兼容时修正入口或更新工作区，避免在正式源码上绕过隔离。

任务的 `delivery.providerBase` 有值时，`providerHash` 是正式合入要确认的清单摘要。用 `h2 drove diff` 审查固定版本。Harness 先核对所有仓，再逐仓快进到已审查的提交。回滚结果的 `providerReverts` 记录各仓撤销前后的提交。旧模板请先用原版本处理待合入任务，再升级并授权 v1 入口。缺少候选基线时，Drove 会拒绝合入。

## 3. Drove Web 可视化编排工作台

Drove 内置了一套轻量、零侵入的 Web 编排工作台（默认监听 `http://127.0.0.1:7799`，端口可通过环境变量 `H2_DROVE_PORT` 自定义；连接远程 SSH 主机时也会自动汇聚远端 `<machine>/<run_id>` 并转发 SSE 实时事件流）。整个界面以**观测、诊断与局部控制（如暂停/恢复 Run、停止异常 Worker）**为主，核心业务决策与回复仍留在你的主 Agent 对话中完成。

### 3.1 全局外壳与 7 大工作台视图

打开 Drove Web 后，界面由三层固定框架组成：
- **左侧「Run 列表」与「回收站」**：集中切换所有「执行中」「已完成」的 Run（含远程主机 Run），支持重命名、拖拽排序与删除到回收站（支持随时还原）。
- **顶部「全局导航与总览栏（含 `RunBriefing` 全局叙事简报）」**：
  - 第一行是 **7 大专属工作台页签**（带实时计数徽标），右上角支持中英双语（`中文 / EN`）与外观切换（`跟随系统 / 浅色 / 深色`）；
  - 第二行是 **Run 实时总览条与 `RunBriefing` 简报**：除任务总数、依赖数、Worker/审查员数、待处理告警数与全局 **暂停 / 恢复** 按钮外，还展示由控制面 Core AI 按事件防抖生成、且经服务端**强制校验真实实体引用**的全局叙事简报（一句话进展标题、并行工作线、风险与待关注项，点击引用直达对应任务/Worker/消息）；
  - 第三行是 **双排智能筛选胶囊**：左侧按「需要 Review / 无需 Review」与 6 个阶段（`design` / `core` / `ui` / `verify` / `docs` / `cleanup`）及 `自动自愈中` 过滤；右侧直接列出当前全部异常直达入口（`审查未通过` / `校验未通过` / `任务失败` / `待办无人应答`），点击立刻定位问题任务。

| 页签 | 定位 | 什么时候点它 |
| --- | --- | --- |
| **编排图** | 全局实时 DAG 拓扑画布 | 俯瞰整个 Run 的车队分工、上下游依赖与当前卡点 |
| **编排者** | 主控架构师工作台 | 看全局 Token/费用预算进度、宿主交互流、消息线程与停滞诊断 |
| **任务** | 任务 Spec 与验证工作台 | 查单个任务的验收要求、AI 压缩摘要/完整报告、Verify 日志与 AI 深度诊断 |
| **Worker** | 执行车队实况工作台 | 看每个 Worker 的模型、上下文占用、写入权限边界与实时工具调用流 |
| **审查** | 异构代码审查专页 | 对比作者与独立审查员的异构模型（`static / breaker / hybrid`）、逐轮审查时间线、代码 Diff 与熔断状态 |
| **Daemon** | 守护进程与控制面审计台 | 看 Daemon 健康度、控制面 AI 连通性与 7 项策略开关、独立 AI 账单与实时事件流 |
| **角色** | 角色路由矩阵与画像页 | 核对 Architect 与各专业角色的权限边界、候选模型链、擅长标签与历史成功率画像 |

---

### 3.2 编排图：实时 DAG 拓扑画布

在 **「编排图」** 中，编排车队与任务流水线同处一张可缩放画布：

![Drove Web 实时 DAG 编排画布](./images/15-drove-web-dag.png)

核心看点与交互技巧：
- **三大功能分区**：
  - **左侧「编排与执行车队区」**：最左为全局唯一的 **架构师·编排者** 节点，向右侧派发到按角色分组的 Worker 车队（程序员、测试员、技术作家、调研员等）；
  - **左下「独立审查区」**：集中展示独立审查员（`R#`），与作者物理区隔；
  - **右侧「任务流水线区」**：按拓扑层级排布所有任务卡片，实时标注每个任务的子阶段（`编写中` / `校验中` / `审查中 R 1/2` / `返工中` / `合入中`）与消耗。
- **看懂底部连线图例**：
  - `灰箭头` = 上游未完成、下游等待中；`绿箭头` = 上游已完成并放行；`数据分支虚线` = 依赖上游任务的输出结果（超 512 B 自动转为 `@task:<key>#data` `#ref` 指针按需切片读取）；
  - `蓝色虚线` = 编排者派发；`fork 虚线` = 上下文热分叉继承（`forkFrom`）；`执行连线` / `审查连线` 关联具体 Worker 与任务。
- **高频交互**：
  - 顶部支持 **横向 / 纵向** 切换、**重新布局**，以及按需勾选开关 `Worker`、`审查员`、`执行连线`、`审查连线`；
  - 点击画布上任意 Worker 或任务节点，会高亮其关联的上下游链路并弹出侧边速查面板；点击阶段胶囊可只聚光该阶段节点；
  - 出现异常时，画布正上方会浮现红色 **`! 需要处理`** 告警条，点击条目即可直达故障源头。

---

### 3.3 编排者工作台：预算、通信与停滞诊断

切换到 **「编排者」**，从主控（Coordinator）视角掌控全局健康度：

![Drove Web 编排者工作台](./images/17-drove-web-coordinator.png)

- **左侧预算与待处理面板**：顶部进度条实时追踪当前 Run 的 **Token 用量与估算费用** 相对预算上限的占比（同时区分 Worker 消耗与控制面 AI 消耗）；底部 **「待处理事项」** 队列聚合所有审查未通过、校验未通过、任务失败与待回复提问。
- **四大子视图切换**：
  1. **宿主交互流**：回放主 Agent 会话记录，右上角提供 **「完整信息」** 开关，默认隐藏冗长工具调用只保留核心人机决策对话，需要深查时一键展开；
  2. **编排通信**：按线程聚合全量 Worker 提问、主 Agent 回复、共享契约槽发布（`#contract:<seq>`）与系统升级通知；
  3. **停滞与待办诊断**：自动捕获零进展停滞（Stall）与长时间无人应答的阻塞点；
  4. **终态验收与配置**：查看 Run 目标、并发上限、终局 Verify 状态与自动自愈（Auto-Repair）轮次消耗。

---

### 3.4 任务详情工作台：Spec、验证日志与 AI 深度诊断

点击画布上的任意任务卡片，或切到顶部 **「任务」**，进入面向单个任务的深度排障与验收视图：

![Drove Web 任务详情工作台](./images/16-drove-web-tasks.png)

- **左侧状态筛选列表**：支持按 `全部` / `执行中` / `待执行` / `已完成` / `失败与阻塞` 快速过滤，每张卡片直接标出所属阶段、负责 Worker（`W#`）、Token 与费用。
- **右侧结构化详情**：
  - **Spec 五要素**：清晰展示任务 `目标`、`改动`、`约束`、`归属（ownership）` 与 `验收` 标准；
  - **结果双视图**：默认展示 **「精简摘要（AI 压缩）」** 让你 3 秒读完结论，点击 **「完整报告」** 即可展开原始详细交付说明；
  - **拓扑依赖、分支与规则**：完整列出 Worktree 隔离策略、上游依赖与所有下游级联任务；
  - **尝试记录与排障工具**：向下滚动可查看每次 Attempt 的执行过程、**Verify 门禁原始日志**；若任务失败，还能一键点击 **「AI 深度诊断」** 定位根因，或点右上角 **「在编排图中定位」** 秒回拓扑位置。

---

### 3.5 Worker 工作台：车队实况与双层权限护栏

切换到 **「Worker」**，可以像监控生产线一样观察每一个子智能体：

![Drove Web Worker 工作台](./images/18-drove-web-workers.png)

- **双维筛选器**：左侧支持同时按状态/身份（`全部 / 活跃 / 已结束 / Author (W#) / Reviewer (R#)`）与具体角色（`程序员 / 测试员 / 技术作家 / 审查员 / 调研员`）过滤，卡片底部以进度条直观呈现该 Worker 的上下文窗口占用百分比。
- **运行时与权限透明化**：右侧 **「运行时与上下文」** 卡片展示所绑定的 Agent/模型/思考深度、累计 Token 与 Attempt 次数、工作目录，以及最关键的 **「允许写入范围」**（由**工具执行前事前路径拦截 + 交单基线 Diff 比对 + OS 沙盒**多重护栏联合守护）。
- **关联任务与实时交互流**：右侧上方列出该 Worker 经手的所有历史任务与 **上下文指纹**（代码领域标签 + 关键文件），下方可切换查看其 **编排通信 / Attempt / 交互流**（实时流式输出每一步思考与工具调用）；遇到异常活跃 Worker 时可直接点击 **「停止」** 及时止损。

---

### 3.6 审查专页：`static | breaker | hybrid` 异构交叉 Review 闭环

切换到 **「审查」**，集中把关所有开启了代码审查门禁的关键任务：

![Drove Web 审查专页](./images/19-drove-web-reviews.png)

默认的 `goal.reviewerAccess: prompt` 通过提示词约束审查员只读。要让操作系统强制限制本地写入，请在目标 Linux 主机启用 bwrap，并设置 `goal.reviewerAccess: restricted`。内联静态审查和独立 `reviewer` 任务每次都会启动新的只读审查会话，只读挂载原仓库、被审查的检出和审查材料。缺少可用沙盒或选择需要写测试的 `breaker`、`hybrid` 时，Core 会拒绝计划。远端工具仍需单独配置只读凭据。

- **三种异构审查模式**：
  - **`static`（静态审查）** 由独立模型审阅候选代码差异与架构边界。
  - **`breaker`（破坏性证伪审查）**：在一次性隔离 Worktree 中派生受限写（仅允许改 `testPaths` 测试目录、业务源码只读锁死）的异构 Breaker Worker，专门编写边界/并发单测并由守护进程独立运行 `verifyCmd` 尝试证伪候选补丁——一旦跑出真实断言失败即附带复现用例打回修复；
  - **`hybrid`（证伪 + 静态双重审查）**：先通过 `breaker` 破坏性测试证伪，再进入 `static` 静态代码审查。
- **作者 vs 审查员双栏对照**：右侧并排展示 **执行者（`W#` 作者）** 与 **审查员（`R#` 独立审查）** 两张卡片，直观核对双方是否使用了**异构模型**（例如图中作者为 `antigravity · gemini-4-carbon`，审查员为 `codex · gpt-6.1-sol` + 绿色 `异构审查` 徽标）、提交与返工次数，以及当前轮次（如 `第 1/2 轮`）。
- **完整审查时间线与 Diff**：下方提供 **「审查闭环时间线（Process & Diff）」** 与 **「Reviewer 会话交互流」** 两个子页签，逐轮回溯初次提交候选、Findings 问题列表、代码 Diff 切片、返工提交，以及触发 **Review 熔断** 后的转交主控与复核记录。

---

### 3.7 Daemon 控制面与角色路由矩阵

切换到 **「Daemon」** 与 **「角色」**，掌握底层调度引擎与控制面 AI 的全部运行细节：

![Drove Web Daemon 控制面](./images/20-drove-web-daemon.png)

- **Daemon 控制面四联看板**：
  1. **Daemon 进程状态**：实时监控后台守护进程 PID、版本号与启动运行时间；
  2. **控制面智能辅助**：展示当前 Core AI 模型、思考强度、接口地址、密钥来源与**熔断器状态（闭合正常 / 熔断冷却中）**，支持随时点击 **「测试连通性」**；
  3. **7 项控制面 AI 策略开关（及默认工程值）**：一目了然核对 `Verify 失败摘要`、`交接上下文压缩`、`Run 自动命名`、`任务语义补全`、`写冲突策略（默认 auto_worktree）`、`提问分诊模式（默认 draft）` 与 `死循环检测（默认 steer_once）`；
  4. **当前 Run 控制面 AI 用量**：独立核算控制面 AI 的调用次数、缓存命中 Token 与费用（不与 Worker 编码费用混淆）。
- **控制面工作流实时事件流**：页面下方按时间轴记录每一次 AI 决策、门禁裁决、写冲突检测、Worktree 集成与 Review 熔断事件，支持多维筛选，每条事件附带跳转按钮直达关联的 `任务` / `Worker` / `消息`。
- **「角色」页签（角色路由矩阵）**：汇总全局唯一宿主 `Architect` 与各专业角色的权限边界、默认思考强度、候选模型顺位、擅长标签以及历史任务的成功率、平均耗时与重试率画像。

> [!TIP]
> **零门槛先体验一遍全套界面**：想先逛一圈 Drove Web 的 7 大工作台而暂时不真跑一轮多智能体任务？在浏览器打开 `http://127.0.0.1:7799/?mock=1` 即可加载内置的完整**演示数据**（右上角显示绿色 `演示数据` 徽标），上面的编排图、编排者、任务、Worker、审查、Daemon 与角色视图全部可交互体验！

---

## 4. 背后原理：Drove 的核心工程保障

想了解 `/drove` 在后台到底替你做了什么，可以看下面这张全链路机制图：

![Drove 多智能体 DAG 编排与门禁闭环](./images/diagram-drove-dag-workflow.svg)

六大核心保障：
1. **CLI Worker 协议与 `#ref` 指针**：每个专项 Worker 通过 `h2 drove worker` 子命令读取上下文、提问、汇报进展、读取 `@task:<key>#data` / `#contract:<seq>` 指针并用 `h2 drove worker done` 提交带 `outputSchema` 的结构化回执；不依赖 MCP 注入，减少 Shell 转义错误与漏交单空转。
2. **双层事前权限守卫 + OS 级进程沙盒**：`readonly` 与 `scoped_write` 角色在 CLI 权限/钩子层（`h2 drove worker guard-hook` / `PreToolUse`）毫秒级拦截越界写路径，叠加 OS 沙盒（Linux `bwrap` / macOS `sandbox-exec` / Windows Restricted Token）与交单基线树校验形成纵深防御。
3. **`forkFrom` 热上下文继承与原地切模型兜底**：支持从主控或上游任务克隆会话上下文并自动改写 Worktree 路径；遇到 429 限流时支持同适配器 `h2 drove route --in-place` 原地切模型保进度续跑，跨适配器自动携带前序轨迹降级重试。
4. **`#ref` 指针优先上下文与 `#contract` 共享契约槽**：大体积上游结果自动折叠为 `@task:<key>#data` 指针按 `jsonPath` 切片读取，并发任务通过有序 `#contract:<seq>` 契约槽实时对齐接口定义。
5. **架构师确认合入**。架构师会话每轮可看到工作区路径、任务状态和少量改动文件。多个 Worker 或架构师与 Worker 修改同一路径时会提示可能重叠，实际冲突由架构师判断。大仓库扫描超时会标注摘要不完整。只有明确查询时才调用 AOSP Harness。
   - 用 `h2 drove diff --all --run RUN` 汇总运行中、待确认和保留返工的工作区。用 `h2 drove diff TASK --live` 查看执行命令时的修改，包含未跟踪文件。查看不会更新候选提交。
   - 合入前执行 `h2 drove diff TASK`，核对候选提交和目标工作区。
   - Run 协调者可用 `h2 drove inspect TASK --since-read` 查看待确认候选。首次查看会返回完整补丁。读完后用 `h2 drove inspect TASK --record-read --candidate SHA` 记录已读，单纯查看不会更新记录或影响审批。再次查看时，内容未变会返回 `unchanged`，同一基线上的返工会显示两次候选之间的差异，包括撤回的行。基线或协调者变化、旧树缺失或无法计算增量时会返回完整补丁。
   - 使用多仓 Provider 清单时，可以追加 `--path repo/file` 查看单个文件。确认整份候选前，先去掉过滤条件重新读取，再执行 `h2 drove inspect TASK --record-read --candidate ID --evidence-digest DIGEST`，两个值分别取自同次读取的 `candidate` 和 `evidenceDigest`。摘要覆盖完整文件列表和补丁。若证据被截断或摘要不匹配，确认会失败。
   - 合入、手动登记、驳回和回滚都必须传入 `--candidate`，值为检查差异时的完整候选提交号或 Harness 摘要。手动登记还要用 `--commit` 传入实际落地的提交号。候选变更后需重新检查差异。
   - 确认接受后执行 `h2 drove merge TASK --candidate SHA`。与候选无关的暂存、未暂存和未跟踪文件会保留。
   - 快照合入只写回 Worker 增量，不改 HEAD 和暂存区。并行任务让基线前进后，Core 尝试重放增量，在隔离目录对组合结果重跑已配置的任务验证。遇到冲突或验证失败时，由架构师整合并验证，最后用 `h2 drove merged TASK --candidate SHA --commit LANDED_SHA` 登记实际提交。
   - 用 `h2 drove reject TASK --candidate SHA --reason "修改意见"` 在原工作区返工。回滚前先用 `h2 drove rollback TASK --dry-run` 查看受影响文件、阻塞项、可能失效的下游任务和确认令牌 `expectedTree`。确认后执行 `h2 drove rollback TASK --candidate SHA --expected-tree TOKEN`。如果工作区、HEAD 或下游任务状态已经变化，请重新预览。仅传 `--candidate SHA` 仍可撤销快照增量、回退独立 Git 提交或丢弃未变更的待确认候选。待确认候选有额外修改时，必须使用最新的预览令牌。外部 Provider 暂不支持预览，混合提交需手动撤销。
   - 回滚前先处理仍在执行、待审批或保留返工的下游任务，已合入的下游需按依赖逆序回滚。遇到 `downstream_busy` 时按提示处理阻塞项。撤销成功后，原任务变为 `cancelled`，受影响的下游标为 `skipped`，命令返回 `invalidated` 列表。原有验收记录失效，独立任务保持原状。按依赖顺序 `retry` 已回滚任务，再次运行 `complete`。若 `foreachFrom` 已展开条目的输入发生变化，恢复原输入或使用新键提交模板。若收到 `rollback_interrupted`，先检查实际工作区和提交记录再恢复 Run。
   - Verify 或 Review 产生额外改动会阻止合入。清理或重新导出后再验证。合入开始后，取消会返回 `merge_in_progress`，请等待合入结果。
   - Git worktree 隔离工作目录。涉及外部仓库时，需为每个写入目标单独提供隔离环境。AOSP Harness 的合入由其自身工具执行。
   - Worker 复用时会收到基线变化和部分变更路径。若已测得上下文用量达到 65%，下次派单或审查会选择其他健康会话或新建会话。
   - 在普通 Git 仓库中，Agent 失败后可用 `git for-each-ref refs/herdr2/recovery/` 列出快照，用 `git show refs/herdr2/recovery/尝试ID` 检查修改。快照遵循工作区过滤规则，排除敏感文件、本地符号链接及超过 16 MiB 的文件。重试同一任务时，仅在分支和基线都一致时自动恢复。基线变化时请核对差异。Exec 命令重试默认重新执行。
   - 启动 Worker 前可执行 `git config --local herdr2.workerCache true`。每个 worktree 独立保存 Cargo 构建产物、Go 构建缓存和 npm 下载缓存。默认关闭，已显式设置的环境变量优先。清理仍会删除目录内的 `node_modules` 等忽略文件，删除 worktree 后其专用缓存也会清除。
6. **`static | breaker | hybrid` 异构审查与三段式熔断**：用异构只读审查与破坏性测试证伪双重把关质量，同时用三段式硬熔断兜底预算安全。

#### 检出清理、恢复点与占用保护

Drove 的隔离检出不会在异步请求线程里直接递归删除，也不会只凭路径就释放：

- 失败 Worker 的普通改动会保存为真实不可变 ref `refs/herdr2/recovery/att_*`，同一基线、同一分支的重试按该尝试实际记录的 ref 恢复（不会把前缀/尝试 ID 重新拼成另一个快照）；自动重试与后续清理复用同一个快照时不会生成冗余 ref。若失败现场同时含 ignored、敏感文件、暂存与工作区分离或其他未覆盖内容，快照只能部分保存：任务会停在 `rework` 并保留原检出，自动重试与清理都不会清空它，需人工处理后再 `h2 drove retry`。
- `h2 drove worktrees [--run RUN]` 只读列出 Worker、保留/待审批/返工/接管任务占用的检出、已登记的退役检出、隔离/未核实路径和磁盘孤儿；Core 启动时也会对所有受管根目录做一次只读孤儿清点并记录，但**绝不自动删除孤儿**。
- `h2 drove gc` 默认只预览；`h2 drove gc --apply [--run RUN]` 才按安全条件重试已登记的退役检出。只有路径位于受管目录且无符号链接/穿越、owner 与 ownership marker 匹配、没有活动 Worker/Reviewer、没有运行中/待审批/返工/审查/集成/接管任务占用、没有活动 CLI/终端进程占用，并通过覆盖与指纹校验的检出才会被释放；Provider 检出按 v2 `inspect-release` / `save-recovery` / `release-if-unchanged` 或结论后校验保护，缺失或失败的远程释放会保持可重试。
- 无法安全释放时记录为 `quarantined`（保留 uncovered 路径、指纹、原因）或 `unverified`，文件、refs 与重试退避信息都会持久化。`gc --apply` 永远不会删除 `quarantined` 中未覆盖的文件、未核实目录或孤儿目录。取消任务、删除/移入回收站 Run 也走同一套安全退役流程，不再盲删目录。
- `h2 drove recovery list|inspect|restore --repo REPO` 只显示 Drove 的 `att_*`/`drove_*` 恢复点，`inspect` 查看受限补丁，`restore --to DIR` 只允许恢复到仓库之外的新建或空目录，绝不改动 owner 检出。恢复点的 ID 来自实际保存结果，重复保存同一内容复用原 ref，内容变化时才分配后缀 ref。
- 维护命令仅允许本机内部 Core 代理执行：Worker 环境中的 `H2_DROVE_WORKER_ID` / `H2_DROVE_WORKER_TOKEN` / `H2_DROVE_WORKER_TICKET` 会被 CLI 拒绝，HTTP 端点的 worker/web token 请求返回 `403`。
- 热复用空闲 Worker 的检出前会重新校验：目录必须位于当前 Run 的受管目录、路径与各级目录非符号链接，且只豁免本次正在复用的那个存活空闲 Worker 自身及其 CLI 进程；若存在活跃终端、其它 Agent/正在执行 Review 的 Reviewer、任务占用，或路径/归属范围不明，一律新建检出，不重置原目录。

---

## 5. 附：常用 `h2 drove` 命令速查（排障 / 脚本按需使用）

> 日常使用中，这些命令都会由主 Agent 在 `/drove` 与 `/drove-add` 后台自动调用，**普通用户无需手敲**；仅在纯 SSH 排障、手动调整未启动任务或编写自动化脚本时按需查阅即可。

```bash
h2 drove ls                                         # 查看所有 Run 列表
h2 drove show                                       # 查看当前 Run 任务状态、RunBriefing 简报、熔断阶段与热 Worker
h2 drove web                                        # 打开或查看 Drove Web 地址（http://127.0.0.1:7799）
h2 drove inspect <task_key_or_id>                   # 查看某个任务的详细执行与审查记录
h2 drove inspect <task> --compact                    # 查看任务、候选和验证摘要，省略会话记录
h2 drove inspect <task> --section verify             # 可选 verify、review、files、evidence、failure
h2 drove inspect <task> --since-read                 # 协调者增量阅读待审候选（首次完整，之后增量/未变化）
h2 drove inspect <task> --record-read --candidate SHA # 显式确认本次阅读，后续 --since-read 从此刻起算
h2 drove edit <task_key> --verify "cargo test"      # 原地修改尚未启动任务的 Spec、依赖、Worktree 或超时设置
h2 drove route <task_key> --model <m> --in-place    # 运行中遇到限流时，为活跃 Worker 原地热切换备用模型
h2 drove pause <run_id>                             # 暂停调度新任务
h2 drove resume <run_id>                            # 恢复执行
h2 drove retry <task_key_or_id>                     # 手动重试失败任务
h2 drove rollback <task> --dry-run                   # 非破坏性预览：模式/受影响路径/阻塞项/将失效键 + expectedTree 指纹
h2 drove rollback <task> --candidate SHA --expected-tree TOKEN  # 按 dry-run 指纹确认执行回滚
h2 drove takeover <task_key> [--candidate SHA]      # 协调者持有保留检出（待审候选需回传精确 SHA）
h2 drove verify <task_key> --token <TOKEN>           # 以可归属新 attempt 验证协调者在持有检出中的编辑
h2 drove diff <task_key> --attempt <ATTEMPT>         # 仅查看该轮起点到终点的差异（含撤销；默认仍为累计候选）
h2 drove revert-round <task_key> --token <TOKEN> --attempt <ATTEMPT> --file <PATH> --dry-run  # 只读预览精确文件回退到该轮起点
h2 drove revert-round <task_key> --token <TOKEN> --attempt <ATTEMPT> --file <PATH> --expected-tree <TOKEN>  # 显式 apply（先保存 recoveryRef 并失效旧证据）
h2 drove cancel <task_key> --skip-ok                # 取消单个任务并解绑下游依赖，避免下游任务被级联跳过
h2 drove cancel <run_id>                            # 取消整个 Run
h2 drove worktrees [--run RUN]                      # 只读查看占用/退役/隔离/孤儿检出
h2 drove gc [--dry-run | --apply] [--run RUN]       # 预览或安全重试已登记退役检出
h2 drove recovery list --repo <REPO>                # 列出 Drove 不可变恢复点
h2 drove recovery inspect <ID> --repo <REPO>        # 查看恢复点补丁
h2 drove recovery restore <ID> --repo <REPO> --to <DIR>  # 恢复到仓库外新建/空目录
```

---

**上一篇**：[← 04. 全局 Core AI、润色与预测、接力与快照](./04-handoff-checkpoints-and-ai.md) ｜ **下一篇**：[06. 远程主机、飞书 IM 机器人、深度定制与自动化自检 →](./06-remote-customization-and-qa.md)
