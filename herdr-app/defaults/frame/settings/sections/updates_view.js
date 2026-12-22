import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { updates } from "herdr";
import { I, fmtVer, alpha } from "../catalog.js";

export const updatesViewMethods = {
  updates(t, cx) {
    const u = updates();
    const c = u.core ?? {};
    const remoteMachines = this.updateRemoteMachines(u);
    const anyRemoteUpdating = remoteMachines.some((m) => m.updating);
    const busyChecking = Boolean(this.waitingUpdateCheck || u.checking);
    const busyUpdating = Boolean(u.updating || u.app?.updating || u.ui?.applying || c.updating || anyRemoteUpdating);
    const verSummary = [
      u.app?.version ? `Herdr2 ${fmtVer(u.app.version)}` : null,
      c.version ? `Core ${fmtVer(c.version)}` : null,
    ].filter(Boolean).join(" · ");
    const at = (secs) => {
      const d = new Date(secs * 1000);
      return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
    };
    const subLine = u.checked
      ? `${verSummary} · ${this.tr(`Last checked ${at(u.checked)}`, `上次检查 ${at(u.checked)}`)}`
      : verSummary;

    const checkBtn = busyChecking
      ? h_flex()
          .id("st-check-updates")
          .px(14)
          .py(6)
          .gap(6)
          .items_center()
          .rounded(7)
          .bg(t.raised)
          .border_1()
          .border_color(t.border)
          .text_size(13)
          .text_color(t.dim)
          .child(svg("mods/workspace-chrome/spinner.svg").size(13).flex_none().spin(900))
          .child(this.tr("Checking…", "检查中…"))
      : busyUpdating
        ? h_flex()
            .id("st-check-updates")
            .px(14)
            .py(6)
            .gap(6)
            .items_center()
            .rounded(7)
            .bg(t.raised)
            .border_1()
            .border_color(t.border)
            .text_size(13)
            .text_color(t.accent)
            .child(svg("mods/workspace-chrome/spinner.svg").size(13).flex_none().spin(900))
            .child(this.tr("Updating…", "更新中…"))
        : h_flex()
            .id("st-check-updates")
            .px(14)
            .py(6)
            .gap(6)
            .items_center()
            .rounded(7)
            .cursor_pointer()
            .bg(t.accent)
            .text_color(t.accent_foreground)
            .text_size(13)
            .font_semibold()
            .hover((s) => s.opacity(0.9))
            .on_click((_e, c) => this.triggerUpdateCheck(c))
            .child(this.tr("Check for Updates", "检查更新"));

    const coreCanUpdate = Boolean(c.ready && (c.can_update ?? !c.managed));
    const updateErr = u.app?.error || u.ui?.error || ((c.can_update ?? !c.managed) ? c.error : null) || u.last_error;
    const aiPanelOpen = Boolean(this.aiUpdateOpen);

    const aiUpdateBtn = h_flex()
      .id("st-ai-update")
      .px(12)
      .py(6)
      .gap(5)
      .items_center()
      .rounded(7)
      .border_1()
      .border_color(aiPanelOpen ? t.accent : t.border)
      .bg(aiPanelOpen ? t.accent : t.raised)
      .text_size(13)
      .when(aiPanelOpen, (el) => el.font_semibold())
      .text_color(aiPanelOpen ? t.accent_foreground : t.foreground)
      .tooltip(
        this.tr(
          "Choose a local AI agent, model, and reasoning effort to download and install the latest release from GitHub",
          "选择本机 AI Agent 类型、模型与思考强度，从 GitHub 获取并更新到最新版本",
        ),
      )
      .when(this.aiUpdateLaunching, (el) => el.opacity(0.6))
      .when(!this.aiUpdateLaunching, (el) =>
        el
          .cursor_pointer()
          .when(!aiPanelOpen, (el2) => el2.hover((s) => s.bg(t.hover)))
          .when(aiPanelOpen, (el2) => el2.hover((s) => s.opacity(0.92)))
          .on_click((_e, c) => this.toggleAiUpdatePanel(c, updateErr)),
      )
      .child(
        this.aiUpdateLaunching
          ? svg("mods/workspace-chrome/spinner.svg")
              .size(13)
              .flex_none()
              .text_color(aiPanelOpen ? t.accent_foreground : t.foreground)
              .spin(900)
          : svg(I("sparkles")).size(13).flex_none().text_color(aiPanelOpen ? t.accent_foreground : t.accent),
      )
      .child(this.aiUpdateLaunching ? this.tr("Launching AI…", "启动 AI 中…") : this.tr("AI Update", "AI 更新"));

    const renderAiUpdatePanel = () => {
      const sel = this.ensureAiUpdateSelection();
      const curAgent = sel.agent ?? "";
      const curOpt = sel.option;
      const curModel = sel.model;
      const curEffort = sel.effort;
      const effortDisabledReason = sel.disabledReason;
      const disableEffort = Boolean(effortDisabledReason);
      const isZcode = curAgent === "zcode";
      const agentItems = sel.options.map((o) => ({
        value: o.id,
        label: o.name && o.name !== o.id ? `${o.name} (${o.id})` : o.id,
        icon: o.id,
        dot: Boolean(o.installed),
        dotColor: !o.installed ? t.dim : o.probeError ? t.working : t.ansi2,
        meta: !o.installed
          ? this.tr("missing", "未安装")
          : o.probeError
            ? this.tr("Probe err · CLI", "探测异常 · CLI")
            : o.models.length > 0
              ? `${o.models.length} ${this.tr("models", "模型")}`
              : "✓",
        metaColor: o.probeError ? t.working : t.dim,
        tooltip: o.probeError ? this.formatAgentProbeError(o.probeError) : undefined,
        active: curAgent === o.id,
      }));
      const models = curOpt?.models?.length
        ? curOpt.models
        : (curAgent ? this.probedModelsFromList(sel.localProbed, curAgent) : []);
      const modelItems = [
        { value: null, label: this.tr("Auto (agent default)", "自动（Agent 默认）"), active: !curModel },
        ...models.map((m) => ({
          value: m.id,
          label: m.label,
          active: curModel === m.id,
        })),
      ];
      if (curModel && !models.some((m) => m.id === curModel)) {
        modelItems.splice(1, 0, {
          value: curModel,
          label: curModel,
          meta: this.tr("custom", "自定义"),
          active: true,
        });
      }
      const efforts = curAgent ? this.supportedEffortsFor(curAgent, curModel, sel.localProbed) : ["low", "medium", "high"];
      const effortChoices = [null, ...efforts];
      const canLaunch = Boolean(curOpt && !this.aiUpdateLaunching);
      const footerHint = isZcode
        ? this.tr(
            "Note: ZCode ignores startup --model/--effort flags; select model inside its TUI.",
            "提示：ZCode 不支持启动参数传入模型与思考强度，进入后需在 TUI 内切换。",
          )
        : curAgent === "cursor" && !curModel
          ? this.tr(
              "Tip: Select a specific Cursor model to apply custom reasoning effort.",
              "提示：Cursor 需先指定具体模型才能生效自定义思考强度。",
            )
          : this.tr(
              "Runs in a persistent local PTY tab (survives GUI / h2 server restart); updates files & remotes first and only asks to restart Herdr2 at the end.",
              "在本机持久化 PTY 标签页中运行（不因桌面端或 h2 server restart 中断）；完成全部更新与校验后才提示重启窗口。",
            );

      return v_flex()
        .id("st-ai-update-panel")
        .w_full()
        .px(12)
        .py(10)
        .gap(8)
        .rounded(8)
        .border_1()
        .border_color(t.accent)
        .bg(t.background)
        .child(
          h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8)
            .child(
              h_flex()
                .gap(6)
                .items_center()
                .child(svg(I("sparkles")).size(13).flex_none().text_color(t.accent))
                .child(
                  div()
                    .text_size(12.5)
                    .font_semibold()
                    .text_color(t.foreground)
                    .child(
                      this.tr(
                        "AI Update · Choose Agent, Model & Reasoning Effort",
                        "AI 更新 · 选择 Agent 类型、模型与思考强度",
                      ),
                    ),
                ),
            )
            .child(
              div()
                .id("st-ai-update-close")
                .px(6)
                .py(1)
                .rounded(4)
                .cursor_pointer()
                .text_size(12)
                .text_color(t.dim)
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .on_click((_e, c) => this.toggleAiUpdatePanel(c))
                .child("×"),
            ),
        )
        .child(
          h_flex()
            .w_full()
            .gap(6)
            .items_center()
            .flex_wrap()
            .child(
              this.sectionPicker(
                t,
                "ai-update-agent",
                curOpt ? (curOpt.name || curOpt.id) : this.tr("Select agent…", "选择 Agent…"),
                agentItems,
                (agent, c) => this.setAiUpdateAgent(agent, c),
                {
                  width: 148,
                  popupWidth: 290,
                  icon: curAgent || undefined,
                  dot: curOpt ? Boolean(curOpt.installed) : undefined,
                  dotColor: !curOpt ? undefined : !curOpt.installed ? t.dim : curOpt.probeError ? t.working : t.ansi2,
                  tooltip: this.tr("Choose which local CLI agent to launch for AI Update", "选择用于执行 AI 更新的本机 Agent 类型"),
                },
                cx,
              ),
            )
            .child(
              this.sectionPicker(
                t,
                "ai-update-model",
                curModel || this.tr("Auto (default)", "自动（默认）"),
                modelItems,
                (model, c) => this.setAiUpdateModel(model, c),
                {
                  flex1: true,
                  width: 150,
                  popupWidth: 360,
                  allowCustom: true,
                  tooltip: isZcode
                    ? effortDisabledReason
                    : this.tr("Choose model or type a custom model ID", "选择模型或输入自定义模型 ID"),
                },
                cx,
              ),
            )
            .child(
              h_flex()
                .id("st-ai-update-eff-group")
                .w(effortChoices.length >= 5 ? 196 : 164)
                .min_w(effortChoices.length >= 5 ? 196 : 164)
                .h(28)
                .flex_none()
                .p(2)
                .gap(1)
                .items_center()
                .rounded(7)
                .border_1()
                .border_color(t.border)
                .bg(t.surface)
                .when(disableEffort, (el) => el.opacity(0.35).tooltip(effortDisabledReason))
                .when(!disableEffort, (el) => el.tooltip(this.tr("Reasoning effort level", "选择模型思考强度")))
                .children(
                  effortChoices.map((eff) => {
                    const effKey = eff ?? "auto";
                    const active = !disableEffort && (eff === null ? !curEffort : curEffort === eff);
                    const label = eff === null ? this.tr("Auto", "默认") : this.effortLabel(eff);
                    return div()
                      .id(`st-ai-update-eff-${effKey}`)
                      .flex_1()
                      .min_w(0)
                      .h(22)
                      .px(3)
                      .flex()
                      .items_center()
                      .justify_center()
                      .rounded(5)
                      .bg(active ? t.accent : "#00000000")
                      .text_size(11)
                      .when(active, (el) => el.font_semibold())
                      .text_color(disableEffort ? t.dim : (active ? t.accent_foreground : t.muted))
                      .when(!disableEffort, (el) =>
                        el
                          .cursor_pointer()
                          .when(!active, (el2) => el2.hover((s) => s.bg(t.hover).text_color(t.foreground)))
                          .on_click((_e, c) => this.setAiUpdateEffort(eff, c)),
                      )
                      .child(label);
                  }),
                ),
            ),
        )
        .child(
          h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8)
            .flex_wrap()
            .child(
              div()
                .flex_1()
                .min_w(0)
                .text_size(11.5)
                .line_height("16px")
                .text_color(t.dim)
                .child(footerHint),
            )
            .child(
              h_flex()
                .gap(6)
                .items_center()
                .child(
                  this.button(t, "st-ai-update-cancel", this.tr("Cancel", "取消"), (_e, c) =>
                    this.toggleAiUpdatePanel(c),
                  ),
                )
                .child(
                  h_flex()
                    .id("st-ai-update-launch")
                    .px(12)
                    .py(5)
                    .gap(5)
                    .rounded(6)
                    .border_1()
                    .border_color(t.accent)
                    .bg(t.accent)
                    .items_center()
                    .text_size(12)
                    .font_semibold()
                    .text_color(t.accent_foreground)
                    .when(!canLaunch, (b) => b.opacity(0.55))
                    .when(canLaunch, (b) =>
                      b
                        .cursor_pointer()
                        .hover((s) => s.opacity(0.9))
                        .on_click((_e, c) => this.launchAiUpdate(c, this.aiUpdateExtraError ?? updateErr)),
                    )
                    .when(this.aiUpdateLaunching, (b) =>
                      b.child(
                        svg("mods/workspace-chrome/spinner.svg")
                          .size(11)
                          .text_color(t.accent_foreground)
                          .spin(900),
                      ),
                    )
                    .child(
                      this.aiUpdateLaunching
                        ? this.tr("Launching…", "启动中…")
                        : this.tr("Start AI Update", "启动 AI 更新"),
                    ),
                ),
            ),
        );
    };

    const headerActions = h_flex()
      .gap(8)
      .items_center()
      .child(aiUpdateBtn)
      .child(checkBtn);

    const statusBadge = (id, label, color) =>
      div()
        .id(id)
        .px(7)
        .py(2)
        .rounded(5)
        .bg(alpha(color, "1f") ?? t.raised)
        .border_1()
        .border_color(alpha(color, "55") ?? t.border)
        .text_size(11.5)
        .font_semibold()
        .text_color(color)
        .child(label);

    const localNeedsUpdate = Boolean(u.app?.ready || u.ui?.ready || c.ready);
    const localUpdating = Boolean(u.app?.updating || u.ui?.applying || c.updating);
    const localDetailParts = [
      u.app?.version
        ? `Herdr2 ${fmtVer(u.app.version)}${u.app.ready ? ` → ${fmtVer(u.app.ready)}` : ""}`
        : null,
      c.version
        ? `herdr2-core ${fmtVer(c.version)}${c.ready ? ` → ${fmtVer(c.ready)}` : ""}${c.managed && !coreCanUpdate ? ` (${c.managed})` : ""}`
        : `herdr2-core ${this.tr("unknown", "版本未知")}`,
    ].filter(Boolean).join(" · ");

    const localHostRow = h_flex()
      .id("st-update-host-local")
      .w_full()
      .px(12)
      .py(10)
      .gap(10)
      .items_center()
      .when(remoteMachines.length > 0, (el) => el.border_b(1).border_color(t.border))
      .child(
        localUpdating
          ? svg("mods/workspace-chrome/spinner.svg").size(12).flex_none().text_color(t.working).spin(900)
          : div().w(7).h(7).flex_none().rounded(4).bg(localNeedsUpdate ? t.working : t.ansi2),
      )
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(2)
          .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(this.tr("This computer", "本机")))
          .child(div().text_size(12).text_color(t.dim).child(localDetailParts)),
      )
      .child(
        div()
          .flex_none()
          .child(
            localUpdating
              ? statusBadge("st-update-status-local", this.tr("Updating…", "更新中…"), t.accent)
              : localNeedsUpdate
                ? statusBadge("st-update-status-local", "needs_update", t.working)
                : statusBadge("st-update-status-local", this.tr("Up to date", "最新"), t.ansi2),
          ),
      );

    const renderRemoteRow = (m, idx) => {
      const isLast = idx === remoteMachines.length - 1;
      const verText = m.version
        ? `herdr2-core ${fmtVer(m.version)}${m.ready ? ` → ${fmtVer(m.ready)}` : ""}`
        : `herdr2-core ${this.tr("version unknown", "版本未知")}`;
      const detailParts = [m.target || null, verText];
      if (m.unreachable) {
        detailParts.push(
          m.rawState === "needs_login"
            ? this.tr("SSH login required", "需要 SSH 登录认证")
            : this.tr("unreachable", "不可达"),
        );
      }
      const dotColor = m.needsUpdate ? t.blocked : m.state === "connected" ? t.ansi2 : t.working;
      const badgeEl = m.updating
        ? statusBadge(`st-update-status-${m.name}`, this.tr("Updating…", "更新中…"), t.accent)
        : m.needsUpdate
          ? statusBadge(`st-update-status-${m.name}`, "needs_update", t.blocked)
          : m.state === "connected"
            ? statusBadge(`st-update-status-${m.name}`, this.tr("Up to date", "最新"), t.ansi2)
            : statusBadge(`st-update-status-${m.name}`, m.state, t.working);
      const errDetail = m.error || (m.unreachable && m.why ? m.why : null);
      return v_flex()
        .id(`st-update-host-${m.name}`)
        .w_full()
        .px(12)
        .py(10)
        .gap(4)
        .when(!isLast, (el) => el.border_b(1).border_color(t.border))
        .child(
          h_flex()
            .w_full()
            .gap(10)
            .items_center()
            .child(
              m.updating
                ? svg("mods/workspace-chrome/spinner.svg").size(12).flex_none().text_color(t.working).spin(900)
                : div().w(7).h(7).flex_none().rounded(4).bg(dotColor),
            )
            .child(
              v_flex()
                .flex_1()
                .min_w(0)
                .gap(2)
                .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(m.name))
                .child(div().text_size(12).text_color(t.dim).child(detailParts.filter(Boolean).join(" · "))),
            )
            .child(div().flex_none().child(badgeEl)),
        )
        .when(Boolean(errDetail), (el) =>
          el.child(
            div()
              .pl(17)
              .text_size(11.5)
              .line_height("16px")
              .text_color(t.blocked)
              .child(String(errDetail)),
          ),
        );
    };

    const hostsSection = v_flex()
      .id("st-update-hosts")
      .w_full()
      .gap(8)
      .child(
        div()
          .text_size(13.5)
          .font_semibold()
          .text_color(t.foreground)
          .child(this.tr("Hosts & Versions", "本机与远程主机版本")),
      )
      .child(
        v_flex()
          .w_full()
          .rounded(8)
          .border_1()
          .border_color(t.border)
          .bg(t.background)
          .child(localHostRow)
          .children(remoteMachines.map(renderRemoteRow)),
      )
      .when(remoteMachines.length === 0, (el) =>
        el.child(
          div()
            .text_size(12)
            .text_color(t.dim)
            .child(
              this.tr(
                "No SSH remote hosts configured. Any added SSH hosts will appear here and sync automatically on update.",
                "暂未配置 SSH 远程主机。添加 SSH 主机后将在此展示版本，并在点击更新时自动同步更新。",
              ),
            ),
        ),
      );

    return v_flex()
      .w_full()
      .gap(16)
      .child(this.heading(t, this.tr("Updates", "更新")))
      .child(
        this.row(
          t,
          this.tr("Version", "当前版本"),
          subLine || this.tr("Ready to check for updates.", "点击右侧按钮检查更新。"),
          headerActions,
        ),
      )
      .when(Boolean(updateErr), (el) =>
        el.child(
          h_flex()
            .id("st-update-error")
            .w_full()
            .px(12)
            .py(10)
            .gap(12)
            .items_center()
            .rounded(7)
            .bg(alpha(t.blocked ?? "#ef4444", "1a") ?? t.raised)
            .border_1()
            .border_color(alpha(t.blocked ?? "#ef4444", "55") ?? t.border)
            .child(
              div()
                .flex_1()
                .min_w(0)
                .text_size(12.5)
                .line_height("18px")
                .text_color(t.blocked ?? "#ef4444")
                .child(String(updateErr)),
            )
            .child(
              h_flex()
                .id("st-ai-update-retry")
                .flex_none()
                .px(10)
                .py(5)
                .gap(5)
                .items_center()
                .rounded(6)
                .bg(t.accent)
                .text_color(t.accent_foreground)
                .text_size(12)
                .font_semibold()
                .cursor_pointer()
                .hover((s) => s.opacity(0.9))
                .on_click((_e, c) => this.openAiUpdatePanel(c, updateErr))
                .child(svg(I("sparkles")).size(12).flex_none())
                .child(this.tr("AI Update via GitHub", "用 AI 从 GitHub 更新")),
            ),
        ),
      )
      .when(aiPanelOpen, (el) => el.child(renderAiUpdatePanel()))
      .child(hostsSection)
      .child(
        v_flex()
          .gap(8)
          .pt(4)
          .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(this.tr("Update URL", "更新地址")))
          .child(
            div()
              .id("st-releases-url")
              .w_full()
              .px(10)
              .py(4)
              .rounded(7)
              .border_1()
              .border_color(t.border)
              .bg(t.background)
              .child(Input.new(this.releasesUrlInput).h(26).text_size(13).text_color(t.foreground)),
          )
          .child(
            div()
              .text_size(12.5)
              .line_height("18px")
              .text_color(t.dim)
              .child(
                this.tr(
                  "Leave blank to use the built-in GitHub OTA feed. Herdr2 checks automatically every hour and shows an Update button in the top-right corner to sync this computer and all SSH remote hosts together.",
                  "留空则使用内置 GitHub 热更源。Herdr2 每小时自动检查一次更新，发现新版本或远程主机需同步时会在右上角显示更新按钮，一键同步更新本机与所有 SSH 远程主机。",
                ),
              ),
          ),
      );
  },

  // ----------------------------------------------------------------------
};
