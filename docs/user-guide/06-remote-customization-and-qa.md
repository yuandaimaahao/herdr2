# 06. 远程主机、飞书 IM 机器人、深度定制与自动化自检

> 本篇面向希望把 Herdr2 融入重度生产环境的进阶用户：讲解如何通过 SSH 把远程服务器/WSL 统一纳入桌面窗口并一键并行升级、如何扫码接入**飞书 / Lark 机器人**在手机上远程控场、如何热定制外观/布局/Mod 面板，以及如何用内置的隔离沙盒 QA 框架做零污染自动化自检。

---

## 1. 多台主机，汇集在同一个窗口（SSH 远程主机与统一升级）

如果你平时在笔记本上写前端、在 Linux 编译服务器跑重型编译、或在 WSL 里跑容器，传统做法要维护一堆容易断线的 SSH 窗口。

Herdr2 支持把任意能通过 SSH 访问的主机直接接入本机桌面窗口：
- 远端同样运行独立的 `h2` 守护进程，**本机休眠、断网或重启窗口后，远端终端与 ACP 智能体依然在服务器后台持续运行**。
- 重连后工作区、分栏、历史滚动和正在跑的 Agent 状态自动同步恢复。

按 `Ctrl+,` 进入 **「设置 → 主机」**（或点击左侧边栏最底部的 `+ 添加主机`）：

![设置 -> 主机远程管理页](./images/14-settings-machines.png)

### 1.1 通过 CLI 添加与管理远程主机

```bash
# 添加一台 SSH 远程主机（自动检测并在需要时引导安装远端 h2）
h2 machine add buildbox user@192.168.1.50

# 查看所有已配置主机的在线状态与版本
h2 machine ls

# 直接在远程主机上派生无头 ACP 智能体
h2 run --on buildbox --bg --cwd /data/aosp --agent claude --prompt "分析编译失败日志"

# 查看并操作远端会话（使用 <主机名>/<地址> 统一寻址）
h2 ls --on buildbox
h2 read buildbox/a1
h2 attach buildbox/t1
```

> [!TIP]
> 在远程主机上创建的标签页与工作区会自动在桌面左侧按主机分组显示；当你在一个远程工作区里按 `Ctrl+V` 粘贴本地截图时，Herdr2 还会自动把图片同步为远端临时文件并把路径贴进终端！

### 1.2 本机 + SSH 远端并行一键升级与技能同步

当发布新版本时，你不需要挨台机器手动登录更新：
- **桌面右上角一键升级**：点击窗口右上角的 **Update / 更新** 按钮，支持将本机与所有已连接 SSH 远程主机的 `h2` 守护进程及桌面端**并行一键升级**（后台运行中的终端与 Agent 零中断）；遇到特殊网络或自定义环境时，还可选 **AI Update**（自选 Agent、模型与思考强度自动完成升级排障）。
- **自动同步已安装 Skills**：无论通过桌面 OTA 更新还是运行命令行 `h2 update`（或 `h2 machine update <name>`），升级完成后都会自动调用 `h2 skill sync`，将已注入各编码助手目录的 Herdr2 配套技能同步至新版本。

---

## 2. 飞书 / Lark 机器人远程桥接（设置 → IM 机器人 / `h2 im`）

离开电脑去开会、通勤路上或在外面吃饭时，家里或开发机上的 Agent 卡在权限确认、向你提问，或者跑完了一轮任务想接着派下一单？

打开 **`设置 → IM 机器人（IM Bots）`**，Herdr2 原生内置了零门槛的 **飞书 / Lark 机器人桥接**：

### 2.1 为什么零折腾？
- **📱 扫码一键创建应用**：点击界面上的 **「📱 扫码一键创建应用」**（或执行 `h2 im login <id>`），直接用手机飞书扫码即可自动完成机器人应用创建与凭据绑定，无需手工配置繁琐回调。
- **官方 WS 长连接，免公网 IP / 免内网穿透**：基于飞书官方 WebSocket 长连接主动建连，公司内网开发机、家庭 NAS 或合盖前的笔记本无需任何公网端口、域名或 Webhook 隧道即可双向通信。
- **Card 2.0 交互卡片审批与作答**：
  - 当后台 Agent 触发工具权限阻塞时，飞书直接收到带按钮的审批卡片，手机点一下即可放行或拒绝；
  - 当 ACP 会话弹出交互式提问（`elicitation.form`）时，手机端直接收到可交互问题卡片；
  - 支持流式消息实时刷新、Agent 输出中的行内 `data:` 图片自动解码上传显示，以及**首位私聊发信人自动加入白名单**（后续可通过界面或 `h2 im allowlist` 增删白名单成员）。

