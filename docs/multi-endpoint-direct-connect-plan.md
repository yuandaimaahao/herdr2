# Herdr2 多节点平级直连与全通道文件架构改造方案（CoreMux + 独立 IM 守护 + Remote-FS）

## 1. 背景与现状痛点

当前 Herdr2 在多环境（特别是 **Windows 桌面 + WSL2 + 远程 SSH Linux 服务器**）下采用「**单主核中转（Hub-and-Spoke Relay）**」拓扑：

1. **连接拓扑单点中转**：桌面端 `herdr-app`（[`hc.rs`](../herdr-app/src/hc.rs)）仅持有单个 `Arc<Core>` 连接到本机 `h2.exe`；WSL（如 `ubuntu-wsl`）与远程 SSH 主机均挂载在本机 `h2.exe` 下，依靠 [`remote.rs`](../herdr-core/crates/herdr2/src/remote.rs) 维护裁剪后的 `mirrors` / `terminal_mirrors` 二道贩子快照表并二次转发 RPC。
2. **远端/WSL「二等公民」信息损耗**：`TerminalPublic` 镜像表未携带本机守护进程已能解析的 `agent_type / model / effort` 与 Transcript 摘要，导致跨机查看 `/agents` 或首帧回复需要额外补洞反查。
3. **飞书网关与单侧 Core 生命周期耦合**：`im` 模块寄生在单个 `h2` 守护进程内部且在途监听游标仅存于内存；一旦热更新或重启宿主 `h2.exe`，飞书 WS 长连接随之闪断，正在等待远端/WSL 完成的流式回复直接断片。
4. **远程与 WSL 文件能力半残缺**：
   - 右侧 `Files` 面板虽支持 `{ on: "<machine>" }`，但 [`mods.rs`](../herdr-app/src/mods.rs) 中的 `run_remote_read_raw` 每次读取文件/图片都要临时拉起 `machine.exec` -> `sh -c "head -c ..."` 子进程，开销高且不支持流式大文件；
   - [`files.rs`](../herdr-app/src/files.rs) 的 `watchFolder(path)` 完全忽略 `on` 参数并直接调本地 `Path::canonicalize`，导致 **WSL 与 SSH 远程工作区无法实时监听文件树新增/修改**；
   - 飞书收发图片与 `@send_file` 依赖宿主本机磁盘路径，遇到 WSL（`/home/...`）或远程 SSH Linux 主机时无法直接收发附件。

---

## 2. 目标架构总览

对标 **VS Code `Remote-SSH / Remote-WSL`** 的核心思想：**控制面（App / IM 网关）与执行面（各节点的 `h2` 守护进程）彻底解耦；每一台机器（本机 Windows、本机 WSL、任意远程 SSH Linux/macOS）的 `h2` 都是完全平级的一等执行核，所有 RPC、终端流、事件流与文件字节流全部走各自直连的 `h2 connect` 管道，全程不做任何跨系统路径转换。**

```mermaid
flowchart TB
    subgraph Clients["客户端控制面（同构平级直连）"]
        APP["桌面端 herdr2 (GPUI)"]
        IM["独立常驻网关 h2 im-daemon\n(Feishu / WeChat / QQ / TG)"]
    end

    MUX["共享多路直连层 crates/herdr-mux (CoreMux)\n• 按 <endpoint>/<id> 透明剥离/冠回前缀\n• 独立重连状态机 + 并发列表聚合 + 统一事件流"]

    APP --> MUX
    IM --> MUX

    MUX -- "Line 1: h2.exe connect\n(本机 stdio 帧管道)" --> WIN["本机执行核 Windows h2.exe\n原生路径 D:\\..."]
    MUX -- "Line 2: wsl.exe -d <distro> -- h2 connect\n(WSL stdio 帧管道)" --> WSL["WSL 执行核 Linux h2\n原生路径 /home/..."]
    MUX -- "Line 3..N: ssh -T <host> h2 connect\n(SSH stdio 帧管道)" --> SSH["远程服务器执行核 Linux/macOS h2\n原生路径 /home/..."]
```

