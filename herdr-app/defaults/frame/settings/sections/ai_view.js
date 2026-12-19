import { div } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { keys } from "herdr";
import { UI_FEATURES } from "@herdr/shared/ui_features.js";

export const aiViewMethods = {
  ai(t, cx) {
    const machines = (this.machineList ?? []).filter((m) => !m.temporary);
    const st = this.aiStatus ?? {};
    const switches = st.switches ?? {};
    const usage = st.usage ?? {};
    const aiOn = st.enabled !== false;
    const detectedProtocol = this.aiProtocolLabel(
      (this.aiTestResult?.ok ? this.aiTestResult.protocol : null) ??
        (this.aiModelsResult?.ok ? this.aiModelsResult.protocol : null) ??
        st.protocol,
    );
    const ptyArb = switches.ptyStatusArbitration !== false;
    const notesDigest = switches.notesDigest !== false;
    const promptCache = switches.promptCacheEnabled !== false;
    const promptModeChoices = ["shared_prefix", "compact", "auto"];
    const rawPromptMode = String(switches.promptMode ?? (promptCache ? "auto" : "compact")).trim().toLowerCase();
    const promptMode = promptModeChoices.includes(rawPromptMode) ? rawPromptMode : (promptCache ? "auto" : "compact");
    const detectedPromptMode = usage.promptCacheDetectedMode ?? (usage.promptCacheAutoDegraded ? "compact" : null);
    const probeMisses = Number(usage.promptCacheProbeMisses ?? 0);
    const probeThreshold = Number(usage.promptCacheProbeThreshold ?? 5) || 5;
    const handoffDistill = switches.handoffDistill !== false;
    const checkpointLabeling = switches.checkpointLabeling !== false;
    const semanticSummary = switches.semanticSummary !== false;
    const redactSecrets = switches.redactSecrets !== false;
    const aiModels = this.aiAvailableModels();
    const currentAiModel = (st.model ?? "").trim();
    const aiModelItems = [
      { value: "", label: this.tr("Auto (first available model)", "自动选择（首个可用模型）"), active: !currentAiModel },
      ...aiModels.map((m) => ({ value: m, label: m, active: currentAiModel === m })),
    ];
    if (currentAiModel && !aiModels.includes(currentAiModel)) {
      aiModelItems.splice(1, 0, { value: currentAiModel, label: currentAiModel, meta: this.tr("custom", "自定义"), active: true });
    }
    const aiEffortChoices = ["auto", "none", "low", "medium", "high"];
    const rawAiEffort = (st.effort ?? "low").trim().toLowerCase() || "low";
    const currentAiEffort = aiEffortChoices.includes(rawAiEffort) ? rawAiEffort : "low";
    const currentAiContext = this.normalizeAiContextInput(st.contextWindow ?? "");
    const currentAiMaxTokens = Number(st.maxTokens ?? 0) || 0;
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
      { value: 0, label: this.tr("Auto (by tier/effort)", "自动（按任务分级）"), active: !currentAiMaxTokens },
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
    const remoteCount = machines.length;
    const totalCalls = Number(usage.totalCalls ?? 0);
    const localHits = Number(usage.localCacheHits ?? 0);
    const sessionsReused = Number(usage.sessionsReused ?? 0);
    const activeSessions = Number(usage.activeSessions ?? 0);
    const inTokens = Number(usage.inputTokens ?? 0);
    const cachedTokens = Number(usage.cachedInputTokens ?? 0);
    const outTokens = Number(usage.outputTokens ?? 0);
    const hitPct = `${Math.round(Number(usage.cacheHitRatio ?? 0) * 1000) / 10}%`;
    const cacheAutoDegraded = Boolean(usage.promptCacheAutoDegraded);
    const opMetrics = usage.opMetrics && typeof usage.opMetrics === "object" ? usage.opMetrics : {};
    const opSummaryItems = Object.entries(opMetrics)
      .map(([op, m]) => {
        const calls = Number(m?.calls ?? 0);
        const hits = Number(m?.localCacheHits ?? 0);
        const fails = Number(m?.failures ?? 0);
        const parseErrs = Number(m?.parseErrors ?? 0);
        const lowConf = Number(m?.lowConfidenceRejects ?? 0);
        const avgMs = calls > 0 ? Math.round(Number(m?.totalLatencyMs ?? 0) / calls) : 0;
        return { op, calls, hits, fails, parseErrs, lowConf, avgMs, weight: calls + hits + fails };
      })
      .filter((x) => x.weight > 0)
      .sort((a, b) => b.weight - a.weight)
      .slice(0, 6);
    const statPill = (label, value, accent = false) =>
      v_flex()
        .flex_1()
        .min_w(110)
        .px(11)
        .py(8)
        .rounded(8)
        .border_1()
        .border_color(t.border)
        .bg(t.background)
        .gap(2)
        .child(div().text_size(11).text_color(t.dim).child(label))
        .child(div().text_size(14).font_semibold().text_color(accent ? t.accent : t.foreground).child(String(value)));

    return v_flex()
      .w_full()
      .gap(16)
      // 0. Global Shared Status Bar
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
              .gap(8)
              .items_center()
              .flex_wrap()
              .child(div().w(7).h(7).flex_none().rounded(4).bg(st.configured ? t.ansi2 : t.dim))
              .child(
                div()
                  .text_size(12.5)
                  .font_medium()
                  .text_color(t.foreground)
                  .child(st.configured ? this.tr("Connected", "已配置") : this.tr("Not configured", "未配置")),
              )
              .child(
                div()
                  .text_size(12)
                  .text_color(t.dim)
                  .child(
                    remoteCount > 0
                      ? this.tr(
                          `Shared across this computer and ${remoteCount} remote machine(s) — synced automatically`,
                          `所有主机共用一套配置（自动同步至本机及 ${remoteCount} 台远程主机）`,
                        )
                      : this.tr(
                          "Shared across all machines — synced automatically",
                          "所有主机共用一套配置，修改后自动同步",
                        ),
                  ),
              ),
          )
          .child(
            this.button(t, "st-ai-refresh", this.aiLoading ? this.tr("Refreshing…", "刷新中…") : this.tr("Refresh", "刷新"), (_e, cx) => {
              cx.spawn(async (cx) => { await this.loadAi(); cx.notify(); });
            }),
          ),
      )
      .when(Boolean(this.aiError), (el) =>
        el.child(div().px(12).py(8).rounded(8).border_1().border_color(t.blocked).bg(t.surface).text_size(12.5).text_color(t.blocked).child(this.aiError)),
      )
      // 1. Core AI Endpoint & Model Card
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Core AI Assistant", "核心 AI 助手")))
          .child(
            v_flex()
              .w_full()
              .rounded(10)
              .border_1()
              .border_color(t.border)
              .bg(t.surface)
              .overflow_hidden()
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Enable Core AI assistant", "启用全局 AI 助手"),
                  UI_FEATURES?.drove
                    ? this.tr("Shared lightweight AI runtime (auto-detects OpenAI & Claude protocols) used by PTY status arbitration, parent note digests, and Drove orchestration.", "全局共享的轻量 AI 运行时（自动识别 OpenAI 与 Claude 协议），同时服务于终端状态仲裁、子 Agent 摘要与 Drove 编排。")
                    : this.tr("Shared lightweight AI runtime (auto-detects OpenAI & Claude protocols) used by PTY status arbitration, parent note digests, and Pair coordination.", "全局共享的轻量 AI 运行时（自动识别 OpenAI 与 Claude 协议），同时服务于终端状态仲裁、子 Agent 摘要与 Pair 主从协同。"),
                  this.toggle(t, "st-ai-on", aiOn, (_e, cx) => this.saveAiPatch({ enabled: !aiOn }, cx)),
                  true,
                ),
              )
              .child(
                h_flex()
                  .w_full()
                  .px(14)
                  .py(12)
                  .gap(12)
                  .border_t(1)
                  .border_color(t.border)
                  .items_start()
                  .child(
                    v_flex()
                      .flex_1()
                      .min_w(0)
                      .gap(4)
                      .child(
                        h_flex()
                          .justify_between()
                          .items_center()
                          .gap(6)
                          .child(div().text_size(12).text_color(t.foreground).child(this.tr("Service URL", "远端服务地址")))
                          .child(
                            div()
                              .id("st-ai-protocol-badge")
                              .truncate()
                              .text_size(11)
                              .text_color(detectedProtocol ? t.accent : t.dim)
                              .child(
                                detectedProtocol
                                  ? this.tr(`Auto: ${detectedProtocol}`, `自动识别：${detectedProtocol}`)
                                  : this.tr("Auto: OpenAI / Claude", "自动识别 OpenAI / Claude"),
                              ),
                          ),
                      )
                      .child(div().px(8).py(2).rounded(7).border_1().border_color(t.border).bg(t.background).child(Input.new(this.droveUrlInput).h(26).text_size(12.5).text_color(t.foreground))),
                  )
                  .child(
                    v_flex()
                      .flex_1()
                      .min_w(0)
                      .gap(4)
                      .child(
                        h_flex()
                          .justify_between()
                          .items_center()
                          .gap(6)
                          .child(div().text_size(12).text_color(t.foreground).child(this.tr("API Key", "API Key")))
                          .when(Boolean(st.keyMasked), (el) =>
                            el.child(div().truncate().text_size(11).text_color(t.dim).child(this.tr(`Saved: ${st.keyMasked}`, `已保存：${st.keyMasked}`))),
                          ),
                      )
                      .child(div().px(8).py(2).rounded(7).border_1().border_color(t.border).bg(t.background).child(Input.new(this.droveKeyInput).h(26).text_size(12.5).text_color(t.foreground))),
                  ),
              )
              .child(
                h_flex()
                  .w_full()
                  .px(14)
                  .py(11)
                  .gap(16)
                  .border_t(1)
                  .border_color(t.border)
                  .items_center()
                  .justify_between()
                  .child(
                    v_flex()
                      .flex_1()
                      .min_w(0)
                      .gap(2)
                      .child(div().text_size(13).text_color(t.foreground).child(this.tr("Model", "使用模型")))
                      .child(
                        div()
                          .text_size(11.5)
                          .line_height("16px")
                          .text_color(t.dim)
                          .child(
                            aiModels.length > 0
                              ? this.tr(`${aiModels.length} model(s) discovered from endpoint`, `已从服务端拉取 ${aiModels.length} 个可用模型`)
                              : this.tr("Click Fetch Models to load from endpoint, or type a custom model ID", "点击「获取模型列表」直接拉取，也可手动输入自定义模型"),
                          ),
                      )
                      .when(Boolean(this.aiModelsResult), (el) => {
                        const mRes = this.aiModelsResult;
                        const count = Array.isArray(mRes.models) ? mRes.models.length : 0;
                        const protoTag = this.aiProtocolLabel(mRes.protocol);
                        const okWithModels = Boolean(mRes.ok) && count > 0;
                        const text = okWithModels
                          ? `✓ ${count} ${this.tr("models", "个模型")}${mRes.latencyMs != null ? ` (${mRes.latencyMs}ms)` : ""}${protoTag ? ` · ${protoTag}` : ""}`
                          : mRes.ok
                            ? `⚠ ${this.tr("No models returned", "未返回可用模型")}${mRes.latencyMs != null ? ` (${mRes.latencyMs}ms)` : ""}`
                            : `✗ ${mRes.error ?? this.tr("Failed to fetch models", "获取模型列表失败")}`;
                        return el.child(
                          div()
                            .id("st-ai-models-status")
                            .text_size(11.5)
                            .line_height("16px")
                            .text_color(okWithModels ? t.ansi2 : t.blocked)
                            .child(text),
                        );
                      }),
                  )
                  .child(
                    h_flex()
                      .flex_none()
                      .gap(8)
                      .items_center()
                      .child(
                        this.button(
                          t,
                          "st-ai-fetch-models",
                          this.aiModelsLoading ? this.tr("Fetching…", "获取中…") : this.tr("Fetch Models", "获取模型列表"),
                          (_e, cx) => this.fetchAiModels(cx),
                        ).flex_none(),
                      )
                      .child(
                        this.drovePicker(
                          t,
                          "core-ai-model",
                          currentAiModel || this.tr("Auto (first available)", "自动选择（首个可用）"),
                          aiModelItems,
                          (model, cx) => this.selectAiModel(model || "", cx),
                          { width: 240, popupWidth: 380, anchor: "bottom_right", allowCustom: true },
                          cx,
                        ),
                      ),
                  ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Reasoning Effort", "思考强度"),
                  this.tr("Controls default reasoning_effort; Nano tasks automatically use minimal thinking when set to Auto/Low.", "控制默认思考深度；设为自动或低时，超轻量分类任务会自动关闭长思考以省 Token。"),
                  h_flex()
                    .id("st-ai-eff-group")
                    .w(240)
                    .h(28)
                    .flex_none()
                    .p(2)
                    .gap(1)
                    .items_center()
                    .rounded(7)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.background)
                    .children(
                      aiEffortChoices.map((eff) => {
                        const active = currentAiEffort === eff;
                        return div()
                          .id(`st-ai-eff-${eff}`)
                          .flex_1()
                          .h(22)
                          .px(2)
                          .flex()
                          .items_center()
                          .justify_center()
                          .rounded(5)
                          .bg(active ? t.accent : "#00000000")
                          .text_size(11)
                          .when(active, (el) => el.font_semibold())
                          .text_color(active ? t.accent_foreground : t.muted)
                          .cursor_pointer()
                          .when(!active, (el) => el.hover((s) => s.bg(t.hover).text_color(t.foreground)))
                          .on_click((_e, cx) => this.saveAiPatch({ effort: eff }, cx))
                          .child(this.aiEffortLabel(eff));
                      }),
                    ),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Context Size", "上下文大小"),
                  this.tr("Caps prompt input budget and sets local num_ctx (e.g. Ollama).", "限制输入预算并为本地服务（如 Ollama）下发 num_ctx。"),
                  this.drovePicker(
                    t,
                    "core-ai-context",
                    currentAiContext ? currentAiContext.toUpperCase() : this.tr("Auto (model default)", "默认（随模型）"),
                    aiContextItems,
                    (val, cx) => this.saveAiPatch({ contextWindow: this.normalizeAiContextInput(val) }, cx),
                    { width: 240, popupWidth: 320, anchor: "bottom_right", allowCustom: true },
                    cx,
                  ),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Max Output Tokens", "最大输出长度"),
                  this.tr("Max reply tokens; Auto keeps classification/digest responses compact.", "最大输出长度；设为自动时对分类与摘要任务自动收敛长度。"),
                  this.drovePicker(
                    t,
                    "core-ai-max-tokens",
                    currentAiMaxTokens ? `${currentAiMaxTokens} tokens` : this.tr("Auto (by tier/effort)", "自动（按任务分级）"),
                    aiMaxTokenItems,
                    (val, cx) => {
                      const parsed = this.parseAiMaxTokensInput(val);
                      if (parsed !== null) {
                        this.saveAiPatch({ maxTokens: parsed }, cx);
                      }
                    },
                    { width: 240, popupWidth: 320, anchor: "bottom_right", allowCustom: true },
                    cx,
                  ),
                ),
              )
              .child(
                h_flex()
                  .w_full()
                  .px(14)
                  .py(9)
                  .gap(8)
                  .border_t(1)
                  .border_color(t.border)
                  .bg(t.background)
                  .items_center()
                  .justify_between()
                  .flex_wrap()
                  .child(
                    h_flex()
                      .gap(8)
                      .items_center()
                      .child(
                        div()
                          .id("st-ai-save")
                          .px(12)
                          .py(5)
                          .rounded(6)
                          .bg(t.accent)
                          .cursor_pointer()
                          .text_size(12.5)
                          .font_semibold()
                          .text_color(t.accent_foreground)
                          .hover((s) => s.opacity(0.9))
                          .on_click((_e, cx) => {
                            const patch = { baseUrl: this.droveUrlInput.value().trim(), enabled: aiOn };
                            const k = this.droveKeyInput.value().trim();
                            if (this.droveKeyDirty && k) patch.apiKey = k;
                            this.saveAiPatch(patch, cx, true);
                          })
                          .child(this.aiSaving ? this.tr("Saving…", "保存中…") : this.tr("Save", "保存")),
                      )
                      .child(this.button(t, "st-ai-test", this.aiTesting ? this.tr("Testing…", "测试中…") : this.tr("Test Connection", "测试连通性"), (_e, cx) => this.testCoreAi(cx)))
                      .when(Boolean(st.keyMasked), (el) =>
                        el.child(this.button(t, "st-ai-clear", this.tr("Clear Key", "清除 Key"), (_e, cx) => {
                          this.droveKeyInput.set_value("");
                          this.droveKeyDirty = false;
                          this.saveAiPatch({ clearKey: true }, cx);
                        })),
                      ),
                  )
                  .when(Boolean(this.aiTestResult), (el) => {
                    const trRes = this.aiTestResult;
                    const n = (trRes.availableModels ?? []).length;
                    const protoTag = this.aiProtocolLabel(trRes.protocol);
                    return el.child(
                      div()
                        .text_size(12)
                        .text_color(trRes.ok ? t.ansi2 : t.blocked)
                        .child(
                          trRes.ok
                            ? `✓ OK (${trRes.latencyMs ?? 0}ms)${protoTag ? ` · ${protoTag}` : ""} · ${trRes.discoveredModel ?? ""}${n > 0 ? ` · ${n} ${this.tr("models", "个模型")}` : ""}`
                            : `✗ ${trRes.error ?? "Failed"}${n > 0 ? ` (${n} ${this.tr("models listed", "个模型可选")})` : ""}`,
                        ),
                    );
                  }),
              ),
          ),
      )
      // 2. Core AI Feature Switches
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Core Semantic Capabilities", "核心语义能力开关")))
          .child(
            v_flex()
              .w_full()
              .rounded(10)
              .border_1()
              .border_color(t.border)
              .bg(t.surface)
              .overflow_hidden()
              .child(
                this.droveCardRow(
                  t,
                  this.tr("PTY Terminal State Arbitration", "非协议终端语义状态仲裁"),
                  this.tr("Fallback semantic classification for non-OSC-7501 CLI agents when quiet, surfacing approval prompts or errors in the sidebar.", "当非 OSC 7501 终端静默且启发式不确定时，异步兜底识别审批提问、错误或思考中状态。"),
                  this.toggle(t, "st-ai-sw-pty", ptyArb, (_e, cx) => this.saveAiPatch({ ptyStatusArbitration: !ptyArb }, cx)),
                  true,
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Child Note Error Digest", "父子通知异常智能摘要"),
                  this.tr("Append a compact root-cause digest to parent <h2> envelopes when a child agent errors or exits abnormally.", "子 Agent 报错或异常退出时，向父 Agent 的 <h2> 通知信封附加根因与建议摘要，避免盲目读取大日志。"),
                  this.toggle(t, "st-ai-sw-notes", notesDigest, (_e, cx) => this.saveAiPatch({ notesDigest: !notesDigest }, cx)),
                ),
              )
              .child(
                v_flex()
                  .w_full()
                  .px(14)
                  .py(11)
                  .gap(8)
                  .border_t(1)
                  .border_color(t.border)
                  .child(
                    h_flex()
                      .w_full()
                      .gap(12)
                      .items_center()
                      .justify_between()
                      .child(
                        v_flex()
                          .flex_1()
                          .min_w(0)
                          .gap(2)
                          .child(
                            div()
                              .text_size(13)
                              .text_color(t.foreground)
                              .child(this.tr("Prompt KV-Cache Optimization", "长共享前缀 / 精简提示词")),
                          )
                          .child(
                            div()
                              .text_size(11.5)
                              .line_height("16px")
                              .text_color(t.dim)
                              .child(
                                this.tr(
                                  "Choose between Shared Prefix (>1024-token KV-cache reuse), Compact short prompts, or Auto detection. Switching models resets this to Auto.",
                                  "选择使用长共享前缀（>1024 tokens 复用 KV 缓存）、精简提示词，或由程序自动识别；切换模型后将自动切回“自动”并重新识别。",
                                ),
                              ),
                          ),
                      )
                      .child(
                        h_flex()
                          .id("st-ai-prompt-mode-group")
                          .w(276)
                          .h(28)
                          .flex_none()
                          .p(2)
                          .gap(1)
                          .items_center()
                          .rounded(7)
                          .border_1()
                          .border_color(t.border)
                          .bg(t.background)
                          .children(
                            promptModeChoices.map((mode) => {
                              const active = promptMode === mode;
                              return div()
                                .id(`st-ai-pm-${mode}`)
                                .flex_1()
                                .h(22)
                                .px(4)
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(5)
                                .bg(active ? t.accent : "#00000000")
                                .text_size(11)
                                .when(active, (el) => el.font_semibold())
                                .text_color(active ? t.accent_foreground : t.muted)
                                .cursor_pointer()
                                .when(!active, (el) => el.hover((s) => s.bg(t.hover).text_color(t.foreground)))
                                .on_click((_e, cx) => {
                                  if (mode === promptMode) return;
                                  this.saveAiPatch({ promptMode: mode }, cx);
                                })
                                .child(this.aiPromptModeLabel(mode));
                            }),
                          ),
                      ),
                  )
                  .child(
                    h_flex()
                      .w_full()
                      .px(10)
                      .py(6)
                      .gap(8)
                      .rounded(7)
                      .border_1()
                      .border_color(t.border)
                      .bg(t.background)
                      .items_center()
                      .justify_between()
                      .flex_wrap()
                      .child(
                        div()
                          .id("st-ai-pm-status")
                          .flex_1()
                          .min_w(160)
                          .text_size(11.5)
                          .text_color(
                            this.aiPromptProbeResult && this.aiPromptProbeResult.ok === false
                              ? t.blocked
                              : this.aiPromptProbeResult?.detectedMode === "shared_prefix"
                                ? t.ansi2
                                : t.dim,
                          )
                          .child(
                            this.aiProbingPromptMode
                              ? this.tr(
                                  "Clearing prior record and running automatic KV-cache detection…",
                                  "正在清除此前识别记录并重新执行自动识别…",
                                )
                              : this.aiPromptProbeResult
                                ? this.aiPromptProbeResult.ok === false
                                  ? this.tr(
                                      `Detection cleared (probe failed: ${this.aiPromptProbeResult.reason ?? "error"})`,
                                      `已清除旧记录（探测失败：${this.aiPromptProbeResult.reason ?? "请求异常"}）`,
                                    )
                                  : this.aiPromptProbeResult.detectedMode === "shared_prefix"
                                    ? this.tr(
                                        `Detected: Shared Prefix (${Number(this.aiPromptProbeResult.cachedInputTokens ?? 0).toLocaleString()} cached tokens hit)`,
                                        `自动识别完成：长共享前缀（命中 KV 缓存 ${Number(this.aiPromptProbeResult.cachedInputTokens ?? 0).toLocaleString()} tokens）`,
                                      )
                                    : this.aiPromptProbeResult.detectedMode === "compact"
                                      ? this.tr(
                                          "Detected: Compact prompts (endpoint returned 0 cached tokens)",
                                          "自动识别完成：精简提示词（当前端点连续探测未命中 KV 缓存）",
                                        )
                                      : this.tr(
                                          `Detection record cleared${this.aiPromptProbeResult.reason ? ` (${this.aiPromptProbeResult.reason})` : ""}`,
                                          `已清除识别记录，将在后续调用时自动识别${this.aiPromptProbeResult.reason ? `（${this.aiPromptProbeResult.reason}）` : ""}`,
                                        )
                                : promptMode === "auto"
                                  ? detectedPromptMode === "shared_prefix"
                                    ? this.tr(
                                        "Auto-detected: Shared Prefix (KV cache verified active)",
                                        "当前自动识别结果：长共享前缀（已验证命中 KV 缓存）",
                                      )
                                    : detectedPromptMode === "compact"
                                      ? this.tr(
                                          "Auto-detected: Compact prompts (endpoint did not hit KV cache)",
                                          "当前自动识别结果：精简提示词（端点未命中 KV 缓存，已自动降级）",
                                        )
                                      : probeMisses > 0
                                        ? this.tr(
                                            `Auto-detecting (${probeMisses}/${probeThreshold} uncached probes so far)`,
                                            `自动识别中（已连续 ${probeMisses}/${probeThreshold} 次未命中缓存）`,
                                          )
                                        : this.tr(
                                            "Auto-detection pending (will probe on next call or click Re-detect)",
                                            "自动识别状态：待识别（将在下次调用或点击右侧按钮时识别）",
                                          )
                                  : this.tr(
                                      `Manually pinned to ${this.aiPromptModeLabel(promptMode)} (resets to Auto when model changes)`,
                                      `当前已手动选择“${this.aiPromptModeLabel(promptMode)}”（切换模型后将自动切回“自动”）`,
                                    ),
                          ),
                      )
                      .child(
                        this.button(
                          t,
                          "st-ai-pm-redetect",
                          this.aiProbingPromptMode
                            ? this.tr("Detecting…", "识别中…")
                            : this.tr("Re-detect Automatically", "重新自动识别"),
                          (_e, cx) => this.redetectPromptMode(cx),
                        ),
                      ),
                  ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Handoff Semantic Distillation", "接力与合回语义记忆蒸馏"),
                  this.tr("Distill omitted middle turns and side-chat merge-backs into structured memory (rejected approaches, conventions, blockers).", "在上下文接力与旁路合回时，将截断的中间轮次与长讨论提炼为高密度避坑记忆，避免新 Agent 重蹈覆辙。"),
                  this.toggle(t, "st-ai-sw-handoff", handoffDistill, (_e, cx) => this.saveAiPatch({ handoffDistill: !handoffDistill }, cx)),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Checkpoint Semantic Labeling", "快照语义里程碑命名"),
                  this.tr("Asynchronously summarize each turn's diff into a 10-15 char milestone label without touching manual bookmarks.", "每轮快照落盘后异步根据改动生成 10–15 字语义标签（替代“继续 / 修报错”），且绝不覆盖手动书签。"),
                  this.toggle(t, "st-ai-sw-ckpt-label", checkpointLabeling, (_e, cx) => this.saveAiPatch({ checkpointLabeling: !checkpointLabeling }, cx)),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Semantic Naming & Hover Micro-Summary", "语义命名与悬停微摘要"),
                  this.tr("Generate short task titles for unnamed tabs/agents, one-sentence hover progress tooltips, and Catch-up Briefing executive summaries.", "为未命名标签页与智能体生成简短任务标题、悬停一句话进展，以及离开重连简报顶栏总览。"),
                  this.toggle(t, "st-ai-sw-semantic", semanticSummary, (_e, cx) => this.saveAiPatch({ semanticSummary: !semanticSummary }, cx)),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Outbound Secret Redaction", "外发内容敏感信息脱敏"),
                  this.tr("Automatically scrub API keys, Bearer tokens, PEM private keys, and URL credentials before sending terminal logs or diffs to external LLMs.", "向外部模型发送终端日志、代码 Diff 或对话片段前，自动将常见密钥、Bearer Token、私钥与 URL 凭据替换为 <REDACTED>。"),
                  this.toggle(t, "st-ai-sw-redact", redactSecrets, (_e, cx) => this.saveAiPatch({ redactSecrets: !redactSecrets }, cx)),
                ),
              ),
          ),
      )
      // 3. Live Cache Efficiency & Token Usage Card
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Cache Efficiency & Token Usage", "缓存命中率与 Token 统计")))
          .child(
            v_flex()
              .w_full()
              .p(14)
              .gap(10)
              .rounded(10)
              .border_1()
              .border_color(t.border)
              .bg(t.surface)
              .child(
                h_flex()
                  .w_full()
                  .gap(8)
                  .flex_wrap()
                  .child(statPill(this.tr("KV Cache Hit Rate", "KV 缓存命中率"), hitPct, true))
                  .child(statPill(this.tr("Local 0-Token Hits", "本地零消耗命中"), localHits))
                  .child(statPill(this.tr("Sessions Reused", "多轮会话复用"), `${sessionsReused} (${activeSessions} ${this.tr("active", "活跃")})`))
                  .child(statPill(this.tr("API Calls", "远端调用次数"), totalCalls)),
              )
              .when(promptMode === "auto" && cacheAutoDegraded, (el) =>
                el.child(
                  div()
                    .id("st-ai-cache-degraded")
                    .px(10)
                    .py(6)
                    .rounded(7)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.background)
                    .text_size(11.5)
                    .text_color(t.dim)
                    .child(
                      this.tr(
                        "Compact prompt mode active: this endpoint returned 0 cached tokens repeatedly, so Herdr2 switched stateless ops to short prompts to save input tokens.",
                        "已自动切换为精简提示词模式：当前端点连续多次未命中 KV 缓存，已自动停发长共享前缀以节省输入 Token。",
                      ),
                    ),
                ),
              )
              .child(
                div()
                  .text_size(11.5)
                  .text_color(t.dim)
                  .child(
                    this.tr(
                      `Tokens — Input: ${inTokens.toLocaleString()} (Cached: ${cachedTokens.toLocaleString()}) · Output: ${outTokens.toLocaleString()} · Config: ${st.configPath ?? "~/.config/herdr2/ai.json"}`,
                      `Token 消耗 — 输入：${inTokens.toLocaleString()}（缓存命中：${cachedTokens.toLocaleString()}）· 输出：${outTokens.toLocaleString()} · 配置：${st.configPath ?? "~/.config/herdr2/ai.json"}`,
                    ),
                  ),
              )
              .when(opSummaryItems.length > 0, (el) =>
                el.child(
                  v_flex()
                    .id("st-ai-op-metrics")
                    .w_full()
                    .pt(8)
                    .gap(4)
                    .border_t(1)
                    .border_color(t.border)
                    .child(
                      div()
                        .text_size(11)
                        .font_semibold()
                        .text_color(t.dim)
                        .child(this.tr("Per-Operation Quality & Latency", "各能力质量与耗时")),
                    )
                    .children(
                      opSummaryItems.map((it) => {
                        const issues = [];
                        if (it.fails > 0) issues.push(this.tr(`${it.fails} fail`, `${it.fails} 失败`));
                        if (it.parseErrs > 0) issues.push(this.tr(`${it.parseErrs} parse err`, `${it.parseErrs} 解析错`));
                        if (it.lowConf > 0) issues.push(this.tr(`${it.lowConf} low-conf`, `${it.lowConf} 低置信`));
                        const tail = issues.length > 0 ? ` · ${issues.join(", ")}` : "";
                        return h_flex()
                          .w_full()
                          .justify_between()
                          .items_center()
                          .gap(8)
                          .text_size(11.5)
                          .child(div().text_color(t.foreground).child(it.op))
                          .child(
                            div()
                              .text_color(issues.length > 0 ? t.blocked : t.dim)
                              .child(
                                this.tr(
                                  `${it.calls} calls · ${it.hits} cached · avg ${it.avgMs}ms${tail}`,
                                  `${it.calls} 次调用 · ${it.hits} 次命中 · 均耗时 ${it.avgMs}ms${tail}`,
                                ),
                              ),
                          );
                      }),
                    ),
                ),
              ),
          ),
      );
  },
};
