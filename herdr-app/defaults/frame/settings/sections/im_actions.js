import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { hc, settings, spaces, appHome, writeTextFile, notify, checking } from "herdr";
import { IM_ENABLED_PLATFORMS } from "../catalog.js";

export const imActionsMethods = {
  async imHcJson(args, opts) {
    if (typeof checking === "function" && checking()) return null;
    const cmd = [...args, "--json"];
    const r = opts ? await hc(cmd, opts) : await hc(cmd);
    let parsed = null;
    try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
    if (r.code !== 0) {
      throw new Error(parsed?.error?.message || parsed?.message || (r.stderr || r.stdout || "IM command failed.").trim());
    }
    return parsed;
  },

  async imCallWithJsonFile(args, payload) {
    if (typeof checking === "function" && checking()) return null;
    const reqPath = `${appHome()}/.im-req-${Date.now()}-${Math.random().toString(36).slice(2, 7)}.json`;
    await writeTextFile(reqPath, JSON.stringify(payload), null);
    return this.imHcJson([...args, "--file", reqPath, "--consume"]);
  },

  imAccountsForPlatform(platform = this.imPlatform) {
    const activePlatform = IM_ENABLED_PLATFORMS.includes(platform) ? platform : IM_ENABLED_PLATFORMS[0];
    return (this.imStatus?.accounts ?? []).filter((a) => a.platform === activePlatform);
  },

  imSelectedAccount() {
    const list = this.imAccountsForPlatform(this.imPlatform);
    if (!list.length) return null;
    const exact = list.find((a) => a.id === this.imSelectedId);
    return exact ?? list[0];
  },

  syncImInputs(account) {
    const cfg = account?.config ?? {};
    this.imNameInput?.set_value?.(account?.name ?? "");
    this.imAppIdInput?.set_value?.(cfg.appId ?? "");
    this.imSecretInput?.set_value?.("");
    this.imSecretDirty = false;
    this.imProxyInput?.set_value?.(cfg.proxy ?? "");
    this.imCwdInput?.set_value?.(cfg.defaultCwd ?? "");
    this.imAllowInput?.set_value?.("");
  },

  async loadIm(silent = false) {
    if (this.imLoading || (typeof checking === "function" && checking())) return;
    if (!silent) {
      this.imLoading = true;
      this.imError = null;
    }
    try {
      const data = await this.imHcJson(["im", "status"]);
      if (data) {
        const prevSelected = this.imSelectedAccount()?.id ?? null;
        this.imStatus = data;
        const cur = this.imSelectedAccount();
        if (cur && cur.id !== prevSelected) {
          this.imSelectedId = cur.id;
          this.syncImInputs(cur);
        } else if (!silent && cur) {
          this.imSelectedId = cur.id;
          if (!this.imSecretDirty) this.syncImInputs(cur);
        }
      }
    } catch (e) {
      if (!silent) this.imError = String(e?.message ?? e);
    } finally {
      if (!silent) this.imLoading = false;
    }
  },

  addImAccount(platform, cx) {
    if (this.imSaving) return;
    const targetPlatform = IM_ENABLED_PLATFORMS.includes(platform) ? platform : IM_ENABLED_PLATFORMS[0];
    this.imSaving = true;
    this.imError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const created = await this.imCallWithJsonFile(["im", "add", targetPlatform, "--no-start"], {});
        await this.loadIm();
        if (created?.id) {
          this.imPlatform = targetPlatform;
          this.imSelectedId = created.id;
          const fresh = (this.imStatus?.accounts ?? []).find((a) => a.id === created.id) ?? created;
          this.syncImInputs(fresh);
        }
        notify({ title: this.tr("IM bot account added", "已添加 IM 机器人账号"), level: "info" });
      } catch (e) {
        this.imError = String(e?.message ?? e);
        notify({ title: this.tr("Failed to add IM account", "添加 IM 账号失败"), body: this.imError, level: "error" });
      } finally {
        this.imSaving = false;
        cx.notify();
      }
    });
  },

  collectImFormPatch(account) {
    const patch = {};
    const name = this.imNameInput?.value?.().trim();
    if (name) patch.name = name;
    const cwd = this.imCwdInput?.value?.().trim();
    if (cwd !== undefined) patch.defaultCwd = cwd;
    if (account.platform === "feishu" || account.platform === "qq") {
      patch.appId = (this.imAppIdInput?.value?.() ?? "").trim();
      const sec = (this.imSecretInput?.value?.() ?? "").trim();
      if (sec) patch.appSecret = sec;
      if (account.platform === "feishu") {
        patch.proxy = (this.imProxyInput?.value?.() ?? "").trim();
      }
    } else if (account.platform === "telegram") {
      const tok = (this.imSecretInput?.value?.() ?? "").trim();
      if (tok) patch.botToken = tok;
      patch.proxy = (this.imProxyInput?.value?.() ?? "").trim();
    }
    return patch;
  },

  validateImConnectReady(account, patch = {}) {
    const cfg = account?.config ?? {};
    if (account.platform === "feishu") {
      const effectiveAppId = (patch.appId ?? cfg.appId ?? "").trim();
      const effectiveHasSecret = Boolean((patch.appSecret ?? "").trim() || account.hasSecret);
      if (!effectiveAppId || !effectiveHasSecret) {
        return this.tr(
          "Please fill in App ID and App Secret first, or click 'Scan QR to Create App' above.",
          "请先填写 App ID 和 App Secret，或点击上方「扫码一键创建应用」。",
        );
      }
    } else if (account.platform === "qq") {
      const effectiveAppId = (patch.appId ?? cfg.appId ?? "").trim();
      const effectiveHasSecret = Boolean((patch.appSecret ?? "").trim() || account.hasSecret);
      if (!effectiveAppId || !effectiveHasSecret) {
        return this.tr(
          "Please fill in QQ AppID and AppSecret before connecting.",
          "请先填写 QQ AppID 和 AppSecret 后再连接。",
        );
      }
    } else if (account.platform === "telegram") {
      const effectiveHasToken = Boolean((patch.botToken ?? "").trim() || account.hasSecret);
      if (!effectiveHasToken) {
        return this.tr(
          "Please fill in Telegram Bot Token before connecting.",
          "请先填写 Telegram Bot Token 后再连接。",
        );
      }
    } else if (account.platform === "wechat") {
      if (!account.hasSecret) {
        return this.tr(
          "Please scan the WeChat QR code above before connecting.",
          "请先点击上方「扫码登录微信」完成扫码授权。",
        );
      }
    }
    return null;
  },

  imFormHasUnsavedChanges(account, patch) {
    const cfg = account?.config ?? {};
    if (patch.name && patch.name !== (account.name ?? "")) return true;
    if (patch.defaultCwd !== undefined && patch.defaultCwd !== (cfg.defaultCwd ?? "")) return true;
    if (patch.appId !== undefined && patch.appId !== (cfg.appId ?? "")) return true;
    if (patch.appSecret || patch.botToken) return true;
    if (patch.proxy !== undefined && patch.proxy !== (cfg.proxy ?? "")) return true;
    return false;
  },

  saveImAccount(account, extraPatch, reconnect, cx, opts = {}) {
    if (!account || this.imSaving) return;
    const { syncInputs = false, validateBeforeConnect = false } = opts;
    this.imSaving = true;
    this.imError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const patch = { ...(extraPatch ?? {}) };
        const missing = reconnect && validateBeforeConnect ? this.validateImConnectReady(account, patch) : null;
        if (reconnect && !missing) patch.reconnect = true;
        await this.imCallWithJsonFile(["im", "update", account.id], patch);
        if (syncInputs) this.imSecretDirty = false;
        await this.loadIm(true);
        if (syncInputs) {
          const fresh = (this.imStatus?.accounts ?? []).find((a) => a.id === account.id);
          if (fresh) this.syncImInputs(fresh);
        }
        if (missing) {
          this.imError = missing;
          notify({ title: this.tr("Incomplete IM credentials", "IM 凭证未填写完整"), body: missing, level: "error" });
        } else if (reconnect) {
          cx.notify();
          if (typeof cx.sleep === "function") {
            await cx.sleep(900);
            await this.loadIm(true);
          }
          notify({ title: this.tr("IM bot saved", "IM 机器人配置已保存"), level: "info" });
        } else {
          notify({ title: this.tr("IM bot saved", "IM 机器人配置已保存"), level: "info" });
        }
      } catch (e) {
        this.imError = String(e?.message ?? e);
        notify({ title: this.tr("Failed to save IM account", "保存 IM 配置失败"), body: this.imError, level: "error" });
      } finally {
        this.imSaving = false;
        cx.notify();
      }
    });
  },

  toggleImConnection(account, start, cx) {
    if (!account || this.imSaving) return;
    if (start) {
      const patch = this.collectImFormPatch(account);
      const missing = this.validateImConnectReady(account, patch);
      if (missing) {
        this.imError = missing;
        notify({ title: this.tr("Cannot connect IM bot", "无法连接 IM 机器人"), body: missing, level: "error" });
        cx.notify();
        return;
      }
      if (!account.configured || this.imFormHasUnsavedChanges(account, patch)) {
        this.saveImAccount(account, patch, true, cx, { syncInputs: true, validateBeforeConnect: true });
        return;
      }
    }
    this.imSaving = true;
    this.imError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        await this.imHcJson(["im", start ? "start" : "stop", account.id]);
        await this.loadIm(true);
        if (start && typeof cx.sleep === "function") {
          cx.notify();
          await cx.sleep(900);
          await this.loadIm(true);
        }
      } catch (e) {
        this.imError = String(e?.message ?? e);
        notify({ title: this.tr("IM connection error", "IM 连接操作失败"), body: this.imError, level: "error" });
      } finally {
        this.imSaving = false;
        cx.notify();
      }
    });
  },

  removeImAccount(account, cx) {
    if (!account || this.imSaving) return;
    this.imSaving = true;
    this.imError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        await this.imHcJson(["im", "rm", account.id]);
        this.imSelectedId = null;
        await this.loadIm();
        const cur = this.imSelectedAccount();
        if (cur) {
          this.imSelectedId = cur.id;
          this.syncImInputs(cur);
        }
        notify({ title: this.tr("IM account removed", "已移除 IM 机器人账号"), level: "info" });
      } catch (e) {
        this.imError = String(e?.message ?? e);
        notify({ title: this.tr("Failed to remove IM account", "移除账号失败"), body: this.imError, level: "error" });
      } finally {
        this.imSaving = false;
        cx.notify();
      }
    });
  },

  startImQrLogin(account, cx) {
    if (!account) return;
    const gen = (this.imLoginPollGen = (this.imLoginPollGen ?? 0) + 1);
    this.imError = null;
    cx.spawn(async (cx) => {
      try {
        await this.imHcJson(["im", "login", account.id, "--no-wait"]);
        await this.loadIm(true);
        cx.notify();
        for (let i = 0; i < 360; i++) {
          if (this.imLoginPollGen !== gen || this.section !== "im") break;
          await cx.sleep(1200);
          if (this.imLoginPollGen !== gen || this.section !== "im") break;
          const st = await this.imHcJson(["im", "login-status", account.id]);
          await this.loadIm(true);
          if (st?.phase === "done") {
            const fresh = (this.imStatus?.accounts ?? []).find((a) => a.id === account.id);
            if (fresh) this.syncImInputs(fresh);
            cx.notify();
            notify({ title: this.tr("QR login completed", "扫码授权成功，正在自动连接"), level: "info" });
            await cx.sleep(1000);
            if (this.imLoginPollGen === gen && this.section === "im") {
              await this.loadIm(true);
              cx.notify();
            }
            break;
          }
          cx.notify();
          if (st?.phase === "error" || st?.phase === "idle") {
            break;
          }
        }
      } catch (e) {
        this.imError = String(e?.message ?? e);
        notify({ title: this.tr("QR login failed", "发起扫码失败"), body: this.imError, level: "error" });
        cx.notify();
      }
    });
  },

  cancelImQrLogin(account, cx) {
    if (!account) return;
    this.imLoginPollGen = (this.imLoginPollGen ?? 0) + 1;
    cx.spawn(async (cx) => {
      try {
        await this.imHcJson(["im", "login-cancel", account.id]);
        await this.loadIm(true);
      } catch {}
      cx.notify();
    });
  },

  mutateImAllowlist(account, action, senderId, cx) {
    if (!account || this.imSaving) return;
    this.imSaving = true;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const args = ["im", "allowlist", account.id, action];
        if (senderId) args.push(senderId);
        await this.imHcJson(args);
        if (action === "add") this.imAllowInput?.set_value?.("");
        await this.loadIm(true);
      } catch (e) {
        this.imError = String(e?.message ?? e);
        notify({ title: this.tr("Allowlist update failed", "更新白名单失败"), body: this.imError, level: "error" });
      } finally {
        this.imSaving = false;
        cx.notify();
      }
    });
  },

  testImAccount(account, cx) {
    if (!account) return;
    cx.spawn(async (cx) => {
      try {
        const res = await this.imHcJson(["im", "test", account.id]);
        notify({
          title: this.tr("Test message sent", "测试消息已发送"),
          body: res?.peerId ? `${this.tr("Delivered to", "已送达")} ${res.peerId}` : undefined,
          level: "info",
        });
      } catch (e) {
        notify({ title: this.tr("Test failed", "测试消息发送失败"), body: String(e?.message ?? e), level: "error" });
      }
      cx.notify();
    });
  },

  loadImLogs(cx) {
    cx.spawn(async (cx) => {
      try {
        const res = await this.imHcJson(["im", "logs", "--lines", "40"]);
        this.imLogs = res?.lines ?? [];
      } catch (e) {
        this.imLogs = [String(e?.message ?? e)];
      }
      cx.notify();
    });
  },

  imMachineKey(machine) {
    const clean = String(machine ?? "").trim();
    return clean && clean.toLowerCase() !== "local" ? clean : "__local__";
  },

  async loadImAgentCatalog(machine = null, force = false) {
    if (typeof checking === "function" && checking()) return [];
    const key = this.imMachineKey(machine);
    if (!this.imAgentCatalogs) this.imAgentCatalogs = {};
    if (!this.imCatalogLoading) this.imCatalogLoading = {};
    if (!force && Array.isArray(this.imAgentCatalogs[key])) {
      return this.imAgentCatalogs[key];
    }
    if (this.imCatalogLoading[key]) return this.imAgentCatalogs[key] ?? [];
    this.imCatalogLoading[key] = true;
    try {
      const args = key === "__local__"
        ? ["drove", "settings"]
        : ["drove", "settings", "--on", key];
      const data = await this.imHcJson(args);
      const agents = Array.isArray(data?.agents?.agents) ? data.agents.agents : [];
      this.imAgentCatalogs[key] = agents;
      return agents;
    } catch {
      return this.imAgentCatalogs[key] ?? [];
    } finally {
      this.imCatalogLoading[key] = false;
    }
  },

  imProbedAgentsForMachine(machine = null) {
    const key = this.imMachineKey(machine);
    const cached = this.imAgentCatalogs?.[key];
    if (Array.isArray(cached) && cached.length > 0) return cached;
    if (key === "__local__") {
      const fromDrove = this.probedAgents?.();
      if (Array.isArray(fromDrove) && fromDrove.length > 0) return fromDrove;
    }
    return [];
  },

  imWorkspacesForMachine(machine = null) {
    const list = typeof spaces === "function" ? spaces() : [];
    if (!Array.isArray(list)) return [];
    const key = this.imMachineKey(machine);
    const seen = new Set();
    const out = [];
    for (const sp of list) {
      const spMachine = this.imMachineKey(sp?.machine ?? null);
      if (spMachine !== key) continue;
      const folder = String(sp?.folder ?? "").trim();
      if (!folder || seen.has(folder)) continue;
      seen.add(folder);
      out.push(folder);
      if (out.length >= 6) break;
    }
    return out;
  },

  imEffortDisabledReason(modelId) {
    const cleanModel = String(modelId ?? "").trim();
    if (cleanModel && this.modelHasEmbeddedEffort(cleanModel)) {
      return this.tr(
        "Selected model already includes reasoning effort",
        "当前所选模型已包含思考强度配置，不可单独选择",
      );
    }
    return null;
  },


  appendImHelpAndLogs(t, root) {
    // Optional collapsible IM Slash Commands Cheat Sheet
    if (this.imShowHelp) {
      const cmds = [
        ["/sessions", this.tr("List live ACP agents (a*) & PTY terminals (t*)", "列出所有在线 ACP 智能体与 PTY 终端")],
        ["/use <N|a1|t1>", this.tr("Switch active session target", "切换当前绑定的会话或终端")],
        ["/new <prompt> [@N] [#preset]", this.tr("Create a new ACP agent session", "在指定工作区和预设下新建 ACP 会话")],
        ["/workspaces · /addworkspace", this.tr("List or register local workspaces", "查看或注册本地项目工作区")],
        ["/read [lines] · /diff", this.tr("Read latest output or export .patch diff", "查看最新输出或导出代码改动补丁")],
        ["/model · /preset", this.tr("Hot-switch ACP model or default preset", "热切模型或切换默认 ACP 预设")],
        ["/yes · /no · /ask <reply>", this.tr("Approve permissions or answer agent questions", "审批敏感操作或回答 Agent 决策提问")],
        ["/stop · /end · /status", this.tr("Interrupt task, detach session, or view status", "中断任务、解绑会话或查看状态看板")],
      ];
      root.child(
        v_flex()
          .w_full()
          .min_w(0)
          .p(12)
          .rounded(9)
          .border_1()
          .border_color(t.border)
          .bg(t.surface)
          .gap(6)
          .child(div().text_size(12.5).font_semibold().text_color(t.foreground).child(this.tr("Unified IM Slash Commands", "统一 IM 交互指令速查")))
          .children(
            cmds.map(([c, d]) =>
              h_flex()
                .w_full()
                .min_w(0)
                .gap(10)
                .items_start()
                .child(div().w(165).flex_none().text_size(11.5).font_medium().text_color(t.accent).child(c))
                .child(div().flex_1().min_w(0).text_size(11.5).text_color(t.muted).child(d)),
            ),
          ),
      );
    }

    // Optional collapsible Diagnostics Log
    if (this.imShowLogs) {
      const logLines = this.imLogs ?? [];
      root.child(
        v_flex()
          .w_full()
          .min_w(0)
          .overflow_hidden()
          .p(12)
          .rounded(9)
          .border_1()
          .border_color(t.border)
          .bg(t.background)
          .gap(6)
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .justify_between()
              .gap(8)
              .flex_wrap()
              .child(div().flex_none().text_size(12).font_semibold().text_color(t.foreground).child(this.tr("IM Diagnostics Log", "IM 诊断日志")))
              .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.dim).child(this.imStatus?.diagnosticsPath ?? "")),
          )
          .child(
            div()
              .w_full()
              .min_w(0)
              .overflow_hidden()
              .text_size(11)
              .text_color(t.muted)
              .child(logLines.length ? logLines.join("\n") : this.tr("No diagnostics recorded yet.", "暂无诊断日志。")),
          ),
      );
    }

  },
};
