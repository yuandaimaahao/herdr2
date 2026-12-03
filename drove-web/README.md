# Herdr2 Drove Web

**Herdr2 Drove Web** 是内置于 `h2` 守护进程的多智能体 DAG 可视化编排与可观测工作台前端（Vite + TypeScript），默认由本机 `h2` 直接托管于 **`http://127.0.0.1:7799`**（可通过环境变量 `H2_DROVE_PORT` 自定义端口，或运行 `h2 drove web` / 在桌面端「设置 → Drove → 打开 Drove 网页」一键打开）。

---

## 7 大专属工作台视图

1. **编排图（DAG Graph）**：全局实时拓扑画布，同屏呈现主控架构师、按角色分组的 Worker 车队、独立审查区与任务流水线（支持依赖连线、`forkFrom` 热上下文继承连线与 `#ref` 数据流高亮）。
2. **编排者（Coordinator）**：全局 Token / USD 预算进度、宿主对话流、消息与 `#contract` 共享契约线程、停滞（Stall）诊断及终态验收状态；顶部总览栏同步展示经服务端真实 ID 验真的 **`RunBriefing` 全局叙事简报**。
3. **任务（Tasks）**：单个任务的 Spec 五要素、AI 精简摘要/完整交付报告、Worktree 隔离规则、Verify 门禁原始日志与 AI 深度诊断。
4. **Worker**：实时监控各 Worker（`W#` / `R#`）绑定的模型、上下文窗口水位、双层角色写入权限边界与流式工具调用轨迹。
5. **审查（Reviews）**：对照作者与异构审查员模型，完整回溯 `static | breaker | hybrid` 三种审查模式下的逐轮 Findings、代码 Diff 切片与三段式 Review 熔断记录。
6. **Daemon 控制面**：查看 `h2` 守护进程状态、Core AI 连通性与熔断器、7 项控制面 AI 策略开关（默认 `conflictPolicy: "auto_worktree"`、`questionMode: "draft"`、`loopDetect: "steer_once"`）、独立控制面 AI 账单与实时事件流。
7. **角色（Roles Matrix）**：只读核对 `Architect` 与各专业角色（`coder` / `tester` / `writer` / `illustrator` / `reviewer` / `researcher`）的权限等级、多候选模型链、擅长标签及历史任务成功率画像。

---

## 控制边界与跨机聚合

- **读写职责分离**：Drove 角色与 AI 助手配置统一在 **Herdr2 桌面端（`设置 → Drove`）** 中修改（Web 端 `PUT /api/agents` 与 `PUT /api/ai/config` 返回 `405 configured_in_app`）；Drove Web 仅提供局部运行控制（如暂停/恢复 Run、停止异常 Worker、移入/还原回收站），业务决策与答复仍留在主 Agent 会话内完成。
- **鉴权注入**：`h2` 托管静态资源时会自动向 `index.html` 注入 `window.__DROVE_TOKEN__`（对应 `~/.local/state/herdr2/<session>/drove/secrets/coordinator.token`），用于保护局部控制接口。
- **SSH 多机联邦聚合**：当本机已通过 `h2 machine` 配对远程 SSH 主机时，本机 `:7799` 会自动汇聚远端 `<machine>/<run_id>`，代理 API 请求并实时转发远端 SSE 事件流（`/api/events`）。
- **零门槛演示模式（`?mock=1`）**：无需启动真实多智能体任务（甚至无需连接后台 `h2`），直接访问 `http://127.0.0.1:7799/?mock=1`（开发态为 `http://127.0.0.1:5173/?mock=1`）即可加载完整交互式演示数据体验全部 7 个页签。

---

## 本地开发与构建

### 1. 前端热更新开发

先确保后台 `h2` 守护进程已启动（默认监听 `127.0.0.1:7799`）：

```bash
h2 server start
```

启动 Vite 开发服务器（自动将 `/api` 与长连接 SSE `/api/events` 代理至 `http://127.0.0.1:7799`）：

```bash
cd drove-web
npm install
npm run dev
```

然后在浏览器打开 `http://127.0.0.1:5173`（或 `http://127.0.0.1:5173/?mock=1`）。

也可以在仓库根目录直接运行监听构建，实时更新由 `h2` 托管的静态产物：

```bash
just dev-web
```

### 2. 生产静态构建

```bash
cd drove-web
npm install
npm run build
```

TypeScript 类型检查（`tsc -b`）通过后，Vite 会将构建产物输出至 **`drove-web/dist`**，由 `h2` 内置 HTTP 服务在 `http://127.0.0.1:7799` 直接提供访问。

> [!TIP]
> 编写自动化测试或沙盒验收时，请通过 `scripts/qa/sandbox.sh`（独立 `H2_SESSION`、`XDG_STATE_HOME` 与随机 `H2_DROVE_PORT`）运行，切勿污染宿主日常 `~/.local/state/herdr2` 状态目录。