### 2.2 手机飞书高频控场指令

在飞书与你的 Herdr2 机器人对话中，直接发送以下指令即可远程掌控全局：

| 飞书消息指令 | 作用 |
| --- | --- |
| `/sessions` | 列出当前活跃的终端（`t*`）与无头 ACP 智能体（`a*`）及其状态 |
| `/use <id>` | 将当前聊天默认绑定到指定会话（如 `/use a1`），后续直接发文字即发给它 |
| `@a1 <消息>` 或 `/send <id> <消息>` | 不切换默认绑定，直接向指定会话定向发送一条指令 |
| `/new <提示词> [@工作区\|/路径] [#预设]` | 从手机端直接在指定工作区新建一个无头 ACP 智能体开始干活（如 `/new 排查单测回归 @order-service #codex`） |
| `/diff` | 查看当前绑定会话所在仓库的实时 Git 变更统计与补丁摘要 |
| `/stop` | 立即中断当前绑定会话正在执行的轮次 |

### 2.3 `h2 im` 命令行管理（多平台扩展）

除桌面端聚焦打磨的飞书一键扫码外，底层 `h2 im` CLI 还支持管理 `feishu`、`wechat`、`qq`、`telegram` 机器人账号：

```bash
h2 im status                    # 查看所有 IM 机器人在线状态与当前绑定会话
h2 im add feishu --name my-bot  # 新增飞书机器人配置槽位
h2 im login my-bot              # 启动飞书扫码一键创建与授权流程
h2 im allowlist my-bot          # 查看或管理允许操控机器人的发送者白名单
h2 im test my-bot               # 向最近活跃会话对端发送一条连通性测试消息
h2 im logs my-bot               # 查看近期 IM 桥接诊断日志
```

---

## 3. 外观、三套内置布局与深度定制

Herdr2 桌面端采用独特的设计哲学：**整个界面本身就是一组可读、可克隆、支持秒级热重载的本地文件**（位于 `HERDR2_APP_HOME`，默认 `~/.config/herdr2-app` 或对应平台配置目录，内置 **29 个 JS Mods** 与 **3 个 Frame 屏幕**：`palette`、`settings`、`welcome`）。

### 3.1 开箱即用的外观与布局切换

打开 **「设置 → 外观」**：

![设置 -> 外观与布局配置页](./images/13-settings-look.png)

你可以即时调整：
- **界面语言**：`English` / `简体中文` 实时生效。
- **三套内置布局**（也可用 `Ctrl+Shift+L` 快捷键轮换）：
  1. **`Herdr2`（`main`）**：默认全功能工作台（左侧工作区/智能体/闪念，中间卡片分栏，右侧 `文件 / 变更 / 快照 / 会话 / 任务` 五大研发面板 + `旁路`）。
  2. **`Terminals`**：极简多终端风格（标签融入顶栏，最大化终端可视面积）。
  3. **`Herdr 98`（`win98`）**：复古桌面彩蛋布局，同时也是展示 Mod 强大表现力的完整范例。
- **右侧面板开关**：自由决定工作区默认启用哪些辅助面板（`文件`、`变更`、`快照`、`会话`、`任务`）。
- **外观模式与主题**：跟随系统 / 浅色 / 深色，以及多套内置色彩主题与自定义 `themes/<name>.json`。

### 3.2 克隆布局与编写自定义 Mod（热重载）

Herdr2 内置的布局（`layouts/`）和面板模块（`mods/`）在升级时会自动保持最新；如果你想调整结构或自己写一个专属侧边栏面板（例如「我的 PR 列表」或「服务器 GPU 监控」），**先克隆再编辑**，保存后 1 秒内窗口自动热重载：

```bash
# 克隆默认布局为个人专属布局并立即切换
herdr2 do layout.clone '{"name":"main","as":"my-layout"}'

# 克隆内置文件面板作为自定义 Mod 起点
herdr2 do mod.clone '{"name":"files","as":"my-files"}'

# 静态校验自定义 Mod 的初始描述与原生元素绑定
herdr2 check ~/.config/herdr2-app/mods/my-files

# 热重载所有 Mod（不关闭窗口，也不中断任何终端）
herdr2 do app.reload_mods
```

