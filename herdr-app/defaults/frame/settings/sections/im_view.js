import { div, image } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { notify } from "herdr";
import { IM_ENABLED_PLATFORMS, DROVE_EFFORTS, DROVE_FALLBACK_AGENTS } from "../catalog.js";

export const imViewMethods = {
  im(t, cx) {
    const allPlatforms = [
      { id: "feishu", label: this.tr("Feishu / Lark", "飞书 / Lark"), desc: this.tr("WS long connection · Card 2.0 approvals · Streaming cards · 1-click QR app", "官方 WS 长连接 · Card 2.0 一键审批 · 流式打字机卡片 · 扫码一键建应用") },
      { id: "wechat", label: this.tr("WeChat (ClawBot)", "微信 (ClawBot)"), desc: this.tr("Official iLink HTTP long-poll · QR login · No public IP required", "腾讯 iLink 官方通道 · 扫码登录个人号 · 无需公网与隧道") },
      { id: "qq", label: this.tr("QQ Bot", "QQ 机器人"), desc: this.tr("Official WS gateway · C2C & Group @bot · C2C stream_messages", "QQ 官方 WS 长连接 · 单聊/群聊 @机器人 · C2C 流式输出与审批按钮") },
      { id: "telegram", label: this.tr("Telegram", "Telegram"), desc: this.tr("Bot API long-poll · Inline keyboard buttons · Streaming edit · Proxy support", "Bot API 长轮询 · Inline 按钮审批 · 流式编辑 · 内置代理支持") },
    ];
    const platforms = allPlatforms.filter((p) => IM_ENABLED_PLATFORMS.includes(p.id));
    if (!platforms.some((p) => p.id === this.imPlatform)) {
      this.imPlatform = platforms[0].id;
    }
    const allAccounts = this.imStatus?.accounts ?? [];
    const curPlatformMeta = platforms.find((p) => p.id === this.imPlatform) ?? platforms[0];
    const accounts = this.imAccountsForPlatform(this.imPlatform);
    const active = this.imSelectedAccount();
    const cfg = active?.config ?? {};
    const statusColor = (s) =>
      s === "online" ? "#22c55e"
        : s === "starting" || s === "reconnecting" ? t.working
        : s === "error" ? t.blocked
        : t.dim;
    const statusLabel = (s) => ({
      online: this.tr("Online", "在线"),
      starting: this.tr("Connecting…", "连接中…"),
      reconnecting: this.tr("Reconnecting…", "重连中…"),
      offline: this.tr("Offline", "已断开"),
      error: this.tr("Error", "异常"),
      idle: this.tr("Idle", "未连接"),
    })[s] ?? s;

    const btn = (id, label, onClick, opts = {}) =>
      h_flex()
        .id(id)
        .flex_none()
        .px(11)
        .py(5)
        .rounded(6)
        .border_1()
        .border_color(opts.primary ? t.accent : opts.danger ? t.blocked : t.border)
        .bg(opts.primary ? t.accent : t.surface)
        .cursor_pointer()
        .hover((st) => st.bg(opts.primary ? t.accent : t.raised))
        .on_click(onClick)
        .child(
          div()
            .text_size(12)
            .font_medium()
            .text_color(opts.primary ? t.accent_foreground : opts.danger ? t.blocked : t.foreground)
            .child(label),
        );

    const toggleCard = (id, title, desc, checked, onToggle) =>
      h_flex()
        .id(id)
        .w_full()
        .min_w(0)
        .py(7)
        .px(10)
        .rounded(7)
        .border_1()
        .border_color(t.border)
        .bg(t.background)
        .items_center()
        .justify_between()
        .gap(12)
        .cursor_pointer()
        .hover((st) => st.bg(t.raised))
        .on_click(onToggle)
        .child(
          v_flex()
            .flex_1()
            .min_w(0)
            .gap(2)
            .child(div().text_size(12.5).font_medium().text_color(t.foreground).child(title))
            .child(div().text_size(11).text_color(t.dim).child(desc)),
        )
        .child(
          div()
            .flex_none()
            .px(8)
            .py(3)
            .rounded(99)
            .bg(checked ? t.accent : t.surface)
            .border_1()
            .border_color(checked ? t.accent : t.border)
            .text_size(11)
            .font_medium()
            .text_color(checked ? t.accent_foreground : t.muted)
            .child(checked ? this.tr("ON", "已开启") : this.tr("OFF", "关闭")),
        );

    const root = v_flex().w_full().min_w(0).gap(14);

    // Header
    root.child(
      h_flex()
        .w_full()
        .min_w(0)
        .items_start()
        .justify_between()
        .gap(10)
        .flex_wrap()
        .child(
          v_flex()
            .flex_1()
            .min_w(220)
            .gap(3)
            .child(div().text_size(17).font_semibold().text_color(t.foreground).child(this.tr("IM Bots", "IM 机器人")))
            .child(
              div()
                .text_size(12.5)
                .text_color(t.muted)
                .child(this.tr(
                  "Connect Feishu / Lark directly to your local Herdr2 daemon — zero public IP, full ACP & PTY session control.",
                  "内置纯 Rust 飞书网关，免公网 IP 直连飞书 / Lark；随时在手机上调度 ACP 智能体与终端、审批操作和查看 Diff。",
                )),
            ),
        )
        .child(
          h_flex()
            .flex_none()
            .gap(6)
            .flex_wrap()
            .child(btn("im-help-btn", this.tr("Commands", "指令速查"), (_e, cx) => { this.imShowHelp = !this.imShowHelp; cx.notify(); }))
            .child(btn("im-logs-btn", this.tr("Logs", "诊断日志"), (_e, cx) => {
              this.imShowLogs = !this.imShowLogs;
              if (this.imShowLogs) this.loadImLogs(cx);
              cx.notify();
            }))
            .child(btn("im-refresh-btn", this.tr("Refresh", "刷新"), (_e, cx) => {
              cx.spawn(async (cx) => {
                await Promise.all([this.loadMachines(), this.loadIm()]);
                const m = this.imSelectedAccount()?.config?.defaultMachine ?? null;
                await this.loadImAgentCatalog(m, true);
                cx.notify();
              });
            })),
        ),
    );

    if (this.imError) {
      root.child(
        div()
          .w_full()
          .min_w(0)
          .px(12)
          .py(8)
          .rounded(7)
          .border_1()
          .border_color(t.blocked)
          .bg(t.surface)
          .text_size(12)
          .text_color(t.blocked)
          .child(this.imError),
      );
    }

    // Platform tabs (shown when multiple channels are enabled)
    if (platforms.length > 1) {
      root.child(
        h_flex()
          .w_full()
          .min_w(0)
          .gap(6)
          .flex_wrap()
          .children(
            platforms.map((p) => {
              const on = p.id === this.imPlatform;
              const pAccs = allAccounts.filter((a) => a.platform === p.id);
              const onlineCount = pAccs.filter((a) => a.status === "online").length;
              return h_flex()
                .id(`im-plat-${p.id}`)
                .flex_1()
                .min_w(120)
                .px(10)
                .py(8)
                .rounded(8)
                .border_1()
                .border_color(on ? t.accent : t.border)
                .bg(on ? t.raised : t.surface)
                .items_center()
                .justify_between()
                .gap(6)
                .cursor_pointer()
                .hover((st) => st.bg(t.raised))
                .on_click((_e, cx) => {
                  this.imPlatform = p.id;
                  const first = this.imAccountsForPlatform(p.id)[0] ?? null;
                  this.imSelectedId = first?.id ?? null;
                  if (first) this.syncImInputs(first);
                  cx.notify();
                })
                .child(div().text_size(12.5).font_medium().text_color(on ? t.foreground : t.muted).child(p.label))
                .when(pAccs.length > 0, (el) =>
                  el.child(
                    div()
                      .flex_none()
                      .px(6)
                      .py(1)
                      .rounded(99)
                      .bg(onlineCount > 0 ? "#22c55e22" : t.background)
                      .text_size(10.5)
                      .text_color(onlineCount > 0 ? "#22c55e" : t.dim)
                      .child(`${onlineCount}/${pAccs.length}`),
                  ),
                );
            }),
          ),
      );
    }

    // Platform summary + account switcher bar
    const onlineCount = accounts.filter((a) => a.status === "online").length;
    const accBar = h_flex().w_full().min_w(0).gap(6).items_center().flex_wrap();
    for (const acc of accounts) {
      const selected = active?.id === acc.id;
      accBar.child(
        h_flex()
          .id(`im-acc-${acc.id}`)
          .px(10)
          .py(5)
          .rounded(7)
          .border_1()
          .border_color(selected ? t.accent : t.border)
          .bg(selected ? t.raised : t.surface)
          .items_center()
          .gap(6)
          .cursor_pointer()
          .on_click((_e, cx) => {
            this.imSelectedId = acc.id;
            this.syncImInputs(acc);
            cx.spawn(async (cx) => {
              await this.loadImAgentCatalog(acc?.config?.defaultMachine ?? null);
              cx.notify();
            });
            cx.notify();
          })
          .child(div().w(7).h(7).flex_none().rounded(99).bg(statusColor(acc.status)))
          .child(div().text_size(12).text_color(selected ? t.foreground : t.muted).child(acc.name || acc.id)),
      );
    }
    accBar.child(
      btn("im-add-acc", this.tr("+ Add Account", "+ 添加账号"), (_e, cx) => {
        this.addImAccount(this.imPlatform, cx);
      }, { primary: accounts.length === 0 }),
    );

    root.child(
      v_flex()
        .w_full()
        .min_w(0)
        .p(12)
        .rounded(9)
        .border_1()
        .border_color(t.border)
        .bg(t.surface)
        .gap(8)
        .when(platforms.length === 1, (el) =>
          el.child(
            h_flex()
              .w_full()
              .min_w(0)
              .items_center()
              .justify_between()
              .gap(8)
              .child(div().flex_1().min_w(0).text_size(13).font_semibold().text_color(t.foreground).child(curPlatformMeta.label))
              .when(accounts.length > 0, (row) =>
                row.child(
                  div()
                    .flex_none()
                    .px(7)
                    .py(1)
                    .rounded(99)
                    .bg(onlineCount > 0 ? "#22c55e22" : t.background)
                    .text_size(11)
                    .text_color(onlineCount > 0 ? "#22c55e" : t.dim)
                    .child(`${onlineCount}/${accounts.length}`),
                ),
              ),
          ),
        )
        .child(div().w_full().min_w(0).text_size(12).text_color(t.muted).child(curPlatformMeta.desc))
        .child(accBar),
    );

    // Selected account detail card
    if (active) {
      const isOnline = active.status === "online" || active.status === "starting" || active.status === "reconnecting";
      const login = active.login ?? { phase: "idle" };
      const qrActive = login.phase === "starting" || login.phase === "qr" || login.phase === "scanned";

      const detailCard = v_flex().w_full().min_w(0).p(14).rounded(10).border_1().border_color(t.border).bg(t.surface).gap(12);

      // Status header row
      detailCard.child(
        h_flex()
          .w_full()
          .min_w(0)
          .items_start()
          .justify_between()
          .gap(8)
          .flex_wrap()
          .child(
            v_flex()
              .flex_1()
              .min_w(180)
              .gap(3)
              .child(
                h_flex()
                  .w_full()
                  .min_w(0)
                  .items_center()
                  .gap(8)
                  .flex_wrap()
                  .child(div().w(8).h(8).flex_none().rounded(99).bg(statusColor(active.status)))
                  .child(div().min_w(0).text_size(14).font_semibold().text_color(t.foreground).child(`${active.name || active.id} (${active.id})`))
                  .child(div().flex_none().px(7).py(1).rounded(99).bg(t.background).text_size(11).text_color(statusColor(active.status)).child(statusLabel(active.status))),
              )
              .child(
                div()
                  .w_full()
                  .min_w(0)
                  .text_size(11.5)
                  .text_color(t.dim)
                  .child([
                    active.bot?.displayName ? `${this.tr("Bot", "机器人")}: ${active.bot.displayName}` : null,
                    active.activeTarget ? `${this.tr("Active", "绑定会话")}: ${active.activeTarget}` : null,
                    active.lastPeerId ? `${this.tr("Last peer", "最近对话")}: ${active.lastPeerId}` : null,
                  ].filter(Boolean).join(" · ") || this.tr("Not connected yet", "尚未建立会话连接")),
              ),
          )
          .child(
            h_flex()
              .flex_none()
              .gap(6)
              .flex_wrap()
              .child(
                btn(
                  "im-toggle-conn",
                  isOnline ? this.tr("Disconnect", "断开连接") : this.tr("Connect", "立即连接"),
                  (_e, cx) => this.toggleImConnection(active, !isOnline, cx),
                  { primary: !isOnline },
                ),
              )
              .when(active.status === "online", (el) =>
                el.child(btn("im-test-btn", this.tr("Send Test", "发测试消息"), (_e, cx) => this.testImAccount(active, cx))),
              )
              .child(btn("im-del-btn", this.tr("Delete", "删除"), (_e, cx) => this.removeImAccount(active, cx), { danger: true })),
          ),
      );

      if (active.error) {
        detailCard.child(
          div()
            .w_full()
            .min_w(0)
            .px(10)
            .py(7)
            .rounded(6)
            .border_1()
            .border_color(t.blocked)
            .bg(t.background)
            .text_size(11.5)
            .text_color(t.blocked)
            .child(active.error),
        );
      }

      // QR Login / One-Click App Creation box (Feishu)
      if (active.platform === "feishu" || active.platform === "wechat") {
        const qrTitle = active.platform === "feishu"
          ? this.tr("1-Click QR App Creation (Recommended)", "扫码一键创建飞书应用（推荐 · 免进开发者后台）")
          : this.tr("WeChat ClawBot QR Login", "微信 ClawBot 扫码登录");
        const qrBtnLabel = active.platform === "feishu"
          ? this.tr("Scan QR to Create App", "📱 扫码一键创建应用")
          : this.tr("Scan QR to Login WeChat", "📱 扫码登录微信");
        const qrBox = v_flex()
          .w_full()
          .min_w(0)
          .p(12)
          .rounded(8)
          .border_1()
          .border_color(t.border)
          .bg(t.background)
          .gap(8)
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .items_center()
              .justify_between()
              .gap(8)
              .flex_wrap()
              .child(div().flex_1().min_w(160).text_size(12.5).font_medium().text_color(t.foreground).child(qrTitle))
              .child(
                qrActive
                  ? btn("im-qr-cancel", this.tr("Cancel", "取消扫码"), (_e, cx) => this.cancelImQrLogin(active, cx))
                  : btn("im-qr-start", qrBtnLabel, (_e, cx) => this.startImQrLogin(active, cx), { primary: !active.configured }),
              ),
          );
        if (login.message) {
          qrBox.child(div().w_full().min_w(0).text_size(11.5).text_color(t.muted).child(login.message));
        }
        if (login.error) {
          qrBox.child(div().w_full().min_w(0).text_size(11.5).text_color(t.blocked).child(login.error));
        }
        if (login.qrSvgDataUrl && qrActive) {
          qrBox.child(
            h_flex()
              .w_full()
              .justify_center()
              .py(6)
              .child(
                div()
                  .p(10)
                  .rounded(10)
                  .bg("#ffffff")
                  .border_1()
                  .border_color(t.border)
                  .child(image(login.qrSvgDataUrl).w(188).h(188)),
              ),
          );
        }
        if (login.qrUrl && qrActive) {
          const isHttpUrl = /^https?:\/\//i.test(login.qrUrl);
          qrBox.child(
            h_flex()
              .w_full()
              .justify_center()
              .gap(8)
              .flex_wrap()
              .when(isHttpUrl, (el) =>
                el.child(
                  btn("im-qr-open", this.tr("Open in Browser", "在浏览器中打开授权页"), (_e, cx) => {
                    try {
                      cx.open_url(login.qrUrl);
                    } catch (e) {
                      notify({ title: this.tr("Failed to open browser", "打开浏览器失败"), body: String(e?.message ?? e), level: "error" });
                    }
                  }),
                ),
              )
              .child(
                btn("im-qr-copy", this.tr("Copy Link", "复制授权链接"), (_e, cx) => {
                  try {
                    cx.write_to_clipboard(login.qrUrl);
                    notify({ title: this.tr("Authorization link copied", "已复制授权链接"), level: "info" });
                  } catch (e) {
                    notify({ title: this.tr("Copy failed", "复制失败"), body: String(e?.message ?? e), level: "error" });
                  }
                }),
              ),
          );
        }
        detailCard.child(qrBox);
      }

      // Credentials & Platform Fields
      const form = v_flex().w_full().min_w(0).gap(8);
      const fieldRow = (label, inputEl, hint) =>
        v_flex()
          .w_full()
          .min_w(0)
          .gap(4)
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .items_center()
              .justify_between()
              .gap(6)
              .flex_wrap()
              .child(div().text_size(12).font_medium().text_color(t.muted).child(label))
              .when(Boolean(hint), (el) => el.child(div().min_w(0).text_size(11).text_color(t.dim).child(hint))),
          )
          .child(div().w_full().min_w(0).px(8).py(2).rounded(7).border_1().border_color(t.border).bg(t.background).child(inputEl));

      form.child(fieldRow(this.tr("Display Name", "备注名称"), Input.new(this.imNameInput).h(26).text_size(12.5).text_color(t.foreground)));

      if (active.platform === "feishu") {
        const isLark = cfg.domain === "lark";
        form.child(
          h_flex()
            .w_full()
            .min_w(0)
            .items_center()
            .gap(8)
            .flex_wrap()
            .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Region", "平台域名")))
            .child(btn("im-dom-feishu", this.tr("Feishu (CN)", "飞书国内版"), (_e, cx) => this.saveImAccount(active, { domain: "feishu" }, Boolean(active.configured), cx, { syncInputs: false }), { primary: !isLark }))
            .child(btn("im-dom-lark", this.tr("Lark (Intl)", "Lark 国际版"), (_e, cx) => this.saveImAccount(active, { domain: "lark" }, Boolean(active.configured), cx, { syncInputs: false }), { primary: isLark })),
        );
        form.child(fieldRow("App ID", Input.new(this.imAppIdInput).h(26).text_size(12.5).text_color(t.foreground)));
        form.child(
          fieldRow(
            "App Secret",
            Input.new(this.imSecretInput).h(26).text_size(12.5).text_color(t.foreground),
            active.hasSecret ? `${this.tr("Saved", "已保存")}: ${active.secretPreview}` : this.tr("Not set", "未填写"),
          ),
        );
        form.child(
          fieldRow(
            this.tr("Proxy URL (Optional)", "HTTP/HTTPS 代理（可选）"),
            Input.new(this.imProxyInput).h(26).text_size(12.5).text_color(t.foreground),
            this.tr("Leave empty for direct / system proxy", "留空直连或沿用系统代理"),
          ),
        );
      }

      form.child(
        h_flex()
          .w_full()
          .min_w(0)
          .pt(4)
          .gap(8)
          .flex_wrap()
          .child(
            btn(
              "im-save-btn",
              this.imSaving ? this.tr("Saving…", "保存中…") : this.tr("Save & Connect", "保存配置并连接"),
              (_e, cx) => {
                const patch = this.collectImFormPatch(active);
                if (!patch.name && active.name) patch.name = active.name;
                this.saveImAccount(active, patch, true, cx, { syncInputs: true, validateBeforeConnect: true });
              },
              { primary: true },
            ),
          ),
      );
      detailCard.child(form);

      // Agent Execution Defaults Card: Execution Mode (ACP / CLI), Target Machine, Agent Type, Model, Effort, Default Working Directory
      const curExecutor = String(cfg.defaultExecutor ?? "acp").trim().toLowerCase() === "cli" ? "cli" : "acp";
      const curMachine = String(cfg.defaultMachine ?? "").trim();
      const curPreset = String(cfg.defaultPreset ?? "").trim();
      const curModel = String(cfg.defaultModel ?? "").trim();
      const curEffort = String(cfg.defaultEffort ?? "").trim().toLowerCase();
      const configuredMachines = (this.machineList ?? []).filter((m) => !m.temporary);
      const machineChoices = [
        { id: "local", value: "", label: this.tr("This computer (local)", "本机 (local)"), online: true },
        ...configuredMachines.map((m) => ({
          id: m.name,
          value: m.name,
          label: m.name,
          online: m.state === "connected",
        })),
      ];
      if (curMachine && !machineChoices.some((m) => m.value === curMachine)) {
        machineChoices.push({ id: curMachine, value: curMachine, label: curMachine, online: false });
      }

      const probedForMachine = this.imProbedAgentsForMachine(curMachine || null);
      const knownIds = [];
      const seenAgentIds = new Set();
      for (const a of probedForMachine) {
        const id = String(a?.id ?? "").trim();
        if (id && !seenAgentIds.has(id)) {
          seenAgentIds.add(id);
          knownIds.push({ id, installed: Boolean(a.installed) });
        }
      }
      for (const fallbackId of [...DROVE_FALLBACK_AGENTS, "gemini", ...(curExecutor === "cli" ? ["hermes", "copilot"] : [])]) {
        if (!seenAgentIds.has(fallbackId)) {
          seenAgentIds.add(fallbackId);
          knownIds.push({ id: fallbackId, installed: false });
        }
      }
      if (curPreset && !seenAgentIds.has(curPreset)) {
        knownIds.unshift({ id: curPreset, installed: false });
      }
      knownIds.sort((a, b) => Number(b.installed) - Number(a.installed));

      const agentItems = [
        {
          value: "",
          label: this.tr("Auto Detect", "自动检测"),
          meta: this.tr("default", "自动"),
          active: !curPreset,
        },
        ...knownIds.map((item) => ({
          value: item.id,
          label: item.id,
          icon: item.id,
          dot: item.installed,
          meta: item.installed ? this.tr("installed", "已安装") : undefined,
          active: curPreset === item.id,
        })),
      ];
      const agentTriggerLabel = curPreset || this.tr("Auto Detect", "自动检测");

      const probedModels = curPreset ? this.probedModelsFromList(probedForMachine, curPreset) : [];
      const modelItems = [
        {
          value: "",
          label: this.tr("Default (by Agent)", "默认（随 Agent）"),
          active: !curModel,
        },
        ...probedModels.map((m) => ({
          value: m.id,
          label: m.label,
          active: curModel === m.id,
        })),
      ];
      if (curModel && !probedModels.some((m) => m.id === curModel)) {
        modelItems.splice(1, 0, {
          value: curModel,
          label: curModel,
          meta: this.tr("custom", "自定义"),
          active: true,
        });
      }
      const modelTriggerLabel = curModel || this.tr("Default (by Agent)", "默认（随 Agent）");

      const effortDisabledReason = this.imEffortDisabledReason(curModel);
      const disableEffort = Boolean(effortDisabledReason);
      const effortChoices = curPreset
        ? this.supportedEffortsFor(curPreset, curModel, probedForMachine)
        : DROVE_EFFORTS;
      const effortChips = [
        { value: "", label: this.tr("Default", "默认") },
        ...effortChoices.map((e) => ({ value: e, label: this.effortLabel(e) })),
      ];
      if (!disableEffort && curEffort && !effortChips.some((e) => e.value === curEffort)) {
        effortChips.push({ value: curEffort, label: this.effortLabel(curEffort) });
      }

      const machineWorkspaces = this.imWorkspacesForMachine(curMachine || null);
      const agentCard = v_flex()
        .id("im-agent-config")
        .w_full()
        .min_w(0)
        .p(12)
        .rounded(8)
        .border_1()
        .border_color(t.border)
        .bg(t.background)
        .gap(10)
        .child(
          v_flex()
            .w_full()
            .min_w(0)
            .gap(2)
            .child(div().text_size(12.5).font_semibold().text_color(t.foreground).child(this.tr("Agent Execution Defaults", "Agent 运行配置")))
            .child(
              div()
                .text_size(11.5)
                .text_color(t.dim)
                .child(this.tr(
                  "Choose ACP or CLI mode, target machine, Agent type, model, reasoning effort, and default working directory.",
                  "配置飞书机器人的接入方式（ACP / CLI）、运行机器、Agent 类型、模型、思考强度与默认工作路径。",
                )),
            ),
        );

      // 0) Execution Mode selector (ACP vs CLI)
      const modeChoices = [
        {
          value: "acp",
          title: this.tr("ACP (Headless Agent)", "ACP 接入（无头智能体）"),
          desc: this.tr("Structured ACP protocol · streaming cards · native approval buttons", "结构化协议 · 支持流式卡片与一键审批按钮"),
        },
        {
          value: "cli",
          title: this.tr("CLI (Interactive PTY)", "CLI 接入（交互终端）"),
          desc: this.tr("Real PTY CLI terminal (claude / codex / agy CLI) · full TUI/CLI behavior", "真实 PTY 终端运行 Agent CLI（claude / codex / agy 等）"),
        },
      ];
      agentCard.child(
        v_flex()
          .w_full()
          .min_w(0)
          .gap(5)
          .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Connection Mode", "接入方式")))
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .gap(8)
              .flex_wrap()
              .children(
                modeChoices.map((mc) => {
                  const on = curExecutor === mc.value;
                  return v_flex()
                    .id(`im-mode-${mc.value}`)
                    .flex_1()
                    .min_w(190)
                    .px(10)
                    .py(7)
                    .rounded(7)
                    .border_1()
                    .border_color(on ? t.accent : t.border)
                    .bg(on ? t.raised : t.surface)
                    .gap(2)
                    .cursor_pointer()
                    .hover((st) => st.bg(t.raised))
                    .on_click((_e, cx) => {
                      if (curExecutor !== mc.value) {
                        this.saveImAccount(active, { defaultExecutor: mc.value }, false, cx, { syncInputs: false });
                      }
                    })
                    .child(
                      h_flex()
                        .w_full()
                        .min_w(0)
                        .items_center()
                        .justify_between()
                        .gap(6)
                        .child(div().text_size(12).font_semibold().text_color(on ? t.foreground : t.muted).child(mc.title))
                        .when(on, (row) =>
                          row.child(
                            div()
                              .flex_none()
                              .px(6)
                              .py(1)
                              .rounded(99)
                              .bg(t.accent)
                              .text_size(10)
                              .font_medium()
                              .text_color(t.accent_foreground)
                              .child(this.tr("Active", "当前")),
                          ),
                        ),
                    )
                    .child(div().w_full().min_w(0).text_size(11).text_color(t.dim).child(mc.desc));
                }),
              ),
          ),
      );

      // 1) Target Machine selector
      agentCard.child(
        v_flex()
          .w_full()
          .min_w(0)
          .gap(5)
          .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Target Machine", "运行机器")))
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .gap(6)
              .flex_wrap()
              .children(
                machineChoices.map((mc) => {
                  const on = curMachine === mc.value;
                  return h_flex()
                    .id(`im-machine-${mc.id}`)
                    .px(10)
                    .py(4)
                    .rounded(6)
                    .border_1()
                    .border_color(on ? t.accent : t.border)
                    .bg(on ? t.accent : t.surface)
                    .items_center()
                    .gap(6)
                    .cursor_pointer()
                    .on_click((_e, cx) => {
                      this.saveImAccount(active, { defaultMachine: mc.value }, false, cx, { syncInputs: false });
                      cx.spawn(async (cx) => {
                        await this.loadImAgentCatalog(mc.value || null);
                        cx.notify();
                      });
                    })
                    .when(mc.value !== "", (chip) =>
                      chip.child(div().w(6).h(6).flex_none().rounded(99).bg(on ? t.accent_foreground : (mc.online ? "#22c55e" : t.dim))),
                    )
                    .child(div().text_size(12).text_color(on ? t.accent_foreground : t.foreground).child(mc.label));
                }),
              ),
          ),
      );

      // 2) Agent Type + Model Type pickers
      agentCard.child(
        h_flex()
          .w_full()
          .min_w(0)
          .gap(10)
          .flex_wrap()
          .items_start()
          .child(
            v_flex()
              .flex_1()
              .min_w(160)
              .gap(4)
              .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Agent Type", "Agent 类型")))
              .child(
                h_flex()
                  .w_full()
                  .min_w(0)
                  .child(
                    this.drovePicker(
                      t,
                      "im-agent",
                      agentTriggerLabel,
                      agentItems,
                      (val, cx) => {
                        const patch = { defaultPreset: val };
                        if (val !== curPreset && curModel) {
                          const nextModels = val ? this.probedModelsFromList(probedForMachine, val) : [];
                          if (!val || !nextModels.some((m) => m.id === curModel)) {
                            patch.defaultModel = "";
                          }
                        }
                        this.saveImAccount(active, patch, false, cx, { syncInputs: false });
                      },
                      { flex1: true, width: 120, popupWidth: 260, icon: curPreset || undefined },
                      cx,
                    ),
                  ),
              ),
          )
          .child(
            v_flex()
              .flex_1()
              .min_w(180)
              .gap(4)
              .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Model", "模型类型")))
              .child(
                h_flex()
                  .w_full()
                  .min_w(0)
                  .child(
                    this.drovePicker(
                      t,
                      "im-model",
                      modelTriggerLabel,
                      modelItems,
                      (val, cx) => {
                        const patch = { defaultModel: val };
                        if (this.imEffortDisabledReason(val) && curEffort) {
                          patch.defaultEffort = "";
                        }
                        this.saveImAccount(active, patch, false, cx, { syncInputs: false });
                      },
                      { flex1: true, width: 140, popupWidth: 300, anchor: "bottom_right", allowCustom: true },
                      cx,
                    ),
                  ),
              ),
          ),
      );

      // 3) Reasoning Effort selector
      agentCard.child(
        v_flex()
          .w_full()
          .min_w(0)
          .gap(5)
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .items_center()
              .justify_between()
              .gap(6)
              .flex_wrap()
              .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Reasoning Effort", "思考强度")))
              .when(disableEffort, (row) =>
                row.child(div().min_w(0).text_size(11).text_color(t.dim).child(effortDisabledReason)),
              ),
          )
          .child(
            h_flex()
              .id("im-effort-group")
              .w_full()
              .min_w(0)
              .gap(6)
              .flex_wrap()
              .when(disableEffort, (el) => el.tooltip(effortDisabledReason))
              .children(
                effortChips.map((ef) => {
                  const on = !disableEffort && curEffort === ef.value;
                  return div()
                    .id(`im-effort-${ef.value || "auto"}`)
                    .px(10)
                    .py(4)
                    .rounded(6)
                    .border_1()
                    .border_color(on ? t.accent : t.border)
                    .bg(on ? t.accent : t.surface)
                    .text_size(12)
                    .text_color(disableEffort ? t.dim : (on ? t.accent_foreground : t.foreground))
                    .when(disableEffort, (el) => el.opacity(0.45).tooltip(effortDisabledReason))
                    .when(!disableEffort, (el) =>
                      el
                        .cursor_pointer()
                        .on_click((_e, cx) => this.saveImAccount(active, { defaultEffort: ef.value }, false, cx, { syncInputs: false })),
                    )
                    .child(ef.label);
                }),
              ),
          ),
      );

      // 4) Default Working Directory input + quick-pick workspaces on selected machine
      agentCard.child(
        v_flex()
          .w_full()
          .min_w(0)
          .gap(5)
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .items_center()
              .justify_between()
              .gap(6)
              .flex_wrap()
              .child(div().text_size(12).font_medium().text_color(t.muted).child(this.tr("Default Working Directory", "默认工作路径")))
              .child(
                div()
                  .text_size(11)
                  .text_color(t.dim)
                  .child(
                    curMachine
                      ? this.tr(`Path on ${curMachine}`, `目标主机 ${curMachine} 上的路径`)
                      : this.tr("Path on this computer", "本机工作区路径"),
                  ),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .gap(6)
              .items_center()
              .child(
                div()
                  .flex_1()
                  .min_w(0)
                  .px(8)
                  .py(2)
                  .rounded(7)
                  .border_1()
                  .border_color(t.border)
                  .bg(t.surface)
                  .child(Input.new(this.imCwdInput).h(26).text_size(12.5).text_color(t.foreground)),
              )
              .child(
                btn("im-cwd-save", this.tr("Save", "保存路径"), (_e, cx) => {
                  const cwdVal = (this.imCwdInput?.value?.() ?? "").trim();
                  this.saveImAccount(active, { defaultCwd: cwdVal }, false, cx, { syncInputs: false });
                }),
              ),
          )
          .when(machineWorkspaces.length > 0, (el) =>
            el.child(
              h_flex()
                .w_full()
                .min_w(0)
                .gap(5)
                .flex_wrap()
                .children(
                  machineWorkspaces.map((folder, idx) => {
                    const shortName = folder.split(/[/\\]/).filter(Boolean).pop() || folder;
                    const activeCwd = (cfg.defaultCwd ?? "").trim() === folder;
                    return div()
                      .id(`im-ws-${idx}`)
                      .px(8)
                      .py(3)
                      .rounded(5)
                      .border_1()
                      .border_color(activeCwd ? t.accent : t.border)
                      .bg(activeCwd ? t.raised : t.surface)
                      .text_size(11)
                      .text_color(activeCwd ? t.foreground : t.muted)
                      .cursor_pointer()
                      .tooltip(folder)
                      .on_click((_e, cx) => {
                        this.imCwdInput?.set_value?.(folder);
                        this.saveImAccount(active, { defaultCwd: folder }, false, cx, { syncInputs: false });
                      })
                      .child(shortName);
                  }),
                ),
            ),
          ),
      );

      detailCard.child(agentCard);

      // Behavior toggles
      const toggles = v_flex().w_full().min_w(0).gap(6);
      toggles.child(div().text_size(12.5).font_semibold().text_color(t.foreground).child(this.tr("Behavior & Safety", "交互与安全开关")));
      toggles.child(
        toggleCard(
          "im-tog-stream",
          this.tr("Streaming Reply", "流式打字机输出"),
          this.tr("Incrementally update Feishu streaming cards during turns.", "在执行过程中通过飞书流式卡片实时增量输出内容。"),
          cfg.streamReply !== false,
          (_e, cx) => this.saveImAccount(active, { streamReply: !(cfg.streamReply !== false) }, false, cx),
        ),
      );
      toggles.child(
        toggleCard(
          "im-tog-activity",
          this.tr("Show Live Activity Status", "显示实时工具活动状态"),
          this.tr("Show what tool the agent is currently running inside the streaming reply.", "在流式卡片顶部显示当前工具调用进度，默认关闭。"),
          Boolean(cfg.showActivity),
          (_e, cx) => this.saveImAccount(active, { showActivity: !cfg.showActivity }, false, cx),
        ),
      );
      toggles.child(
        toggleCard(
          "im-tog-diff",
          this.tr("Turn Changes Digest", "本轮代码改动摘要"),
          this.tr("Append a summary of modified files after each turn (use /diff to export .patch).", "每轮结束自动播报修改文件统计，支持 /diff 导出完整补丁。"),
          cfg.changesDigest !== false,
          (_e, cx) => this.saveImAccount(active, { changesDigest: !(cfg.changesDigest !== false) }, false, cx),
        ),
      );
      toggles.child(
        toggleCard(
          "im-tog-steer",
          this.tr("Steer Mode (Mid-Turn Interject)", "实时插话模式 (Steer)"),
          this.tr("Inject new messages via --steer while busy instead of queuing in the inbox.", "Agent 忙碌时用 --steer 直接插话，关闭则按 Inbox 顺序排队。"),
          Boolean(cfg.steerMode),
          (_e, cx) => this.saveImAccount(active, { steerMode: !cfg.steerMode }, false, cx),
        ),
      );
      toggles.child(
        toggleCard(
          "im-tog-notify",
          this.tr("Always Push Desktop Prompts & Approvals", "始终推送桌面端发起的审批与提问"),
          this.tr("Push permission & ask_user prompts to IM even when the turn was started from desktop.", "开启后，在电脑上启动的长任务遇到审批或提问也会推送到手机 IM。"),
          Boolean(cfg.alwaysNotifyAsk),
          (_e, cx) => this.saveImAccount(active, { alwaysNotifyAsk: !cfg.alwaysNotifyAsk }, false, cx),
        ),
      );
      toggles.child(
        toggleCard(
          "im-tog-group",
          this.tr("Group Auto-Authorize", "群聊自动授权"),
          this.tr("Allow first group sender to bind when allowlist is empty (keep OFF for safety).", "默认关闭：防止陌生群 @机器人 直接获取控制权。"),
          Boolean(cfg.groupAutoApprove),
          (_e, cx) => this.saveImAccount(active, { groupAutoApprove: !cfg.groupAutoApprove }, false, cx),
        ),
      );
      detailCard.child(toggles);

      // Allowlist security section
      const allowList = cfg.allowFrom ?? [];
      const allowBox = v_flex()
        .w_full()
        .min_w(0)
        .p(10)
        .rounded(8)
        .border_1()
        .border_color(t.border)
        .bg(t.background)
        .gap(8)
        .child(
          h_flex()
            .w_full()
            .min_w(0)
            .items_center()
            .justify_between()
            .gap(8)
            .flex_wrap()
            .child(div().flex_1().min_w(160).text_size(12.5).font_semibold().text_color(t.foreground).child(`${this.tr("Authorized Sender Allowlist", "发件人白名单安全门禁")} (${allowList.length})`))
            .when(allowList.length > 0, (el) =>
              el.child(btn("im-allow-clear", this.tr("Clear", "清空白名单"), (_e, cx) => this.mutateImAllowlist(active, "clear", null, cx), { danger: true })),
            ),
        )
        .child(
          div()
            .w_full()
            .min_w(0)
            .text_size(11.5)
            .text_color(t.dim)
            .child(this.tr(
              "When empty, the first private-chat sender is automatically authorized. Unauthorized messages are silently dropped.",
              "白名单为空时，向机器人发送首条私聊消息的用户将自动成为管理员；其余陌生消息会被底层直接丢弃，绝不触发 Agent。",
            )),
        );
      if (allowList.length > 0) {
        allowBox.child(
          h_flex()
            .w_full()
            .min_w(0)
            .gap(6)
            .flex_wrap()
            .children(
              allowList.map((sid) =>
                h_flex()
                  .id(`im-allow-${sid}`)
                  .px(8)
                  .py(3)
                  .rounded(6)
                  .border_1()
                  .border_color(t.border)
                  .bg(t.surface)
                  .items_center()
                  .gap(6)
                  .max_w(280)
                  .child(div().min_w(0).truncate().text_size(11.5).text_color(t.foreground).child(sid))
                  .child(
                    div()
                      .text_size(11)
                      .text_color(t.blocked)
                      .cursor_pointer()
                      .on_click((_e, cx) => this.mutateImAllowlist(active, "rm", sid, cx))
                      .child("✕"),
                  ),
              ),
            ),
        );
      }
      allowBox.child(
        h_flex()
          .w_full()
          .min_w(0)
          .gap(6)
          .items_center()
          .child(div().flex_1().min_w(0).px(8).py(2).rounded(6).border_1().border_color(t.border).bg(t.surface).child(Input.new(this.imAllowInput).h(24).text_size(12).text_color(t.foreground)))
          .child(
            btn("im-allow-add", this.tr("Add", "添加"), (_e, cx) => {
              const sid = this.imAllowInput.value().trim();
              if (sid) this.mutateImAllowlist(active, "add", sid, cx);
            }),
          ),
      );
      detailCard.child(allowBox);

      root.child(detailCard);
    }

    this.appendImHelpAndLogs(t, root);
    return root;
  },
};
