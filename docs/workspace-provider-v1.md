# Herdr2 工作区协议 v1

Pair 与 Drove 共同使用工作区提供者。普通 Git 项目沿用内置实现。外部工具自行管理仓库布局、远端连接、锁、候选对象、构建任务和回执。Core 管理派单、隔离目录、审批和历史。

## 启用

1. 外部工作区在主目录提供可执行文件 `.herdr2/workspace-provider`。入口及其上级目录不能是软链接。它拥有运行 Core 的用户权限，仅对可信项目启用。
2. 审查入口和它调用的程序后，在 Core 所在机器的配置文件 `config.toml` 同目录维护 `workspace-providers.json`。Linux 默认位置为 `~/.config/herdr2/workspace-providers.json`，设置了 `XDG_CONFIG_HOME` 时使用其下的 `herdr2/`。将主目录的绝对物理路径加入 JSON 数组。保留原有条目。配置每次调用读取，授权范围仅为所列目录。更换该目录内的代码后仍然有效。
3. 从主目录启动 Main。使用 `h2 pair dispatch --verify provider:check "任务说明"`，或按通常方式启动 Drove worktree 任务。声明了入口但未受信任、协议不兼容或能力缺失时停止准备。未配置授权时，Pair 仍可绑定，派单会返回原因。

示例配置

```json
["/home/dev/projects/alpha", "/opt/workspaces/phone"]
```

升级前用原版本完成或撤销活跃候选。Pair 和 Drove 已停止直接调用旧版 `bin/harness`。旧工作区需要升级模板，审查并授权 v1 入口，再发起新任务。把派单脚本中的 `harness:check` 改为 `provider:check`。文件范围按提供者返回的逻辑路径填写，Core 不再自动省略 `aosp/` 前缀。

缺少路由记录的旧隔离目录应保留并人工核对，不能直接交给新入口合入或清理。旧状态文件的 `harnessRepos`、`harnessBase` 和 `harnessHash` 在读取时可识别。新响应使用 `providerRepos`、`providerBase`、`providerHash`、`providerReverts` 和 `isExternal`。读取响应的脚本需要更新字段名。

## 调用格式

Core 在主目录直接启动入口，每次传一个 UTF-8 JSON 参数。stdout 只输出一个 JSON 对象。成功需要退出码 0、原样返回 version 与 op，并给出布尔值 ok。错误可写入 error 或 stderr。不要在参数、返回值或日志中传递凭据。工具不得自行切换到另一个工作区。示例请求和响应如下。

```json
{"version":1,"op":"capabilities"}
```

```json
{"version":1,"op":"capabilities","ok":true,"capabilities":["preflight","prepare","snapshot","diff","live","status","verify","merge","preview-rollback","rollback","release"]}
```

以下为交付流程所需的全部操作。可选参数可能为 null。worktree 始终是 Core 指定的本机绝对目录。提供者负责把它映射到实际源码位置。

| op | 请求 | 响应与约束 |
| --- | --- | --- |
| preflight | 无 | 检查绑定、分支、工具和连接 |
| prepare | worktree、hints | 在指定位置创建隔离目录。可返回 workerHint、reviewHint、pathRoots。后者将独立目录的绝对路径映射到逻辑仓名。Core 在目录旁记录路由，不从副手文件中选择可执行程序 |
| snapshot | worktree、可选 base | 返回 id、tree、target、repos、files。首次基线的 files 应为空。后续使用同一基线，不能移动正式分支 |
| status | 可选 worktree、statOnly | 返回 treeSha、changedFiles、fileHashes、patch、truncated。用于 Drove 工作区观察 |
| diff | id、可选 from 和 path | 从固定对象生成 files、patch 和 truncated。from 表示前一轮清单 |
| live | id、worktree、可选 path | 相对基线展示当前隔离区，返回值与 diff 相同 |
| verify | id、worktree | 校验指定对象与工作区一致。通过只表示内容一致 |
| merge | id、worktree | 仅合入指定版本。写入前检查每个目标，保存逐仓回执，避免重试重复合入 |
| preview-rollback | id | 只读预检回滚 |
| rollback | id | 仅撤销对应落地提交，返回 receipt 及 landed 中每仓的 before、after |
| release | worktree、可选 id | 销毁指定隔离区。Pair 传入 id 时要求内容匹配。Drove 清理临时目录时可省略 id。保留历史查询所需对象 |