### 核心设计原则
1. **一跳直达，零镜像裁剪**：操作 `ubuntu-wsl/t11w` 或 `devbox/a3` 时，`CoreMux` 直接把请求发往 `Line 2` 或 `Line 3` 的原生本地接口，拿到的 100% 是一手原生数据。
2. **零路径转换（Pure Channel FS）**：像 VS Code Remote-SSH 一样，路径永远保持目标执行核所在操作系统的原生格式（Linux 永远是 `/home/...`，Windows 永远是 `D:\...`）；目录树、代码编辑、图片渲染、实时目录监听（`inotify`/`FSEvents`）、飞书双向收发图片/附件全部通过目标线路的 `fs.*` RPC 传输字节流。
3. **故障域与重启隔离**：
   - `h2 im-daemon` 独立常驻：重启或热更新任意一端 `h2` 执行核时，飞书机器人**不断连、不丢在途会话**，仅后台自动重连该条 `EndpointLine`；
   - 某台远程 SSH 服务器断网或休眠时，仅该节点标记为 `offline`，绝不阻塞本机与 WSL 的列表查询和 UI 响应。
4. **上层无感兼容**：对外完全保留 `<endpoint>/a1`、`<endpoint>/t1`（本机为 `a1`、`t1`）的地址格式，桌面端 20+ 个窗口模块与 29 个内置 JS Mods 无需推倒重写。

---

## 3. 详细模块与协议设计

### 3.1 共享端点注册表（`endpoints.json`）

将原先绑定在单侧 `state/machines.json` 的机器配置提升为用户级共享注册表，供 `herdr-app`、`h2 im-daemon` 与 `h2` CLI 共同读写并实时监听变更：

- **存放路径**：
  - Linux / macOS：`~/.config/herdr2/endpoints.json`
  - Windows：`%APPDATA%\herdr2\endpoints.json`
- **数据结构**：
  ```json
  {
    "version": 1,
    "endpoints": [
      {
        "name": "local",
        "kind": "local",
        "enabled": true
      },
      {
        "name": "ubuntu-wsl",
        "kind": "wsl",
        "distro": "Ubuntu",
        "session": null,
        "enabled": true
      },
      {
        "name": "devbox",
        "kind": "ssh",
        "target": "zzh@10.12.34.56:22",
        "via": false,
        "session": null,
        "enabled": true
      }
    ]
  }
  ```
- **无缝自动迁移**：首次启动若 `endpoints.json` 不存在，自动导入现有 `state/machines.json` 中的全部 WSL 与 SSH 节点（保留原有名称如 `ubuntu-wsl`、永久 `id` 与 `host`），并支持本机自动探测已安装 `h2` 的 WSL 发行版。

---

### 3.2 新增共享多路客户端库：`crates/herdr-mux`

在顶层 `crates/` 下新建轻量公共库 `herdr-mux`（依赖 `herdr-proto`，零 GUI 依赖，遵守单文件 `< 48 KiB` 架构红线），同时服务于 `herdr-app`（同步/GPUI 通道桥接）与 `h2 im-daemon`（Tokio 异步）：

