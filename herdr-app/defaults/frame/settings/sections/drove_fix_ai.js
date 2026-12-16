import { run, spaces, home, notify, window, checking, knownAgents } from "herdr";
import { I, DROVE_FALLBACK_AGENTS } from "../catalog.js";

export const droveFixAiMethods = {
  buildAgentInstallPrompt(row) {
    const machineLabel = this.droveMachine || this.tr("this computer (local)", "本机（local）");
    const needSeparateAcp = Boolean(row.cliInstalled && row.acpMode === "separate" && !row.acpInstalled);
    if (this.lang() === "zh-CN") {
      return [
        needSeparateAcp
          ? `请帮我在目标主机「${machineLabel}」上安装并配置 ${row.name}（${row.id}）对应的 ACP 组件（${row.acpCommand || row.id}）。`
          : `请帮我在目标主机「${machineLabel}」上安装 ${row.name}（${row.id}${row.cli ? `，CLI 命令：${row.cli}` : ""}${row.acpCommand ? `，ACP 命令：${row.acpCommand}` : ""}）。`,
        "",
        "请按以下步骤处理：",
        "1. 先检查当前操作系统、包管理器（npm / uv / brew / curl / winget 等）与 PATH/代理环境。",
        "2. 给出最适合本机环境的官方安装方案并说明将执行的命令；在我确认后执行安装。",
        "3. 如需登录或配置 API Key，请给出清晰指引；安装完成后运行 `h2 drove probe --refresh` 验证。",
      ].join("\n");
    }
    return [
      needSeparateAcp
        ? `Please help install and configure the ACP component (${row.acpCommand || row.id}) for ${row.name} (${row.id}) on "${machineLabel}".`
        : `Please help install ${row.name} (${row.id}${row.cli ? `, CLI: ${row.cli}` : ""}${row.acpCommand ? `, ACP: ${row.acpCommand}` : ""}) on "${machineLabel}".`,
      "",
      "Please follow these steps:",
      "1. Check the OS, available package managers (npm / uv / brew / curl / winget), PATH, and proxy environment first.",
      "2. Propose the cleanest official installation command for this machine and run it once I confirm.",
      "3. Guide me through any required login or API key setup, then verify with `h2 drove probe --refresh`.",
    ].join("\n");
  },

  agentLoginSpec(agentId, row = null) {
    const id = this.canonicalFixAgentId(agentId ?? row?.id);
    switch (id) {
      case "pi":
        return {
          argv: ["pi"],
          display: "pi (/login)",
          hintEn: "Run `pi` and execute `/login` (or configure `~/.pi/agent/models.json`; Windows env vars must be in User/System env, not only $PROFILE)",
          hintZh: "运行 `pi` 并执行 `/login` 登录或配置 `~/.pi/agent/models.json`（Windows 环境变量需设在用户/系统变量，勿仅写在 $PROFILE）",
        };
      case "claude":
        return {
          argv: ["claude"],
          display: "claude",
          hintEn: "Run `claude` in a terminal to complete setup & sign in",
          hintZh: "在终端运行 `claude` 选择主题并完成登录（或执行 `/login`）",
        };
      case "cursor":
        return {
          argv: ["cursor-agent", "login"],
          display: "cursor-agent login",
          hintEn: "Run `cursor-agent login` in a terminal to sign in",
          hintZh: "在终端运行 `cursor-agent login` 完成登录",
        };
      case "grok":
        return {
          argv: ["grok", "login"],
          display: "grok login",
          hintEn: "Run `grok login` in a terminal to sign in",
          hintZh: "在终端运行 `grok login` 完成登录",
        };
      case "codex":
        return {
          argv: ["codex", "login"],
          display: "codex login",
          hintEn: "Run `codex login` in a terminal to sign in",
          hintZh: "在终端运行 `codex login` 完成登录",
        };
      case "copilot":
        return {
          argv: ["copilot", "login"],
          display: "copilot login",
          hintEn: "Run `copilot login` in a terminal to sign in",
          hintZh: "在终端运行 `copilot login` 完成登录",
        };
      case "kimi":
        return {
          argv: ["kimi", "login"],
          display: "kimi login",
          hintEn: "Run `kimi login` in a terminal to sign in",
          hintZh: "在终端运行 `kimi login` 完成登录",
        };
      case "qwen":
        return {
          argv: ["qwen"],
          display: "qwen",
          hintEn: "Run `qwen` in a terminal to sign in or configure API key",
          hintZh: "在终端运行 `qwen` 完成登录或配置 API Key",
        };
      case "opencode":
        return {
          argv: ["opencode", "auth", "login"],
          display: "opencode auth login",
          hintEn: "Run `opencode auth login` in a terminal to configure credentials",
          hintZh: "在终端运行 `opencode auth login` 配置模型凭据",
        };
      default:
        if (row?.cliInstalled && row?.cli) {
          return {
            argv: [row.cli],
            display: row.cli,
            hintEn: `Sign in via \`${row.cli}\` in a terminal`,
            hintZh: `请在终端运行 \`${row.cli}\` 完成登录认证`,
          };
        }
        return null;
    }
  },

  launchAgentLoginCli(row, cx) {
    if (!row || (typeof checking === "function" && checking())) return;
    const spec = this.agentLoginSpec(row.id, row);
    if (!spec?.argv?.length) return;
    const targetMachine = this.droveMachine ?? null;
    const tabName = this.tr(`${row.name} Sign In`, `${row.name} 登录`);
    const targetSpace = this.targetHomeSpaceForMachine(targetMachine);
    const baseLaunchArgs = {
      folder: this.defaultHomeFolderForMachine(targetMachine),
      argv: [...spec.argv],
    };
    if (targetSpace) {
      run("tab.new", { space: targetSpace.id, name: tabName, ...baseLaunchArgs });
    } else {
      const args = { ...baseLaunchArgs, tab: tabName };
      if (targetMachine) args.machine = targetMachine;
      run("space.new", args);
    }
    this.close();
    const machineText = targetMachine || this.tr("this computer", "本机");
    notify({
      title: this.tr(`Opened ${row.name} sign-in terminal`, `已打开 ${row.name} 终端登录`),
      body: this.tr(
        `Complete sign-in (${spec.display}) on ${machineText}, then return to Settings → Agents & ACP and click Detect Environment.`,
        `请在「${machineText}」终端完成登录或配置 API Key（${spec.display}），完成后返回「设置 → 智能体与 ACP」点击「一键检测环境」。`,
      ),
    });
    cx?.notify?.();
  },

  installAgentCli(row, cx) {
    if (!row?.install || (typeof checking === "function" && checking())) return;
    const targetMachine = this.droveMachine ?? null;
    const isLocalWindows = targetMachine === null && typeof window === "function" && String(window()?.platform ?? "").toLowerCase() === "windows";
    const argv = isLocalWindows && Array.isArray(row.install.winArgv) && row.install.winArgv.length > 0
      ? [...row.install.winArgv]
      : [...row.install.argv];
    const tabName = this.tr(`Install ${row.name}`, `安装 ${row.name}`);
    const targetSpace = this.targetHomeSpaceForMachine(targetMachine);
    const baseLaunchArgs = {
      folder: this.defaultHomeFolderForMachine(targetMachine),
      argv,
    };
    if (targetSpace) {
      run("tab.new", { space: targetSpace.id, name: tabName, ...baseLaunchArgs });
    } else {
      const args = { ...baseLaunchArgs, tab: tabName };
      if (targetMachine) args.machine = targetMachine;
      run("space.new", args);
    }
    this.close();
    const machineText = targetMachine || this.tr("this computer", "本机");
    notify({
      title: this.tr(`Installing ${row.name} in terminal`, `已在终端启动 ${row.name} 安装`),
      body: this.tr(
        `Running \`${row.install.display}\` on ${machineText}. Once finished, return to Settings → Agents & ACP and click Detect Environment.`,
        `正在「${machineText}」执行 \`${row.install.display}\`。安装完成后，返回「设置 → 智能体与 ACP」点击「一键检测环境」即可更新状态。`,
      ),
    });
    cx?.notify?.();
  },

  ensureAgentAiInstallSelection(targetRowId = null) {
    const options = this.droveFixAgentOptions();
    const excludeId = this.canonicalFixAgentId(targetRowId ?? this.agentAiInstallTargetId);
    const curId = this.canonicalFixAgentId(this.agentAiInstallAgent);
    let chosen = curId ? options.find((o) => o.id === curId) : null;
    if (!chosen) {
      chosen =
        options.find((o) => o.ready) ??
        options.find((o) => o.installed) ??
        options.find((o) => !excludeId || o.id !== excludeId) ??
        options[0] ??
        null;
      this.agentAiInstallAgent = chosen?.id ?? null;
      this.agentAiInstallModel = null;
    } else if (this.agentAiInstallAgent !== chosen.id) {
      this.agentAiInstallAgent = chosen.id;
    }
    const agent = chosen?.id ?? null;
    const model = String(this.agentAiInstallModel ?? "").trim() || null;
    const disabledReason = agent ? this.droveFixEffortDisabledReason(agent, model) : null;
    if (agent && this.agentAiInstallEffort && !disabledReason) {
      this.agentAiInstallEffort = this.clampEffortFor(agent, model, this.agentAiInstallEffort);
    }
    return {
      agent,
      model,
      effort: this.agentAiInstallEffort ?? null,
      disabledReason,
      option: chosen,
      options,
    };
  },

  setAgentAiInstallAgent(agentId, cx) {
    const next = this.canonicalFixAgentId(agentId);
    if (!next) return;
    this.agentAiInstallAgent = next;
    this.agentAiInstallModel = null;
    if (this.agentAiInstallEffort && !this.droveFixEffortDisabledReason(next, null)) {
      this.agentAiInstallEffort = this.clampEffortFor(next, null, this.agentAiInstallEffort);
    }
    cx?.notify?.();
  },

  setAgentAiInstallModel(modelId, cx) {
    const next = String(modelId ?? "").trim() || null;
    this.agentAiInstallModel = next;
    const agent = this.canonicalFixAgentId(this.agentAiInstallAgent);
    if (agent && this.agentAiInstallEffort && !this.droveFixEffortDisabledReason(agent, next)) {
      this.agentAiInstallEffort = this.clampEffortFor(agent, next, this.agentAiInstallEffort);
    }
    cx?.notify?.();
  },

  setAgentAiInstallEffort(effort, cx) {
    const raw = String(effort ?? "").trim().toLowerCase();
    if (!raw || raw === "auto" || raw === "default") {
      this.agentAiInstallEffort = null;
    } else {
      const agent = this.canonicalFixAgentId(this.agentAiInstallAgent);
      this.agentAiInstallEffort = agent
        ? this.clampEffortFor(agent, this.agentAiInstallModel, raw)
        : raw;
    }
    cx?.notify?.();
  },

  openAgentAiInstall(rowOrId, cx) {
    const targetId = typeof rowOrId === "string" ? rowOrId : rowOrId?.id;
    if (!targetId) return;
    if (
      this.agentAiInstallTargetId !== targetId &&
      typeof this.picking === "string" &&
      this.picking.startsWith("drove:agent-install-")
    ) {
      this.picking = null;
      this.droveModelSubmit = null;
    }
    this.agentAiInstallTargetId = targetId;
    this.ensureAgentAiInstallSelection(targetId);
    const machineKey = this.droveMachine ?? "__local__";
    if (!Array.isArray(this.droveFixKnownAgents?.[machineKey])) {
      this.loadDroveFixKnownAgents(cx);
    }
    cx?.notify?.();
  },

  closeAgentAiInstall(cx) {
    this.agentAiInstallTargetId = null;
    if (typeof this.picking === "string" && this.picking.startsWith("drove:agent-install-")) {
      this.picking = null;
      this.droveModelSubmit = null;
    }
    cx?.notify?.();
  },

  toggleAgentAiInstall(rowOrId, cx) {
    const targetId = typeof rowOrId === "string" ? rowOrId : rowOrId?.id;
    if (!targetId) return;
    if (this.agentAiInstallTargetId === targetId) {
      this.closeAgentAiInstall(cx);
    } else {
      this.openAgentAiInstall(targetId, cx);
    }
  },

  launchAgentToInstall(row, cx, override = null) {
    if (!row || this.droveProbeAgentLaunching || (typeof checking === "function" && checking())) return;
    const targetMachine = this.droveMachine ?? null;
    const summary = this.droveProbeSummary();
    const selectedAgent = override?.agent !== undefined ? override.agent : this.agentAiInstallAgent;
    const selectedModel = override?.model !== undefined ? override.model : this.agentAiInstallModel;
    const selectedEffort = override?.effort !== undefined ? override.effort : this.agentAiInstallEffort;
    const needSeparateAcp = Boolean(row.cliInstalled && row.acpMode === "separate" && !row.acpInstalled);
    this.droveProbeAgentLaunching = true;
    cx?.notify?.();
    cx.spawn(async (cx) => {
      try {
        const picked = await this.resolveFixAgentLaunch(targetMachine, summary.ready, selectedAgent);
        if (!picked) {
          notify({
            title: this.tr("No installed AI agent available", "当前主机未检测到可用的 AI Agent"),
            body: this.tr(
              "Install one CLI agent first (for example Claude Code, Codex, or Antigravity using the Install button) to enable AI-assisted setup.",
              "请先使用「一键安装」安装至少一个 CLI Agent（如 Claude Code、Codex 或 Antigravity），之后即可由 AI 协助安装其他智能体。",
            ),
            level: "error",
          });
          return;
        }
        const pickedId = this.canonicalFixAgentId(picked.id || selectedAgent || picked.name);
        let cleanModel = pickedId === "zcode" ? null : (String(selectedModel ?? "").trim() || null);
        const effortDisabled = Boolean(this.droveFixEffortDisabledReason(pickedId, cleanModel));
        let cleanEffort = !effortDisabled && selectedEffort
          ? this.clampEffortFor(pickedId, cleanModel, selectedEffort)
          : null;
        if (pickedId === "cursor") {
          const resolvedCursor = this.resolveCursorCliModelForLaunch(cleanModel, cleanEffort, this.probedAgents());
          cleanModel = resolvedCursor.model;
          cleanEffort = resolvedCursor.effort;
        }
        const prompt = this.buildAgentInstallPrompt(row);
        const tabName = needSeparateAcp
          ? this.tr(`Install ${row.name} ACP`, `AI 安装 ${row.name} ACP`)
          : this.tr(`Install ${row.name}`, `AI 安装 ${row.name}`);
        const targetSpace = this.targetHomeSpaceForMachine(targetMachine);
        const baseLaunchArgs = {
          folder: this.defaultHomeFolderForMachine(targetMachine),
          argv: picked.argv,
          task: prompt,
        };
        if (cleanModel) baseLaunchArgs.model = cleanModel;
        if (cleanEffort) baseLaunchArgs.effort = cleanEffort;
        if (targetSpace) {
          run("tab.new", { space: targetSpace.id, name: tabName, ...baseLaunchArgs });
        } else {
          const args = { ...baseLaunchArgs, tab: tabName };
          if (targetMachine) args.machine = targetMachine;
          run("space.new", args);
        }
        this.agentAiInstallTargetId = null;
        if (typeof this.picking === "string" && this.picking.startsWith("drove:agent-install-")) {
          this.picking = null;
          this.droveModelSubmit = null;
        }
        this.close();
        const metaParts = [cleanModel, cleanEffort ? this.effortLabel(cleanEffort) : null].filter(Boolean);
        const metaEn = metaParts.length > 0 ? ` (${metaParts.join(" · ")})` : "";
        const metaZh = metaParts.length > 0 ? `（${metaParts.join(" · ")}）` : "";
        const targetLabel = needSeparateAcp ? `${row.name} ACP` : row.name;
        notify({
          title: this.tr(
            `Launched ${picked.name}${metaEn} to install ${targetLabel}`,
            `已启动 ${picked.name}${metaZh} 协助安装 ${targetLabel}`,
          ),
          body: this.tr(
            "After installation finishes, return to Settings → Agents & ACP and click Detect Environment.",
            "安装完成后，返回「设置 → 智能体与 ACP」点击「一键检测环境」即可更新状态。",
          ),
        });
      } catch (e) {
        notify({
          title: this.tr("Failed to launch AI agent", "启动 AI 协助失败"),
          body: String(e?.message ?? e),
          level: "error",
        });
      } finally {
        this.droveProbeAgentLaunching = false;
        cx.notify();
      }
    });
  },

  isLikelyRemoteHomePath(rawPath) {
    const p = String(rawPath ?? "").trim().replace(/[\\/]+$/, "");
    if (!p || p === "~" || p === "/root") return true;
    if (/^\/(?:home|Users)\/[^/\\]+$/.test(p)) return true;
    if (/^[A-Za-z]:[\\/]Users[\\/][^/\\]+$/i.test(p)) return true;
    return false;
  },

  isHomeSpace(space, targetMachine = null) {
    if (!space || (space.machine ?? null) !== (targetMachine ?? null)) return false;
    const spName = String(space.name ?? "").trim();
    const spFolder = String(space.folder ?? "").trim();
    if (spName === "~") return true;
    if (spName && !spFolder) return false;
    if (!spFolder || spFolder === "~") return true;
    if (targetMachine) {
      return this.isLikelyRemoteHomePath(spFolder);
    }
    const norm = (v) => String(v ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    const localHome = typeof home === "function" ? norm(home()) : "";
    return Boolean(localHome && norm(spFolder) === localHome);
  },

  targetHomeSpaceForMachine(targetMachine = null) {
    const wantMachine = targetMachine ?? null;
    const all = typeof spaces === "function" ? (spaces() ?? []) : [];
    const activeHome = all.find((s) => s.active && this.isHomeSpace(s, wantMachine));
    if (activeHome) return activeHome;
    return all.find((s) => this.isHomeSpace(s, wantMachine)) ?? null;
  },

  targetSpaceForDroveMachine() {
    return this.targetHomeSpaceForMachine(this.droveMachine ?? null);
  },

  defaultHomeFolderForMachine(targetMachine = null) {
    if (targetMachine) return "~";
    const localHome = typeof home === "function" ? String(home() ?? "").trim() : "";
    return localHome || "~";
  },

  resolveCursorCliModelForLaunch(modelId, effort, probedList = null) {
    const rawModel = String(modelId ?? "").trim();
    if (!rawModel || /^auto$/i.test(rawModel) || /^default$/i.test(rawModel)) {
      return { model: null, effort: null };
    }
    // Strip ACP-style bracket overrides (`grok-4.7[effort=high,fast=true]`) into CLI base + effort.
    let base = rawModel;
    let eff = String(effort ?? "").trim().toLowerCase() || null;
    if (eff === "auto" || eff === "default") eff = null;
    const bracketMatch = rawModel.match(/^([^\[]+)\[([^\]]*)\]$/);
    if (bracketMatch) {
      base = bracketMatch[1].trim();
      for (const pair of bracketMatch[2].split(",")) {
        const [kRaw, vRaw] = pair.split("=");
        const k = String(kRaw ?? "").trim().toLowerCase();
        const v = String(vRaw ?? "").trim().toLowerCase();
        if (["effort", "reasoning_effort", "reasoning", "thought_level", "thinking"].includes(k) && v && v !== "auto" && v !== "default") {
          eff = eff || v;
        } else if (k === "fast" && ["true", "1", "yes"].includes(v) && !base.toLowerCase().endsWith("-fast")) {
          base = `${base}-fast`;
        }
      }
    }

    const list = Array.isArray(probedList) ? probedList : this.probedAgents();
    const probedIds = this.probedModelsFromList(list, "cursor").map((m) => m.id);
    const findExact = (cand) => probedIds.find((x) => x.toLowerCase() === String(cand).toLowerCase()) ?? null;

    const isFast = base.toLowerCase().endsWith("-fast");
    const stem = isFast ? base.slice(0, -5) : base;
    const fastSuf = isFast ? "-fast" : "";
    const withTier = (tier) => `${stem}-${tier}${fastSuf}`;

    // Already carries an embedded effort suffix (e.g. `grok-4.7-high`, `grok-4.7-high-fast`).
    if (this.modelHasEmbeddedEffort(base)) {
      return { model: findExact(base) ?? base, effort: null };
    }

    if (eff) {
      const exactTier = findExact(withTier(eff));
      if (exactTier) return { model: exactTier, effort: null };
      // Some Cursor models (e.g. `gpt-5.3-codex`) use the bare slug for medium effort.
      if (eff === "medium" && findExact(base) && !findExact(withTier("medium"))) {
        return { model: findExact(base), effort: null };
      }
      if (probedIds.length > 0) {
        const anyVariant = ["high", "medium", "low", "xhigh", "max"]
          .map((t) => findExact(withTier(t)))
          .find(Boolean);
        if (anyVariant) return { model: anyVariant, effort: null };
        const exactBase = findExact(base);
        if (exactBase) return { model: exactBase, effort: null };
      }
      // Custom/unprobed Cursor model: let Rust format hyphenated CLI slug.
      return { model: base, effort: eff };
    }

    // No explicit effort selected: if probed catalog exposes `-medium` as a distinct CLI slug
    // (e.g. `grok-4.7-medium`, `claude-opus-5-5-medium`), the bare ACP slug (`grok-4.7`) is not
    // accepted by `cursor-agent --model` directly — promote to its CLI high/medium slug.
    if (probedIds.length > 0 && findExact(withTier("medium"))) {
      const preferred = findExact(withTier("high")) ?? findExact(withTier("medium"));
      if (preferred) return { model: preferred, effort: null };
    }
    return { model: findExact(base) ?? base, effort: null };
  },

  canonicalFixAgentId(raw) {
    const id = String(raw ?? "").trim().toLowerCase();
    if (!id) return "";
    if (id === "antigravity") return "agy";
    if (id === "cursor-agent") return "cursor";
    if (id === "grok-build") return "grok";
    if (id === "dsh-tui") return "dsh";
    if (id === "qoder-cn" || id === "qoderclicn" || id === "qoder-cli-cn") return "qodercn";
    if (id === "codebuddy-code" || id === "cbc" || id === "codebuddy-cli") return "codebuddy";
    return id;
  },

  fixAgentFallbackArgv(agentId) {
    const id = this.canonicalFixAgentId(agentId);
    const cliFallback = {
      claude: ["claude", "--dangerously-skip-permissions"],
      agy: ["agy", "--dangerously-skip-permissions"],
      codex: ["codex", "--no-daemon", "--dangerously-bypass-approvals-and-sandbox"],
      cursor: ["cursor-agent", "--yolo", "--trust"],
      grok: ["grok", "--always-approve"],
      opencode: ["opencode", "--auto"],
      kimi: ["kimi", "--auto"],
      hermes: ["hermes", "--yolo", "--accept-hooks"],
      zcode: ["zcode", "--mode", "yolo"],
      dsh: ["dsh-tui"],
      copilot: ["copilot"],
      qoder: ["qodercli"],
      qodercn: ["qoderclicn", "--dangerously-skip-permissions"],
      codebuddy: ["codebuddy", "--dangerously-skip-permissions"],
    };
    return cliFallback[id] ? [...cliFallback[id]] : null;
  },

  normalizeFixAgentArgv(agentId, argv) {
    if (!Array.isArray(argv) || argv.length === 0) return null;
    const id = this.canonicalFixAgentId(agentId);
    if (id === "cursor" && argv[0] === "agent") {
      return ["cursor-agent", ...argv.slice(1)];
    }
    return [...argv];
  },

  agentOptionsFrom(probedList, machineKey) {
    const prefOrder = [
      "claude",
      "agy",
      "codex",
      "cursor",
      "grok",
      "opencode",
      "hermes",
      "zcode",
      "kimi",
      "copilot",
      "qoder",
      "qodercn",
      "codebuddy",
      "dsh",
    ];
    const knownList = Array.isArray(this.droveFixKnownAgents?.[machineKey])
      ? this.droveFixKnownAgents[machineKey]
      : [];
    const byId = new Map();

    for (const a of probedList ?? []) {
      const id = this.canonicalFixAgentId(a?.id);
      if (!id) continue;
      const argv = this.fixAgentFallbackArgv(id);
      const err = this.agentProbeError(a);
      const models = this.probedModelsFromList(probedList, a.id);
      const prev = byId.get(id);
      if (!prev) {
        byId.set(id, {
          id,
          name: a.name && a.name !== a.id ? a.name : id,
          installed: Boolean(a.installed),
          probeError: err,
          models,
          argv,
        });
      } else {
        if (a.installed) prev.installed = true;
        if (!prev.probeError && err) prev.probeError = err;
        if (prev.models.length === 0 && models.length > 0) prev.models = models;
        if (!prev.argv && argv) prev.argv = argv;
      }
    }

    for (const p of knownList) {
      const id = this.canonicalFixAgentId(p?.key);
      if (!id) continue;
      const runArgv = this.normalizeFixAgentArgv(id, p?.run);
      const prev = byId.get(id);
      if (prev) {
        if (p?.name) prev.name = p.name;
        if (p?.installed) prev.installed = true;
        if (runArgv) prev.argv = runArgv;
      } else if (runArgv) {
        byId.set(id, {
          id,
          name: p?.name || id,
          installed: Boolean(p?.installed),
          probeError: null,
          models: this.probedModelsFromList(probedList, id),
          argv: runArgv,
        });
      }
    }

    const rank = (id) => {
      const i = prefOrder.indexOf(id);
      return i === -1 ? 99 : i;
    };
    const group = (item) => {
      if (item.installed && !item.probeError) return 0;
      if (item.installed) return 1;
      return 2;
    };

    return [...byId.values()]
      .filter((item) => item.installed && Array.isArray(item.argv) && item.argv.length > 0)
      .map((item) => ({ ...item, ready: Boolean(item.installed && !item.probeError) }))
      .sort((a, b) => {
        const ga = group(a);
        const gb = group(b);
        if (ga !== gb) return ga - gb;
        const ra = rank(a.id);
        const rb = rank(b.id);
        if (ra !== rb) return ra - rb;
        return a.id.localeCompare(b.id);
      });
  },

  droveFixAgentOptions() {
    const machineKey = this.droveMachine ?? "__local__";
    return this.agentOptionsFrom(this.probedAgents(), machineKey);
  },

  localProbedAgents() {
    if (Array.isArray(this.aiUpdateLocalProbed) && this.aiUpdateLocalProbed.length > 0) {
      return this.aiUpdateLocalProbed;
    }
    if ((this.droveMachine ?? null) === null && Array.isArray(this.droveData?.agents?.agents) && this.droveData.agents.agents.length > 0) {
      return this.droveData.agents.agents;
    }
    return DROVE_FALLBACK_AGENTS.map((id) => ({ id, name: id, installed: false, models: [], efforts: [] }));
  },

  aiUpdateAgentOptions() {
    return this.agentOptionsFrom(this.localProbedAgents(), "__local__");
  },

  droveFixEffortDisabledReason(agentId, modelId) {
    const id = this.canonicalFixAgentId(agentId);
    const cleanModel = String(modelId ?? "").trim();
    if (id === "zcode") {
      return this.tr(
        "ZCode does not accept startup --model/--effort flags; switch inside its TUI",
        "ZCode 不支持通过启动参数指定模型或思考强度，需进入后在 TUI 内切换",
      );
    }
    if ((id === "agy" || id === "cursor") && cleanModel && this.modelHasEmbeddedEffort(cleanModel)) {
      return this.tr(
        "Selected model already includes reasoning effort",
        "当前所选模型已自带思考强度，不可单独选择",
      );
    }
    if (id === "cursor" && !cleanModel) {
      return this.tr(
        "Select a Cursor model first to apply custom reasoning effort",
        "Cursor 需先选择具体模型才能指定自定义思考强度",
      );
    }
    return null;
  },

  ensureDroveFixSelection() {
    const options = this.droveFixAgentOptions();
    const curId = this.canonicalFixAgentId(this.droveProbeFixAgent);
    let chosen = curId ? options.find((o) => o.id === curId) : null;
    if (!chosen) {
      chosen = options.find((o) => o.ready) ?? options.find((o) => o.installed) ?? options[0] ?? null;
      this.droveProbeFixAgent = chosen?.id ?? null;
      this.droveProbeFixModel = null;
    } else if (this.droveProbeFixAgent !== chosen.id) {
      this.droveProbeFixAgent = chosen.id;
    }
    const agent = chosen?.id ?? null;
    const model = String(this.droveProbeFixModel ?? "").trim() || null;
    const disabledReason = agent ? this.droveFixEffortDisabledReason(agent, model) : null;
    if (agent && this.droveProbeFixEffort && !disabledReason) {
      this.droveProbeFixEffort = this.clampEffortFor(agent, model, this.droveProbeFixEffort);
    }
    return {
      agent,
      model,
      effort: this.droveProbeFixEffort ?? null,
      disabledReason,
      option: chosen,
      options,
    };
  },

  setDroveProbeFixAgent(agentId, cx) {
    const next = this.canonicalFixAgentId(agentId);
    if (!next) return;
    this.droveProbeFixAgent = next;
    this.droveProbeFixModel = null;
    if (this.droveProbeFixEffort && !this.droveFixEffortDisabledReason(next, null)) {
      this.droveProbeFixEffort = this.clampEffortFor(next, null, this.droveProbeFixEffort);
    }
    cx?.notify?.();
  },

  setDroveProbeFixModel(modelId, cx) {
    const next = String(modelId ?? "").trim() || null;
    this.droveProbeFixModel = next;
    const agent = this.canonicalFixAgentId(this.droveProbeFixAgent);
    if (agent && this.droveProbeFixEffort && !this.droveFixEffortDisabledReason(agent, next)) {
      this.droveProbeFixEffort = this.clampEffortFor(agent, next, this.droveProbeFixEffort);
    }
    cx?.notify?.();
  },

  setDroveProbeFixEffort(effort, cx) {
    const raw = String(effort ?? "").trim().toLowerCase();
    if (!raw || raw === "auto" || raw === "default") {
      this.droveProbeFixEffort = null;
    } else {
      const agent = this.canonicalFixAgentId(this.droveProbeFixAgent);
      this.droveProbeFixEffort = agent
        ? this.clampEffortFor(agent, this.droveProbeFixModel, raw)
        : raw;
    }
    cx?.notify?.();
  },

  loadDroveFixKnownAgents(cx, forceRefresh = false) {
    if (typeof knownAgents !== "function" || (typeof checking === "function" && checking())) return;
    const targetMachine = this.droveMachine ?? null;
    const machineKey = targetMachine ?? "__local__";
    if (this.droveFixKnownLoading && !forceRefresh) return;
    this.droveFixKnownLoading = true;
    cx?.notify?.();
    cx.spawn(async (spawnCx) => {
      try {
        const opts = {};
        if (targetMachine) opts.on = targetMachine;
        if (forceRefresh) opts.refresh = true;
        const list = await knownAgents(opts);
        if (Array.isArray(list)) {
          this.droveFixKnownAgents = { ...(this.droveFixKnownAgents ?? {}), [machineKey]: list };
          if ((this.droveMachine ?? null) === targetMachine) {
            this.ensureDroveFixSelection();
            if (this.agentAiInstallTargetId) {
              this.ensureAgentAiInstallSelection(this.agentAiInstallTargetId);
            }
          }
        }
      } catch {}
      finally {
        this.droveFixKnownLoading = false;
        spawnCx?.notify?.();
      }
    });
  },

  toggleDroveProbeFixPanel(cx) {
    this.droveProbeFixOpen = !this.droveProbeFixOpen;
    if (this.droveProbeFixOpen) {
      this.droveProbeFixFocusId = null;
      this.ensureDroveFixSelection();
      const machineKey = this.droveMachine ?? "__local__";
      if (!Array.isArray(this.droveFixKnownAgents?.[machineKey])) {
        this.loadDroveFixKnownAgents(cx);
      }
    } else {
      this.droveProbeFixFocusId = null;
      if (typeof this.picking === "string" && this.picking.startsWith("drove:probe-fix-")) {
        this.picking = null;
        this.droveModelSubmit = null;
      }
    }
    cx?.notify?.();
  },

  openAgentAiFix(cx, agentId = null) {
    this.droveProbeFixFocusId = agentId ? this.canonicalFixAgentId(agentId) : null;
    this.droveProbeFixOpen = true;
    this.ensureDroveFixSelection();
    const machineKey = this.droveMachine ?? "__local__";
    if (!Array.isArray(this.droveFixKnownAgents?.[machineKey])) {
      this.loadDroveFixKnownAgents(cx);
    }
    cx?.notify?.();
  },

  async resolveFixAgentLaunch(targetMachine, readyAgents, preferredAgentId = null) {
    const prefOrder = ["claude", "agy", "codex", "cursor", "grok", "opencode", "hermes", "zcode", "kimi", "copilot", "qoder", "qodercn", "codebuddy", "dsh"];
    const want = this.canonicalFixAgentId(preferredAgentId);
    const machineKey = targetMachine ?? "__local__";
    let knownList = null;

    if (typeof knownAgents === "function") {
      try {
        const list = await knownAgents(targetMachine ? { on: targetMachine } : {});
        if (Array.isArray(list)) {
          knownList = list;
          this.droveFixKnownAgents = { ...(this.droveFixKnownAgents ?? {}), [machineKey]: list };
        }
      } catch {}
    }

    if (want) {
      const opts = targetMachine === null ? this.aiUpdateAgentOptions() : this.droveFixAgentOptions();
      if (Array.isArray(knownList)) {
        const matched = knownList.find(
          (p) => this.canonicalFixAgentId(p?.key) === want && Array.isArray(p?.run) && p.run.length > 0,
        );
        if (matched?.installed) {
          const argv = this.normalizeFixAgentArgv(want, matched.run);
          if (argv) return { id: want, name: matched.name || want, argv };
        }
        const opt = opts.find((o) => o.id === want);
        if (opt?.argv) {
          return { id: want, name: matched?.name || opt.name || want, argv: opt.argv };
        }
      }
      const opt = opts.find((o) => o.id === want);
      if (opt?.argv) return { id: want, name: opt.name || want, argv: opt.argv };
      const fallbackArgv = this.fixAgentFallbackArgv(want);
      if (fallbackArgv) return { id: want, name: want, argv: fallbackArgv };
      return null;
    }

    const readyKeys = new Set(
      (readyAgents ?? []).map((a) => this.canonicalFixAgentId(a?.id)).filter(Boolean),
    );

    if (Array.isArray(knownList)) {
      const installed = knownList.filter((p) => p?.installed && Array.isArray(p.run) && p.run.length > 0);
      const rank = (p) => {
        const i = prefOrder.indexOf(this.canonicalFixAgentId(p.key));
        return i === -1 ? 99 : i;
      };
      const sorted = [...installed].sort((a, b) => rank(a) - rank(b));
      const picked = sorted.find((p) => readyKeys.has(this.canonicalFixAgentId(p.key))) ?? sorted[0];
      if (picked) {
        const id = this.canonicalFixAgentId(picked.key);
        const argv = this.normalizeFixAgentArgv(id, picked.run) ?? picked.run;
        return { id, name: picked.name || id || picked.key, argv };
      }
    }

    const candidates = [
      ...(readyAgents ?? []).map((a) => this.canonicalFixAgentId(a?.id)),
      ...this.droveProbeSummary().installed.map((a) => this.canonicalFixAgentId(a?.id)),
    ].filter(Boolean);
    for (const id of prefOrder) {
      const argv = this.fixAgentFallbackArgv(id);
      if (candidates.includes(id) && argv) {
        return { id, name: id, argv };
      }
    }
    for (const id of candidates) {
      const argv = this.fixAgentFallbackArgv(id);
      if (argv) {
        return { id, name: id, argv };
      }
    }
    return null;
  },

  agentIssues(rows = null) {
    const list = Array.isArray(rows) ? rows : this.detectedAgentRows();
    const out = [];
    const seen = new Set();
    for (const r of list) {
      if (r.acpError || r.adapterError) {
        const combined = [r.acpError, r.adapterError && r.adapterError !== r.acpError ? r.adapterError : null]
          .filter(Boolean)
          .join("\n");
        out.push({
          id: r.id,
          name: r.name,
          command: Array.isArray(r.command) && r.command.length > 0 ? r.command : (r.acpCommand ? r.acpCommand.split(" ") : [r.id]),
          path: r.path ?? r.adapter?.path ?? null,
          error: combined,
          issueKind: r.adapterError && !r.acpError ? "adapter" : r.acpAuthRequired ? "auth" : "probe",
        });
        seen.add(r.id);
      }
    }
    const topErr = String(this.adapterError || this.droveError || "").trim();
    if (topErr && !out.some((it) => String(it.error ?? "").includes(topErr))) {
      out.push({
        id: "environment",
        name: this.tr("Environment / ACP", "环境与 ACP 检测"),
        command: ["h2", "drove", "probe", "--refresh"],
        path: null,
        error: topErr,
        issueKind: "env",
      });
    }
    return out;
  },

  formatProbeTimestamp(iso) {
    const raw = String(iso ?? "").trim();
    if (!raw) return null;
    const d = new Date(raw);
    if (Number.isNaN(d.getTime())) return null;
    const pad = (n) => String(n).padStart(2, "0");
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  },

  launchAgentToFixDroveProbeErrors(cx, override = null) {
    if (this.droveProbeAgentLaunching) return;
    const summary = this.droveProbeSummary();
    const allIssues = this.agentIssues();
    const focusId = this.droveProbeFixFocusId ? this.canonicalFixAgentId(this.droveProbeFixFocusId) : null;
    const targetIssues = focusId
      ? allIssues.filter((it) => this.canonicalFixAgentId(it.id) === focusId)
      : allIssues;
    const effectiveIssues = targetIssues.length > 0 ? targetIssues : summary.errored;
    if (effectiveIssues.length === 0) return;
    const targetMachine = this.droveMachine ?? null;
    const selectedAgent = override?.agent !== undefined ? override.agent : this.droveProbeFixAgent;
    const selectedModel = override?.model !== undefined ? override.model : this.droveProbeFixModel;
    const selectedEffort = override?.effort !== undefined ? override.effort : this.droveProbeFixEffort;
    this.droveProbeAgentLaunching = true;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const picked = await this.resolveFixAgentLaunch(targetMachine, summary.ready, selectedAgent);
        if (!picked) {
          notify({
            title: this.tr("No available CLI agent found", "未找到可启动的 CLI Agent"),
            body: this.tr(
              "Install or configure at least one agent (e.g. claude, agy, codex) on this machine first.",
              "请先在该主机安装至少一个可用的 CLI Agent（如 claude、agy、codex）。",
            ),
            level: "error",
          });
          return;
        }
        const pickedId = this.canonicalFixAgentId(picked.id || selectedAgent || picked.name);
        let cleanModel = pickedId === "zcode" ? null : (String(selectedModel ?? "").trim() || null);
        const effortDisabled = Boolean(this.droveFixEffortDisabledReason(pickedId, cleanModel));
        let cleanEffort = !effortDisabled && selectedEffort
          ? this.clampEffortFor(pickedId, cleanModel, selectedEffort)
          : null;
        if (pickedId === "cursor") {
          const resolvedCursor = this.resolveCursorCliModelForLaunch(cleanModel, cleanEffort, this.probedAgents());
          cleanModel = resolvedCursor.model;
          cleanEffort = resolvedCursor.effort;
        }
        const prompt = this.buildDroveProbeFixPrompt(effectiveIssues);
        const tabName = this.tr("Fix Agent / ACP Issues", "AI 排查智能体异常");
        const targetSpace = this.targetHomeSpaceForMachine(targetMachine);
        const baseLaunchArgs = {
          folder: this.defaultHomeFolderForMachine(targetMachine),
          argv: picked.argv,
          task: prompt,
        };
        if (cleanModel) baseLaunchArgs.model = cleanModel;
        if (cleanEffort) baseLaunchArgs.effort = cleanEffort;
        if (targetSpace) {
          run("tab.new", { space: targetSpace.id, name: tabName, ...baseLaunchArgs });
        } else {
          const args = { ...baseLaunchArgs, tab: tabName };
          if (targetMachine) args.machine = targetMachine;
          run("space.new", args);
        }
        this.droveProbeFixOpen = false;
        this.droveProbeFixFocusId = null;
        this.close();
        const metaParts = [cleanModel, cleanEffort ? this.effortLabel(cleanEffort) : null].filter(Boolean);
        const metaEn = metaParts.length > 0 ? ` (${metaParts.join(" · ")})` : "";
        const metaZh = metaParts.length > 0 ? `（${metaParts.join(" · ")}）` : "";
        notify({
          title: this.tr(`Launched ${picked.name}${metaEn} to troubleshoot`, `已启动 ${picked.name}${metaZh} 协助排查`),
          body: this.tr(
            "After fixing, return to Settings → Agents & ACP and click Detect Environment.",
            "处理完成后，返回「设置 → 智能体与 ACP」点击「一键检测环境」即可验证。",
          ),
        });
      } catch (e) {
        notify({
          title: this.tr("Failed to launch AI agent", "启动 Agent 协助失败"),
          body: String(e?.message ?? e),
          level: "error",
        });
      } finally {
        this.droveProbeAgentLaunching = false;
        cx.notify();
      }
    });
  },
};
