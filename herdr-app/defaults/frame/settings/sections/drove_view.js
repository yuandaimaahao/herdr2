import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input, Textarea } from "gpui-base";
import { hc, run, checking } from "herdr";
import { DROVE_BUILTIN_ROLES } from "../catalog.js";

export const droveViewMethods = {
  drove(t, cx) {
    const machines = (this.machineList ?? []).filter((m) => !m.temporary);
    const data = this.droveData;
    const cfg = data?.config ?? {};
    const aiStatus = data?.aiStatus ?? {};
    const roles = cfg.roles ?? {};
    const roleIds = Object.keys(roles).sort((a, b) => {
      const ia = DROVE_BUILTIN_ROLES.indexOf(a);
      const ib = DROVE_BUILTIN_ROLES.indexOf(b);
      if (ia !== -1 || ib !== -1) return (ia === -1 ? 99 : ia) - (ib === -1 ? 99 : ib);
      return a.localeCompare(b);
    });
    const machineChip = (id, label, value) => {
      const on = this.droveMachine === value;
      return div()
        .id(`st-dr-m-${id}`)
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
    const magpieOn = Boolean(cfg.magpie?.enabled);
    const sharedAi = this.aiStatus ?? aiStatus;
    const aiOn = sharedAi.enabled !== false && cfg.ai?.enabled !== false;
    const aiModels = this.aiAvailableModels();
    const currentAiModel = (sharedAi.model ?? cfg.ai?.model ?? "").trim();
    const aiModelItems = [
      { value: "", label: this.tr("Auto (first available model)", "自动选择（首个可用模型）"), active: !currentAiModel },
      ...aiModels.map((m) => ({ value: m, label: m, active: currentAiModel === m })),
    ];
    if (currentAiModel && !aiModels.includes(currentAiModel)) {
      aiModelItems.splice(1, 0, { value: currentAiModel, label: currentAiModel, meta: this.tr("custom", "自定义"), active: true });
    }
    const aiEffortChoices = ["auto", "none", "low", "medium", "high"];
    const rawAiEffort = (cfg.ai?.effort ?? aiStatus.effort ?? "low").trim().toLowerCase() || "low";
    const currentAiEffort = aiEffortChoices.includes(rawAiEffort) ? rawAiEffort : "low";
    const currentAiContext = this.normalizeAiContextInput(cfg.ai?.contextWindow ?? aiStatus.contextWindow ?? "");
    const currentAiMaxTokens = Number(cfg.ai?.maxTokens ?? aiStatus.maxTokens ?? 0) || 0;
    const aiContextPresets = ["8k", "16k", "32k", "64k", "128k", "256k", "1m"];
    const aiContextItems = [
      { value: "", label: this.tr("Auto (model default)", "默认（随模型）"), active: !currentAiContext },
      ...aiContextPresets.map((v) => ({ value: v, label: v.toUpperCase(), active: currentAiContext === v })),
    ];
    if (currentAiContext && !aiContextPresets.includes(currentAiContext)) {
      aiContextItems.splice(1, 0, {
        value: currentAiContext,
        label: currentAiContext.toUpperCase(),
        meta: this.tr("custom", "自定义"),
        active: true,
      });
    }
    const aiMaxTokenPresets = [512, 1024, 2048, 4096, 8192, 16384];
    const aiMaxTokenItems = [
      { value: 0, label: this.tr("Auto (by effort)", "自动（随思考强度）"), active: !currentAiMaxTokens },
      ...aiMaxTokenPresets.map((v) => ({ value: v, label: `${v} tokens`, active: currentAiMaxTokens === v })),
    ];
    if (currentAiMaxTokens && !aiMaxTokenPresets.includes(currentAiMaxTokens)) {
      aiMaxTokenItems.splice(1, 0, {
        value: currentAiMaxTokens,
        label: `${currentAiMaxTokens} tokens`,
        meta: this.tr("custom", "自定义"),
        active: true,
      });
    }
    const magpieQuotas = data?.magpieQuotas ?? [];
    const switches = aiStatus.switches ?? {};
    const verifyDigest = (cfg.ai?.verifyDigest ?? switches.verifyDigest) !== false;
    const handoverCompact = (cfg.ai?.handoverCompact ?? switches.handoverCompact) !== false;
    const autoTitle = (cfg.ai?.autoTitle ?? switches.autoTitle) !== false;
    const taskEnrich = (cfg.ai?.taskEnrich ?? switches.taskEnrich) !== false;
    const conflictPolicy = cfg.ai?.conflictPolicy ?? switches.conflictPolicy ?? "auto_worktree";
    const rawQuestionMode = cfg.ai?.questionMode ?? switches.questionMode ?? "draft";
    const questionMode = rawQuestionMode === "auto" ? "auto_when_offline" : rawQuestionMode;
    const loopDetect = cfg.ai?.loopDetect ?? switches.loopDetect ?? "steer_once";
    const conflictOptions = [
      { value: "off", label: this.tr("Off", "关闭 (off)") },
      { value: "warn", label: this.tr("Warn", "告警提示 (warn)") },
      { value: "auto_worktree", label: this.tr("Auto Worktree", "自动隔离工作树 (auto_worktree)") },
    ].map((it) => ({ ...it, active: it.value === conflictPolicy }));
    const questionOptions = [
      { value: "off", label: this.tr("Off", "关闭 (off)") },
      { value: "draft", label: this.tr("Draft Reply", "生成草稿 (draft)") },
      { value: "auto_when_offline", label: this.tr("Auto Reply (High Confidence)", "高置信自动回复 (auto_when_offline)") },
    ].map((it) => ({ ...it, active: it.value === questionMode }));
    const loopOptions = [
      { value: "off", label: this.tr("Off", "关闭 (off)") },
      { value: "warn", label: this.tr("Warn Only", "仅告警 (warn)") },
      { value: "steer_once", label: this.tr("Steer Once", "自动纠偏一次 (steer_once)") },
    ].map((it) => ({ ...it, active: it.value === loopDetect }));
    const conflictLabel = conflictOptions.find((o) => o.active)?.label ?? conflictPolicy;
    const questionLabel = questionOptions.find((o) => o.active)?.label ?? questionMode;
    const loopLabel = loopOptions.find((o) => o.active)?.label ?? loopDetect;

    const probeSummary = this.droveProbeSummary();
    const installedCount = probeSummary.installed.length;
    const readyCount = probeSummary.ready.length;
    const errorAgents = probeSummary.errored;
    const adapterList = Array.isArray(this.adapterStatus?.adapters) ? this.adapterStatus.adapters : [];
    const missingDetectedAdapters = adapterList.filter((a) => a.companion_installed && !a.installed && a.state !== "installing");
    const hasAgentIssues = errorAgents.length > 0 || missingDetectedAdapters.length > 0;

    return v_flex()
      .w_full()
      .gap(16)
      // 0. Top Environment Bar Card
      .child(
        h_flex()
          .w_full()
          .px(14)
          .py(10)
          .rounded(10)
          .border_1()
          .border_color(t.border)
          .bg(t.surface)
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
            h_flex()
              .gap(8)
              .items_center()
              .when(installedCount > 0, (el) =>
                el.child(
                  div()
                    .px(7)
                    .py(3)
                    .rounded(5)
                    .bg(t.background)
                    .border_1()
                    .border_color(t.border)
                    .text_size(11)
                    .text_color(t.muted)
                    .child(this.tr(`${readyCount} agents ready`, `${readyCount} 个 Agent 可用`)),
                ),
              )
              .child(this.button(t, "st-dr-goto-agents", this.tr("Agents & ACP", "智能体与 ACP"), (_e, cx) => this.openAgentsSection(cx)))
              .child(this.button(t, "st-dr-web", this.tr("Open Drove Web", "打开 Drove 网页"), () => {
                if (!(typeof checking === "function" && checking())) hc(this.droveArgs(["drove", "web"]));
              })),
          ),
      )
      .when(hasAgentIssues, (el) =>
        el.child(
          h_flex()
            .id("st-dr-agents-notice")
            .w_full()
            .px(12)
            .py(8)
            .gap(10)
            .rounded(8)
            .border_1()
            .border_color(errorAgents.length > 0 ? t.blocked : t.working)
            .bg(t.surface)
            .items_center()
            .justify_between()
            .flex_wrap()
            .child(
              div()
                .text_size(12)
                .text_color(errorAgents.length > 0 ? t.blocked : t.working)
                .child(
                  errorAgents.length > 0
                    ? this.tr(
                        `Detected ${errorAgents.length} ACP agent probe error${errorAgents.length > 1 ? "s" : ""}. Inspect or fix in Settings → Agents & ACP.`,
                        `检测到 ${errorAgents.length} 个 ACP Agent 探测异常，请前往「智能体与 ACP」排查处理。`,
                      )
                    : this.tr(
                        `${missingDetectedAdapters.length} detected CLI${missingDetectedAdapters.length > 1 ? "s are" : " is"} missing managed ACP adapters.`,
                        `检测到 ${missingDetectedAdapters.length} 个 CLI 缺少托管 ACP 适配器，可在「智能体与 ACP」一键安装。`,
                      ),
                ),
            )
            .child(
              this.button(
                t,
                "st-dr-notice-goto-agents",
                this.tr("Open Agents & ACP", "前往智能体与 ACP"),
                (_e, cx) => this.openAgentsSection(cx),
              ),
            ),
        ),
      )
      .when(Boolean(this.droveError), (el) =>
        el.child(
          div()
            .px(12)
            .py(8)
            .rounded(8)
            .border_1()
            .border_color(t.blocked)
            .bg(t.surface)
            .text_size(12)
            .text_color(t.blocked)
            .child(this.droveError),
        ),
      )
      .when(this.droveLoading && !data, (el) =>
        el.child(h_flex().py(10).gap(8).items_center().child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.working).spin(900)).child(div().text_size(12.5).text_color(t.dim).child(this.tr("Loading Drove configuration…", "正在读取 Drove 配置…")))),
      )
      // 1. Roles Section
      .child(
        v_flex()
          .w_full()
          .gap(10)
          .child(
            v_flex()
              .gap(3)
              .child(this.heading(t, this.tr("Roles", "角色配置")))
              .child(
                div()
                  .text_size(12)
                  .line_height("17px")
                  .text_color(t.dim)
                  .child(
                    this.tr(
                      "Assign one or more Agent + Model candidates per role. Dispatch prioritizes routing notes and strengths; falls back #1 → #2 → #3 on tie, quota exhaustion, or retry.",
                      "为每个角色配置一个或多个候选 Agent + 模型；派单时优先按「选人备注」和「擅长任务」择优匹配，未命中、额度耗尽或重试时按 #1 → #2 → #3… 顺位依次兜底。",
                    ),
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
                    (() => {
                      const active = this.droveAiConfigMode === "all";
                      const runningAll = this.droveAiConfiguring && this.droveAiRunningMode === "all";
                      return h_flex()
                        .id("st-dr-ai-all-btn")
                        .px(10)
                        .py(5)
                        .gap(5)
                        .rounded(6)
                        .border_1()
                        .border_color(active ? t.accent : t.border)
                        .bg(active ? t.accent : t.raised)
                        .items_center()
                        .cursor_pointer()
                        .text_size(12)
                        .font_semibold()
                        .text_color(active ? t.accent_foreground : t.foreground)
                        .when(!active, (el) => el.hover((s) => s.bg(t.hover)))
                        .tooltip(
                          this.tr(
                            "One-click AI auto-configure: enter optional preferences and configure Role Agents/Models, Candidate Strengths, and Routing Notes together (auto-probes agents if not cached)",
                            "一键调用智能辅助模型，同时自动配置所有角色的模型、擅长任务与选人备注（支持输入自然语言需求，未缓存模型将先自动检测刷新）",
                          ),
                        )
                        .on_click((_e, cx) => {
                          this.droveAiConfigMode = active ? null : "all";
                          if (this.droveAiConfigMode) {
                            this.droveShowAddRole = false;
                            this.droveAiRolePromptInput.focus();
                            if (!this.hasCachedAgentModels() && !this.droveProbing && !this.droveProbePromise && !(typeof checking === "function" && checking())) {
                              this.probeDroveAgents(cx);
                            }
                          }
                          cx.notify();
                        })
                        .when(runningAll, (el) =>
                          el.child(
                            svg("mods/workspace-chrome/spinner.svg")
                              .size(12)
                              .text_color(active ? t.accent_foreground : t.foreground)
                              .spin(900),
                          ),
                        )
                        .child(
                          runningAll
                            ? this.tr("Auto-configuring…", "一键配置中…")
                            : this.tr("⚡ AI One-Click", "⚡ AI 一键配置"),
                        );
                    })(),
                  )
                  .child(
                    (() => {
                      const active = this.droveAiConfigMode === "models";
                      const runningModels = this.droveAiConfiguring && this.droveAiRunningMode === "models";
                      return div()
                        .id("st-dr-ai-models-btn")
                        .px(10)
                        .py(5)
                        .rounded(6)
                        .border_1()
                        .border_color(active ? t.accent : t.border)
                        .bg(active ? t.accent : t.raised)
                        .cursor_pointer()
                        .text_size(12)
                        .text_color(active ? t.accent_foreground : t.foreground)
                        .when(!active, (el) => el.hover((s) => s.bg(t.hover)))
                        .tooltip(this.tr("Use AI Assistant to auto-configure each role's Agent, Model, and Effort (auto-probes agents if not cached)", "调用智能辅助模型自动配置各角色的 Agent 与模型（若未缓存可用模型将先自动检测刷新）"))
                        .on_click((_e, cx) => {
                          this.droveAiConfigMode = active ? null : "models";
                          if (this.droveAiConfigMode) {
                            this.droveShowAddRole = false;
                            this.droveAiRolePromptInput.focus();
                            if (!this.hasCachedAgentModels() && !this.droveProbing && !this.droveProbePromise && !(typeof checking === "function" && checking())) {
                              this.probeDroveAgents(cx);
                            }
                          }
                          cx.notify();
                        })
                        .child(runningModels ? this.tr("✨ Configuring…", "✨ 配模型中…") : this.tr("✨ AI Models", "✨ AI 配模型"));
                    })(),
                  )
                  .child(
                    (() => {
                      const active = this.droveAiConfigMode === "strengths";
                      const runningStrengths = this.droveAiConfiguring && this.droveAiRunningMode === "strengths";
                      return div()
                        .id("st-dr-ai-strengths-btn")
                        .px(10)
                        .py(5)
                        .rounded(6)
                        .border_1()
                        .border_color(active ? t.accent : t.border)
                        .bg(active ? t.accent : t.raised)
                        .cursor_pointer()
                        .text_size(12)
                        .text_color(active ? t.accent_foreground : t.foreground)
                        .when(!active, (el) => el.hover((s) => s.bg(t.hover)))
                        .tooltip(this.tr("Use AI Assistant to configure work-type strengths for each existing Agent + Model candidate", "保持现有 Agent 与模型不变，调用智能辅助模型自动为每个候选分配擅长的工作类型"))
                        .on_click((_e, cx) => {
                          this.droveAiConfigMode = active ? null : "strengths";
                          if (this.droveAiConfigMode) {
                            this.droveShowAddRole = false;
                            this.droveAiRolePromptInput.focus();
                            if (!this.hasCachedAgentModels() && !this.droveProbing && !this.droveProbePromise && !(typeof checking === "function" && checking())) {
                              this.probeDroveAgents(cx);
                            }
                          }
                          cx.notify();
                        })
                        .child(runningStrengths ? this.tr("✨ Configuring…", "✨ 配任务中…") : this.tr("✨ AI Strengths", "✨ AI 配擅长任务"));
                    })(),
                  )
                  .child(
                    (() => {
                      const active = this.droveAiConfigMode === "notes";
                      const runningNotes = this.droveAiConfiguring && this.droveAiRunningMode === "notes";
                      return div()
                        .id("st-dr-ai-notes-btn")
                        .px(10)
                        .py(5)
                        .rounded(6)
                        .border_1()
                        .border_color(active ? t.accent : t.border)
                        .bg(active ? t.accent : t.raised)
                        .cursor_pointer()
                        .text_size(12)
                        .text_color(active ? t.accent_foreground : t.foreground)
                        .when(!active, (el) => el.hover((s) => s.bg(t.hover)))
                        .tooltip(
                          this.tr(
                            "Use AI Assistant to generate candidate routing notes (keeps current Agents, Models, and Strengths)",
                            "保持现有 Agent、模型与擅长任务不变，调用智能辅助模型自动生成各候选的选人备注",
                          ),
                        )
                        .on_click((_e, cx) => {
                          this.droveAiConfigMode = active ? null : "notes";
                          if (this.droveAiConfigMode) {
                            this.droveShowAddRole = false;
                            this.droveAiRolePromptInput.focus();
                          }
                          cx.notify();
                        })
                        .child(runningNotes ? this.tr("✨ Generating…", "✨ 配备注中…") : this.tr("✨ AI Notes", "✨ AI 备注"));
                    })(),
                  )
                  .when(Boolean(this.droveRolesBackup), (row) =>
                    row.child(
                      div()
                        .id("st-dr-ai-roles-undo")
                        .px(10)
                        .py(5)
                        .rounded(6)
                        .border_1()
                        .border_color(t.border)
                        .bg(t.raised)
                        .cursor_pointer()
                        .text_size(12)
                        .text_color(t.foreground)
                        .hover((s) => s.bg(t.hover))
                        .tooltip(this.tr("Restore role configuration from before the last AI auto-configure", "还原到上次 AI 自动配置前的角色设置"))
                        .on_click((_e, cx) => this.restoreDroveRolesBackup(cx))
                        .child(this.tr("↩ Restore", "↩ 还原配置")),
                    ),
                  ),
              )
              .child(
                this.button(t, "st-dr-add-role-btn", this.droveShowAddRole ? this.tr("Cancel", "取消") : this.tr("+ Add role", "+ 添加角色"), (_e, cx) => {
                  this.droveShowAddRole = !this.droveShowAddRole;
                  if (this.droveShowAddRole) this.droveAiConfigMode = null;
                  this.droveNewRoleInput.set_value("");
                  cx.notify();
                }),
              ),
          )
          .when(Boolean(this.droveAiConfigMode), (el) => {
            const mode = this.droveAiConfigMode;
            const isAllMode = mode === "all";
            const isStrengthsMode = mode === "strengths";
            const isNotesMode = mode === "notes";
            const aiReady = Boolean(sharedAi.configured || aiStatus.configured || this.droveUrlInput.value().trim() || cfg.ai?.baseUrl?.trim());
            const activeAiModelLabel = currentAiModel || aiStatus.model || aiModels[0] || this.tr("Auto-detect from endpoint", "自动从服务端获取");
            const hasCache = this.hasCachedAgentModels();
            const promptPlaceholder = isAllMode
              ? this.tr(
                  "Optional instructions (e.g. coder primary Claude Opus for complex architecture, Gemini for frontend UI, avoid GLM 2:00-6:00 PM due to 2x quota; auto-generates models, strengths & notes)…",
                  "可选要求（例如：程序员主力用 Claude Opus 负责复杂架构，备选 Gemini 负责前端 UI；GLM 相关模型下午 2:00–6:00 双倍额度尽量避开；将一并生成模型、擅长任务与备注）…",
                )
              : isNotesMode
                ? this.tr(
                    "Optional instructions (e.g. GLM models cost 2x quota from 2:00-6:00 PM so avoid unless no other agent is available; use heterogeneous provider for reviewer)…",
                    "可选要求（例如：GLM 相关模型在下午 2:00–6:00 额度按两倍计算，应避免使用除非没有其他 agent 可用；审查优先异构模型）…",
                  )
                : isStrengthsMode
                  ? this.tr(
                      "Optional instructions (e.g. Claude Opus for complex architecture & backend, Gemini for frontend UI, Codex for quick bugfixes & algorithms)…",
                      "可选要求（例如：Claude Opus 专注复杂架构与后端重构，Gemini 专注前端 UI 与样式，Codex 专注快速修复与算法，使用简洁中文标签）…",
                    )
                  : this.tr(
                      "Optional instructions (e.g. coder primary Claude + Codex fallback, reviewer use a different provider from coder, keep token costs low)…",
                      "可选要求（例如：程序员主力用 Claude Opus、备选用 Codex 和 Gemini；审查员使用不同厂商模型做异构审查；优先控制额度消耗）…",
                    );
            return el.child(
              v_flex()
                .id("st-dr-ai-roles-panel")
                .p(12)
                .gap(8)
                .rounded(10)
                .border_1()
                .border_color(t.accent)
                .bg(t.surface)
                .child(
                  h_flex()
                    .items_center()
                    .justify_between()
                    .gap(8)
                    .flex_wrap()
                    .child(
                      div()
                        .text_size(12.5)
                        .font_semibold()
                        .text_color(t.foreground)
                        .child(
                          isAllMode
                            ? this.tr("AI One-Click Configure Role Models, Strengths & Notes", "AI 一键配置各角色的模型、擅长任务与备注")
                            : isNotesMode
                              ? this.tr("AI Configure Candidate Notes (keeps current Agents, Models & Strengths)", "AI 生成各候选选人备注（保持现有模型与擅长任务不变）")
                              : isStrengthsMode
                                ? this.tr("AI Configure Candidate Strengths (keeps current Agents & Models)", "AI 配置各候选擅长任务（保持现有 Agent 与模型不变）")
                                : this.tr("AI Configure Role Agents & Models", "AI 配置各角色的 Agent 与模型"),
                        ),
                    )
                    .child(
                      div()
                        .text_size(11.5)
                        .text_color(aiReady ? t.dim : t.blocked)
                        .child(
                          aiReady
                            ? this.tr(`Assistant model: ${activeAiModelLabel}`, `智能辅助模型：${activeAiModelLabel}`)
                            : this.tr("Configure AI Assistant in Settings → AI first", "请先在「设置 → AI 助手」中配置服务地址"),
                        ),
                    ),
                )
                .when(!hasCache, (box) =>
                  box.child(
                    div()
                      .text_size(11.5)
                      .text_color(t.muted)
                      .child(this.tr("No cached agent/model list detected yet — will auto-probe available agents & models first.", "尚未缓存可用的 Agent 与模型列表，点击生成时将先自动检测刷新。")),
                  ),
                )
                .child(
                  div()
                    .w_full()
                    .px(10)
                    .py(7)
                    .rounded(7)
                    .border_1()
                    .border_color(this.droveAiPromptFocused ? t.accent : t.border)
                    .bg(t.background)
                    .child(
                      Textarea.new(this.droveAiRolePromptInput)
                        .id("st-dr-ai-roles-prompt")
                        .w_full()
                        .min_h(76)
                        .text_size(12.5)
                        .text_color(t.foreground),
                    )
                    .when(!String(this.droveAiRolePromptInput?.value?.() ?? "").trim(), (ph) =>
                      ph.child(div().pt(3).text_size(11).text_color(t.dim).child(promptPlaceholder)),
                    ),
                )
                .child(
                  h_flex()
                    .items_center()
                    .justify_between()
                    .gap(8)
                    .child(
                      div()
                        .text_size(11)
                        .text_color(t.dim)
                        .child(
                          this.droveAiConfiguring && (this.droveAiStage === "probing" || !hasCache)
                            ? this.tr("Probing installed agents & models before AI configuration…", "正在刷新检测可用 Agent 与模型，完成后将自动调用 AI 配置…")
                            : this.droveAiConfiguring
                              ? this.tr("Generating role configuration with AI…", "正在调用 AI 生成角色配置…")
                              : this.tr("Multi-line instructions supported · Ctrl+Enter to apply", "支持多行自然语言要求 · Ctrl+Enter 快速生成"),
                        ),
                    )
                    .child(
                      h_flex()
                        .gap(8)
                        .items_center()
                        .child(
                          h_flex()
                            .id("st-dr-ai-roles-run")
                            .px(12)
                            .py(5)
                            .gap(6)
                            .rounded(6)
                            .bg(t.accent)
                            .items_center()
                            .text_size(12.5)
                            .font_semibold()
                            .text_color(t.accent_foreground)
                            .when(this.droveAiConfiguring, (b) => b.opacity(0.65))
                            .when(!this.droveAiConfiguring, (b) => b.cursor_pointer().on_click((_e, cx) => this.aiConfigureDroveRoles(mode, cx)))
                            .when(this.droveAiConfiguring, (b) => b.child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.accent_foreground).spin(900)))
                            .child(
                              this.droveAiConfiguring
                                ? (this.droveAiStage === "probing"
                                    ? this.tr("Probing agents…", "检测 Agent 中…")
                                    : this.tr("Generating…", "生成中…"))
                                : isAllMode
                                  ? this.tr("⚡ Generate & Apply All", "⚡ 一键生成并应用")
                                  : isNotesMode
                                    ? this.tr("✨ Generate Notes", "✨ 生成并应用备注")
                                    : isStrengthsMode
                                      ? this.tr("✨ Generate Strengths", "✨ 生成并应用擅长任务")
                                      : this.tr("✨ Generate Models", "✨ 生成并应用模型"),
                            ),
                        )
                        .child(
                          this.button(t, "st-dr-ai-roles-close", this.tr("Close", "收起"), (_e, cx) => {
                            this.droveAiConfigMode = null;
                            cx.notify();
                          }),
                        ),
                    ),
                ),
            );
          })
          .when(Boolean(this.droveAiConfigResult), (el) => {
            const res = this.droveAiConfigResult;
            const ok = Boolean(res?.ok);
            const restored = Boolean(res?.restored);
            const modeLabel =
              res?.mode === "all"
                ? this.tr("role models, strengths & notes", "角色模型、擅长任务与备注")
                : res?.mode === "notes"
                  ? this.tr("routing notes", "选人备注")
                  : res?.mode === "strengths"
                    ? this.tr("candidate strengths", "擅长任务")
                    : this.tr("role agents & models", "角色与模型");
            const refreshNote = res?.probedRefreshed ? this.tr(" · refreshed agents", " · 已自动刷新检测") : "";
            return el.child(
              h_flex()
                .id("st-dr-ai-roles-result")
                .px(12)
                .py(8)
                .gap(8)
                .rounded(8)
                .border_1()
                .border_color(ok ? t.ansi2 : t.blocked)
                .bg(t.surface)
                .items_start()
                .justify_between()
                .child(
                  v_flex()
                    .flex_1()
                    .min_w(0)
                    .gap(2)
                    .child(
                      div()
                        .text_size(12)
                        .font_semibold()
                        .text_color(ok ? t.ansi2 : t.blocked)
                        .child(
                          restored
                            ? this.tr("✓ Restored role configuration to before AI auto-config", "✓ 已还原至 AI 配置前的角色设置")
                            : ok
                              ? this.tr(
                                  `✓ AI updated ${modeLabel} (${res.modelUsed || "model"} · ${res.latencyMs ?? 0}ms${refreshNote})`,
                                  `✓ AI 已自动更新${modeLabel}（${res.modelUsed || "model"} · ${res.latencyMs ?? 0}ms${refreshNote}）`,
                                )
                              : this.tr(
                                  `AI role configuration failed: ${res?.error || "unknown error"}`,
                                  `AI 角色配置失败：${res?.error || "未知错误"}`,
                                ),
                        ),
                    )
                    .when(ok && !restored && Boolean(res?.rationale), (b) =>
                      b.child(div().text_size(11.5).text_color(t.muted).child(res.rationale)),
                    ),
                )
                .child(
                  h_flex()
                    .flex_none()
                    .gap(6)
                    .items_center()
                    .when(ok && !restored && Boolean(this.droveRolesBackup), (row) =>
                      row.child(
                        div()
                          .id("st-dr-ai-roles-res-undo")
                          .px(8)
                          .py(3)
                          .rounded(5)
                          .border_1()
                          .border_color(t.border)
                          .bg(t.raised)
                          .cursor_pointer()
                          .text_size(11.5)
                          .text_color(t.foreground)
                          .hover((s) => s.bg(t.hover))
                          .on_click((_e, cx) => this.restoreDroveRolesBackup(cx))
                          .child(this.tr("↩ Restore", "↩ 还原配置")),
                      ),
                    )
                    .child(
                      div()
                        .id("st-dr-ai-roles-res-close")
                        .cursor_pointer()
                        .px(4)
                        .text_size(12)
                        .text_color(t.dim)
                        .hover((s) => s.text_color(t.foreground))
                        .on_click((_e, cx) => {
                          this.droveAiConfigResult = null;
                          cx.notify();
                        })
                        .child("×"),
                    ),
                ),
            );
          })
          .when(this.droveShowAddRole, (el) =>
            el.child(
              h_flex()
                .p(10)
                .gap(8)
                .rounded(8)
                .border_1()
                .border_color(t.border)
                .bg(t.surface)
                .items_center()
                .child(div().flex_1().px(8).py(3).rounded(6).border_1().border_color(t.border).bg(t.background).child(Input.new(this.droveNewRoleInput).h(26).text_size(13).text_color(t.foreground)))
                .child(this.button(t, "st-dr-add-role-ok", this.tr("Create", "创建"), (_e, cx) => {
                  const id = this.droveNewRoleInput.value().trim().toLowerCase().replace(/[^a-z0-9_-]+/g, "-");
                  if (!id) return;
                  const nextRoles = JSON.parse(JSON.stringify(roles));
                  if (!nextRoles[id]) {
                    nextRoles[id] = { label: id, access: "writable", primary: { agent: "claude", model: null, effort: "high" }, fallbacks: [] };
                    this.droveShowAddRole = false;
                    this.saveDrovePatch({ roles: nextRoles }, cx);
                  }
                })),
            ),
          )
          .child(
            v_flex()
              .gap(10)
              .children(roleIds.map((id) => this.droveRoleCard(t, id, roles[id], cx))),
          ),
      )
      .children(this.renderDrovePolicyAndMagpieCards(t, cx, {
        data, cfg, aiStatus, sharedAi, aiOn, currentAiModel, aiModels,
        verifyDigest, handoverCompact, autoTitle, taskEnrich,
        conflictLabel, conflictOptions, questionLabel, questionOptions, loopLabel, loopOptions,
        magpieOn, magpieQuotas,
      }));
  },
};