| 子模块 | 核心职责 |
| --- | --- |
| `crates/herdr-mux/src/endpoint.rs` | 定义 `EndpointSpec`（`Local` / `Wsl` / `Ssh`）与跨平台拨号器：Windows 下统一加 `CREATE_NO_WINDOW`，SSH 默认复用了带 ControlMaster/保活参数的 `ssh -T <target> h2 connect`，WSL 执行 `wsl.exe -d <distro> -- sh -lc 'exec ~/.local/bin/h2 connect \|\| exec h2 connect'`。 |
| `crates/herdr-mux/src/line.rs` | 管理单条多路复用帧连接（Channel 0 JSON-RPC + 动态字节流 Channel）：完成 `hello({"framed": true})` 握手、版本与特性校验、15s 心跳检测、断线指数退避重连（`200ms -> 5s`），并维护单节点状态 `Connecting \| Online \| NeedsUpdate \| Offline { why }`。 |
| `crates/herdr-mux/src/router.rs` | 地址解析与前缀重写器：<br>• 入参路由：收到 `"ubuntu-wsl/t11w"` 或 `{ "on": "ubuntu-wsl" }` → 定位 `ubuntu-wsl` 线路，将参数中的 `"ubuntu-wsl/t11w"` 剥离为 `"t11w"` 直发目标核；<br>• 出参归一化：将非 `local` 线路返回的 `address`、`parent`、`children` 自动冠回 `"ubuntu-wsl/"` 前缀。 |
| `crates/herdr-mux/src/events.rs` | 为每条 `Online` 线路独立维护一条 `events.subscribe` 订阅流，将各节点的一手事件（`created`, `status`, `turn`, `transcript`, `fs_changed`, `missed`）冠以前缀后汇入统一的客户端事件总线；单条线路重连仅刷新该节点自身快照，不影响其他在线节点。 |
| `crates/herdr-mux/src/mux.rs` | 对外暴露统一的 `CoreMux` API：`call(method, params)`、`call_on(endpoint, method, params)`、`attach_terminal(addr, ...)`、`list_all_agents()` / `list_all_terminals()`（并发扇出 + 单线超时隔离 `2.5s`）。 |

---

### 3.3 执行核原生协议增强（`herdr-core`）

#### A. `TerminalPublic` / `AgentInfo` 原生携带已解析会话元数据
在每个执行核本地序列化 `TerminalPublic`（[`api/pty.rs`](../herdr-core/crates/herdr2/src/api/pty.rs)）和 `AgentInfo` 时，直接附带该执行核本地实时算好的三项只读元数据字段：
- `agent_type: Option<String>`（规范化类型，如 `agy`、`claude`、`codex`、`dsh`）
- `model: Option<String>`（综合 Transcript → CLI 参数 → 环境变量 → 本机 Provider 配置文件解析出的真实模型）
- `effort: Option<String>`（真实思考强度，含内嵌强度模型自动拆解）

> **效果**：无论是桌面端侧栏还是飞书 `/agents`、回复标头，通过直连线路拿到 `terminal.list` / `agent.list` 的瞬间即拥有 100% 准确的四要素，**零二次反查、零延迟**。

#### B. VS Code Remote-SSH 式原生文件与监听协议（`herdr-core/crates/herdr2/src/api/fs.rs`）
在已有 `file.read` / `file.write` / `file.edit` 基础上，新增 4 个纯管道二进制与目录同步 RPC（均严格操作该执行核本地原生路径，不做跨系统路径拼接）：

1. **`fs.stat`**
   - 入参：`{ "path": "/home/zzh/a.png" }`（支持 `~/` 在该执行核本地展开为对应 `$HOME`）
   - 出参：`{ "exists": true, "kind": "file" | "dir" | "symlink", "size": 18432, "mtime_ms": 179643..., "readonly": false }`
2. **`fs.list`**
   - 入参：`{ "path": "/home/zzh/repo", "max_entries": 500, "respect_gitignore": true }`
   - 出参：返回结构化条目列表（名称、类型、大小、`mtime_ms`）及是否截断，替代慢速 shell 子进程枚举。
3. **`fs.read_bytes` / `fs.write_bytes`**
   - 入参/出参：支持指定 `offset` + `max_bytes`（上限单次 `16 MiB`）读写原始字节（Base64 帧或流式 Channel），写入支持原子替换（`atomic: true`）与权限位（如 `0600` / 临时附件目录）。
   - **直接用途**：
     - 桌面端 `readImageDataUrl` / `readTextFile` 预览远端与 WSL 图片、SVG、代码文件，彻底淘汰 `sh -c "head -c ..."`；
     - 飞书收到用户发来的图片/文件 → 直接调目标线路 `fs.write_bytes` 存入目标机 `<state>/im-inbox/<date>/...`，将目标机原生路径传给 Agent；
     - 远端/WSL Agent 输出 `@send_file: /home/zzh/out.pdf` → 飞书网关校验路径位于安全工作区后，直接调目标线路 `fs.read_bytes` 拉回字节流上传飞书。