id、tree 和每仓的 base、commit、tree 为 40 或 64 位小写十六进制标识。repos 按逻辑仓名索引。files 是包含 path 和 change 的对象数组，change 取 added、modified、deleted。target 表示目标分支。必须拒绝错误基线、来源变更和其他工作区的摘要。多仓操作中断时先查回执及实际状态，禁止推测成功。

提供者返回 `pathRoots` 时，Core 会记录隔离目录内的配置文件摘要和软链接目标。自动清理前，Core 核对这些记录，并检查映射到本地的 Git 工作树里是否有清单未覆盖的文件，包括忽略文件。配置发生变化、缺少可验证的基线或发现额外文件时会保留目录，供人工检查。

### 跨机器仓库映射

Core 和提供者都在能力列表中声明 `repository-backends` 时，`prepare.clientCapabilities` 会包含该值和 `repository-locations`。提供者返回按逻辑仓名索引的位置、后端、可选远端 profile，以及分开记录的本机和远端路径。例如

```json
{
  "pathRoots": {"/tmp/task/ext/sdk": "@sdk"},
  "remotePathRoots": {"/srv/task/frameworks/base": "frameworks/base", "/srv/task/_ext/core": "@core"},
  "repositoryLocations": {"@sdk": "local", "frameworks/base": "remote", "@core": "remote"},
  "repositoryBackends": {"@sdk": "local", "frameworks/base": "buildlink", "@core": "buildlink"},
  "repositoryProfiles": {"frameworks/base": "east", "@core": "west"}
}
```

每个逻辑仓名只能出现一次，位置和后端表必须覆盖全部仓库。本机根必须位于隔离目录内，后端固定为 `local`。远端根仅由提供者解释，Core 不在本机解析或删除它。本机与远端允许出现相同绝对路径。远端映射按路径作键，提供者须为不同 profile 下的仓库生成互异的隔离路径。后端与 profile 用 1 到 128 个英数字、点、下划线或连字符，禁止单独的 `.` 和 `..`。每次 `snapshot.repos` 和 `rebase.candidate.repos` 都要逐仓回传相同的 `location`、`backend` 和已声明的 `profile`。Core 在固定候选和合入时核对仓库及路由。提供者负责远端文件和忽略项保护。

只协商了 `repository-locations` 时，沿用 `local` 和 `buildlink` 的位置值，省略后端和 profile。旧版单端提供者可同时省略位置表、远端映射和快照位置。提供者在无法无损表达工作区时应在创建前拒绝请求。

可选联调在 Herdr2 根目录执行。设置 `HARNESS_TEMPLATE_DIR` 指向模板、`BUILDLINK_SOURCE_DIR` 指向 Buildlink 源码，运行 `python3 herdr-core/scripts/check-mixed-harness.py`。加 `--multi-profile` 启用另一台回环服务和第四个仓库。脚本使用临时证书、tmux 和 Git 仓库，验证候选、合入、预览回滚、回滚与释放。

中断时，提供者可在错误响应中附上十六进制 `operationId` 和 `fix_hint`。Core 保留错误和操作号。先在发起操作的工作区核对逐仓回执，再决定恢复或回滚。

外部提供者还可声明 `job.start`、`job.status`、`job.logs`。当前由适配器直接提供，以 id 和 batch 关联任务，启动时另传 command。Core 尚未提供通用任务调度或桌面进度。真实编译与设备操作单独授权。

### 配对长期 Worktree 扩展（`paired.*`）