> [!IMPORTANT]
> **永远可用的逃生舱快捷键：`Ctrl+Alt+Shift+Esc`**
> 无论你把个人布局或快捷键改坏到什么程度，按下 `Ctrl+Alt+Shift+Esc` 都会把异常配置文件备份为 `*.reset-<timestamp>` 并立刻恢复默认 `main` 布局，该快捷键不可被任何配置覆盖。

### 3.3 程序化控制桌面窗口（`herdr2 do` / `herdr2 shot`）

Herdr2 桌面端暴露了完整的本地控制 CLI，非常适合脚本自动化、演示录制或 UI 调试：

```bash
# 列出桌面端全部 108 条受支持命令及其参数说明
herdr2 commands

# 查看当前窗口焦点、工作区与标签页状态（JSON）
herdr2 status
herdr2 ls

# 执行任意窗口命令
herdr2 do app.language '{"language":"zh-CN"}'
herdr2 do files.open '{"path":"/path/to/file.py","line":42}'

# 无需录屏权限，直接截取当前窗口物理像素级 PNG 截图（本手册全部桌面截图均由此生成！）
herdr2 shot ./window-preview.png
```

---

## 4. 隔离沙盒与 AI 自动化 QA 自检（开发者/贡献者指南）

如果你正在二次开发 Herdr2、编写自定义 Mod，或者想在提交代码前验证全链路回归，Herdr2 仓库内置了一套**完全隔离的 AI 自动化测试与回归框架**（`qa/` + `scripts/qa/`，当前活体目录覆盖 **20 项核心特性 / 98 条分层测试用例**）。

### 为什么「零污染」？

所有沙盒测试通过 `scripts/qa/sandbox.sh` 运行，会在 `/var/tmp/herdr2-qa-<name>` 下创建完全独立的 `H2_SESSION`、`XDG_CONFIG_HOME`、`XDG_STATE_HOME`、`HERDR2_APP_HOME`、独立 `Xvfb` 虚拟显示器与随机 `H2_DROVE_PORT`，并主动清除宿主环境变量，**绝对不会影响你当前正在使用的日常 Herdr2 窗口与 `h2` 会话**。

### 常用 QA 命令速查

```bash
# 1. 目录漂移与契约同步检查（确保 130 个 Core OpenRPC、108 个 App 命令、29 个内置 Mod + 3 个 Frame 屏幕全覆盖）
python3 scripts/qa/sync_check.py --drift

# 2. 运行桌面端前端 Mod 单元测试（Bun）
cd herdr-app && bun test scripts/*.test.ts

# 3. 一键跑完整分层自动化测试：
#    L0（静态检查与单测）+ L1（Core 无头 ACP/Pair/Cron/权限/快照/MCP/Drove）
#    + L2（无头 GPUI 桌面端实跑与截图）+ L3（无头 Chrome 探针验证 Drove Web）
python3 scripts/qa/runner.py --tier L0,L1,L2,L3

# 4. 手动操作一个隔离沙盒复现问题并截屏取证，结束后彻底清理
HERDR2_QA_SANDBOX=my-repro bash scripts/qa/sandbox.sh app-up
HERDR2_QA_SANDBOX=my-repro bash scripts/qa/sandbox.sh app do app.settings '{"section":"drove"}'
HERDR2_QA_SANDBOX=my-repro bash scripts/qa/sandbox.sh app shot /tmp/repro.png
HERDR2_QA_SANDBOX=my-repro bash scripts/qa/sandbox.sh clean
```

每次 `runner.py` 运行都会在 `qa/reports/<timestamp>/` 下生成结构化 `results.json`、人类可读 `summary.md` 以及 `evidence/*.png` 真实渲染截图，方便你或 AI Agent 快速对比定位视觉与交互回归。

---

## 结语

至此，你已经完整掌握了 Herdr2 从基础终端工作区、右侧五大研发面板、无头 ACP 智能体与 `/pair` 副手协同、提示词润色与预测、上下文接力与 Git 快照回滚，到 Drove 多智能体编排、SSH 多机合一、飞书 IM 扫码桥接与深度定制的全套能力。

遇到任何不确定的快捷键或命令时，记得随时按下 **`Ctrl+Shift+P`** 搜索命令面板，或在终端中运行 **`h2 --help`** 与 **`herdr2 commands`**。祝开发愉快！

---

**上一篇**：[← 05. Drove 多智能体 DAG 编排](./05-drove-orchestration.md) ｜ [返回手册首页](./README.md)