4. **`fs.watch` / `fs.unwatch`**
   - 每个 `h2` 执行核内部复用 `notify`（Linux `inotify`、macOS `FSEvents`、Windows `ReadDirectoryChangesW`），按 `150ms` 窗口防抖聚合变更路径，通过当前客户端 `h2 connect` 连接推送 `fs_changed { watch_id, root, paths }` 事件。
   - 桌面端 [`mods.rs`](../herdr-app/src/mods.rs) 的 `watchFolder(path, { on })` 透传 `on` 参数：当 `on` 指向 WSL 或远程 SSH 主机时，自动订阅对应直连管道的 `fs.watch`——**WSL 与远程 Linux 工作区实现与本地完全一致的毫秒级文件树与 Diff 自动刷新**。

---

### 3.4 独立常驻飞书/IM 网关守护进程（`h2 im-daemon`）

1. **独立进程模型与平滑命令兼容**
   - 在 `h2` 二进制中新增子命令 `h2 im-daemon`（拥有独立的 `im-daemon.sock` 与 `im-daemon.pid`，不占用执行核的 `default.sock`）。
   - 现有全部 CLI 与桌面设置页命令（`h2 im status / add / update / remove / start / stop / login / send`）保持 100% 兼容：当调用 `h2 im ...` 时，CLI 自动连接本机 `im-daemon.sock`（未启动则自动拉起后台 `h2 im-daemon`）。
   - **重启解耦**：执行 `h2 server restart`、`h2 update` 或 `scripts/dev.sh hot-sync core` 重启 Windows `h2.exe` / WSL `h2` 执行核时，`h2 im-daemon` 保持在线不退出；若需单独热更 IM 网关本身，执行 `h2 im restart`。
2. **基于 `CoreMux` 的平级多线直连**
   - `ConversationBridge` 底层由单机 `Arc<runtime::Core>` 替换为 `Arc<CoreMux>`：
     - 本机 Windows 会话走 `local` 线路；
     - WSL 会话（`ubuntu-wsl/t11w`）直走 `ubuntu-wsl` 线路；
     - 远程服务器会话（`devbox/a1`）直走 `devbox` SSH 线路。
3. **在途任务小账本持久化（`im.inflight.json`）**
   - 当用户通过飞书向某 Agent 发送消息开启流式卡片时，将 `(account_id, peer_id, target_addr, baseline_turn, card_id, started_ms)` 原子写入 `im.inflight.json`，完成后移除。
   - 即使 `h2 im-daemon` 自身升级重启，启动后也会扫描未完结条目向对应直连线路核对 `turn` 与最新 Transcript，自动结清卡片或补发结果，彻底杜绝“吞最后一条回复”。

---

### 3.5 桌面端 `herdr-app` 接入 `CoreMux` 与多端协同升级

1. **最小侵入替换 `hc::Core`**
   - 将 [`herdr-app/src/hc.rs`](../herdr-app/src/hc.rs) 底层委托给 `herdr_mux::CoreMux`，保持 `AppWindow`、`Terminal` 与 JS Mods 调用的 `core.call(...)`、`core.attach(...)` 签名不变。
   - 终端分屏 `Terminal::attach("ubuntu-wsl/t11w")` 时，`CoreMux` 直接在 `ubuntu-wsl` 直连管道上开启终端字节流 Channel（省去 `herdr-app -> Win h2.exe -> WSL h2` 的双倍内存拷贝与转发延迟，输入回显和刷屏帧率直接提升）。
2. **保留执行核间按需点对点回连（兼容跨机父子 Agent 与 Drove）**
   - 当某个执行核内部的 Agent 通过 `h2 mcp` 显式跨机派生子 Agent（如 `h2 run --on devbox`）时，两台执行核之间仍按共享 `endpoints.json` 按需直连通信，确保跨机父子通知（`CALLS_BACK`）与远程 Drove Worker 100% 正常工作。
