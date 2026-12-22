import { hc, notify, checking } from "herdr";

export const probeActionsMethods = {
  machineArgs(base) {
    return this.probeMachine ? [...base, "--on", this.probeMachine] : base;
  },

  async cliHcJson(args, opts) {
    if (typeof checking === "function" && checking()) return null;
    const localOnly = Boolean(opts?.local);
    const cmd = [...(localOnly ? args : this.machineArgs(args)), "--json"];
    const hcOpts = opts && "timeout" in opts ? { timeout: opts.timeout } : undefined;
    const r = hcOpts ? await hc(cmd, hcOpts) : await hc(cmd);
    let parsed = null;
    try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
    if (r.code !== 0) {
      throw new Error(parsed?.error?.message || parsed?.message || (r.stderr || r.stdout || "Command failed.").trim());
    }
    return parsed;
  },

  syncAdapterInputs(status) {
    if (!this.adapterRegistryUrlInput) return;
    this.adapterRegistryUrlInput.set_value(status?.custom_registry_url ?? "");
  },

  async loadProbe() {
    if (this.probeLoading || (typeof checking === "function" && checking())) return;
    this.probeLoading = true;
    this.probeError = null;
    this.adapterError = null;
    try {
      const snap = await this.cliHcJson(["probe"], { timeout: 60000 });
      this.probeData = { ...(this.probeData ?? {}), agents: snap };
      try {
        this.adapterStatus = await this.cliHcJson(["adapter", "status"], { timeout: 15000 });
        this.syncAdapterInputs(this.adapterStatus);
      } catch {}
    } catch (e) {
      this.probeError = String(e?.message ?? e);
    } finally {
      this.probeLoading = false;
    }
  },

  async runAgentProbe(cx) {
    if (this.probePromise) return this.probePromise;
    const targetMachine = this.probeMachine;
    const key = targetMachine ?? "__local__";
    this.probeRunning = true;
    this.probeError = null;
    cx?.notify?.();
    const task = (async () => {
      try {
        const snap = await this.cliHcJson(["probe", "--refresh"], { timeout: 180000 });
        if (this.probeMachine !== targetMachine) return false;
        if (snap && this.probeData) this.probeData = { ...this.probeData, agents: snap };
        else {
          await this.loadProbe();
          if (snap && this.probeData) this.probeData = { ...this.probeData, agents: snap };
        }
        try {
          this.adapterStatus = await this.cliHcJson(["adapter", "status", "--refresh"], { timeout: 30000 });
          this.syncAdapterInputs(this.adapterStatus);
        } catch {}
        this.autoProbed = { ...(this.autoProbed ?? {}), [key]: true };
        return true;
      } catch (e) {
        if (this.probeMachine === targetMachine) {
          this.probeError = String(e?.message ?? e);
        }
        return false;
      } finally {
        this.probeRunning = false;
        if (this.probePromise === task) this.probePromise = null;
        cx?.notify?.();
      }
    })();
    this.probePromise = task;
    return task;
  },

  probeAgents(cx) {
    if (this.probeRunning || this.probePromise) return;
    cx.spawn(async (cx) => {
      await this.runAgentProbe(cx);
    });
  },

  refreshAgentsDetection(cx) {
    this.loadKnownAgents(cx, true);
    this.probeAgents(cx);
  },

  selectTargetMachine(value, cx) {
    this.probeMachine = value;
    this.probeData = null;
    this.probePromise = null;
    this.adapterStatus = null;
    this.adapterError = null;
    this.adapterActionFeedback = {};
    this.picking = null;
    this.pickerSubmit = null;
    this.probeFixOpen = false;
    this.probeFixFocusId = null;
    this.probeFixAgent = null;
    this.probeFixModel = null;
    this.probeFixEffort = null;
    this.agentAiInstallTargetId = null;
    this.agentAiInstallAgent = null;
    this.agentAiInstallModel = null;
    this.agentAiInstallEffort = null;
    this.syncAdapterInputs(null);
    cx.spawn(async (cx) => {
      await this.loadProbe();
      if (this.section === "agents") {
        this.loadKnownAgents(cx);
      }
      this.maybeAutoProbe(cx);
      cx.notify();
    });
  },

  openAgentsSection(cx) {
    if (this.recordingTarget) this.cancelRecordingShortcut(null);
    this.section = "agents";
    this.picking = null;
    this.machineEdit = null;
    this.handle?.focus?.();
    cx.spawn(async (cx) => {
      if (this.machineList === null) await this.loadMachines();
      if (!this.probeData || !this.adapterStatus) await this.loadProbe();
      this.loadKnownAgents(cx);
      this.maybeAutoProbe(cx);
      cx.notify();
    });
    cx.notify();
  },

  saveAcpConfig(patch, cx) {
    if (this.adapterConfigSaving || (typeof checking === "function" && checking())) return;
    const targetMachine = this.probeMachine;
    const args = ["adapter", "config"];
    if ("autoInstall" in patch) {
      args.push("--auto-install", patch.autoInstall ? "true" : "false");
    }
    if ("registryUrl" in patch) {
      const trimmed = String(patch.registryUrl ?? "").trim();
      if (trimmed) args.push("--registry-url", trimmed);
      else args.push("--clear-registry-url");
    }
    if ("defaultPermissions" in patch && patch.defaultPermissions) {
      args.push("--default-permissions", String(patch.defaultPermissions));
    }
    if (args.length <= 2) return;
    this.adapterConfigSaving = true;
    this.adapterError = null;
    cx?.notify?.();
    cx.spawn(async (cx) => {
      try {
        const res = await this.cliHcJson(args, { timeout: 20000 });
        if (this.probeMachine !== targetMachine) return;
        if (res) {
          this.adapterStatus = res;
          this.syncAdapterInputs(res);
        }
      } catch (e) {
        if (this.probeMachine === targetMachine) {
          this.adapterError = String(e?.message ?? e);
          notify({
            title: this.tr("Agent configuration not saved", "智能体配置保存失败"),
            body: this.adapterError,
            level: "error",
          });
        }
      } finally {
        this.adapterConfigSaving = false;
        cx?.notify?.();
      }
    });
  },

  checkAdapterUpdates(cx) {
    if (this.adapterBusy || (typeof checking === "function" && checking())) return;
    const targetMachine = this.probeMachine;
    this.adapterBusy = "check";
    this.adapterError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const res = await this.cliHcJson(["adapter", "status", "--refresh"], { timeout: 30000 });
        if (this.probeMachine !== targetMachine) return;
        if (res) {
          this.adapterStatus = res;
          this.syncAdapterInputs(res);
        }
        if (res?.registry_error) {
          this.adapterError = String(res.registry_error);
          notify({
            title: this.tr("Failed to check Agent updates", "检查智能体更新失败"),
            body: this.adapterError,
            level: "error",
          });
          return;
        }
        const adapters = Array.isArray(res?.adapters) ? res.adapters : [];
        const managed = adapters.filter((a) => a?.source === "managed" && a?.installed);
        const updatable = managed.filter((a) => Boolean(a.update_available));
        const now = Date.now();
        const nextFeedback = { ...(this.adapterActionFeedback ?? {}) };
        if (updatable.length > 0) {
          for (const item of updatable) {
            delete nextFeedback[item.preset_id];
          }
          this.adapterActionFeedback = nextFeedback;
          const summary = updatable
            .map((u) => `${u.preset_id}${u.version ? ` v${u.version}` : ""} → v${u.latest_version}`)
            .join(", ");
          notify({
            title: this.tr(
              `${updatable.length} agent update${updatable.length > 1 ? "s" : ""} available`,
              `发现 ${updatable.length} 个智能体可更新`,
            ),
            body: summary,
            level: "info",
          });
        } else {
          for (const item of managed) {
            nextFeedback[item.preset_id] = {
              action: "up_to_date",
              version: item.version ?? null,
              error: null,
              at: now,
            };
          }
          this.adapterActionFeedback = nextFeedback;
          notify({
            title: this.tr("Agents are up to date", "智能体已是最新版本"),
            body: managed.length > 0
              ? managed.map((m) => `${m.preset_id}${m.version ? ` v${m.version}` : ""}`).join(", ")
              : this.tr("No managed agents installed yet.", "当前尚未安装托管智能体。"),
            level: "info",
          });
        }
      } catch (e) {
        if (this.probeMachine === targetMachine) {
          this.adapterError = String(e?.message ?? e);
          notify({
            title: this.tr("Failed to check Agent updates", "检查智能体更新失败"),
            body: this.adapterError,
            level: "error",
          });
        }
      } finally {
        this.adapterBusy = false;
        cx.notify();
      }
    });
  },

  runAdapterAction(cx, mode, presetId = null) {
    if (this.adapterBusy || (typeof checking === "function" && checking())) return;
    const targetMachine = this.probeMachine;
    const isUpdate = mode === "update";
    this.adapterBusy = presetId ? `${mode}:${presetId}` : mode;
    this.probeError = null;
    this.adapterError = null;
    if (presetId) {
      const nextFeedback = { ...(this.adapterActionFeedback ?? {}) };
      delete nextFeedback[presetId];
      this.adapterActionFeedback = nextFeedback;
    } else {
      this.adapterActionFeedback = {};
    }
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        let args;
        if (isUpdate) {
          args = presetId ? ["adapter", "update", presetId] : ["adapter", "update"];
        } else if (mode === "reinstall") {
          args = presetId ? ["adapter", "install", presetId, "--force"] : ["adapter", "install", "--detected", "--force"];
        } else if (mode === "install-all") {
          args = ["adapter", "install", "--all"];
        } else {
          args = presetId ? ["adapter", "install", presetId] : ["adapter", "install", "--detected"];
        }
        const res = await this.cliHcJson(args, { timeout: 600000 });
        if (this.probeMachine !== targetMachine) return;
        const results = Array.isArray(res?.results) ? res.results : [];
        const now = Date.now();
        const nextFeedback = { ...(this.adapterActionFeedback ?? {}) };
        for (const item of results) {
          if (!item?.preset_id) continue;
          nextFeedback[item.preset_id] = {
            action: item.action,
            version: item.version ?? null,
            error: item.error ?? null,
            at: now,
          };
        }
        this.adapterActionFeedback = nextFeedback;

        const failed = results.filter((r) => r.action === "failed");
        const changed = results.filter((r) => r.action === "installed" || r.action === "updated");
        const upToDate = results.filter((r) => r.action === "up_to_date" || r.action === "already_ready");
        if (failed.length > 0) {
          const partial = changed.length > 0 || upToDate.length > 0;
          notify({
            title: isUpdate
              ? partial
                ? this.tr("Agent update partially failed", "智能体部分更新失败")
                : this.tr("Agent update failed", "智能体更新失败")
              : partial
                ? this.tr("Agent install partially failed", "智能体部分安装失败")
                : this.tr("Agent install failed", "智能体安装失败"),
            body: failed.map((f) => `${f.preset_id}: ${f.error || "failed"}`).join("; "),
            level: partial ? "warning" : "error",
          });
        } else if (changed.length > 0) {
          const changedSummary = changed.map((c) => `${c.preset_id}${c.version ? ` v${c.version}` : ""}`).join(", ");
          const extraUpToDate =
            upToDate.length > 0
              ? this.tr(
                  ` (${upToDate.map((u) => u.preset_id).join(", ")} already up to date)`,
                  `（${upToDate.map((u) => u.preset_id).join("、")} 已是最新）`,
                )
              : "";
          notify({
            title: isUpdate
              ? this.tr("Agents updated", "智能体已更新")
              : this.tr("Agents ready", "智能体已就绪"),
            body: `${changedSummary}${extraUpToDate}`,
            level: "success",
          });
        } else if (upToDate.length > 0) {
          notify({
            title: this.tr("Agents already up to date", "智能体已是最新版本"),
            body: upToDate.map((u) => `${u.preset_id}${u.version ? ` v${u.version}` : ""}`).join(", "),
            level: "info",
          });
        } else {
          notify({
            title: isUpdate
              ? this.tr("No managed agents to update", "没有需要更新的托管智能体")
              : this.tr("No agents needed installation", "没有需要安装的智能体"),
            level: "info",
          });
        }
        try {
          this.adapterStatus = await this.cliHcJson(["adapter", "status"], { timeout: 15000 });
          this.syncAdapterInputs(this.adapterStatus);
        } catch {}
        if (changed.length > 0) {
          await this.runAgentProbe(cx);
        }
      } catch (e) {
        if (this.probeMachine === targetMachine) {
          this.adapterError = String(e?.message ?? e);
          if (presetId) {
            this.adapterActionFeedback = {
              ...(this.adapterActionFeedback ?? {}),
              [presetId]: {
                action: "failed",
                version: null,
                error: this.adapterError,
                at: Date.now(),
              },
            };
          }
          notify({
            title: isUpdate
              ? this.tr("Agent update failed", "智能体更新失败")
              : this.tr("Agent install failed", "智能体安装失败"),
            body: this.adapterError,
            level: "error",
          });
        }
      } finally {
        this.adapterBusy = false;
        cx.notify();
      }
    });
  },

  buildProbeFixPrompt(errorAgents) {
    const machineLabel = this.probeMachine || this.tr("this computer (local)", "本机（local）");
    const errLines = errorAgents.map((a) => {
      const cmd = Array.isArray(a.command) && a.command.length > 0 ? a.command.join(" ") : a.id;
      const err = String(a.error ?? "").trim();
      const kind = a.issueKind === "adapter"
        ? "managed_acp_adapter_install"
        : a.issueKind === "env"
          ? "environment_detection"
          : a.issueKind === "auth"
            ? "acp_auth_required"
            : "acp_probe";
      return `- agent: ${a.id}\n  kind: ${kind}\n  command: ${cmd}\n  path: ${a.path ?? "(unknown)"}\n  error: ${this.stripAcpAuthRawNoise(err)}`;
    });

    if (this.lang() === "zh-CN") {
      return [
        `请帮我排查 Herdr2 在目标主机「${machineLabel}」上检测到的智能体异常：`,
        "",
        ...errLines,
        "",
        "【重要约束】不要直接开始修复！在我明确确认修复方案前，禁止执行任何修改配置/文件、安装/升级软件、登录或重启服务等变更操作，仅允许进行只读排查。",
        "",
        "请严格按以下阶段推进：",
        "1. **只读排查与解读错误原因**：",
        "   - 对比守护进程 `herdr2 serve` 与当前交互式 Shell 的环境差异（尤其是 HTTP_PROXY/HTTPS_PROXY/ALL_PROXY、PATH、Node/npm、认证凭据文件如 `~/.pi/agent/auth.json` / `models.json`、Windows 注册表用户环境变量 vs PowerShell `$PROFILE` / `~/.bashrc`、以及 CLI 依赖是否已安装）。",
        "   - 区分哪些是“工作区 CLI 正常但守护进程探测环境缺失”导致的假阳性，哪些是需要登录、修配置、设代理镜像或安装适配器的真实问题。",
        "   - 逐项向我清楚解读每个异常 Agent 的报错含义与根本原因。",
        "2. **制定修复方案并等待确认**：",
        "   - 针对每个问题给出具体、可执行的修复方案（说明拟执行的命令、会改动的配置或文件、是否需要我手动交互登录如 `claude` / `cursor-agent login` / `grok login` 或重启服务，以及潜在影响）。",
        "   - 输出错误原因解读与修复方案后立即停下，等待我明确确认（或指定只修复其中部分问题），切勿直接开始修复。",
        "3. **用户确认后再开始修复与验证**：",
        "   - 收到我的确认后，再按确认的方案逐步执行修复；需要我手动交互的步骤给出清晰指引。",
        "   - 修复完成后执行 `h2 adapter status` 与 `h2 probe --refresh` 验证异常是否已消除。",
      ].join("\n");
    }
    return [
      `Please help investigate the Herdr2 CLI agent errors on "${machineLabel}":`,
      "",
      ...errLines,
      "",
      "[IMPORTANT] Do NOT start fixing directly! Until I explicitly confirm the fix plan, only perform read-only diagnostics—do not modify files or configs, install/upgrade packages, run logins, or restart services.",
      "",
      "Please follow these phases strictly:",
      "1. **Read-only diagnosis & explain root causes**:",
      "   - Compare the `herdr2 serve` daemon environment against the interactive shell (HTTP_PROXY/HTTPS_PROXY/ALL_PROXY, PATH, Node/npm, persistent auth files like `~/.pi/agent/auth.json` / `models.json`, Windows Registry user env vars vs PowerShell `$PROFILE` / `~/.bashrc`, and installed CLI dependencies).",
      "   - Distinguish workspace-CLI vs daemon-probe false positives from genuine missing-adapter, network/mirror, config, or login issues.",
      "   - Clearly explain what each error means and its root cause.",
      "2. **Propose a fix plan & wait for confirmation**:",
      "   - Draft a concrete, actionable fix plan for each issue (commands to run, files/configs to change, any manual interactive login steps such as `claude` / `cursor-agent login` / `grok login` or daemon restarts, and potential impact).",
      "   - Stop after presenting the root-cause explanation and fix plan, and wait for my explicit confirmation before making any changes.",
      "3. **Start fixing only after confirmation & verify**:",
      "   - Once I confirm (all or selected items), execute the approved plan step by step and guide me through any interactive steps.",
      "   - After fixing, run `h2 adapter status` and `h2 probe --refresh` to verify the errors are resolved.",
    ].join("\n");
  },
};