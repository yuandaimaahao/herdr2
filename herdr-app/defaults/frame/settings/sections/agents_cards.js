import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { run, settings } from "herdr";
import { I, SUPPORTED_AGENTS_CATALOG, alpha } from "../catalog.js";

export const agentsCardsMethods = {
  detectedAgentRows() {
    const machineKey = this.droveMachine ?? "__local__";
    const knownList = Array.isArray(this.droveFixKnownAgents?.[machineKey])
      ? this.droveFixKnownAgents[machineKey]
      : [];
    const probedList = Array.isArray(this.droveData?.agents?.agents)
      ? this.droveData.agents.agents
      : [];
    const adapterList = Array.isArray(this.adapterStatus?.adapters)
      ? this.adapterStatus.adapters
      : [];

    const catalogIndex = new Map();
    const byId = new Map();
    SUPPORTED_AGENTS_CATALOG.forEach((spec, idx) => {
      catalogIndex.set(spec.id, idx);
      byId.set(spec.id, {
        id: spec.id,
        name: spec.name,
        cli: spec.cli ?? null,
        standaloneAcp: Boolean(spec.standaloneAcp),
        acpMode: spec.acpMode ?? "none",
        acpCommand: spec.acpCommand ?? null,
        install: spec.install ?? null,
        cliInstalled: false,
        cliRun: null,
        acpSupported: spec.acpMode !== "none",
        acpInstalled: false,
        acpError: null,
        models: [],
        command: null,
        path: null,
        adapter: null,
      });
    });

    const ensure = (rawId) => {
      const id = this.canonicalFixAgentId(rawId);
      if (!id) return null;
      let rec = byId.get(id);
      if (!rec) {
        rec = {
          id,
          name: id,
          cli: id,
          standaloneAcp: false,
          acpMode: "none",
          acpCommand: null,
          install: null,
          cliInstalled: false,
          cliRun: null,
          acpSupported: false,
          acpInstalled: false,
          acpError: null,
          models: [],
          command: null,
          path: null,
          adapter: null,
        };
        byId.set(id, rec);
      }
      return rec;
    };

    for (const p of knownList) {
      const rec = ensure(p?.key);
      if (!rec) continue;
      if (p?.name) rec.name = p.name;
      if (p?.installed) rec.cliInstalled = true;
      if (Array.isArray(p?.run) && p.run.length > 0) {
        rec.cliRun = p.run;
        if (!rec.cli) rec.cli = p.run[0];
      }
    }

    for (const a of probedList) {
      const rec = ensure(a?.id);
      if (!rec) continue;
      rec.acpSupported = true;
      if (rec.acpMode === "none") rec.acpMode = "separate";
      if (a?.installed) rec.acpInstalled = true;
      const err = this.agentProbeError(a);
      if (err) rec.acpError = err;
      const models = this.probedModelsFromList(probedList, a.id);
      if (models.length > rec.models.length) rec.models = models;
      if (Array.isArray(a?.command) && a.command.length > 0) rec.command = a.command;
      if (a?.path) rec.path = a.path;
    }

    for (const ad of adapterList) {
      const rec = ensure(ad?.preset_id);
      if (!rec) continue;
      rec.acpSupported = true;
      rec.acpMode = "managed";
      rec.adapter = ad;
      if (ad?.binary_name) rec.acpCommand = ad.binary_name;
      if (ad?.companion_cli && !rec.cli) rec.cli = ad.companion_cli;
      if (!ad?.companion_cli) rec.standaloneAcp = true;
      if (ad?.companion_installed) rec.cliInstalled = true;
      // Managed adapter status is authoritative for whether the adapter itself is installed
      // (avoid treating an `npx_fallback` probe as an installed ACP adapter).
      rec.acpInstalled = Boolean(ad?.installed);
      if (ad?.path) rec.path = ad.path;
    }

    const rank = (id) => (catalogIndex.has(id) ? catalogIndex.get(id) : 999);
    const group = (r) => {
      if (r.acpReady && r.anyInstalled) return 0;
      if (r.hasError) return 1;
      if (r.adapterMissing) return 2;
      if (r.anyInstalled) return 3;
      if (r.acpSupported) return 4;
      return 5;
    };

    return [...byId.values()]
      .map((r) => {
        const adapterFeedback = this.adapterActionFeedback?.[r.id] ?? null;
        const normVer = (v) => String(v ?? "").trim().replace(/^v/i, "").toLowerCase();
        const adapterHasUpdate = Boolean(
          r.adapter?.source === "managed" &&
            r.adapter?.installed &&
            (r.adapter?.update_available === true ||
              (r.adapter?.version &&
                r.adapter?.latest_version &&
                normVer(r.adapter.version) !== normVer(r.adapter.latest_version))),
        );
        const adapterUpToDate = Boolean(
          r.adapter?.source === "managed" &&
            r.adapter?.installed &&
            r.adapter?.version &&
            r.adapter?.latest_version &&
            !adapterHasUpdate,
        );
        const adapterUpdating = Boolean(
          this.adapterBusy === `update:${r.id}` ||
            (this.adapterBusy === "update" && r.adapter?.source === "managed" && adapterHasUpdate),
        );
        const adapterInstalling = Boolean(
          r.adapter?.state === "installing" ||
            this.adapterBusy === `install:${r.id}` ||
            this.adapterBusy === `reinstall:${r.id}` ||
            adapterUpdating,
        );
        const adapterError = String(r.adapter?.error ?? "").trim() || null;
        // Built-in ACP comes bundled with the CLI binary itself.
        const effectiveAcpInstalled = r.acpMode === "builtin"
          ? Boolean(r.acpInstalled || r.cliInstalled)
          : Boolean(r.acpInstalled);
        const adapterMissing = Boolean(
          r.acpMode === "managed" &&
            (r.cliInstalled || r.adapter?.companion_installed) &&
            !effectiveAcpInstalled &&
            !adapterInstalling,
        );
        const adapterNotInstalled = Boolean(
          r.acpMode === "managed" && !effectiveAcpInstalled && !adapterInstalling,
        );
        const acpAuthRequired = Boolean(r.acpError && this.isAcpAuthError(r.acpError));
        const acpReady = Boolean(effectiveAcpInstalled && !r.acpError && !adapterError);
        const hasError = Boolean(r.acpError || adapterError);
        const needsAction = Boolean(hasError || adapterMissing);
        const anyInstalled = Boolean(r.cliInstalled || effectiveAcpInstalled || adapterInstalling);
        return {
          ...r,
          acpInstalled: effectiveAcpInstalled,
          acpAuthRequired,
          adapterInstalling,
          adapterUpdating,
          adapterFeedback,
          adapterHasUpdate,
          adapterUpToDate,
          adapterError,
          adapterMissing,
          adapterNotInstalled,
          acpReady,
          hasError,
          needsAction,
          anyInstalled,
        };
      })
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

  renderProbeErrorCard(t, cx, errorAgents) {
    const focusId = this.droveProbeFixFocusId ? this.canonicalFixAgentId(this.droveProbeFixFocusId) : null;
    const focusedTarget = focusId ? errorAgents.find((a) => this.canonicalFixAgentId(a.id) === focusId) : null;
    return v_flex()
      .id("st-dr-agent-errors")
      .w_full()
      .px(12)
      .py(10)
      .gap(8)
      .rounded(8)
      .border_1()
      .border_color(t.blocked)
      .bg(t.surface)
      .child(
        h_flex()
          .w_full()
          .items_center()
          .justify_between()
          .gap(8)
          .flex_wrap()
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .flex_wrap()
              .child(
                div()
                  .text_size(12)
                  .font_semibold()
                  .text_color(t.blocked)
                  .child(
                    this.tr(
                      `Detected ${errorAgents.length} Agent / ACP issue${errorAgents.length > 1 ? "s" : ""}`,
                      `检测到 ${errorAgents.length} 项智能体 / ACP 异常`,
                    ),
                  ),
              )
              .when(Boolean(focusedTarget), (el) =>
                el.child(
                  h_flex()
                    .gap(5)
                    .items_center()
                    .px(6)
                    .py(1.5)
                    .rounded(4)
                    .bg(t.background)
                    .border_1()
                    .border_color(t.border)
                    .child(
                      div()
                        .text_size(10.8)
                        .text_color(t.muted)
                        .child(this.tr(`Focus: ${focusedTarget.name || focusedTarget.id}`, `聚焦排查：${focusedTarget.name || focusedTarget.id}`)),
                    )
                    .child(
                      div()
                        .id("st-dr-probe-fix-clear-focus")
                        .cursor_pointer()
                        .text_size(10.8)
                        .text_color(t.accent)
                        .on_click((_e, c) => {
                          this.droveProbeFixFocusId = null;
                          c.notify();
                        })
                        .child(this.tr("All", "全部")),
                    ),
                ),
              ),
          )
          .child(
            h_flex()
              .gap(6)
              .items_center()
              .flex_wrap()
              .child(
                (() => {
                  const fixOpen = Boolean(this.droveProbeFixOpen);
                  return h_flex()
                    .id("st-dr-probe-agent-fix-btn")
                    .px(9)
                    .py(4)
                    .gap(5)
                    .rounded(6)
                    .border_1()
                    .border_color(fixOpen ? t.accent : t.border)
                    .bg(fixOpen ? t.accent : t.raised)
                    .items_center()
                    .text_size(11.5)
                    .when(fixOpen, (b) => b.font_semibold())
                    .text_color(fixOpen ? t.accent_foreground : t.foreground)
                    .when(this.droveProbeAgentLaunching, (b) => b.opacity(0.6))
                    .when(!this.droveProbeAgentLaunching, (b) =>
                      b
                        .cursor_pointer()
                        .when(!fixOpen, (b2) => b2.hover((s) => s.bg(t.hover)))
                        .when(fixOpen, (b2) => b2.hover((s) => s.opacity(0.92)))
                        .on_click((_e, cx) => this.toggleDroveProbeFixPanel(cx)),
                    )
                    .tooltip(
                      this.tr(
                        "Choose an AI coding agent, model, and reasoning effort to explain error causes, propose a fix plan, and repair after your confirmation",
                        "选择要启动的 AI Agent、模型与思考强度，在工作区先解读错误原因并制定修复方案，待你确认后再开始修复",
                      ),
                    )
                    .when(this.droveProbeAgentLaunching, (b) =>
                      b.child(
                        svg("mods/workspace-chrome/spinner.svg")
                          .size(11)
                          .text_color(fixOpen ? t.accent_foreground : t.foreground)
                          .spin(900),
                      ),
                    )
                    .when(!this.droveProbeAgentLaunching, (b) =>
                      b.child(
                        svg(I("sparkles"))
                          .size(11.5)
                          .text_color(fixOpen ? t.accent_foreground : t.accent),
                      ),
                    )
                    .child(
                      this.droveProbeAgentLaunching
                        ? this.tr("Launching…", "启动中…")
                        : this.tr("Fix with AI", "AI 处理异常"),
                    );
                })(),
              ),
          ),
      )
      .children(
        errorAgents.map((a) => {
          const rawErr = this.agentProbeError(a) ?? "";
          const isAuth = a.issueKind === "auth" || this.isAcpAuthError(rawErr);
          const shortErr = this.formatAgentProbeError(rawErr, a.id);
          const kindLabel = a.issueKind === "adapter"
            ? this.tr("Adapter", "适配器")
            : a.issueKind === "env"
              ? this.tr("Env", "环境")
              : isAuth
                ? this.tr("Auth", "需登录")
                : "ACP";
          const badgeColor = isAuth ? t.working : t.blocked;
          return h_flex()
            .id(`st-dr-agent-err-${a.id}`)
            .w_full()
            .gap(8)
            .items_center()
            .tooltip(this.stripAcpAuthRawNoise(rawErr))
            .child(
              h_flex()
                .w(122)
                .flex_none()
                .gap(6)
                .items_center()
                .child(this.agentIconEl(t, a.id, 13))
                .child(div().w(6).h(6).rounded(3).flex_none().bg(badgeColor))
                .child(div().truncate().text_size(12).font_semibold().text_color(t.foreground).child(a.name || a.id)),
            )
            .child(
              div()
                .flex_none()
                .px(5)
                .py(1)
                .rounded(4)
                .bg(t.background)
                .border_1()
                .border_color(alpha(badgeColor, "44") ?? t.border)
                .text_size(10)
                .text_color(badgeColor)
                .child(kindLabel),
            )
            .child(div().flex_1().min_w(0).truncate().text_size(11.5).text_color(t.muted).child(shortErr));
        }),
      )
      .when(Boolean(this.droveProbeFixOpen), (box) => {
        const sel = this.ensureDroveFixSelection();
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
              ? this.tr("ACP err · CLI", "ACP 异常 · CLI")
              : o.models.length > 0
                ? `${o.models.length} ${this.tr("models", "模型")}`
                : "✓",
          metaColor: o.probeError ? t.working : t.dim,
          tooltip: o.probeError ? this.formatAgentProbeError(o.probeError) : undefined,
          active: curAgent === o.id,
        }));
        const models = curOpt?.models?.length ? curOpt.models : (curAgent ? this.probedModelsFor(curAgent) : []);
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
        const efforts = curAgent ? this.supportedEffortsFor(curAgent, curModel) : ["low", "medium", "high"];
        const effortChoices = [null, ...efforts];
        const canLaunch = Boolean(curOpt && !this.droveProbeAgentLaunching);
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
            : curOpt?.probeError
              ? this.tr(
                  "ACP probe errored for this agent, but its interactive CLI can still run in your terminal.",
                  "该 Agent 的 ACP 探测有异常，但在交互式终端中仍可直接启动排查。",
                )
              : this.tr(
                  "Will launch an interactive agent to explain error causes and propose a fix plan first, and wait for your confirmation before making changes.",
                  "将在目标主机工作区标签页启动交互式 Agent，先解读错误原因并制定修复方案，待你确认后再开始修复。",
                );
        return box.child(
          v_flex()
            .id("st-dr-probe-fix-panel")
            .w_full()
            .mt(2)
            .px(10)
            .py(9)
            .gap(8)
            .rounded(7)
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
                  div()
                    .text_size(11.8)
                    .font_semibold()
                    .text_color(t.foreground)
                    .child(
                      this.tr(
                        "Fix with Agent · Choose Agent, Model & Reasoning Effort",
                        "用 Agent 排查处理 · 选择 Agent 类型、模型与思考强度",
                      ),
                    ),
                )
                .child(
                  div()
                    .id("st-dr-probe-fix-close")
                    .px(6)
                    .py(1)
                    .rounded(4)
                    .cursor_pointer()
                    .text_size(12)
                    .text_color(t.dim)
                    .hover((s) => s.bg(t.hover).text_color(t.foreground))
                    .on_click((_e, cx) => this.toggleDroveProbeFixPanel(cx))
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
                  this.drovePicker(
                    t,
                    "probe-fix-agent",
                    curOpt ? (curOpt.name || curOpt.id) : this.tr("Select agent…", "选择 Agent…"),
                    agentItems,
                    (agent, cx) => this.setDroveProbeFixAgent(agent, cx),
                    {
                      width: 148,
                      popupWidth: 290,
                      icon: curAgent || undefined,
                      dot: curOpt ? Boolean(curOpt.installed) : undefined,
                      dotColor: !curOpt ? undefined : !curOpt.installed ? t.dim : curOpt.probeError ? t.working : t.ansi2,
                      tooltip: this.tr("Choose which CLI agent to launch", "选择用于排查分析与修复的 Agent 类型"),
                    },
                    cx,
                  ),
                )
                .child(
                  this.drovePicker(
                    t,
                    "probe-fix-model",
                    curModel || this.tr("Auto (default)", "自动（默认）"),
                    modelItems,
                    (model, cx) => this.setDroveProbeFixModel(model, cx),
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
                    .id("st-dr-probe-fix-eff-group")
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
                    .when(!disableEffort, (el) =>
                      el.tooltip(this.tr("Reasoning effort level", "选择模型思考强度")),
                    )
                    .children(
                      effortChoices.map((eff) => {
                        const effKey = eff ?? "auto";
                        const active = !disableEffort && (eff === null ? !curEffort : curEffort === eff);
                        const label = eff === null ? this.tr("Auto", "默认") : this.effortLabel(eff);
                        return div()
                          .id(`st-dr-probe-fix-eff-${effKey}`)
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
                              .on_click((_e, cx) => this.setDroveProbeFixEffort(eff, cx)),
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
                    .text_size(11)
                    .line_height("15px")
                    .text_color(t.dim)
                    .child(footerHint),
                )
                .child(
                  h_flex()
                    .gap(6)
                    .items_center()
                    .child(
                      this.button(t, "st-dr-probe-fix-cancel", this.tr("Cancel", "取消"), (_e, cx) =>
                        this.toggleDroveProbeFixPanel(cx),
                      ),
                    )
                    .child(
                      h_flex()
                        .id("st-dr-probe-fix-launch")
                        .px(11)
                        .py(4)
                        .gap(5)
                        .rounded(6)
                        .border_1()
                        .border_color(t.accent)
                        .bg(t.accent)
                        .items_center()
                        .text_size(11.5)
                        .font_semibold()
                        .text_color(t.accent_foreground)
                        .when(!canLaunch, (b) => b.opacity(0.55))
                        .when(canLaunch, (b) =>
                          b
                            .cursor_pointer()
                            .hover((s) => s.opacity(0.9))
                            .on_click((_e, cx) => this.launchAgentToFixDroveProbeErrors(cx)),
                        )
                        .when(this.droveProbeAgentLaunching, (b) =>
                          b.child(
                            svg("mods/workspace-chrome/spinner.svg")
                              .size(11)
                              .text_color(t.accent_foreground)
                              .spin(900),
                          ),
                        )
                        .child(
                          this.droveProbeAgentLaunching
                            ? this.tr("Launching…", "启动中…")
                            : this.tr("Start Agent", "启动 Agent 处理"),
                        ),
                    ),
                ),
            ),
        );
      });
  },

  renderAgentAiInstallPanel(t, cx, row) {
    const sel = this.ensureAgentAiInstallSelection(row.id);
    const curAgent = sel.agent ?? "";
    const curOpt = sel.option;
    const curModel = sel.model;
    const curEffort = sel.effort;
    const effortDisabledReason = sel.disabledReason;
    const disableEffort = Boolean(effortDisabledReason);
    const isZcode = curAgent === "zcode";
    const needSeparateAcp = Boolean(row.cliInstalled && row.acpMode === "separate" && !row.acpInstalled);
    const targetName = needSeparateAcp ? `${row.name} ACP` : row.name;
    const agentItems = sel.options.map((o) => ({
      value: o.id,
      label: o.name && o.name !== o.id ? `${o.name} (${o.id})` : o.id,
      icon: o.id,
      dot: Boolean(o.installed),
      dotColor: !o.installed ? t.dim : o.probeError ? t.working : t.ansi2,
      meta: !o.installed
        ? this.tr("missing", "未安装")
        : o.probeError
          ? this.tr("ACP err · CLI", "ACP 异常 · CLI")
          : o.models.length > 0
            ? `${o.models.length} ${this.tr("models", "模型")}`
            : "✓",
      metaColor: o.probeError ? t.working : t.dim,
      tooltip: o.probeError ? this.formatAgentProbeError(o.probeError) : undefined,
      active: curAgent === o.id,
    }));
    const models = curOpt?.models?.length ? curOpt.models : (curAgent ? this.probedModelsFor(curAgent) : []);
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
    const efforts = curAgent ? this.supportedEffortsFor(curAgent, curModel) : ["low", "medium", "high"];
    const effortChoices = [null, ...efforts];
    const canLaunch = Boolean(curOpt && !this.droveProbeAgentLaunching);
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
        : curOpt && !curOpt.installed
          ? this.tr(
              "This agent was not detected on the selected machine. Pick an installed agent above or install a CLI agent first.",
              "目标主机未检测到该 Agent，请在上方选择已安装的 Agent，或先使用「一键安装」安装至少一个 CLI Agent。",
            )
          : curOpt?.probeError
            ? this.tr(
                "ACP probe errored for this agent, but its interactive CLI can still run in your terminal.",
                "该 Agent 的 ACP 探测有异常，但在交互式终端中仍可直接启动协助安装。",
              )
            : needSeparateAcp
              ? this.tr(
                  `Will launch an interactive agent on the selected machine to install and configure ${row.acpCommand || `${row.name} ACP`} after your confirmation.`,
                  `将在目标主机工作区标签页启动交互式 Agent，先检查环境并在你确认后安装配置 ${row.acpCommand || `${row.name} ACP`}。`,
                )
              : this.tr(
                  `Will launch an interactive agent on the selected machine to inspect the environment and install ${row.name} after your confirmation.`,
                  `将在目标主机工作区标签页启动交互式 Agent，先检查环境并给出安装方案，待你确认后安装 ${row.name}。`,
                );

    return v_flex()
      .id("st-ag-ai-install-panel")
      .w_full()
      .px(10)
      .py(9)
      .gap(8)
      .rounded(7)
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
              .child(svg(I("sparkles")).size(12.5).flex_none().text_color(t.accent))
              .child(
                div()
                  .text_size(11.8)
                  .font_semibold()
                  .text_color(t.foreground)
                  .child(
                    this.tr(
                      `AI Install ${targetName} · Choose Agent, Model & Reasoning Effort`,
                      `AI 安装 ${targetName} · 选择 Agent 类型、模型与思考强度`,
                    ),
                  ),
              ),
          )
          .child(
            div()
              .id("st-ag-ai-install-close")
              .px(6)
              .py(1)
              .rounded(4)
              .cursor_pointer()
              .text_size(12)
              .text_color(t.dim)
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, c) => this.closeAgentAiInstall(c))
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
            this.drovePicker(
              t,
              "agent-install-agent",
              curOpt ? (curOpt.name || curOpt.id) : this.tr("Select agent…", "选择 Agent…"),
              agentItems,
              (agent, c) => this.setAgentAiInstallAgent(agent, c),
              {
                width: 148,
                popupWidth: 290,
                icon: curAgent || undefined,
                dot: curOpt ? Boolean(curOpt.installed) : undefined,
                dotColor: !curOpt ? undefined : !curOpt.installed ? t.dim : curOpt.probeError ? t.working : t.ansi2,
                tooltip: this.tr("Choose which CLI agent to launch for AI Install", "选择用于执行 AI 安装的 Agent 类型"),
              },
              cx,
            ),
          )
          .child(
            this.drovePicker(
              t,
              "agent-install-model",
              curModel || this.tr("Auto (default)", "自动（默认）"),
              modelItems,
              (model, c) => this.setAgentAiInstallModel(model, c),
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
              .id("st-ag-ai-install-eff-group")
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
              .when(!disableEffort, (el) =>
                el.tooltip(this.tr("Reasoning effort level", "选择模型思考强度")),
              )
              .children(
                effortChoices.map((eff) => {
                  const effKey = eff ?? "auto";
                  const active = !disableEffort && (eff === null ? !curEffort : curEffort === eff);
                  const label = eff === null ? this.tr("Auto", "默认") : this.effortLabel(eff);
                  return div()
                    .id(`st-ag-ai-install-eff-${effKey}`)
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
                        .on_click((_e, c) => this.setAgentAiInstallEffort(eff, c)),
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
              .text_size(11)
              .line_height("15px")
              .text_color(t.dim)
              .child(footerHint),
          )
          .child(
            h_flex()
              .gap(6)
              .items_center()
              .child(
                this.button(t, "st-ag-ai-install-cancel", this.tr("Cancel", "取消"), (_e, c) =>
                  this.closeAgentAiInstall(c),
                ),
              )
              .child(
                h_flex()
                  .id("st-ag-ai-install-launch")
                  .px(11)
                  .py(4)
                  .gap(5)
                  .rounded(6)
                  .border_1()
                  .border_color(t.accent)
                  .bg(t.accent)
                  .items_center()
                  .text_size(11.5)
                  .font_semibold()
                  .text_color(t.accent_foreground)
                  .when(!canLaunch, (b) => b.opacity(0.55))
                  .when(canLaunch, (b) =>
                    b
                      .cursor_pointer()
                      .hover((s) => s.opacity(0.9))
                      .on_click((_e, c) => this.launchAgentToInstall(row, c)),
                  )
                  .when(this.droveProbeAgentLaunching, (b) =>
                    b.child(
                      svg("mods/workspace-chrome/spinner.svg")
                        .size(11)
                        .text_color(t.accent_foreground)
                        .spin(900),
                    ),
                  )
                  .child(
                    this.droveProbeAgentLaunching
                      ? this.tr("Launching…", "启动中…")
                      : needSeparateAcp
                        ? this.tr("Start AI Install ACP", "启动 AI 安装 ACP")
                        : this.tr("Start AI Install", "启动 AI 安装"),
                  ),
              ),
          ),
      );
  },


  renderAcpConfigCard(t, cx, { autoInstall, injectMcp, permLabel, permOptions, defaultAgentLabel, defaultAgentItems }) {
    return (
        v_flex()
          .id("st-ag-config-card")
          .w_full()
          .gap(8)
          .child(
            v_flex()
              .gap(2)
              .child(this.heading(t, this.tr("ACP Configuration", "ACP 运行配置")))
              .child(
                div()
                  .text_size(12)
                  .text_color(t.dim)
                  .child(
                    this.adapterStatus?.config_path
                      ? this.tr(
                          `Saved to ${this.adapterStatus.config_path}${this.adapterStatus?.adapters_dir ? ` · Managed adapters: ${this.adapterStatus.adapters_dir}` : ""}`,
                          `配置保存至 ${this.adapterStatus.config_path}${this.adapterStatus?.adapters_dir ? ` · 托管适配器目录：${this.adapterStatus.adapters_dir}` : ""}`,
                        )
                      : this.tr(
                          "Controls managed ACP adapter auto-installation, default ACP permissions, MCP injection, and registry mirror.",
                          "配置托管 ACP 适配器自动安装、默认 ACP 权限策略、MCP 工具注入与注册表源。",
                        ),
                  ),
              ),
          )
          .child(
            v_flex()
              .w_full()
              .rounded(10)
              .border_1()
              .border_color(t.border)
              .bg(t.surface)
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Auto-install Managed ACP Adapters", "自动安装托管 ACP 适配器"),
                  this.tr(
                    "Automatically download missing ACP adapters (claude, codex, pi) when their companion CLI is detected or launched.",
                    "检测到对应 CLI 或启动无头会话时，自动在隔离目录安装缺失的 ACP 适配器。",
                  ),
                  this.toggle(t, "st-ag-cfg-auto-install", autoInstall, (_e, cx) =>
                    this.saveAcpConfig({ autoInstall: !autoInstall }, cx),
                  ),
                  true,
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Default ACP Permissions", "默认 ACP 权限策略"),
                  this.tr(
                    "Permission mode used for new headless ACP sessions unless overridden per session or template.",
                    "新建无头 ACP 会话的默认权限模式（可被单会话或模板覆盖）。",
                  ),
                  this.drovePicker(
                    t,
                    "ag-cfg-perms",
                    permLabel,
                    permOptions,
                    (val, cx) => this.saveAcpConfig({ defaultPermissions: val }, cx),
                    { width: 220, popupWidth: 260, anchor: "bottom_right" },
                    cx,
                  ),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Auto-inject herdr2 MCP Server", "自动注入 herdr2 MCP 工具"),
                  this.tr(
                    "Inject the built-in `h2 mcp` server into headless ACP agents so they can orchestrate child agents and terminals.",
                    "向无头 ACP 智能体自动注入内置 `h2 mcp` 服务，启用子智能体与终端编排能力。",
                  ),
                  this.toggle(t, "st-ag-cfg-inject-mcp", injectMcp, (_e, cx) =>
                    this.saveAcpConfig({ injectMcp: !injectMcp }, cx),
                  ),
                ),
              )
              .when(this.droveMachine === null, (el) =>
                el.child(
                  this.droveCardRow(
                    t,
                    this.tr("Default Agent", "默认智能体"),
                    this.tr(
                      "Preferred local ACP agent preset stored in settings.json when starting a new pane without explicit command.",
                      "本机 settings.json 中保存的默认智能体预设。",
                    ),
                    this.drovePicker(
                      t,
                      "ag-cfg-default-agent",
                      defaultAgentLabel,
                      defaultAgentItems,
                      (val, cx) => {
                        this.change((q) => {
                          if (!val) delete q.default_agent;
                          else q.default_agent = val;
                        }, cx);
                      },
                      { width: 220, popupWidth: 280, anchor: "bottom_right" },
                      cx,
                    ),
                  ),
                ),
              )
              .child(
                v_flex()
                  .w_full()
                  .px(14)
                  .py(11)
                  .gap(7)
                  .border_t(1)
                  .border_color(t.border)
                  .child(
                    v_flex()
                      .gap(2)
                      .child(div().text_size(13).text_color(t.foreground).child(this.tr("ACP Registry URL", "ACP 注册表地址（镜像源）")))
                      .child(
                        div()
                          .text_size(11.8)
                          .text_color(t.dim)
                          .child(
                            this.tr(
                              "Optional override for the official ACP Registry index JSON. Leave blank to use the default CDN.",
                              "可选覆盖官方 ACP Registry 索引地址（支持自定义镜像）；留空则使用官方默认源。",
                            ),
                          ),
                      ),
                  )
                  .child(
                    h_flex()
                      .w_full()
                      .gap(8)
                      .items_center()
                      .child(
                        div()
                          .id("st-ag-cfg-registry-url")
                          .flex_1()
                          .min_w(0)
                          .px(8)
                          .py(3)
                          .rounded(6)
                          .border_1()
                          .border_color(t.border)
                          .bg(t.background)
                          .child(Input.new(this.adapterRegistryUrlInput).h(26).text_size(12.2).text_color(t.foreground)),
                      )
                      .child(
                        this.button(
                          t,
                          "st-ag-cfg-reg-save",
                          this.adapterConfigSaving ? this.tr("Saving…", "保存中…") : this.tr("Save", "保存"),
                          (_e, cx) => this.saveAcpConfig({ registryUrl: this.adapterRegistryUrlInput?.value?.() ?? "" }, cx),
                        ),
                      )
                      .when(Boolean(this.adapterStatus?.custom_registry_url), (el) =>
                        el.child(
                          this.button(
                            t,
                            "st-ag-cfg-reg-reset",
                            this.tr("Reset", "恢复默认"),
                            (_e, cx) => this.saveAcpConfig({ registryUrl: "" }, cx),
                          ),
                        ),
                      ),
                  ),
              ),
          )
    );
  },
};
