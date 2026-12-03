import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { hc, run, updates, spaces, notify, window, checking, knownAgents } from "herdr";
import { I, fmtVer } from "../catalog.js";

export const updatesActionsMethods = {
  saveReleasesUrl(cx) {
    const val = (this.releasesUrlInput?.value?.() ?? "").trim().replace(/\/+$/, "");
    const cur = (this.person?.releases_url ?? "").trim().replace(/\/+$/, "");
    if (val === cur) return;
    this.change((p) => {
      if (val) p.releases_url = val;
      else delete p.releases_url;
    }, cx);
  },

  triggerUpdateCheck(cx) {
    if (this.waitingUpdateCheck) return;
    const val = (this.releasesUrlInput?.value?.() ?? "").trim().replace(/\/+$/, "");
    const cur = (this.person?.releases_url ?? "").trim().replace(/\/+$/, "");
    const u = typeof updates === "function" ? updates() : {};
    this.pendingUpdateCheckSeq = Number(u?.check_seq ?? 0);
    this.waitingUpdateCheck = true;
    this.updateModal = null;
    cx?.notify?.();
    const startCheck = () => {
      run("app.check_updates");
    };
    if (val !== cur) {
      cx.spawn(async (spawnCx) => {
        const failed = await this.save((p) => {
          if (val) p.releases_url = val;
          else delete p.releases_url;
        });
        if (failed) {
          this.waitingUpdateCheck = false;
          notify({ ...failed, level: "error" });
          spawnCx.notify();
          return;
        }
        startCheck();
        spawnCx.notify();
      });
    } else {
      startCheck();
    }
  },

  cleanCoreVersion(v) {
    if (!v) return "";
    return String(v).trim().replace(/^(?:h2|herdr2|hc)\s+/i, "").split(/\s+/)[0] ?? "";
  },

  updateRemoteMachines(u) {
    const core = u?.core ?? {};
    const targetCore = this.cleanCoreVersion(core.ready || core.version || "");
    const statusList = Array.isArray(u?.machines) ? u.machines : [];
    const liveList = Array.isArray(this.machineList) ? this.machineList : [];
    const byName = new Map();
    for (const m of liveList) {
      if (m && !m.temporary && m.name) byName.set(m.name, { live: m, status: null });
    }
    for (const m of statusList) {
      if (!m || !m.name) continue;
      const prev = byName.get(m.name);
      if (prev) prev.status = m;
      else byName.set(m.name, { live: null, status: m });
    }
    const out = [];
    for (const { live, status } of byName.values()) {
      const name = status?.name ?? live?.name ?? "";
      const target = status?.target ?? live?.target ?? "";
      const version = this.cleanCoreVersion(status?.version ?? live?.version ?? "");
      const rawState = String(status?.raw_state ?? live?.state ?? status?.state ?? "unreachable");
      const why = status?.why ?? live?.why ?? null;
      const unreachable = Boolean(status?.unreachable ?? (rawState === "unreachable" || rawState === "needs_login"));
      const outdated = rawState === "needs_update"
        || Boolean(status?.ready)
        || (Boolean(targetCore) && (!version || this.olderCore(version, targetCore)));
      const needsUpdate = Boolean(status?.needs_update || outdated || unreachable);
      const state = needsUpdate ? "needs_update" : (rawState === "connected" ? "connected" : rawState);
      const ready = status?.ready || (outdated && targetCore ? targetCore : null);
      out.push({
        name,
        target,
        version: version || null,
        state,
        rawState,
        why,
        ready,
        needsUpdate,
        unreachable,
        updating: Boolean(status?.updating),
        error: status?.error ?? null,
      });
    }
    return out;
  },

  localWorkspaceSpace() {
    const all = typeof spaces === "function" ? (spaces() ?? []) : [];
    const active = all.find((s) => s.active && (s.machine ?? null) === null);
    if (active) return active;
    return all.find((s) => (s.machine ?? null) === null) ?? null;
  },

  buildAiUpdatePrompt(u, extraError = null) {
    const app = u?.app ?? {};
    const core = u?.core ?? {};
    const ui = u?.ui ?? {};
    const platform = (typeof window === "function" ? window()?.platform : null) || "unknown";
    const releasesUrl = u?.releases_url || "https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest";
    const remoteMachines = this.updateRemoteMachines(u);
    const errors = [
      extraError ? `Manual update/check error: ${extraError}` : null,
      app.error ? `App update error: ${app.error}` : null,
      ui.error ? `UI bundle error: ${ui.error}` : null,
      core.error ? `Core update error: ${core.error}` : null,
      u?.last_error && u.last_error !== extraError ? `Last check error: ${u.last_error}` : null,
      ...remoteMachines
        .filter((m) => m.error || m.unreachable)
        .map((m) => `Remote ${m.name} (${m.target}) [${m.state}]: ${m.error || m.why || m.rawState}`),
    ].filter(Boolean);

    const remoteSummaryLines = remoteMachines.map((m) => {
      const ver = m.version ? fmtVer(m.version) : "unknown";
      const next = m.ready ? ` -> ${fmtVer(m.ready)}` : "";
      const note = m.unreachable ? ` (unreachable: ${m.why || m.rawState})` : "";
      return `- ${m.name} (${m.target}): herdr2-core ${ver}${next} [${m.state}]${note}`;
    });

    if (this.lang() === "zh-CN") {
      return [
        "手动更新 Herdr2 失败或需要通过本机 AI 从 GitHub 获取最新版本，请你协助完成下载与更新：",
        "",
        "当前环境信息：",
        `- 本机平台：${platform}`,
        `- 本机 Herdr2：${app.version ? fmtVer(app.version) : "未知"}${app.ready ? `（检测到新版本 ${fmtVer(app.ready)}）` : ""}`,
        `- 本机 herdr2-core：${core.version ? fmtVer(core.version) : "未知"}${core.ready ? `（检测到新版本 ${fmtVer(core.ready)}）` : ""}${core.managed ? `（包管理器托管：${core.managed}）` : ""}`,
        `- 配置更新源：${releasesUrl}`,
        "- GitHub 官方发布页：https://github.com/yuandaimaahao/herdr2/releases （OTA 滚动标签：ota-latest）",
        ...(remoteSummaryLines.length > 0 ? ["", "已配置的 SSH 远程主机：", ...remoteSummaryLines] : []),
        ...(errors.length > 0 ? ["", "失败/异常上下文：", ...errors.map((e) => `- ${e}`)] : []),
        "",
        "重要防中断规则（务必遵守）：",
        "- 你当前运行在 `herdr2-core` 的独立 PTY holder 进程内：更新 `herdr2-core` 时必须使用 `h2 update --from <file>` 或 `h2 server restart`（会移交 holder，保持当前终端和你不中断）；严禁执行 `h2 server stop`、`pkill -f herdr2`、`killall herdr2` 或 `taskkill /IM herdr2*`（会误杀 `herdr2-core` / holder 导致当前更新中途终止）。",
        "- 更新过程中不要中途重启或强杀 `herdr2` 桌面窗口；在 Windows 上优先下载压缩包并原地改名替换（如将正在运行的 `herdr2.exe` 改名为 `herdr2.exe.old` 再放入新文件，或写入 `.new` + `.new.json` 供重启切换），避免静默运行会强制关闭进程的 `.exe` 安装向导。",
        "- 请先完整做完下载校验、更新本机 `herdr2-core`、同步 SSH 远程主机、替换本机 `herdr2` 文件以及版本验证，直到全部完成后再告知我重启 Herdr2 桌面窗口（不要在中间步骤重启窗口）。",
        "",
        "请按以下步骤安全执行：",
        "1. 若上方有报错（如网络代理、TLS/证书、权限、GitHub 访问受限等），先排查原因并选择可用方式（如检查环境变量代理、`gh release`、GitHub API 或 `curl`）查询 https://github.com/yuandaimaahao/herdr2/releases 上的最新版本与 `ota-latest` 清单（`app-latest.json`、`core-latest.json`）。",
        "2. 检查本机 `herdr2` 与 `herdr2-core`（`h2`）当前的安装路径与安装方式（如 Linux `.deb` `/opt/herdr2` 或 `~/.local/share/herdr2`、`~/.local/bin/h2`；macOS `Herdr2.app` / Homebrew；Windows `%LOCALAPPDATA%\\Programs\\herdr2` 与 `%LOCALAPPDATA%\\Programs\\h2`）。",
        "3. 从 GitHub Releases 下载与本机系统/架构匹配的最新压缩包/安装包并校验 SHA-256；先用 `h2 update --from <file>`（或 `h2 server restart`）无中断更新本机 `herdr2-core`，并运行 `h2 skill sync` 同步更新本机已安装的配套 Skill，再在磁盘上安全替换/安装 `herdr2` 桌面端文件（如需管理员密码/sudo 请清晰提示或引导）。",
        ...(remoteSummaryLines.length > 0
          ? ["4. 本机 `herdr2-core` 更新完成后，对可达的 SSH 远程主机执行 `h2 machine update <主机名>` 同步更新（会同步刷新远端已安装的配套 Skill），并报告不可达主机的 `needs_update` 原因。"]
          : []),
        `${remoteSummaryLines.length > 0 ? "5" : "4"}. 最后运行 \`herdr2 --version\`、\`h2 --version\`、\`h2 server status\`${remoteSummaryLines.length > 0 ? " 与 `h2 machine ls`" : ""} 验证更新结果；全部验证通过后再提示我重启 Herdr2 桌面窗口以加载新版本界面。`,
      ].join("\n");
    }

    return [
      "Manual Herdr2 update failed or I want local AI assistance to download and install the latest release from GitHub:",
      "",
      "Current environment:",
      `- Platform: ${platform}`,
      `- Local Herdr2: ${app.version ? fmtVer(app.version) : "unknown"}${app.ready ? ` (available: ${fmtVer(app.ready)})` : ""}`,
      `- Local herdr2-core: ${core.version ? fmtVer(core.version) : "unknown"}${core.ready ? ` (available: ${fmtVer(core.ready)})` : ""}${core.managed ? ` (managed by ${core.managed})` : ""}`,
      `- Configured releases URL: ${releasesUrl}`,
      "- Official GitHub Releases: https://github.com/yuandaimaahao/herdr2/releases (rolling OTA tag: ota-latest)",
      ...(remoteSummaryLines.length > 0 ? ["", "Configured SSH remote hosts:", ...remoteSummaryLines] : []),
      ...(errors.length > 0 ? ["", "Failure / error context:", ...errors.map((e) => `- ${e}`)] : []),
      "",
      "CRITICAL — do not interrupt this session mid-update:",
      "- You are running inside a detached `herdr2-core` PTY holder: always update `herdr2-core` with `h2 update --from <file>` or `h2 server restart` (which hands over live holders without killing you). NEVER run `h2 server stop`, `pkill -f herdr2`, `killall herdr2`, or `taskkill /IM herdr2*` (which can kill `herdr2-core` / its holder and abort this session halfway).",
      "- Do NOT restart or kill the `herdr2` desktop GUI mid-update. On Windows, prefer updating from the release archive by renaming `herdr2.exe` -> `herdr2.exe.old` in place (or staging `.new` + `.new.json`) rather than running an interactive `.exe` installer that force-closes running Herdr2 processes.",
      "- Finish all download, verification, local `herdr2-core` update, SSH remote sync, local `herdr2` file replacement, and version checks BEFORE asking me to restart the Herdr2 window.",
      "",
      "Please follow these steps:",
      "1. If there are errors above (proxy, TLS, permissions, GitHub connectivity), diagnose them and fetch the latest release metadata from https://github.com/yuandaimaahao/herdr2/releases (including `ota-latest` manifests `app-latest.json` / `core-latest.json`, GitHub API, or `gh release`).",
      "2. Inspect how `herdr2` and `herdr2-core` (`h2`) are currently installed on this machine (e.g. `/opt/herdr2` `.deb` vs `~/.local/share/herdr2` & `~/.local/bin/h2`, macOS `Herdr2.app`/Homebrew, Windows `%LOCALAPPDATA%\\Programs\\herdr2` & `%LOCALAPPDATA%\\Programs\\h2`).",
      "3. Download the matching OS/architecture release from GitHub, verify SHA-256, update local `herdr2-core` safely via `h2 update --from <file>` / `h2 server restart`, run `h2 skill sync` to refresh already-installed companion skills, and update local `herdr2` files on disk without restarting the GUI mid-update (prompt clearly if elevation/sudo is needed).",
      ...(remoteSummaryLines.length > 0
        ? ["4. After local `herdr2-core` is updated, sync reachable SSH remote hosts via `h2 machine update <name>` (which also refreshes already-installed remote skills) and report any unreachable `needs_update` hosts."]
        : []),
      `${remoteSummaryLines.length > 0 ? "5" : "4"}. Verify with \`herdr2 --version\`, \`h2 --version\`, \`h2 server status\`${remoteSummaryLines.length > 0 ? ", and `h2 machine ls`" : ""}, and only after everything succeeds, let me know to restart the Herdr2 window.`,
    ].join("\n");
  },

  ensureAiUpdateSelection() {
    const options = this.aiUpdateAgentOptions();
    const localProbed = this.localProbedAgents();
    const curId = this.canonicalFixAgentId(this.aiUpdateAgent);
    let chosen = curId ? options.find((o) => o.id === curId) : null;
    if (!chosen) {
      chosen = options.find((o) => o.ready) ?? options.find((o) => o.installed) ?? options[0] ?? null;
      this.aiUpdateAgent = chosen?.id ?? null;
      this.aiUpdateModel = null;
    } else if (this.aiUpdateAgent !== chosen.id) {
      this.aiUpdateAgent = chosen.id;
    }
    const agent = chosen?.id ?? null;
    const model = String(this.aiUpdateModel ?? "").trim() || null;
    const disabledReason = agent ? this.droveFixEffortDisabledReason(agent, model) : null;
    if (agent && this.aiUpdateEffort && !disabledReason) {
      this.aiUpdateEffort = this.clampEffortFor(agent, model, this.aiUpdateEffort, localProbed);
    }
    return {
      agent,
      model,
      effort: this.aiUpdateEffort ?? null,
      disabledReason,
      option: chosen,
      options,
      localProbed,
    };
  },

  setAiUpdateAgent(agentId, cx) {
    const next = this.canonicalFixAgentId(agentId);
    if (!next) return;
    this.aiUpdateAgent = next;
    this.aiUpdateModel = null;
    if (this.aiUpdateEffort && !this.droveFixEffortDisabledReason(next, null)) {
      this.aiUpdateEffort = this.clampEffortFor(next, null, this.aiUpdateEffort, this.localProbedAgents());
    }
    cx?.notify?.();
  },

  setAiUpdateModel(modelId, cx) {
    const next = String(modelId ?? "").trim() || null;
    this.aiUpdateModel = next;
    const agent = this.canonicalFixAgentId(this.aiUpdateAgent);
    if (agent && this.aiUpdateEffort && !this.droveFixEffortDisabledReason(agent, next)) {
      this.aiUpdateEffort = this.clampEffortFor(agent, next, this.aiUpdateEffort, this.localProbedAgents());
    }
    cx?.notify?.();
  },

  setAiUpdateEffort(effort, cx) {
    const raw = String(effort ?? "").trim().toLowerCase();
    if (!raw || raw === "auto" || raw === "default") {
      this.aiUpdateEffort = null;
    } else {
      const agent = this.canonicalFixAgentId(this.aiUpdateAgent);
      this.aiUpdateEffort = agent
        ? this.clampEffortFor(agent, this.aiUpdateModel, raw, this.localProbedAgents())
        : raw;
    }
    cx?.notify?.();
  },

  loadAiUpdateCatalog(cx) {
    if ((typeof checking === "function" && checking()) || this.aiUpdateCatalogLoading) return;
    const needKnown = typeof knownAgents === "function" && !Array.isArray(this.droveFixKnownAgents?.["__local__"]);
    const hasLocalProbed =
      (Array.isArray(this.aiUpdateLocalProbed) && this.aiUpdateLocalProbed.length > 0) ||
      ((this.droveMachine ?? null) === null && Array.isArray(this.droveData?.agents?.agents) && this.droveData.agents.agents.length > 0);
    const needProbed = !hasLocalProbed && typeof hc === "function";
    if (!needKnown && !needProbed) return;
    this.aiUpdateCatalogLoading = true;
    cx?.notify?.();
    cx.spawn(async (spawnCx) => {
      try {
        await Promise.all([
          needKnown
            ? (async () => {
                try {
                  const list = await knownAgents({});
                  if (Array.isArray(list)) {
                    this.droveFixKnownAgents = { ...(this.droveFixKnownAgents ?? {}), __local__: list };
                  }
                } catch {}
              })()
            : Promise.resolve(),
          needProbed
            ? (async () => {
                try {
                  const snap = await this.droveHcJson(["drove", "probe"], { local: true, timeout: 15000 });
                  if (Array.isArray(snap?.agents) && snap.agents.length > 0) {
                    this.aiUpdateLocalProbed = snap.agents;
                  }
                } catch {}
              })()
            : Promise.resolve(),
        ]);
        this.ensureAiUpdateSelection();
      } finally {
        this.aiUpdateCatalogLoading = false;
        spawnCx?.notify?.();
      }
    });
  },

  openAiUpdatePanel(cx, extraError = null) {
    this.updateModal = null;
    this.aiUpdateOpen = true;
    if (extraError !== undefined) {
      this.aiUpdateExtraError = extraError || null;
    }
    this.ensureAiUpdateSelection();
    this.loadAiUpdateCatalog(cx);
    cx?.notify?.();
  },

  toggleAiUpdatePanel(cx, extraError = null) {
    if (this.aiUpdateOpen) {
      this.aiUpdateOpen = false;
      if (typeof this.picking === "string" && this.picking.startsWith("drove:ai-update-")) {
        this.picking = null;
        this.droveModelSubmit = null;
      }
      cx?.notify?.();
      return;
    }
    this.openAiUpdatePanel(cx, extraError);
  },

  launchAiUpdate(cx, extraError = null, override = null) {
    if (this.aiUpdateLaunching) return;
    const u = typeof updates === "function" ? updates() : {};
    const effectiveError = extraError !== null && extraError !== undefined ? extraError : this.aiUpdateExtraError;
    const selectedAgent = override?.agent !== undefined ? override.agent : this.aiUpdateAgent;
    const selectedModel = override?.model !== undefined ? override.model : this.aiUpdateModel;
    const selectedEffort = override?.effort !== undefined ? override.effort : this.aiUpdateEffort;
    this.updateModal = null;
    this.aiUpdateLaunching = true;
    cx?.notify?.();
    cx.spawn(async (spawnCx) => {
      try {
        const picked = await this.resolveFixAgentLaunch(null, [], selectedAgent);
        if (!picked) {
          notify({
            title: this.tr("No local CLI AI agent found", "未找到本机可用的 AI Agent"),
            body: this.tr(
              "Install at least one local CLI agent (e.g. claude, agy, codex, opencode) to use AI Update.",
              "请先在本机安装至少一个可用的 CLI AI Agent（如 claude、agy、codex、opencode）后再使用 AI 更新。",
            ),
            level: "error",
          });
          return;
        }
        const pickedId = this.canonicalFixAgentId(picked.id || selectedAgent || picked.name);
        let cleanModel = pickedId === "zcode" ? null : (String(selectedModel ?? "").trim() || null);
        const effortDisabled = Boolean(this.droveFixEffortDisabledReason(pickedId, cleanModel));
        let cleanEffort = !effortDisabled && selectedEffort
          ? this.clampEffortFor(pickedId, cleanModel, selectedEffort, this.localProbedAgents())
          : null;
        if (pickedId === "cursor") {
          const resolvedCursor = this.resolveCursorCliModelForLaunch(cleanModel, cleanEffort, this.localProbedAgents());
          cleanModel = resolvedCursor.model;
          cleanEffort = resolvedCursor.effort;
        }
        const prompt = this.buildAiUpdatePrompt(u, effectiveError);
        const tabName = this.tr("AI Update Herdr2", "AI 更新 Herdr2");
        const localSpace = this.targetHomeSpaceForMachine(null);
        const baseLaunchArgs = {
          folder: this.defaultHomeFolderForMachine(null),
          argv: picked.argv,
          task: prompt,
        };
        if (cleanModel) baseLaunchArgs.model = cleanModel;
        if (cleanEffort) baseLaunchArgs.effort = cleanEffort;
        if (localSpace) {
          run("tab.new", { space: localSpace.id, name: tabName, ...baseLaunchArgs });
        } else {
          run("space.new", { ...baseLaunchArgs, tab: tabName });
        }
        this.aiUpdateOpen = false;
        this.aiUpdateExtraError = null;
        this.close();
        const metaParts = [cleanModel, cleanEffort ? this.effortLabel(cleanEffort) : null].filter(Boolean);
        const metaEn = metaParts.length > 0 ? ` (${metaParts.join(" · ")})` : "";
        const metaZh = metaParts.length > 0 ? `（${metaParts.join(" · ")}）` : "";
        notify({
          title: this.tr(`Launched ${picked.name}${metaEn} for AI Update`, `已启动 ${picked.name}${metaZh} 执行 AI 更新`),
          body: this.tr(
            "Downloading and updating Herdr2 / herdr2-core from GitHub in a persistent local workspace tab.",
            "正在本机持久化终端标签页中从 GitHub 获取并更新最新版本。",
          ),
        });
      } catch (e) {
        notify({
          title: this.tr("Failed to start AI Update", "启动 AI 更新失败"),
          body: String(e?.message ?? e),
          level: "error",
        });
      } finally {
        this.aiUpdateLaunching = false;
        spawnCx.notify();
      }
    });
  },

  buildUpdateModal(u) {
    const app = u?.app ?? {};
    const ui = u?.ui ?? {};
    const core = u?.core ?? {};
    const coreCanUpdate = Boolean(core.ready && (core.can_update ?? !core.managed));
    const avail = u?.available ?? null;
    const items = Array.isArray(avail?.items) ? avail.items : [];
    const fallbackItems = [];
    if (items.length === 0) {
      if (app.ready) fallbackItems.push({ kind: "app", current: app.version, next: app.ready, notes: app.notes });
      else if (ui.ready) fallbackItems.push({ kind: "ui", current: ui.version, next: ui.ready, notes: ui.ready_notes });
      if (coreCanUpdate) fallbackItems.push({ kind: "core", current: core.version, next: core.ready, notes: core.notes });
      for (const m of this.updateRemoteMachines(u)) {
        if (m.ready || m.rawState === "needs_update") {
          fallbackItems.push({
            kind: "remote",
            machine: m.name,
            target: m.target,
            current: m.version,
            next: m.ready ?? (core.ready || core.version || null),
            state: m.state,
            unreachable: m.unreachable,
          });
        }
      }
    }
    const list = items.length > 0 ? items : fallbackItems;
    const nextVersion = avail?.version ?? list[0]?.next ?? null;
    if (nextVersion || list.length > 0) {
      return {
        kind: "available",
        version: nextVersion ?? (core.ready || core.version || app.version || ""),
        notes: avail?.notes ?? list[0]?.notes ?? null,
        restart: Boolean(avail?.restart ?? Boolean(app.ready)),
        needsElevation: Boolean(
          avail?.needs_elevation ?? (app.ready ? app.needs_elevation : coreCanUpdate ? core.needs_elevation : false),
        ),
        items: list,
      };
    }
    if (u?.last_error) {
      return {
        kind: "error",
        message: String(u.last_error),
        missingUrl: !u?.releases_url,
      };
    }
    if (core.ready) {
      return {
        kind: "managed_core_update",
        version: core.ready,
        current: core.version ?? "",
        managed: core.managed ?? "package manager",
        appVersion: app.version ?? "",
      };
    }
    return {
      kind: "up_to_date",
      appVersion: app.version ?? "",
      coreVersion: core.version ?? "",
    };
  },

  syncUpdateCheck(cx) {
    if (!this.waitingUpdateCheck) return;
    const u = typeof updates === "function" ? updates() : null;
    if (!u) return;
    const seq = Number(u.check_seq ?? 0);
    if (!u.checking && seq > this.pendingUpdateCheckSeq) {
      this.waitingUpdateCheck = false;
      this.updateModal = this.buildUpdateModal(u);
    }
  },

  renderUpdateModal(t, cx) {
    const m = this.updateModal;
    if (!m) return null;
    const closeModal = (_e, c) => {
      this.updateModal = null;
      this.handle.focus();
      c.stop_propagation();
      c.notify();
    };
    let title = "";
    let badge = null;
    const lines = [];
    if (m.kind === "available") {
      title = this.tr("Update Available", "发现新版本");
      badge = m.version ? `v${String(m.version).replace(/^v/i, "")}` : null;
      for (const item of m.items ?? []) {
        if (item.kind === "remote") {
          const from = item.current ? `${fmtVer(item.current)} → ` : "";
          const to = item.next ? fmtVer(item.next) : "needs_update";
          const suffix = item.unreachable ? this.tr(" (unreachable · needs_update)", "（不可达 · needs_update）") : "";
          lines.push(`${this.tr("Remote", "远程主机")} ${item.machine} (herdr2-core)：${from}${to}${suffix}`);
          continue;
        }
        const label = item.kind === "app"
          ? "Herdr2"
          : item.kind === "ui"
            ? this.tr("UI Bundle", "UI 热更新包")
            : "herdr2-core";
        const from = item.current ? `v${String(item.current).replace(/^v/i, "")} → ` : "";
        const to = `v${String(item.next).replace(/^v/i, "")}`;
        lines.push(`${label}：${from}${to}`);
      }
      if (m.notes) lines.push(String(m.notes));
      if (m.needsElevation) {
        lines.push(
          this.tr(
            "Installed in a system directory — your administrator password will be requested to apply the update.",
            "当前安装在系统目录中，更新时将弹出系统管理员密码验证框以完成替换。",
          ),
        );
      }
      lines.push(
        m.restart
          ? this.tr(
              "Downloading runs in the background; local Herdr2 / herdr2-core, already-installed skills, and all SSH remote hosts will sync automatically while terminals stay alive.",
              "点击更新后将在后台自动更新本机（herdr2 与 herdr2-core）、同步已安装的 Skill 与所有 SSH 远程主机的 herdr2-core，就绪后自动重启切换，现有终端会话不会中断。",
            )
          : this.tr(
              "Applies live in the background and syncs already-installed skills and all SSH remote hosts without restarting Herdr2 or interrupting terminals.",
              "点击更新后将在后台自动免重启生效，并同步更新已安装的 Skill 与所有 SSH 远程主机的 herdr2-core，不会中断现有终端会话。",
            ),
      );
    } else if (m.kind === "managed_core_update") {
      title = this.tr("Core Update Available", "发现 Core 新版本");
      badge = m.version ? `v${String(m.version).replace(/^v/i, "")}` : null;
      const from = m.current ? `${fmtVer(m.current)} → ` : "";
      const to = m.version ? fmtVer(m.version) : "";
      lines.push(`herdr2-core：${from}${to}`);
      const mgr = String(m.managed ?? "package manager");
      const cmdHint = mgr === "homebrew"
        ? "brew upgrade herdr2"
        : mgr === "mise"
          ? "mise upgrade herdr2"
          : mgr === "nix"
            ? this.tr("update herdr2 in your Nix configuration", "在 Nix 配置中升级 herdr2")
            : this.tr("update via your system package manager or reinstall the latest package", "请通过系统包管理器升级，或重新安装最新安装包");
      lines.push(
        this.tr(
          `Herdr2${m.appVersion ? ` (${fmtVer(m.appVersion)})` : ""} is up to date, but herdr2-core is managed by ${mgr}. Upgrade it via: ${cmdHint}. You can also use AI Update below.`,
          `Herdr2 桌面端${m.appVersion ? `（${fmtVer(m.appVersion)}）` : ""}已是最新版，但 herdr2-core 当前由 ${mgr} 托管。请执行升级：${cmdHint}，或点击下方「AI 更新」协助处理。`,
        ),
      );
    } else if (m.kind === "error") {
      title = this.tr("Update Check Failed", "检查更新失败");
      lines.push(
        m.missingUrl
          ? this.tr("Please enter a valid update URL first.", "请先填写有效的更新地址。")
          : m.message,
      );
    } else {
      title = this.tr("Already Up to Date", "已是最新版本");
      const cur = [
        m.appVersion ? `Herdr2 ${fmtVer(m.appVersion)}` : null,
        m.coreVersion ? `Core ${fmtVer(m.coreVersion)}` : null,
      ].filter(Boolean).join(" · ");
      lines.push(
        cur
          ? this.tr(`You are running the latest version (${cur}).`, `当前已是最新版本（${cur}）。`)
          : this.tr("You are already running the latest version.", "当前已是最新版本。"),
      );
    }

    const actions = h_flex()
      .w_full()
      .justify_end()
      .gap(8)
      .pt(6);
    if (m.kind === "available") {
      actions
        .child(this.button(t, "st-update-modal-cancel", this.tr("Later", "暂不更新"), closeModal))
        .child(
          this.button(
            t,
            "st-update-modal-ai",
            this.tr("✨ AI Update", "✨ AI 更新"),
            (_e, c) => {
              c.stop_propagation();
              this.openAiUpdatePanel(c, null);
            },
          ),
        )
        .child(
          div()
            .id("st-update-modal-confirm")
            .px(14)
            .py(6)
            .rounded(7)
            .cursor_pointer()
            .bg(t.accent)
            .text_color(t.accent_foreground)
            .text_size(13)
            .font_semibold()
            .hover((s) => s.opacity(0.9))
            .on_click((_e, c) => {
              this.updateModal = null;
              this.handle.focus();
              run("app.update");
              c.stop_propagation();
              c.notify();
            })
            .child(this.tr("Update Now", "立即更新")),
        );
    } else if (m.kind === "managed_core_update") {
      actions
        .child(this.button(t, "st-update-modal-ok", this.tr("Close", "关闭"), closeModal))
        .child(
          div()
            .id("st-update-modal-ai")
            .px(14)
            .py(6)
            .rounded(7)
            .cursor_pointer()
            .bg(t.accent)
            .text_color(t.accent_foreground)
            .text_size(13)
            .font_semibold()
            .hover((s) => s.opacity(0.9))
            .on_click((_e, c) => {
              c.stop_propagation();
              this.openAiUpdatePanel(c, null);
            })
            .child(this.tr("✨ AI Update", "✨ AI 更新")),
        );
    } else if (m.kind === "error") {
      actions
        .child(this.button(t, "st-update-modal-ok", this.tr("Close", "关闭"), closeModal))
        .child(
          div()
            .id("st-update-modal-ai")
            .px(14)
            .py(6)
            .rounded(7)
            .cursor_pointer()
            .bg(t.accent)
            .text_color(t.accent_foreground)
            .text_size(13)
            .font_semibold()
            .hover((s) => s.opacity(0.9))
            .on_click((_e, c) => {
              c.stop_propagation();
              this.openAiUpdatePanel(c, m.message);
            })
            .child(this.tr("✨ AI Update from GitHub", "✨ AI 从 GitHub 更新")),
        );
    } else {
      actions.child(
        div()
          .id("st-update-modal-ok")
          .px(14)
          .py(6)
          .rounded(7)
          .cursor_pointer()
          .bg(t.accent)
          .text_color(t.accent_foreground)
          .text_size(13)
          .font_semibold()
          .hover((s) => s.opacity(0.9))
          .on_click(closeModal)
          .child(this.tr("OK", "知道了")),
      );
    }

    return div()
      .id("st-update-modal-backdrop")
      .absolute()
      .inset_0()
      .flex()
      .items_center()
      .justify_center()
      .bg("#00000073")
      .on_click(closeModal)
      .child(
        v_flex()
          .id("st-update-modal")
          .w(420)
          .p(20)
          .gap(12)
          .rounded(12)
          .bg(t.surface)
          .border_1()
          .border_color(t.border)
          .shadow_lg()
          .on_click((_e, c) => c.stop_propagation())
          .child(
            h_flex()
              .items_center()
              .gap(8)
              .child(div().text_size(15).font_semibold().text_color(t.foreground).child(title))
              .when(Boolean(badge), (el) =>
                el.child(
                  div()
                    .px(7)
                    .py(2)
                    .rounded(5)
                    .bg(t.raised)
                    .border_1()
                    .border_color(t.border)
                    .text_size(12)
                    .font_semibold()
                    .text_color(t.accent)
                    .child(badge),
                ),
              ),
          )
          .child(
            v_flex()
              .gap(6)
              .children(
                lines.map((line) =>
                  div().text_size(13).line_height("19px").text_color(t.muted).child(line),
                ),
              ),
          )
          .child(actions),
      );
  },
};