3. **跨架构一键升级修复**
   - `h2 update` 与桌面右上角升级按钮直接遍历 `endpoints.json` 中所有直连线路：根据各条线路 `hello` 上报的 `(os, arch)`（如 Windows `x86_64`、WSL/SSH `linux-x86_64`、`linux-aarch64`）分别拉取对应平台的 Release 资产并行升级，彻底解决此前 Windows 主控更新 WSL 报平台不匹配的问题。

---

## 4. 分阶段实施路线图（4 个里程碑）

每一步均可独立编译、通过架构守卫（`scripts/arch_guard.py`）与自动化测试，不影响日常使用：

### Phase 1：执行核原生文件协议与元数据直出（`herdr-core` + `endpoints.json`）
- **改动范围**：
  - 新增 `herdr-core/crates/herdr2/src/api/fs.rs`：实现 `fs.stat`、`fs.list`、`fs.read_bytes`、`fs.write_bytes`、`fs.watch` / `fs.unwatch`；
  - 扩展 `TerminalPublic` / `AgentInfo` 原生输出本机实时解析的 `agent_type`、`model`、`effort`；
  - 在 `crates/herdr-proto` 落地共享 `endpoints.json` 读写与从旧 `machines.json` 的自动无损迁移逻辑。
- **验收标准**：单测覆盖文本/二进制读写、越界保护、`fs.watch` 防抖推送、旧 `machines.json` 自动迁移及 `TerminalPublic` 元数据字段。

### Phase 2：构建共享多路直连引擎 `crates/herdr-mux`
- **改动范围**：
  - 新建 `crates/herdr-mux`，实现 `Local` / `Wsl` / `Ssh` 三类 `EndpointLine` 直连拨号、帧多路复用、断线自动重连、`<endpoint>/` 地址透明路由、并发列表聚合与多源 `events.subscribe` 合流。
- **验收标准**：集成测试同时拉起 3 个模拟 `h2` 守护进程实例（模拟 `local`、`ubuntu-wsl`、`ssh-devbox`），验证单线闪断重连、跨线并发列表、单线超时隔离、终端流直连 Attach 与 `fs.*` 管道读写全部通过。

### Phase 3：飞书/IM 网关独立守护化并切换至 `CoreMux`
- **改动范围**：
  - 新增 `h2 im-daemon` 独立常驻进程入口与 `im-daemon.sock` IPC，`h2 im *` 子命令无缝对接；
  - 将 `im::bridge` 切换至 `CoreMux` 多线直连，接入 `fs.read_bytes` / `fs.write_bytes` 实现 WSL 与 SSH 远端会话的双向飞书图片/文件收发；
  - 落地 `im.inflight.json` 在途流式轮次持久化与重启自动续接；更新 `scripts/dev.sh` 热更新脚本支持独立平滑更新。
- **验收标准**：重启 Windows `h2.exe` 或 WSL `h2` 期间飞书在线不断连、在途任务不丢回复；飞书向 `ubuntu-wsl/t*` 与远程 SSH 会话发图、`@send_file` 回传文件、`/agents` 秒出完整四要素全部通过验证。

### Phase 4：桌面端 `herdr-app` 切换至 `CoreMux` 与全通道 Remote-FS
- **改动范围**：
  - 将 `herdr-app/src/hc.rs` 切换至 `herdr-mux`，终端分屏与 ACP 对话全面走对应节点的直连管道；
  - 升级 `herdr-app/src/mods.rs`：将远端 `readTextFile` / `readImageDataUrl` / `writeTextFile` 切换至原生 `file.read` / `fs.read_bytes` / `file.write`，并为 `watchFolder(path, { on })` 接入远端 `fs.watch` 实时刷新；
  - 修复跨平台多端点并行 `h2 update`，清理 UI 与 IM 层对旧 `mirrors` / `terminal_mirrors` 的历史兼容包袱。
- **验收标准**：Windows 桌面端同时连接本机、WSL 与远程 SSH Linux 主机时，终端直连低延迟、右侧 `Files / Changes` 面板无需任何路径转换即可在 WSL 与远程 Linux 上实时自动刷新文件树、渲染图片与编辑保存，`arch_guard.py` 与全量测试通过。
