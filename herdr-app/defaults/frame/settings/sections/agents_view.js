import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { I, alpha } from "../catalog.js";

export const agentsViewMethods = {
  agents(t, cx) {
    const machines = (this.machineList ?? []).filter((m) => !m.temporary);
    const machineChip = (id, label, value) => {
      const on = this.droveMachine === value;
      return div()
        .id(`st-ag-m-${id}`)
        .px(10)
        .py(4)
        .rounded(6)
        .border_1()
        .border_color(on ? t.accent : t.border)
        .bg(on ? t.accent : t.raised)
        .cursor_pointer()
        .text_size(12.5)
        .text_color(on ? t.accent_foreground : t.foreground)
        .on_click((_e, cx) => this.selectTargetMachine(value, cx))
        .child(label);
    };

    const rows = this.detectedAgentRows();
    const issues = this.agentIssues(rows);
    const installedRows = rows.filter((r) => r.anyInstalled);
    const missingRows = rows.filter((r) => !r.anyInstalled);
    const needsActionRows = rows.filter((r) => r.needsAction);
    const acpReadyCount = rows.filter((r) => r.acpReady).length;
    const missingAdapterRows = rows.filter((r) => r.adapterMissing);
    const anyMissingAdapterRows = rows.filter((r) => r.adapterNotInstalled);
    const managedInstalledRows = rows.filter((r) => r.adapter?.source === "managed");
    const updatableAdapterRows = rows.filter((r) => r.adapterHasUpdate);

    const activeFilter =
      this.agentFilter === "issues" && needsActionRows.length === 0
        ? "all"
        : (this.agentFilter || "all");
    const visibleRows =
      activeFilter === "installed"
        ? installedRows
        : activeFilter === "missing"
          ? missingRows
          : activeFilter === "issues"
            ? needsActionRows
            : rows;

    const detecting = Boolean(this.droveProbing || this.droveFixKnownLoading);
    const probedTime = this.formatProbeTimestamp(this.droveData?.agents?.probedAt ?? this.droveData?.agents?.probed_at);

    const autoInstall = this.adapterStatus?.auto_install !== false;
    const injectMcp = this.adapterStatus?.inject_mcp !== false;
    const currentPerms = String(this.adapterStatus?.default_permissions || "approve-reads").trim() || "approve-reads";
    const permOptions = [
      { value: "approve-reads", label: this.tr("Approve Reads (Default)", "仅自动批准只读（默认）") },
      { value: "approve-all", label: this.tr("Approve All", "全部自动批准") },
      { value: "ask", label: this.tr("Ask Every Time", "每次询问") },
      { value: "deny-all", label: this.tr("Deny All", "全部拒绝") },
    ].map((o) => ({ ...o, active: o.value === currentPerms }));
    const permLabel = permOptions.find((o) => o.active)?.label ?? currentPerms;

    const defaultAgent = String(this.person?.default_agent ?? "").trim();
    const defaultAgentItems = [
      { value: "", label: this.tr("Auto (use chosen / last agent)", "自动（按启动时选择）"), active: !defaultAgent },
      ...rows
        .filter((r) => r.acpSupported)
        .map((r) => ({
          value: r.id,
          label: r.name && r.name !== r.id ? `${r.name} (${r.id})` : r.id,
          icon: r.id,
          dot: r.anyInstalled,
          dotColor: r.acpReady ? t.ansi2 : r.hasError ? t.blocked : r.cliInstalled ? t.working : t.dim,
          meta: r.acpReady ? this.tr("ACP ready", "ACP 就绪") : r.cliInstalled ? "CLI" : this.tr("not installed", "未安装"),
          active: defaultAgent === r.id,
        })),
    ];
    if (defaultAgent && !defaultAgentItems.some((it) => it.value === defaultAgent)) {
      defaultAgentItems.splice(1, 0, { value: defaultAgent, label: defaultAgent, meta: this.tr("custom", "自定义"), active: true });
    }
    const defaultAgentLabel = defaultAgentItems.find((it) => it.active)?.label ?? defaultAgent;

    const pill = (text, color, bg = t.background, border = t.border) =>
      div()
        .px(6)
        .py(1.5)
        .rounded(4)
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(10.8)
        .text_color(color)
        .child(text);

    const actionBtn = (id, label, onClick, opts = {}) => {
      const { primary = false, danger = false, busy = false, disabled = false, icon = null, tooltip = null } = opts;
      const bg = primary ? t.accent : danger ? (alpha(t.blocked, "14") ?? t.raised) : t.raised;
      const border = primary ? t.accent : danger ? (alpha(t.blocked, "55") ?? t.blocked) : t.border;
      const fg = primary ? t.accent_foreground : danger ? t.blocked : t.foreground;
      return h_flex()
        .id(id)
        .px(8)
        .py(3.5)
        .gap(4)
        .rounded(6)
        .border_1()
        .border_color(border)
        .bg(bg)
        .items_center()
        .text_size(11.5)
        .when(primary || danger, (el) => el.font_semibold())
        .text_color(fg)
        .when(busy || disabled, (el) => el.opacity(0.6))
        .when(!busy && !disabled, (el) =>
          el
            .cursor_pointer()
            .hover((s) => (primary ? s.opacity(0.9) : s.bg(t.hover)))
            .on_click(onClick),
        )
        .when(Boolean(tooltip), (el) => el.tooltip(tooltip))
        .when(busy, (el) => el.child(svg("mods/workspace-chrome/spinner.svg").size(10).text_color(fg).spin(900)))
        .when(!busy && Boolean(icon), (el) => el.child(svg(I(icon)).size(11).text_color(primary ? fg : danger ? t.blocked : t.accent)))
        .child(label);
    };

    const filterTabs = [
      { id: "all", label: this.tr(`All (${rows.length})`, `全部 (${rows.length})`) },
      { id: "installed", label: this.tr(`Installed (${installedRows.length})`, `已安装 (${installedRows.length})`) },
      { id: "missing", label: this.tr(`Not Installed (${missingRows.length})`, `未安装 (${missingRows.length})`) },
    ];
    if (needsActionRows.length > 0) {
      filterTabs.push({
        id: "issues",
        label: this.tr(`Action Needed (${needsActionRows.length})`, `需处理 (${needsActionRows.length})`),
        warn: true,
      });
    }

    const acpStatusBadge = (r) => {
      if (!r.acpSupported) {
        return div()
          .text_size(11.5)
          .text_color(t.dim)
          .tooltip(this.tr("Interactive CLI agent only (no ACP protocol preset)", "仅支持终端交互 CLI，暂不支持 ACP 协议"))
          .child(this.tr("Not supported", "不支持"));
      }
      if (r.adapterInstalling) {
        return h_flex()
          .gap(4)
          .items_center()
          .px(6)
          .py(1.5)
          .rounded(4)
          .bg(alpha(t.accent, "18") ?? t.background)
          .border_1()
          .border_color(alpha(t.accent, "44") ?? t.border)
          .child(svg("mods/workspace-chrome/spinner.svg").size(10).text_color(t.accent).spin(900))
          .child(
            div()
              .text_size(10.8)
              .text_color(t.accent)
              .child(r.adapterUpdating ? this.tr("Updating…", "更新中…") : this.tr("Installing…", "安装中…")),
          );
      }
      if (r.adapterError) {
        return pill(
          this.tr("Install Error", "安装失败"),
          t.blocked,
          alpha(t.blocked, "18") ?? t.background,
          alpha(t.blocked, "55") ?? t.border,
        ).tooltip(r.adapterError);
      }
      if (r.acpAuthRequired) {
        return pill(
          this.tr("Login Required", "需登录"),
          t.working,
          alpha(t.working, "18") ?? t.background,
          alpha(t.working, "55") ?? t.border,
        ).tooltip(this.stripAcpAuthRawNoise(r.acpError));
      }
      if (r.acpError) {
        return pill(
          this.tr("ACP Error", "探测异常"),
          t.blocked,
          alpha(t.blocked, "18") ?? t.background,
          alpha(t.blocked, "55") ?? t.border,
        ).tooltip(r.acpError);
      }
      if (r.acpMode === "managed") {
        if (r.acpInstalled) {
          const fb = r.adapterFeedback;
          const ver = r.adapter?.version ? ` v${r.adapter.version}` : "";
          const srcHint = r.adapter?.source === "managed"
            ? this.tr("Herdr2 managed adapter", "Herdr2 隔离托管适配器")
            : r.adapter?.source === "path"
              ? "PATH"
              : r.adapter?.source === "config"
                ? this.tr("Custom config.toml", "自定义 config.toml")
                : r.adapter?.source === "npx_cache"
                  ? "npx cache"
                  : "";
          const tip = [srcHint, r.path].filter(Boolean).join(" · ");
          if (fb?.action === "failed") {
            return pill(
              this.tr("Update Failed", "更新失败"),
              t.blocked,
              alpha(t.blocked, "18") ?? t.background,
              alpha(t.blocked, "55") ?? t.border,
            ).tooltip(fb.error || this.tr("Adapter update failed", "适配器更新失败"));
          }
          if (r.adapterHasUpdate) {
            const latestVer = ` v${r.adapter.latest_version}`;
            const upTip = this.tr(
              `Installed v${r.adapter.version}, latest v${r.adapter.latest_version} available`,
              `当前 v${r.adapter.version}，可更新至 v${r.adapter.latest_version}`,
            );
            return pill(
              this.tr(`Update${latestVer}`, `可更新${latestVer}`),
              t.working,
              alpha(t.working, "16") ?? t.background,
              alpha(t.working, "50") ?? t.border,
            ).tooltip(upTip);
          }
          if (fb?.action === "updated") {
            const nextVer = fb.version ? ` v${fb.version}` : ver;
            return pill(
              this.tr(`Updated${nextVer}`, `已更新${nextVer}`),
              t.ansi2,
              alpha(t.ansi2, "16") ?? t.background,
              alpha(t.ansi2, "44") ?? t.border,
            ).when(Boolean(tip), (el) => el.tooltip(tip));
          }
          if (fb?.action === "up_to_date" || r.adapterUpToDate) {
            const curVer = fb?.version ? ` v${fb.version}` : ver;
            return pill(
              this.tr(`Up to date${curVer}`, `已是最新${curVer}`),
              t.ansi2,
              alpha(t.ansi2, "16") ?? t.background,
              alpha(t.ansi2, "44") ?? t.border,
            ).when(Boolean(tip), (el) => el.tooltip(tip));
          }
          return pill(
            this.tr(`Installed${ver}`, `已安装${ver}`),
            t.ansi2,
            alpha(t.ansi2, "16") ?? t.background,
            alpha(t.ansi2, "44") ?? t.border,
          ).when(Boolean(tip), (el) => el.tooltip(tip));
        }
        const isWarn = Boolean(r.cliInstalled);
        return pill(
          this.tr("Not Installed", "未安装"),
          isWarn ? t.working : t.dim,
          isWarn ? (alpha(t.working, "16") ?? t.background) : t.background,
          isWarn ? (alpha(t.working, "50") ?? t.border) : t.border,
        ).tooltip(
          isWarn
            ? this.tr(
                `CLI detected, but managed ACP adapter (${r.acpCommand}) is not installed. Click Install ACP.`,
                `已检测到 CLI，但托管 ACP 适配器（${r.acpCommand}）未安装，点击右侧可一键安装。`,
              )
            : this.tr(
                `Managed ACP adapter (${r.acpCommand}) can be installed with one click.`,
                `托管 ACP 适配器（${r.acpCommand}），支持一键隔离安装。`,
              ),
        );
      }
      if (r.acpMode === "builtin") {
        if (r.acpReady) {
          return pill(
            this.tr("Installed · Built-in", "已安装 · 内置"),
            t.ansi2,
            alpha(t.ansi2, "16") ?? t.background,
            alpha(t.ansi2, "44") ?? t.border,
          ).tooltip(this.tr(`Built-in ACP command: ${r.acpCommand}`, `随 CLI 内置 ACP 命令：${r.acpCommand}`));
        }
        return pill(this.tr("Not Installed", "未安装"), t.dim).tooltip(
          this.tr(
            `Built into ${r.cli || r.id} (${r.acpCommand}). Install the Agent CLI to enable ACP.`,
            `随 ${r.cli || r.id} 内置（${r.acpCommand}），安装 Agent CLI 后即可自动启用。`,
          ),
        );
      }
      // Separate non-managed ACP server (e.g. hermes-acp, zcode-acp-server, custom config.toml)
      if (r.acpReady) {
        const tip = r.path || r.acpCommand || "";
        return pill(
          this.tr("Installed", "已安装"),
          t.ansi2,
          alpha(t.ansi2, "16") ?? t.background,
          alpha(t.ansi2, "44") ?? t.border,
        ).when(Boolean(tip), (el) => el.tooltip(tip));
      }
      const sepTip = r.acpCommand ? this.tr(`Requires ACP binary: ${r.acpCommand}`, `需安装 ACP 组件：${r.acpCommand}`) : "";
      return pill(
        this.tr("Not Installed", "未安装"),
        r.cliInstalled ? t.working : t.dim,
        r.cliInstalled ? (alpha(t.working, "14") ?? t.background) : t.background,
        r.cliInstalled ? (alpha(t.working, "44") ?? t.border) : t.border,
      ).when(Boolean(sepTip), (el) => el.tooltip(sepTip));
    };

    const rowSubline = (r) => {
      if (r.acpAuthRequired && !r.adapterError) {
        return {
          text: this.formatAgentProbeError(r.acpError, r.id),
          color: t.working,
          tooltip: this.stripAcpAuthRawNoise(r.acpError),
        };
      }
      if (r.acpError || r.adapterError) {
        return {
          text: this.formatAgentProbeError(r.acpError || r.adapterError, r.id),
          color: t.blocked,
          tooltip: this.stripAcpAuthRawNoise(r.acpError || r.adapterError),
        };
      }
      if (r.adapterFeedback?.action === "failed" && r.adapterFeedback.error) {
        return {
          text: this.tr(`Update failed: ${r.adapterFeedback.error}`, `更新失败：${r.adapterFeedback.error}`),
          color: t.blocked,
          tooltip: r.adapterFeedback.error,
        };
      }
      const parts = [];
      if (r.models.length > 0) {
        parts.push(this.tr(`${r.models.length} models`, `${r.models.length} 个模型`));
      }
      if (r.acpMode === "managed" && r.adapter?.source && r.acpInstalled) {
        const srcMap = {
          managed: this.tr("Managed", "隔离托管"),
          path: "PATH",
          config: this.tr("Config", "自定义配置"),
          npx_cache: "npx cache",
        };
        parts.push(srcMap[r.adapter.source] ?? r.adapter.source);
      }
      if (r.path) {
        parts.push(r.path);
      } else if (r.acpCommand) {
        parts.push(r.acpCommand);
      } else if (r.cli) {
        parts.push(r.cli);
      }
      const modelsTooltip = r.models.length > 0 ? r.models.map((m) => m.id).join(", ") : undefined;
      return {
        text: parts.join(" · "),
        color: t.dim,
        tooltip: modelsTooltip || r.path || r.install?.display || undefined,
      };
    };

    const rowActions = (r) => {
      const isBusyThis = Boolean(
        r.adapterInstalling ||
          r.adapterUpdating ||
          this.adapterBusy === `install:${r.id}` ||
          this.adapterBusy === `reinstall:${r.id}` ||
          this.adapterBusy === `update:${r.id}`,
      );
      const btns = [];

      // 1. Surface direct sign-in terminal or AI troubleshooting when this row has any error.
      if (r.hasError) {
        if (r.acpAuthRequired && !r.adapterError) {
          const loginSpec = this.agentLoginSpec(r.id, r);
          if (loginSpec?.argv?.length) {
            btns.push(
              actionBtn(
                `st-ag-row-login-${r.id}`,
                this.tr("Sign In", "终端登录"),
                (_e, cx) => this.launchAgentLoginCli(r, cx),
                {
                  primary: true,
                  tooltip: this.tr(
                    `Open terminal to sign in (${loginSpec.display})`,
                    `打开终端运行 ${loginSpec.display} 完成登录或配置 API Key`,
                  ),
                },
              ),
            );
          }
          btns.push(
            actionBtn(
              `st-ag-row-ai-${r.id}`,
              this.tr("Fix with AI", "AI 处理"),
              (_e, cx) => this.openAgentAiFix(cx, r.id),
              {
                icon: "sparkles",
                tooltip: this.tr(`Use AI to diagnose and fix ${r.name}`, `启动 AI 排查并处理 ${r.name} 的认证/环境变量问题`),
              },
            ),
          );
          return btns;
        }
        btns.push(
          actionBtn(
            `st-ag-row-ai-${r.id}`,
            this.tr("Fix with AI", "AI 处理"),
            (_e, cx) => this.openAgentAiFix(cx, r.id),
            {
              danger: true,
              icon: "sparkles",
              tooltip: this.tr(`Use AI to diagnose and fix ${r.name}`, `启动 AI 排查并处理 ${r.name} 的异常`),
            },
          ),
        );
        if (r.acpMode === "managed") {
          btns.push(
            actionBtn(
              `st-ag-adapter-act-${r.id}`,
              isBusyThis ? this.tr("Working…", "处理中…") : this.tr("Reinstall", "重装"),
              (_e, cx) => {
                if (!this.adapterBusy && !r.adapterInstalling) this.runAdapterAction(cx, "reinstall", r.id);
              },
              { busy: isBusyThis, disabled: Boolean(this.adapterBusy) },
            ),
          );
        }
        return btns;
      }

      // 2. Managed ACP adapter rows (claude, codex, pi, glm).
      if (r.acpMode === "managed") {
        if (!r.acpInstalled) {
          if (!r.cliInstalled && !r.standaloneAcp && r.install) {
            btns.push(
              actionBtn(
                `st-ag-row-cli-${r.id}`,
                this.tr("Install CLI", "装 CLI"),
                (_e, cx) => this.installAgentCli(r, cx),
                { tooltip: r.install.display },
              ),
            );
          }
          btns.push(
            actionBtn(
              `st-ag-row-inst-${r.id}`,
              isBusyThis
                ? this.tr("Installing…", "安装中…")
                : r.cliInstalled
                  ? this.tr("Install ACP", "一键安装 ACP")
                  : this.tr("Install ACP", "装 ACP"),
              (_e, cx) => {
                if (!this.adapterBusy && !r.adapterInstalling) this.runAdapterAction(cx, "install", r.id);
              },
              {
                primary: Boolean(r.cliInstalled),
                busy: isBusyThis,
                disabled: Boolean(this.adapterBusy),
                tooltip: this.tr(`One-click install managed ACP adapter (${r.acpCommand})`, `一键隔离安装托管 ACP 适配器（${r.acpCommand}）`),
              },
            ),
          );
          return btns;
        }
        // Managed ACP is already installed.
        if (!r.cliInstalled && !r.standaloneAcp && r.install) {
          btns.push(
            actionBtn(
              `st-ag-row-cli-${r.id}`,
              this.tr("Install CLI", "安装 CLI"),
              (_e, cx) => this.installAgentCli(r, cx),
              { tooltip: r.install.display },
            ),
          );
        }
        if (r.adapter?.source === "managed") {
          const fb = r.adapterFeedback;
          // Only show a per-row Update button when an update is actually available, in progress, or failed;
          // when already up to date, stay quiet so users aren't misled into thinking an update is pending.
          if (isBusyThis || fb?.action === "failed" || r.adapterHasUpdate) {
            const updateLabel = isBusyThis
              ? this.tr("Updating…", "更新中…")
              : fb?.action === "failed"
                ? this.tr("Retry Update", "重试更新")
                : this.tr(`Update v${r.adapter.latest_version}`, `更新至 v${r.adapter.latest_version}`);
            const updateTip = fb?.action === "failed"
              ? fb.error || this.tr("Retry ACP adapter update", "重试更新 ACP 适配器")
              : this.tr(
                  `Update managed ACP adapter from v${r.adapter.version} to v${r.adapter.latest_version}`,
                  `将托管 ACP 适配器从 v${r.adapter.version} 更新至 v${r.adapter.latest_version}`,
                );
            btns.push(
              actionBtn(
                `st-ag-adapter-act-${r.id}`,
                updateLabel,
                (_e, cx) => {
                  if (!this.adapterBusy && !r.adapterInstalling) this.runAdapterAction(cx, "update", r.id);
                },
                {
                  primary: Boolean(r.adapterHasUpdate && fb?.action !== "failed"),
                  danger: fb?.action === "failed",
                  busy: isBusyThis,
                  disabled: Boolean(this.adapterBusy),
                  tooltip: updateTip,
                },
              ),
            );
          }
        }
        return btns;
      }

      // 3. Built-in ACP / separate ACP / CLI-only rows.
      if (!r.cliInstalled) {
        if (r.install) {
          btns.push(
            actionBtn(
              `st-ag-row-cli-${r.id}`,
              this.tr("Install", "一键安装"),
              (_e, cx) => this.installAgentCli(r, cx),
              { tooltip: this.tr(`Run in terminal: ${r.install.display}`, `在终端执行：${r.install.display}`) },
            ),
          );
        } else {
          const isOpen = this.agentAiInstallTargetId === r.id;
          btns.push(
            actionBtn(
              `st-ag-row-ai-inst-${r.id}`,
              this.tr("AI Install", "AI 安装"),
              (_e, cx) => this.toggleAgentAiInstall(r, cx),
              {
                primary: isOpen,
                icon: "sparkles",
                disabled: this.droveProbeAgentLaunching,
                tooltip: this.tr(
                  `Choose an AI agent, model, and reasoning effort to help install ${r.name}`,
                  `选择 AI Agent 类型、模型与思考强度，协助安装 ${r.name}`,
                ),
              },
            ),
          );
        }
        return btns;
      }

      if (r.acpMode === "separate" && !r.acpInstalled) {
        const isOpen = this.agentAiInstallTargetId === r.id;
        btns.push(
          actionBtn(
            `st-ag-row-ai-inst-${r.id}`,
            this.tr("AI Install ACP", "AI 装 ACP"),
            (_e, cx) => this.toggleAgentAiInstall(r, cx),
            {
              primary: isOpen,
              icon: "sparkles",
              disabled: this.droveProbeAgentLaunching,
              tooltip: this.tr(
                `Choose an AI agent, model, and reasoning effort to help install ${r.acpCommand}`,
                `选择 AI Agent 类型、模型与思考强度，协助安装 ${r.acpCommand}`,
              ),
            },
          ),
        );
      }
      return btns;
    };

    return v_flex()
      .id("st-agents-page")
      .w_full()
      .gap(16)
      // 0. Top Machine & Environment Detection Bar
      .child(
        v_flex()
          .id("st-ag-env-bar")
          .w_full()
          .px(14)
          .py(11)
          .gap(9)
          .rounded(10)
          .border_1()
          .border_color(t.border)
          .bg(t.surface)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(10)
              .flex_wrap()
              .child(
                h_flex()
                  .gap(6)
                  .items_center()
                  .flex_wrap()
                  .child(div().text_size(12).text_color(t.dim).child(this.tr("Machine:", "目标主机：")))
                  .child(machineChip("local", this.tr("This computer", "本机"), null))
                  .children(machines.map((m) => machineChip(m.name, m.name, m.name))),
              )
              .child(
                actionBtn(
                  "st-ag-probe",
                  detecting
                    ? this.tr("Detecting Environment…", "检测机器环境中…")
                    : this.tr("Detect Environment", "一键检测环境"),
                  (_e, cx) => this.refreshAgentsDetection(cx),
                  {
                    primary: true,
                    busy: detecting,
                    icon: "refresh",
                    tooltip: this.tr(
                      "Re-scan installed CLI agents, ACP adapters, and live model catalogs on the selected machine",
                      "重新扫描目标主机的 CLI Agent、ACP 适配器状态与可用模型信息",
                    ),
                  },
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
                h_flex()
                  .gap(6)
                  .items_center()
                  .flex_wrap()
                  .child(
                    pill(
                      this.tr(`Agents ${installedRows.length}/${rows.length}`, `已装 Agent ${installedRows.length}/${rows.length}`),
                      installedRows.length > 0 ? t.foreground : t.dim,
                    ),
                  )
                  .child(
                    pill(
                      this.tr(`ACP Ready ${acpReadyCount}`, `ACP 就绪 ${acpReadyCount}`),
                      acpReadyCount > 0 ? t.ansi2 : t.dim,
                      acpReadyCount > 0 ? (alpha(t.ansi2, "16") ?? t.background) : t.background,
                      acpReadyCount > 0 ? (alpha(t.ansi2, "44") ?? t.border) : t.border,
                    ),
                  )
                  .when(missingAdapterRows.length > 0, (el) =>
                    el.child(
                      pill(
                        this.tr(`${missingAdapterRows.length} ACP Missing`, `缺 ${missingAdapterRows.length} 个 ACP 适配器`),
                        t.working,
                        alpha(t.working, "16") ?? t.background,
                        alpha(t.working, "48") ?? t.border,
                      ),
                    ),
                  )
                  .when(updatableAdapterRows.length > 0, (el) =>
                    el.child(
                      pill(
                        this.tr(
                          `${updatableAdapterRows.length} ACP Update${updatableAdapterRows.length > 1 ? "s" : ""}`,
                          `${updatableAdapterRows.length} 个 ACP 可更新`,
                        ),
                        t.accent,
                        alpha(t.accent, "16") ?? t.background,
                        alpha(t.accent, "48") ?? t.border,
                      ),
                    ),
                  )
                  .when(issues.length > 0, (el) =>
                    el.child(
                      div()
                        .id("st-dr-probe-err-badge")
                        .px(7)
                        .py(1.5)
                        .rounded(4)
                        .bg(alpha(t.blocked, "14") ?? t.background)
                        .border_1()
                        .border_color(alpha(t.blocked, "55") ?? t.blocked)
                        .text_size(10.8)
                        .text_color(t.blocked)
                        .child(this.tr(`${issues.length} issue${issues.length > 1 ? "s" : ""}`, `${issues.length} 项异常`)),
                    ),
                  ),
              )
              .child(
                div()
                  .text_size(11.2)
                  .text_color(t.dim)
                  .child(
                    detecting
                      ? this.tr("Scanning CLI & ACP environment…", "正在检测本机 Agent 与 ACP 信息…")
                      : probedTime
                        ? this.tr(`Last detected ${probedTime}`, `上次检测 ${probedTime}`)
                        : this.tr("Click Detect Environment to refresh", "点击「一键检测环境」更新信息"),
                  ),
              ),
          ),
      )
      // 1. Unified Anomaly & AI Troubleshoot Card (probe errors, adapter install errors, env errors)
      .when(issues.length > 0, (el) => el.child(this.renderProbeErrorCard(t, cx, issues)))
      // 2. Unified Supported Agents & ACP Matrix
      .child(
        v_flex()
          .id("st-ag-list-card")
          .w_full()
          .gap(8)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .flex_wrap()
              .child(
                v_flex()
                  .gap(2)
                  .child(this.heading(t, this.tr("Supported Agents & ACP", "支持的智能体与 ACP")))
                  .child(
                    div()
                      .text_size(12)
                      .text_color(t.dim)
                      .child(
                        this.tr(
                          "All supported agents with Agent CLI status, ACP protocol/adapter status, and one-click install.",
                          "统一查看所有支持的智能体：Agent CLI 是否安装、ACP 是否就绪，并支持一键安装与更新。",
                        ),
                      ),
                  ),
              )
              .child(
                h_flex()
                  .gap(6)
                  .items_center()
                  .flex_wrap()
                  .when(missingAdapterRows.length > 0, (el) =>
                    el.child(
                      actionBtn(
                        "st-dr-adapter-install",
                        this.adapterBusy === "install"
                          ? this.tr("Installing…", "安装中…")
                          : this.tr(`Install Missing ACP (${missingAdapterRows.length})`, `安装缺失 ACP (${missingAdapterRows.length})`),
                        (_e, cx) => this.runAdapterAction(cx, "install"),
                        {
                          primary: true,
                          busy: this.adapterBusy === "install",
                          disabled: Boolean(this.adapterBusy),
                          tooltip: this.tr(
                            `Install managed ACP adapters for detected CLIs: ${missingAdapterRows.map((r) => r.acpCommand || r.id).join(", ")}`,
                            `为已检测到的 CLI 安装缺失的托管 ACP 适配器：${missingAdapterRows.map((r) => r.acpCommand || r.id).join("、")}`,
                          ),
                        },
                      ),
                    ),
                  )
                  .when(missingAdapterRows.length === 0 && anyMissingAdapterRows.length > 0, (el) =>
                    el.child(
                      actionBtn(
                        "st-ag-adapter-install-all",
                        this.adapterBusy === "install-all"
                          ? this.tr("Downloading…", "下载中…")
                          : this.tr(`Download Other ACP (${anyMissingAdapterRows.length})`, `按需下载其余 ACP (${anyMissingAdapterRows.length})`),
                        (_e, cx) => this.runAdapterAction(cx, "install-all"),
                        {
                          busy: this.adapterBusy === "install-all",
                          disabled: Boolean(this.adapterBusy),
                          tooltip: this.tr(
                            `Optional: pre-download remaining managed ACP adapters (${anyMissingAdapterRows.map((r) => r.acpCommand || r.id).join(", ")}). Not required unless you use them.`,
                            `可选：预先下载尚未安装的其余托管 ACP 适配器（${anyMissingAdapterRows.map((r) => r.acpCommand || r.id).join("、")}），未使用的智能体无需提前下载。`,
                          ),
                        },
                      ),
                    ),
                  )
                  .when(updatableAdapterRows.length > 0, (el) =>
                    el.child(
                      actionBtn(
                        "st-dr-adapter-update",
                        this.adapterBusy === "update"
                          ? this.tr("Updating…", "更新中…")
                          : this.tr(`Update Available ACP (${updatableAdapterRows.length})`, `更新可用 ACP (${updatableAdapterRows.length})`),
                        (_e, cx) => this.runAdapterAction(cx, "update"),
                        {
                          primary: true,
                          busy: this.adapterBusy === "update",
                          disabled: Boolean(this.adapterBusy),
                          tooltip: updatableAdapterRows
                            .map((u) => `${u.name} v${u.adapter?.version ?? "?"} → v${u.adapter?.latest_version ?? "?"}`)
                            .join(" · "),
                        },
                      ),
                    ),
                  )
                  .when(updatableAdapterRows.length === 0 && managedInstalledRows.length > 0, (el) =>
                    el.child(
                      actionBtn(
                        "st-dr-adapter-check",
                        this.adapterBusy === "check"
                          ? this.tr("Checking…", "检查更新中…")
                          : this.tr("Check ACP Updates", "检查 ACP 更新"),
                        (_e, cx) => this.checkAdapterUpdates(cx),
                        {
                          icon: "refresh",
                          busy: this.adapterBusy === "check",
                          disabled: Boolean(this.adapterBusy),
                          tooltip: this.tr(
                            "Check official ACP Registry for newer managed adapter versions without re-downloading up-to-date adapters",
                            "检查官方 ACP Registry 是否有托管适配器新版本（仅拉取版本清单，不会重复下载已是最新的适配器）",
                          ),
                        },
                      ),
                    ),
                  ),
              ),
          )
          // Filter Tabs
          .child(
            h_flex()
              .id("st-ag-filter-bar")
              .gap(5)
              .items_center()
              .flex_wrap()
              .children(
                filterTabs.map((tab) => {
                  const on = activeFilter === tab.id;
                  return div()
                    .id(`st-ag-filter-${tab.id}`)
                    .px(9)
                    .py(3.5)
                    .rounded(6)
                    .border_1()
                    .border_color(on ? t.accent : tab.warn ? (alpha(t.working, "48") ?? t.border) : t.border)
                    .bg(on ? (alpha(t.accent, "18") ?? t.raised) : t.surface)
                    .cursor_pointer()
                    .text_size(11.5)
                    .when(on, (el) => el.font_semibold())
                    .text_color(on ? t.accent : tab.warn ? t.working : t.muted)
                    .hover((s) => s.bg(t.hover).text_color(t.foreground))
                    .on_click((_e, c) => {
                      this.agentFilter = tab.id;
                      c.notify();
                    })
                    .child(tab.label);
                }),
              ),
          )
          // Unified Table Card
          .child(
            v_flex()
              .w_full()
              .rounded(10)
              .border_1()
              .border_color(t.border)
              .bg(t.surface)
              .overflow_hidden()
              // Table Header
              .child(
                h_flex()
                  .id("st-ag-table-header")
                  .w_full()
                  .px(14)
                  .py(7)
                  .gap(10)
                  .items_center()
                  .bg(t.background)
                  .border_b(1)
                  .border_color(t.border)
                  .child(div().flex_1().min_w(0).text_size(11).font_semibold().text_color(t.dim).child(this.tr("AGENT", "智能体")))
                  .child(div().w(86).flex_none().text_size(11).font_semibold().text_color(t.dim).child(this.tr("AGENT CLI", "Agent 状态")))
                  .child(div().w(140).flex_none().text_size(11).font_semibold().text_color(t.dim).child(this.tr("ACP STATUS", "ACP 状态")))
                  .child(div().w(166).flex_none().flex().justify_end().text_size(11).font_semibold().text_color(t.dim).child(this.tr("ACTIONS", "操作"))),
              )
              .when(visibleRows.length === 0, (el) =>
                el.child(
                  div()
                    .px(14)
                    .py(14)
                    .text_size(12)
                    .text_color(t.dim)
                    .child(this.tr("No agents match this filter.", "当前筛选条件下没有智能体。")),
                ),
              )
              .children(
                visibleRows.map((r, idx) => {
                  const sub = rowSubline(r);
                  const btns = rowActions(r);
                  const aiInstallOpen = this.agentAiInstallTargetId === r.id;
                  const rowEl = h_flex()
                    .id(`st-ag-row-${r.id}`)
                    .w_full()
                    .px(14)
                    .py(9)
                    .gap(10)
                    .items_center()
                    // Col 1: Agent identity & details
                    .child(
                      h_flex()
                        .flex_1()
                        .min_w(0)
                        .gap(10)
                        .items_center()
                        .child(this.agentIconEl(t, r.id, 17))
                        .child(
                          v_flex()
                            .flex_1()
                            .min_w(0)
                            .gap(2)
                            .child(
                              h_flex()
                                .gap(6)
                                .items_center()
                                .child(
                                  div()
                                    .truncate()
                                    .text_size(13)
                                    .font_semibold()
                                    .text_color(r.anyInstalled ? t.foreground : t.muted)
                                    .child(r.name),
                                )
                                .when(r.name.toLowerCase() !== r.id.toLowerCase(), (el) =>
                                  el.child(div().flex_none().text_size(11).text_color(t.dim).child(r.id)),
                                ),
                            )
                            .when(Boolean(sub.text), (el) =>
                              el.child(
                                div()
                                  .truncate()
                                  .text_size(11.2)
                                  .text_color(sub.color)
                                  .when(Boolean(sub.tooltip), (d) => d.tooltip(sub.tooltip))
                                  .child(sub.text),
                              ),
                            ),
                        ),
                    )
                    // Col 2: Agent CLI installed status
                    .child(
                      h_flex()
                        .w(86)
                        .flex_none()
                        .items_center()
                        .child(
                          r.standaloneAcp
                            ? pill(this.tr("ACP Only", "仅 ACP"), t.dim)
                            : r.cliInstalled
                              ? h_flex()
                                  .gap(5)
                                  .items_center()
                                  .child(div().w(6).h(6).rounded(3).bg(t.ansi2))
                                  .child(div().text_size(11.5).text_color(t.ansi2).child(this.tr("Installed", "已安装")))
                              : h_flex()
                                  .gap(5)
                                  .items_center()
                                  .child(div().w(6).h(6).rounded(3).bg(t.dim))
                                  .child(div().text_size(11.5).text_color(t.dim).child(this.tr("Missing", "未安装"))),
                        ),
                    )
                    // Col 3: ACP status
                    .child(
                      h_flex()
                        .w(140)
                        .flex_none()
                        .items_center()
                        .child(acpStatusBadge(r)),
                    )
                    // Col 4: One-click Actions / AI Fix
                    .child(
                      h_flex()
                        .w(166)
                        .flex_none()
                        .gap(6)
                        .items_center()
                        .justify_end()
                        .when(btns.length > 0, (el) => el.children(btns))
                        .when(btns.length === 0, (el) =>
                          el.child(
                            div()
                              .text_size(11.5)
                              .text_color(r.anyInstalled ? t.ansi2 : t.dim)
                              .child(r.anyInstalled ? this.tr("✓ Ready", "✓ 已就绪") : "—"),
                          ),
                        ),
                    );
                  if (!aiInstallOpen) {
                    return rowEl.when(idx > 0, (el) => el.border_t(1).border_color(t.border));
                  }
                  return v_flex()
                    .w_full()
                    .when(idx > 0, (el) => el.border_t(1).border_color(t.border))
                    .child(rowEl)
                    .child(
                      div()
                        .w_full()
                        .px(14)
                        .pb(10)
                        .child(this.renderAgentAiInstallPanel(t, cx, r)),
                    );
                }),
              ),
          ),
      )
      .child(this.renderAcpConfigCard(t, cx, { autoInstall, injectMcp, permLabel, permOptions, defaultAgentLabel, defaultAgentItems }));
  },
};
