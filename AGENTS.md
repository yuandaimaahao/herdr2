# Herdr2 仓库协作指南

本文件适用于整个仓库。修改 Core 或桌面端前，先读 [herdr-core/AGENTS.md](herdr-core/AGENTS.md) 或 [herdr-app/AGENTS.md](herdr-app/AGENTS.md)，并查看对应目录是否有 `AGENTS.local.md`。子目录的具体约定优先。

开始前用 `git status --short` 确认已有改动。只修改任务涉及的内容，保留他人未提交的工作。提交时沿用小写 Conventional Commits，例如 `fix(drove): …`。

## 代码放在哪里

- **Core** 在 `herdr-core/crates/herdr2/src/`，负责守护进程、`h2` CLI、RPC、Pair 和 Drove。无头 ACP Agent（`a*`）只走 stdio NDJSON，不分配 PTY、不抓取终端画面。交互终端（`t*`）由 `holder` 和 `pty_reg` 管理。
- **共享协议** 在 `crates/herdr-proto/src/`。Core 和 App 共用帧编解码、事件与端点逻辑。新增 Core 事件时同步更新 `events.rs` 的 `EventKind` 和解析逻辑，检查订阅端与测试。
- **桌面端** 的窗口、终端渲染和公共 API 在 `herdr-app/src/`。面板、菜单和交互流程优先写在 `herdr-app/defaults/mods/` 或 `frame/`，复用 `defaults/shared/`。Mod 使用 GPUI Kit，以 `defaults/gpui-kit.d.ts` 和 `defaults/herdr.d.ts` 为准，不依赖 DOM 或 Node.js API。
- **Drove Web** 在 `drove-web/src/`，由 Core 提供静态资源。改动 `herdr-core/crates/herdr2/src/drove/` 的 HTTP 接口时，一并核对前端类型和契约测试。**VS Code 扩展** 在 `herdr-vscode/src/`，涉及快照、回滚或事件流时检查扩展的调用方式。

新增 Rust、JS、TS 源文件遵守 48 KiB 上限。旧文件过大时按职责拆分，避免为通过检查而放宽 `scripts/arch_guard_baseline.json`。Core 和 App 共用 `vendor/ghostty/`，第三方源码补丁记录在 [vendor/PATCHES.md](vendor/PATCHES.md)。

## Pair 主会话兜底检查

在 Herdr2 主会话中（设置了 `H2_TERMINAL_ID`，且 `H2_PAIR_ROLE` 未设置或不是 `sub`/`reviewer`/`explorer` 等子角色），开工前以及会话中途绑定时主动运行 `h2 pair status --compact` 兜底，避免 hook 未触发时漏掉绑定。若返回 `manualCliMain: true`，当前主会话不能添加或启动副手。需要使用 Pair 时，提示用户点击 Herdr2 标签栏「+」（新建智能体或终端），选择智能体，在新会话添加副手。核对绑定状态、已有任务和 `cwd`；精简结果不够时再读完整 `h2 pair status`。未绑定、命令不可用或调用失败时按正常工作继续，不自动绑定、不自动授权，也不重复派单。

## 同步接口和文档

| 变更 | 同步操作 |
| --- | --- |
| Core RPC 方法、参数或返回值 | 在 `herdr-core/` 运行 `H2_UPDATE_SCHEMA=1 cargo test --locked -p herdr2 --test m0`，审查生成的 `schema/h2.openrpc.json` 差异。 |
| CLI 或窗口命令 | 在 `herdr-core/` 运行 `just docs`，或在 `herdr-app/` 运行 `just docs-generate`。各自的 `docs/commands.md` 由工具生成，在对应目录用 `just docs-check` 验证。 |
| Agent 可用的功能 | 更新对应的 [h2 手册](herdr-core/crates/herdr2/src/SKILL.md) 或 [桌面端手册](herdr-app/src/SKILL.md)，并检查 `skills/` 和 `docs/user-guide/` 的相关说明。 |
| 桌面端命令、设置、布局或 Mod 能力 | 同步更新 [随应用分发的用户指南](herdr-app/defaults/AGENTS.md) 和受影响的类型声明。该指南会写入用户配置目录，仓库开发规则放在本文件或模块指南中。 |
| QA 覆盖的功能或接口 | 更新 `qa/features.yaml` 和相关 `qa/cases/*.yaml`，在根目录用 `just qa-catalog` 生成 `qa/CATALOG.md`，用 `just qa-drift` 检查遗漏和过期条目。 |

发布说明统一维护在根目录 `CHANGELOG.md`，沿用中英双语格式。发布流程见 [发布指南](skills/herdr2-release/SKILL.md)。

## 按改动范围验证

根目录没有 Cargo 工作区。进入表中目录分别执行命令。Rust 使用 stable，Zig 和 Linux 系统依赖参照 [CI 配置](.github/workflows/ci.yml)。两个 npm 项目首次构建前分别运行 `npm ci`。Core 会打包 Drove Web，跨端验证时先构建前端。

| 工作目录 | 验证命令 |
| --- | --- |
| 仓库根目录 | `python3 scripts/arch_guard.py`（含 QA 契约检查，需 PyYAML） |
| 仓库根目录，修改 Python 脚本 | `python3 -m unittest discover -s scripts -p "test_*.py"` |
| `crates/herdr-proto/` | `cargo test --locked`，共享协议变更还要验证 Core 和 App |
| `herdr-core/` | `cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked` |
| `herdr-app/` | `bun scripts/run-mod-tests.ts`、`cargo test --locked` |
| `drove-web/` | `npm run build && bun test` |
| `herdr-vscode/` | `npm run compile && bun test ./test` |

根目录 `just test` 串行运行架构检查、Python 测试、两个前端项目及 Core、App 测试。没有安装 `just` 时可按上表执行，其他任务的底层命令见 [justfile](justfile)。交付时说明实际运行的检查、结果和未验证项。

## 隔离运行时测试

不要停止或重启用户正在运行的 `h2`、`herdr2` 或旧版 `hc`，不要向真实桌面注入键鼠事件。`just install`、`just dev-core`、`just dev-app` 和 `just hot-sync` 可能改动本机安装或运行中的会话，不能用作常规测试。

Linux 上手动验证守护进程或窗口时，从仓库根目录使用 [QA 沙盒](scripts/qa/sandbox.sh)。`HERDR2_QA_SANDBOX` 填实例名，脚本会隔离会话、配置和显示环境。以下示例在子 Shell 退出时清理本次沙盒。

```bash
(
  set -e
  export HERDR2_QA_SANDBOX="check-$$-$(date +%s)"
  trap 'scripts/qa/sandbox.sh clean' EXIT
  scripts/qa/sandbox.sh app-up
  scripts/qa/sandbox.sh app ls
  scripts/qa/sandbox.sh invariants
)
```

只测 Core 时用 `core-up` 启动，通过 `scripts/qa/sandbox.sh h2 <参数>` 调用 CLI，保留退出清理逻辑。
