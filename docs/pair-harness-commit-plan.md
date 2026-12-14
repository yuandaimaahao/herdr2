# Pair、AOSP Harness 与 Buildlink 优化计划

目标是让 Main 用同一套派单、看差异、返工和确认合入操作处理本机 Git 与远端多仓代码。Sub 在任务隔离区改文件，代码保留在源端 Git 对象库。首次登录、确认绑定设备和授权部署仍由用户控制。

## 工作区协议升级

Pair 和 Drove 现已共用[工作区协议 v1](workspace-provider-v1.md)。新版模板的入口是 `.herdr2/workspace-provider`。首次启用需要在用户配置中授权主目录。旧模板由独立兼容模块处理，协议字段和启用步骤以 v1 文档为准。

## 实施顺序与验收

1. **本机 Git 交付**。以已有隐藏候选 Commit 为准，删除 Pair 为本机审查生成的 .local.patch。Reviewer 从已固定的对象取得累计差异和本轮差异。按派单保留历史引用，合入或返工后仍可查询，按历史生命周期释放。用真实 Git 测试篡改工作区、历史查询、返工和回滚。旧记录和独立外部仓导入仍可读。
2. **Harness 候选协议**。复用 Drove 的子仓 worktree 与 Buildlink 配置。对每个仓记录路径、基线、完整 Commit 和 Tree，使用临时索引和隐藏引用，聚合清单摘要。对固定对象按需生成差异。验证新增、删除、二进制、模式、分支和目录漂移、缺仓、断线与本地索引保护。
3. **Pair 适配**。在 Git 隔离前识别已绑定的 Harness。预检、创建任务目录、返工复用、固定版本、按摘要确认。主仓保持干净且仍在原基线才允许合入。逐仓记录结果和恢复依据，拒绝不完整审查、过期批准和静默覆盖。通过临时 Harness 与假 Buildlink 进行离线测试。
4. **跨端收口**。Drove 逐步复用同一协议。外部仓能提供受信对象访问方式后再停用手工导入。合入与回滚的结果按仓记录，保留失败现场。远端无连接时明确显示不可用。
5. **构建和设备**。先在正式树合入后持锁增量编译。持久化任务、工程身份、候选摘要、Job ID 和日志偏移，断线查原任务，未知结果禁止自动重复写入。独立完整构建视图需要另行验证 Soong、输出目录、权限和设备桥。桌面端按仓展示差异、任务和授权状态。验收分别记录静态检查、集成构建、设备健康和业务测试。

## 约束与迁移

- Pair 负责审批、返工与上下文。Harness 管理仓库、锁与构建。Buildlink 负责传输、持久任务和设备桥。单仓与多仓都从 Git 生成展示内容。跨独立对象库需要显式对象获取途径。
- 候选提交不能直接移动用户分支。合入须核验同一基线、同一内容和目标分支。多仓操作没有全局原子性，失败后先核对每仓状态。回滚只针对本任务的实际落地提交。
- 兼容旧记录。测试在临时目录中进行，禁止连接真实设备、发布代码或重启用户会话。交付以实际测试结果区分已完成项和后续项。

## 本次交付与边界

| 环节 | 已落地 | 尚需验证或另行开发 |
| --- | --- | --- |
| 单仓 Pair | 从 Git 候选按需生成审查内容，不写 `.local.patch`。按派单保留提交引用。 | 旧历史与独立外部仓导入继续兼容补丁。 |
| 多仓 Pair | 识别主 Harness，按 feature 仓清单建立隔离区。返工复用，下一任务换目录。支持固定、实时、按路径和本轮差异。 | 当前一次准备 feature 的全部声明仓。严格范围越界会保留现场，需修正后重交。 |
| 多仓交付 | Pair 和 Drove 使用同一份候选协议。主会话确认完整摘要，逐仓快进或 revert。Drove 需要审查时保留接口所需的归档。 | 多仓无法整体原子提交。缺少回执时先核查各仓，禁止猜测是否落地。隐藏引用尚未自动回收。 |
| 远端构建 | 调用现有 Buildlink 客户端，不改服务端。合入后显式发起持锁任务，按批次保存 Job ID 和日志偏移。 | 本轮通过本地 Git 和模拟 Buildlink 验证。未连接真实服务器、编译 Android 或操作设备。自动唤醒、桌面逐仓视图与隔离 Soong 构建仍待实现。 |

### 启用和日常操作

使用包含本次变更的 Herdr2 Core 和 AOSP Harness 模板。已部署的工作区先按模板升级流程更新，再在可信的主目录用 `./bin/harness candidate --help` 核对能力。旧 Harness 的 Pair 隔离会明确报错，Drove 兼容原流程。首次绑定、服务端连接和设备授权仍由使用者完成。

1. 从主 Harness 启动 Main 并绑定副手。派单使用 `h2 pair dispatch --verify provider:check "任务说明"`。该验证只检查 Git 对象与任务隔离树是否对应，不代表编译通过。
2. 用 `h2 pair diff --id "$ID"` 审查派单。返工可以加 `--attempt`，查看具体子仓用 `--path frameworks/base`。Git 对象保留在源码机，差异只在查看或审查时生成。
3. 取本轮 `dispatchId` 和 `candidate.commit` 执行 `h2 pair merge --id "$ID" --candidate "$DIGEST"`。多仓的 `DIGEST` 为清单 SHA-256，各仓完整 Git SHA 见 `candidate.providerRepos`。主仓有改动、切换分支或隔离树变化时停止合入。
4. 如需远端编译，在主目录执行 `./bin/harness candidate build --id "$DIGEST" --run "$BATCH" --command "$BUILD_CMD"`。断线后执行 `./bin/harness candidate job --id "$DIGEST" --run "$BATCH"` 和相同参数的 `candidate logs`。同一批次只提交一次。若没有收到 Job ID，先用对应 profile 的 `buildlink jobs list` 核对。
5. 撤销前先执行 `h2 pair rollback --dry-run`。未合入的候选须携带预览返回的 `expectedTree` 及派单 ID 确认丢弃。合入后的回滚须逐仓核对正式树，出现后续提交时停止。

### 复验

两个源码仓并列放置。从 Herdr2 根目录执行以下命令。测试使用临时 Git 仓和隔离的测试会话。Harness 测试覆盖实际文件、权限、二进制、部分合入恢复和模拟日志续读。

```bash
(cd ../aosp-harness && python3 tests/test-harness.py -k candidate)
(cd herdr-core && HARNESS_TEMPLATE_DIR="$(realpath ../../aosp-harness/harness)" \
  cargo test --locked -p herdr2 --test pair --test drove harness_commit_delivery -- --ignored)
```