当外部工作区本身是独立 Git 仓库（如强制 Git 化的 AOSP Harness）时，可在 `capabilities` 中声明 `paired.create`、`paired.status`、`paired.sync`、`paired.merge`、`paired.remove`，使 Herdr2 的会话 Worktree（`--worktree`）、分叉 Worktree（`handoff --worktree`）、`worktree.merge` 以及桌面端 Worktree UI（新建/打开/关闭/合入/移除与侧边栏合并状态）与普通本地 Git 项目保持一致，同时自动保持主仓与关联 AOSP 子仓 worktree 的状态同步。

| op | 请求 | 响应与约束 |
| --- | --- | --- |
| paired.route | sessionRoot、request | 可选，父入口校验会话归属，执行嵌套工作区请求并直接返回内层响应。Core 在 Git worktree 私有目录记录提供者归属与转发能力，只调用受信任且仍然注册的父入口。父入口失效时保留会话并拒绝普通 Git 合入或清理。 |
| paired.create | worktree、branch、可选 feature、reuseBranch | 创建主仓真 Git worktree 及匹配分支的关联子仓 worktree，物化本地派生配置 |
| paired.status | worktree | 聚合主仓与所有关联子仓的脏文件、未合入提交、diff 摘要及 `repos.tsv` 同步状态（`synced`、`sync_issues`、`combined`） |
| paired.sync | worktree | 按当前 `repos.tsv` 补建缺失子仓 worktree 并刷新派生配置 |
| paired.merge | worktree、可选 strategy、cleanup、deleteBranch | 全仓预检后同步合入关联子仓与主仓分支，返回统一 `status` 与冲突/阻断文件清单 |
| paired.remove | worktree、可选 force、deleteBranch、safeOnly | 按安全策略同步清理关联子仓与主仓 worktree 及分支；`safeOnly` 遇任一侧脏或未合入即拒绝 |

### Pair 可选能力

- `paired.route` 只允许转发普通工作区操作。Core 检查会话目录、工作树注册和归属标记，再向已授权主目录发送 `sessionRoot` 和内层 `request`。主入口核对创建时留存的绑定，使用主目录的程序处理会话数据，返回内层请求的 `op` 与结果。授权列表不变。旧入口不认识该操作时停止。
- `recovery-manifest` 需与 `inspect-release`、`save-recovery`、`release-if-unchanged` 一起声明。前两项接收 `worktree`、`id`。检查返回 `clean`、`files`、`fingerprint` 和 `uncovered`，保存另外返回 `complete` 和 `reference`。恢复摘要支持 `diff` 的 `id` 和 `from`，仅供接管和返工比较，禁止作为正式候选。指纹绑定 HEAD、暂存树与工作树。清理时必须再次匹配 `expectedFingerprint`，有未覆盖文件或未保存的变化时返回 `released=false` 并保留现场。
- `rebase` 接收当前的 `id`、`base`、`worktree`，仅在隔离仓重放干净的线性提交。返回 `status` 和 `base`。成功变基返回 `rebased`、新基线和完整的 `candidate`（同 snapshot）。无需变基时返回 `up_to_date`，冲突时返回 `conflict` 和 `conflictFiles` 并保留原任务。Core 归档旧验证与评审记录，合入必须使用新摘要。暂不支持向副手委托 Provider 冲突。
- `verification` 对应独立于副手自述 `workerCheck` 的提供者证据门禁：派单传入 `--verify-target <TARGET> --verify-required <build,deploy,device-check,feature-check>` 时，Core 在结算与合入前调用 `op=verification`（传入 `worktree`、`id`、`verification`），要求返回匹配的 `target`、`candidate`、非空 `buildId`、`fresh=true`、`sourceRestored=true` 且所列 `checks` 均为 `PASS`，否则阻断合入。

## 复验

从 `herdr-core/` 执行以下命令。第一组使用独立测试提供者，覆盖信任、版本、能力、派单、审批和清理。第二组使用并列放置的 AOSP Harness 模板及临时 Git 子仓。

```bash
cargo test --locked -p herdr2 --test pair --test drove --test drove_patch_guard workspace_provider
HARNESS_TEMPLATE_DIR="$(realpath ../../aosp-harness/harness)" \
  cargo test --locked -p herdr2 --test pair harness::aosp_harness_ -- --include-ignored
```
