import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input, Textarea, Popup } from "gpui-base";
import { shared } from "herdr";
import { DROVE_BUILTIN_ROLES, DROVE_DEFAULT_ROLE_SUMMARIES_EN, DEFAULT_FONT } from "../catalog.js";

export const droveRoleCardMethods = {
  droveCandidateNotePicker(t, id, roleId, idx, currentNote, onChange, cx) {
    const key = `drove-note:${id}`;
    const open = this.picking === key;
    const saved = String(currentNote ?? "").trim();
    const preview = saved.length > 42 ? `${saved.slice(0, 42)}…` : saved;
    const aiGenerating = this.droveNoteAiTarget === `candidate:${roleId}:${idx}`;
    const aiBusy = Boolean(this.droveNoteAiTarget || this.droveStrengthAiTarget || this.droveAiConfiguring);

    const trigger = h_flex()
      .id(`st-dr-cnote-btn-${id}`)
      .h(20)
      .flex_none()
      .px(6)
      .gap(4)
      .rounded(4)
      .border_1()
      .border_color(open ? t.accent : t.border)
      .bg(open || saved ? t.raised : t.background)
      .items_center()
      .cursor_pointer()
      .text_size(11)
      .text_color(open ? t.accent : (saved ? t.foreground : t.muted))
      .hover((s) => s.bg(t.hover).text_color(t.foreground))
      .tooltip(
        saved
          ? `${this.tr("Candidate note (click to edit):", "候选备注（点击编辑）：")}\n${saved}`
          : this.tr("Add a routing note for this Agent + Model (read by AI when launching sub-agents)", "为此 Agent + 模型添加备注（供 AI 选择/启动子 Agent 时参考）"),
      )
      .on_click((_e, cx) => {
        this.picking = open ? null : key;
        if (this.picking) {
          this.droveCandNoteInput.set_value(saved);
          this.droveCandNoteSubmit = onChange;
          this.droveCandNoteInput.focus();
        } else {
          this.droveCandNoteSubmit = null;
          this.handle.focus();
        }
        cx.notify();
      })
      .child(saved ? `${this.tr("Note:", "备注：")} ${preview}` : this.tr("+ Note", "+ 备注"));

    return Popup.new(`st-dr-cnotepp-${id}`, trigger)
      .anchor("bottom_left")
      .flex()
      .flex_none()
      .when(open, (el) =>
        el.content(
          v_flex()
            .w(360)
            .p(10)
            .gap(8)
            .rounded(8)
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .on_mouse_down_out((_e, cx) => {
              this.picking = null;
              this.droveCandNoteSubmit = null;
              this.handle.focus();
              cx.notify();
            })
            .on_scroll_wheel((_e, cx) => cx.stop_propagation())
            .child(
              div()
                .text_size(11.5)
                .font_semibold()
                .text_color(t.foreground)
                .child(this.tr("Candidate Note (for AI sub-agent routing)", "候选备注（供 AI 启动子 Agent 参考）")),
            )
            .child(
              div()
                .w_full()
                .px(8)
                .py(6)
                .rounded(6)
                .border_1()
                .border_color(t.border)
                .bg(t.surface)
                .child(
                  Textarea.new(this.droveCandNoteInput)
                    .id(`st-dr-cnote-ta-${id}`)
                    .w_full()
                    .min_h(54)
                    .text_size(12)
                    .text_color(t.foreground),
                )
                .when(!String(this.droveCandNoteInput?.value?.() ?? "").trim(), (ph) =>
                  ph.child(
                    div()
                      .pt(3)
                      .text_size(11)
                      .text_color(t.dim)
                      .child(
                        this.tr(
                          "e.g. Costs 2x quota during 2:00-6:00 PM; avoid unless no other agent is available.",
                          "例如：下午 2:00–6:00 额度按两倍计算，应避免使用，除非没有其他 agent 可用。",
                        ),
                      ),
                  ),
                ),
            )
            .child(
              h_flex()
                .items_center()
                .justify_between()
                .gap(6)
                .child(div().text_size(10.5).text_color(t.dim).child(this.tr("Ctrl+Enter to save", "Ctrl+Enter 快速保存")))
                .child(
                  h_flex()
                    .gap(6)
                    .items_center()
                    .child(
                      h_flex()
                        .id(`st-dr-cnote-ai-${id}`)
                        .px(8)
                        .py(3)
                        .gap(4)
                        .rounded(5)
                        .border_1()
                        .border_color(t.border)
                        .bg(t.raised)
                        .items_center()
                        .text_size(11)
                        .text_color(t.foreground)
                        .tooltip(
                          this.tr(
                            "Generate or refine a concise routing note for this candidate with AI and fill it into the editor",
                            "调用 AI 为此候选生成或润色路由备注，并填入当前输入框",
                          ),
                        )
                        .when(aiBusy, (el) => el.opacity(0.6))
                        .when(!aiBusy, (el) =>
                          el
                            .cursor_pointer()
                            .hover((s) => s.bg(t.hover))
                            .on_click((_e, cx) => this.aiGenerateDroveNote("candidate", roleId, idx, cx)),
                        )
                        .when(aiGenerating, (el) =>
                          el.child(svg("mods/workspace-chrome/spinner.svg").size(11).text_color(t.accent).spin(900)),
                        )
                        .child(aiGenerating ? this.tr("Generating…", "生成中…") : this.tr("✨ AI Note", "✨ AI 备注")),
                    )
                    .when(Boolean(saved), (row) =>
                      row.child(
                        div()
                          .id(`st-dr-cnote-clr-${id}`)
                          .px(8)
                          .py(3)
                          .rounded(5)
                          .border_1()
                          .border_color(t.border)
                          .bg(t.raised)
                          .cursor_pointer()
                          .text_size(11)
                          .text_color(t.muted)
                          .hover((s) => s.bg(t.hover).text_color(t.blocked))
                          .on_click((_e, cx) => {
                            this.picking = null;
                            this.droveCandNoteSubmit = null;
                            this.handle.focus();
                            onChange(null, cx);
                          })
                          .child(this.tr("Clear", "清空")),
                      ),
                    )
                    .child(
                      div()
                        .id(`st-dr-cnote-save-${id}`)
                        .px(10)
                        .py(3)
                        .rounded(5)
                        .bg(t.accent)
                        .cursor_pointer()
                        .text_size(11)
                        .font_semibold()
                        .text_color(t.accent_foreground)
                        .on_click((_e, cx) => {
                          const val = this.droveCandNoteInput.value().trim();
                          this.picking = null;
                          this.droveCandNoteSubmit = null;
                          this.handle.focus();
                          onChange(val || null, cx);
                        })
                        .child(this.tr("Save", "保存")),
                    ),
                ),
            ),
        ),
      );
  },

  nextCandidateAgent(chain) {
    const probed = this.probedAgents().filter((a) => a.installed);
    const used = new Set((chain ?? []).map((c) => c.agent));
    const unused = probed.find((a) => !used.has(a.id));
    if (unused) return unused.id;
    const last = chain?.[chain.length - 1]?.agent;
    return probed.find((a) => a.id !== last)?.id ?? "codex";
  },

  droveUpdateRole(roleId, updater, cx) {
    const roles = JSON.parse(JSON.stringify(this.droveData?.config?.roles ?? {}));
    const current = roles[roleId];
    if (!current) return;
    updater(current, roles);
    this.saveDrovePatch({ roles }, cx);
  },

  droveRoleCard(t, roleId, role, cx) {
    const builtin = DROVE_BUILTIN_ROLES.includes(roleId);
    const chain = this.roleChain(role);
    const probed = this.probedAgents();
    const access = role.access ?? "writable";
    const accessLabel = access === "readonly"
      ? this.tr("Read-only", "只读")
      : access === "scoped_write"
        ? this.tr("Scoped", "受限写")
        : this.tr("Writable", "可写");
    const accessColor = access === "readonly" ? t.dim : t.ansi2;

    const commitChain = (nextChain, cx) => {
      this.droveUpdateRole(roleId, (r) => this.applyRoleChain(r, nextChain), cx);
    };

    const candidateRow = (target, idx) => {
      const isPrimary = idx === 0;
      const curAgentInfo = probed.find((a) => a.id === target.agent);
      const curAgentErr = this.agentProbeError(curAgentInfo);
      // Only installed agents are offered; a configured target stays visible so it can be changed.
      const agentItems = probed
        .filter((a) => a.installed || a.id === target.agent)
        .map((a) => {
        const err = this.agentProbeError(a);
        return {
          value: a.id,
          label: a.name && a.name !== a.id ? `${a.id} · ${a.name}` : a.id,
          icon: a.id,
          dot: Boolean(a.installed),
          dotColor: !a.installed ? t.dim : err ? t.blocked : t.ansi2,
          meta: !a.installed
            ? this.tr("missing", "未安装")
            : err
              ? this.tr("error", "异常")
              : a.models?.length
                ? `${a.models.length} ${this.tr("models", "模型")}`
                : "✓",
          metaColor: err ? t.blocked : t.dim,
          tooltip: err ? this.formatAgentProbeError(err) : undefined,
          active: target.agent === a.id,
        };
      });
      const models = this.probedModelsFor(target.agent);
      const modelItems = [
        { value: null, label: this.tr("Auto (agent default)", "自动（Agent 默认）"), active: !target.model },
        ...models.map((m) => ({
          value: m.id,
          label: m.label,
          active: target.model === m.id,
        })),
      ];
      if (target.model && !models.some((m) => m.id === target.model)) {
        modelItems.splice(1, 0, { value: target.model, label: target.model, meta: this.tr("custom", "自定义"), active: true });
      }
      const canUp = idx > 0;
      const canDown = idx < chain.length - 1;
      const canRemove = chain.length > 1;
      const stepBtn = (btnId, glyph, enabled, title, onClick, hoverColor = t.foreground) =>
        div()
          .id(btnId)
          .w(20)
          .h(26)
          .flex_none()
          .flex()
          .items_center()
          .justify_center()
          .rounded(5)
          .text_size(12)
          .text_color(enabled ? t.muted : t.dim)
          .opacity(enabled ? 1.0 : 0.35)
          .when(enabled, (el) =>
            el
              .cursor_pointer()
              .tooltip(title)
              .hover((s) => s.bg(t.hover).text_color(hoverColor))
              .on_click(onClick),
          )
          .child(glyph);

      const strengths = Array.isArray(target.strengths) ? target.strengths : [];
      const setStrengths = (nextStrengths, cx) => {
        const next = chain.map((c, i) => (i === idx ? { ...c, strengths: nextStrengths } : c));
        commitChain(next, cx);
      };
      const candNote = String(target.note ?? "").trim();
      const setCandNote = (nextNote, cx) => {
        const clean = String(nextNote ?? "").trim();
        const next = chain.map((c, i) => {
          if (i !== idx) return c;
          const copy = { ...c };
          if (clean) copy.note = clean;
          else delete copy.note;
          return copy;
        });
        commitChain(next, cx);
      };

      const mainRow = h_flex()
        .id(`st-dr-cand-${roleId}-${idx}`)
        .w_full()
        .gap(4)
        .items_center()
        .child(
          div()
            .w(62)
            .min_w(62)
            .max_w(62)
            .h(28)
            .flex_none()
            .px(4)
            .rounded(5)
            .bg(isPrimary ? t.raised : t.background)
            .border_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(11)
            .when(isPrimary, (el) => el.font_semibold())
            .text_color(isPrimary ? t.accent : t.dim)
            .tooltip(
              isPrimary
                ? this.tr(
                    "Default candidate when no routing note or strength matches; other candidates may still be picked first for matching tasks.",
                    "无选人备注或擅长标签命中时的默认顺位；配置擅长任务或备注后，其他候选也可能被优先派单。",
                  )
                : this.tr(
                    `Fallback priority #${idx + 1}; may still be selected first when its strengths or routing note fit the task.`,
                    `默认兜底顺位 #${idx + 1}；当其擅长任务或选人备注更匹配时，也会被优先派单。`,
                  ),
            )
            .child(isPrimary ? this.tr("#1 Default", "#1 默认") : `#${idx + 1}`),
        )
        .child(
          this.drovePicker(
            t,
            `${roleId}-c${idx}-agent`,
            target.agent,
            agentItems,
            (agent, cx) => {
              const next = chain.map((c, i) =>
                i === idx
                  ? {
                      ...c,
                      agent,
                      model: null,
                      effort: this.clampEffortFor(agent, null, c.effort),
                      ...(agent === "codex" ? {} : { fast: false }),
                      ...(agent === "cursor" || agent === "cursor-agent" ? {} : { context: null }),
                    }
                  : c,
              );
              commitChain(next, cx);
            },
            {
              width: 118,
              popupWidth: 280,
              icon: target.agent,
              dot: curAgentInfo ? Boolean(curAgentInfo.installed) : undefined,
              dotColor: !curAgentInfo ? undefined : !curAgentInfo.installed ? t.dim : curAgentErr ? t.blocked : t.ansi2,
              borderColor: curAgentErr ? t.blocked : undefined,
              tooltip: curAgentErr ? this.formatAgentProbeError(curAgentErr) : undefined,
            },
            cx,
          ),
        )
        .child(
          this.drovePicker(
            t,
            `${roleId}-c${idx}-model`,
            target.model || this.tr("Auto (default)", "自动（默认）"),
            modelItems,
            (model, cx) => {
              const next = chain.map((c, i) =>
                i === idx
                  ? { ...c, model, effort: this.clampEffortFor(c.agent, model, c.effort) }
                  : c,
              );
              commitChain(next, cx);
            },
            { flex1: true, width: 115, popupWidth: 380, allowCustom: true },
            cx,
          ),
        )
        .child(
          (() => {
            const isAgy = target.agent === "agy" || target.agent === "antigravity";
            const isCursor = target.agent === "cursor" || target.agent === "cursor-agent";
            const cursorHasEffort = isCursor && this.modelHasEmbeddedEffort(target.model);
            const disableEffort = isAgy || cursorHasEffort;
            const efforts = this.supportedEffortsFor(target.agent, target.model);
            const curEff = this.clampEffortFor(target.agent, target.model, target.effort ?? "high");
            const disabledEffortTip = isAgy
              ? this.tr("Antigravity model names already include effort", "Antigravity 模型名已自带思考强度，不可单独选择")
              : this.tr("Selected Cursor model already includes reasoning effort", "当前选中的 Cursor 模型已自带思考强度，不可单独选择");
            return h_flex()
              .id(`st-dr-eff-group-${roleId}-${idx}`)
              .w(128)
              .min_w(128)
              .max_w(128)
              .h(28)
              .flex_none()
              .p(2)
              .gap(1)
              .items_center()
              .rounded(7)
              .border_1()
              .border_color(t.border)
              .bg(t.background)
              .when(disableEffort, (el) =>
                el
                  .opacity(0.35)
                  .tooltip(disabledEffortTip),
              )
              .children(
                efforts.map((eff) => {
                  const active = !disableEffort && curEff === eff;
                  return div()
                    .id(`st-dr-eff-${roleId}-${idx}-${eff}`)
                    .flex_1()
                    .min_w(0)
                    .h(22)
                    .px(2)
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
                        .on_click((_e, cx) => {
                          const next = chain.map((c, i) => (i === idx ? { ...c, effort: eff } : c));
                          commitChain(next, cx);
                        }),
                    )
                    .child(this.effortLabel(eff));
                }),
              );
          })(),
        )
        .child(
          (() => {
            const isCursor = target.agent === "cursor" || target.agent === "cursor-agent";
            if (isCursor) {
              const rawCtxs = this.cursorContextChoicesFor(target.model);
              const curCtx = target.context ? String(target.context).trim() : null;
              const ctxItems = [
                { value: null, label: this.formatContextLabel(null, false), meta: "auto", active: !curCtx },
                { value: "max", label: this.formatContextLabel("max", false), meta: this.tr("largest", "最大"), active: curCtx?.toLowerCase() === "max" },
                ...rawCtxs.map((v) => ({
                  value: v,
                  label: this.formatContextLabel(v, false),
                  meta: v,
                  active: curCtx?.toLowerCase() === v.toLowerCase(),
                })),
              ];
              if (curCtx && curCtx.toLowerCase() !== "max" && !rawCtxs.some((v) => v.toLowerCase() === curCtx.toLowerCase())) {
                ctxItems.splice(2, 0, { value: curCtx, label: this.formatContextLabel(curCtx, false), meta: this.tr("custom", "自定义"), active: true });
              }
              return this.drovePicker(
                t,
                `${roleId}-c${idx}-ctx`,
                this.formatContextLabel(curCtx, true),
                ctxItems,
                (context, cx) => {
                  const cleanCtx = context && String(context).trim() && String(context).trim().toLowerCase() !== "auto"
                    ? String(context).trim()
                    : null;
                  const next = chain.map((c, i) => (i === idx ? { ...c, context: cleanCtx } : c));
                  commitChain(next, cx);
                },
                { width: 86, popupWidth: 230, anchor: "bottom_right", allowCustom: true },
                cx,
              );
            }
            const canFast = target.agent === "codex";
            const fastActive = canFast && Boolean(target.fast);
            return h_flex()
              .id(`st-dr-fast-${roleId}-${idx}`)
              .w(86)
              .h(28)
              .flex_none()
              .px(4)
              .rounded(7)
              .border_1()
              .border_color(fastActive ? t.accent : t.border)
              .bg(fastActive ? t.accent : t.background)
              .items_center()
              .justify_center()
              .text_size(11)
              .when(fastActive, (el) => el.font_semibold())
              .text_color(fastActive ? t.accent_foreground : (canFast ? t.muted : t.dim))
              .when(!canFast, (el) => el.opacity(0.32).tooltip(this.tr("Fast mode is only supported for Codex", "Fast 加速模式仅支持 Codex")))
              .when(canFast, (el) =>
                el
                  .cursor_pointer()
                  .when(!fastActive, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                  .tooltip(this.tr("Codex Fast mode (1.5x speed, increased usage)", "Codex Fast 加速模式（约 1.5x 速度，消耗更多额度）"))
                  .on_click((_e, cx) => {
                    const next = chain.map((c, i) => (i === idx ? { ...c, fast: !target.fast } : c));
                    commitChain(next, cx);
                  }),
              )
              .child("⚡ Fast");
          })(),
        )
        .child(
          h_flex()
            .flex_none()
            .gap(1)
            .items_center()
            .child(stepBtn(`st-dr-up-${roleId}-${idx}`, "↑", canUp, this.tr("Move up", "上移"), (_e, cx) => {
              const next = [...chain];
              [next[idx - 1], next[idx]] = [next[idx], next[idx - 1]];
              commitChain(next, cx);
            }))
            .child(stepBtn(`st-dr-dn-${roleId}-${idx}`, "↓", canDown, this.tr("Move down", "下移"), (_e, cx) => {
              const next = [...chain];
              [next[idx], next[idx + 1]] = [next[idx + 1], next[idx]];
              commitChain(next, cx);
            }))
            .child(stepBtn(`st-dr-rm-${roleId}-${idx}`, "×", canRemove, this.tr("Remove", "移除"), (_e, cx) => {
              commitChain(chain.filter((_, i) => i !== idx), cx);
            }, t.blocked)),
        );

      const strengthsRow = h_flex()
        .id(`st-dr-cand-str-${roleId}-${idx}`)
        .w_full()
        .pl(58)
        .gap(4)
        .items_center()
        .flex_wrap()
        .child(div().h(20).flex_none().flex().items_center().text_size(11).text_color(t.dim).child(this.tr("Best for:", "擅长任务：")))
        .child(this.droveStrengthPicker(t, `${roleId}-c${idx}`, roleId, idx, strengths, setStrengths, cx))
        .children(
          strengths.map((tag, si) =>
            h_flex()
              .id(`st-dr-str-chip-${roleId}-${idx}-${si}`)
              .h(20)
              .flex_none()
              .px(6)
              .gap(4)
              .rounded(4)
              .border_1()
              .border_color(t.border)
              .bg(t.raised)
              .items_center()
              .child(div().text_size(11).text_color(t.foreground).child(tag))
              .child(
                div()
                  .id(`st-dr-str-rm-${roleId}-${idx}-${si}`)
                  .cursor_pointer()
                  .text_size(11)
                  .text_color(t.dim)
                  .hover((s) => s.text_color(t.blocked))
                  .on_click((_e, cx) => setStrengths(strengths.filter((_, i) => i !== si), cx))
                  .child("×"),
              ),
          ),
        )
        .child(this.droveCandidateNotePicker(t, `${roleId}-c${idx}`, roleId, idx, candNote, setCandNote, cx));

      return v_flex()
        .id(`st-dr-cand-wrap-${roleId}-${idx}`)
        .w_full()
        .p(8)
        .gap(6)
        .rounded(8)
        .border_1()
        .border_color(t.border)
        .bg(t.background)
        .child(mainRow)
        .child(strengthsRow);
    };

    return v_flex()
      .id(`st-dr-role-${roleId}`)
      .rounded(10)
      .border_1()
      .border_color(t.border)
      .bg(t.surface)
      .overflow_hidden()
      .child(
        v_flex()
          .px(14)
          .py(10)
          .gap(4)
          .border_b(1)
          .border_color(t.border)
          .bg(t.background)
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(8)
              .child(
                h_flex()
                  .gap(7)
                  .items_center()
                  .min_w(0)
                  .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(this.roleDisplayTitle(roleId, role)))
                  .child(div().px(6).py(1).rounded(4).bg(t.raised).font_family(DEFAULT_FONT).text_size(11).text_color(t.dim).child(roleId))
                  .child(div().px(6).py(1).rounded(4).bg(t.raised).text_size(11).text_color(accessColor).child(accessLabel)),
              )
              .child(
                h_flex()
                  .flex_none()
                  .gap(8)
                  .items_center()
                  .child(div().text_size(11.5).text_color(t.dim).child(this.tr(`${chain.length} candidate(s)`, `${chain.length} 个候选`)))
                  .when(!builtin, (el) =>
                    el.child(
                      div()
                        .id(`st-dr-del-${roleId}`)
                        .flex_none()
                        .px(7)
                        .py(2)
                        .rounded(5)
                        .cursor_pointer()
                        .text_size(11.5)
                        .text_color(t.dim)
                        .hover((s) => s.bg(t.hover).text_color(t.blocked))
                        .on_click((_e, cx) => {
                          this.droveUpdateRole(roleId, (_cur, all) => { delete all[roleId]; }, cx);
                        })
                        .child(this.tr("Remove", "删除")),
                    ),
                  ),
              ),
          )
          .when(Boolean(role.summary), (el) => {
            const summaryText = this.tr(DROVE_DEFAULT_ROLE_SUMMARIES_EN[role.summary] ?? role.summary, role.summary);
            return el.child(div().text_size(11.5).text_color(t.dim).child(summaryText));
          }),
      )
      .child(
        v_flex()
          .p(10)
          .gap(8)
          .children(chain.map((target, idx) => candidateRow(target, idx))),
      )
      .child(
        h_flex()
          .px(12)
          .py(6)
          .border_t(1)
          .border_color(t.border)
          .bg(t.background)
          .items_center()
          .child(
            div()
              .id(`st-dr-fb-add-${roleId}`)
              .cursor_pointer()
              .px(7)
              .py(2)
              .rounded(5)
              .text_size(11.5)
              .text_color(t.muted)
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, cx) =>
                commitChain(
                  [...chain, { agent: this.nextCandidateAgent(chain), model: null, effort: chain[0]?.effort ?? "high", strengths: [] }],
                  cx,
                ),
              )
              .child(this.tr("+ Add candidate agent", "+ 添加候选 Agent")),
          ),
      );
  },

  droveCardRow(t, title, desc, control, first = false) {
    return h_flex()
      .w_full()
      .px(14)
      .py(11)
      .gap(16)
      .items_center()
      .justify_between()
      .when(!first, (el) => el.border_t(1).border_color(t.border))
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(2)
          .child(div().text_size(13).text_color(t.foreground).child(title))
          .when(Boolean(desc), (el) =>
            el.child(div().text_size(11.5).line_height("16px").text_color(t.dim).child(desc)),
          ),
      )
      .child(div().flex_none().child(control));
  },


  renderDrovePolicyAndMagpieCards(t, cx, {
    data, cfg, aiStatus, sharedAi, aiOn, currentAiModel, aiModels,
    verifyDigest, handoverCompact, autoTitle, taskEnrich,
    conflictLabel, conflictOptions, questionLabel, questionOptions, loopLabel, loopOptions,
    magpieOn, magpieQuotas,
  }) {
    return [
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("AI Assistant (Local Core)", "智能辅助模型（本机独立）")))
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
                  (sharedAi.configured || aiStatus.configured)
                    ? this.tr(
                        `Ready · ${currentAiModel || aiModels[0] || "Auto"}`,
                        `已就绪 · ${currentAiModel || aiModels[0] || "自动模型"}`,
                      )
                    : this.tr("AI Assistant not configured", "尚未配置本机 AI 助手"),
                  (sharedAi.configured || aiStatus.configured)
                    ? this.tr(
                        `Local to this machine & Drove (${sharedAi.baseUrl || cfg.ai?.baseUrl || aiStatus.baseUrl || "local"}). Independent from SSH remote machines; edit endpoint, API key, cache & core switches in Settings → AI.`,
                        `仅用于本机及本机 Drove（${sharedAi.baseUrl || cfg.ai?.baseUrl || aiStatus.baseUrl || "本地"}），与 SSH 远程主机相互独立。前往「设置 → AI 助手」管理接口地址、Key 与缓存统计。`,
                      )
                    : this.tr(
                        "Configure an OpenAI-compatible helper in Settings → AI for this machine (independent from SSH remote machines) to enable Drove orchestration, conflict/loop checks, and PTY state arbitration.",
                        "在「设置 → AI 助手」中为本机配置轻量 OpenAI 兼容模型（与 SSH 远程主机相互独立），同时启用 Drove 编排辅助、死循环/冲突分析与终端状态仲裁。",
                      ),
                  h_flex()
                    .gap(8)
                    .items_center()
                    .child(
                      this.toggle(t, "st-dr-ai-on", aiOn, (_e, cx) => this.saveAiPatch({ enabled: !aiOn }, cx)),
                    )
                    .child(
                      this.button(t, "st-dr-open-ai", this.tr("Open AI Settings →", "前往 AI 设置 →"), (_e, cx) => {
                        this.section = "ai";
                        this.picking = null;
                        cx.spawn(async (cx) => {
                          await this.loadAi();
                          cx.notify();
                        });
                        cx.notify();
                      }),
                    ),
                  true,
                ),
              ),
          ),
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Control-Plane AI Policies", "控制面 AI 策略开关")))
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
                  this.tr("Verify Digest", "Verify 失败摘要"),
                  this.tr("Summarize root failure causes when verification commands fail.", "验证命令失败时自动提炼根因摘要。"),
                  this.toggle(t, "st-dr-pol-verify", verifyDigest, (_e, cx) => this.saveDrovePatch({ ai: { verifyDigest: !verifyDigest } }, cx)),
                  true,
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Handover Compact", "交接上下文压缩"),
                  this.tr("Compact context summaries when handing work across tasks or retries.", "跨任务交接或重试时自动压缩上下文摘要。"),
                  this.toggle(t, "st-dr-pol-handover", handoverCompact, (_e, cx) => this.saveDrovePatch({ ai: { handoverCompact: !handoverCompact } }, cx)),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Auto Title", "Run 自动命名"),
                  this.tr("Automatically generate a concise title for newly created runs.", "为新建的 Drove Run 自动生成简短标题。"),
                  this.toggle(t, "st-dr-pol-title", autoTitle, (_e, cx) => this.saveDrovePatch({ ai: { autoTitle: !autoTitle } }, cx)),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Task Enrich", "任务语义补全"),
                  this.tr("Enrich task specifications and metadata with semantic hints.", "自动补全任务描述与语义标签信息。"),
                  this.toggle(t, "st-dr-pol-enrich", taskEnrich, (_e, cx) => this.saveDrovePatch({ ai: { taskEnrich: !taskEnrich } }, cx)),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Conflict Policy", "写冲突策略"),
                  this.tr("How to handle concurrent file edits across tasks in the same workspace.", "多任务并发修改同一工作区文件时的冲突处理方式。"),
                  this.drovePicker(
                    t,
                    "pol-conflict",
                    conflictLabel,
                    conflictOptions,
                    (val, cx) => this.saveDrovePatch({ ai: { conflictPolicy: val } }, cx),
                    { width: 240, popupWidth: 280, anchor: "bottom_right" },
                    cx,
                  ),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Question Triage", "提问分诊模式"),
                  this.tr("Draft answers for worker questions or auto-reply at high confidence.", "Worker 提问时自动生成草稿或高置信自动回复。"),
                  this.drovePicker(
                    t,
                    "pol-question",
                    questionLabel,
                    questionOptions,
                    (val, cx) => this.saveDrovePatch({ ai: { questionMode: val } }, cx),
                    { width: 240, popupWidth: 280, anchor: "bottom_right" },
                    cx,
                  ),
                ),
              )
              .child(
                this.droveCardRow(
                  t,
                  this.tr("Loop Detect", "死循环检测"),
                  this.tr("Detect repetitive stalling behavior and optionally steer once.", "检测重复空转死循环并决定告警或自动纠偏一次。"),
                  this.drovePicker(
                    t,
                    "pol-loop",
                    loopLabel,
                    loopOptions,
                    (val, cx) => this.saveDrovePatch({ ai: { loopDetect: val } }, cx),
                    { width: 240, popupWidth: 280, anchor: "bottom_right" },
                    cx,
                  ),
                ),
              ),
          ),
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Magpie Quota (Optional)", "Magpie 额度（可选）")))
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
                  this.tr("Enable Magpie quota integration", "启用 Magpie 额度联动"),
                  this.tr("Off by default. Shows live quota cards in Settings/Web and skips exhausted primary agents.", "默认关闭。开启后将在设置与网页端展示实时额度，并在主 Agent 额度耗尽时自动回退。"),
                  this.toggle(t, "st-dr-magpie-on", magpieOn, (_e, cx) => this.saveDrovePatch({ magpie: { enabled: !magpieOn } }, cx)),
                  true,
                ),
              )
              .when(magpieOn, (el) =>
                el.child(
                  v_flex()
                    .px(14)
                    .py(12)
                    .gap(10)
                    .border_t(1)
                    .border_color(t.border)
                    .child(
                      v_flex()
                        .gap(4)
                        .child(div().text_size(12).text_color(t.dim).child(this.tr(`Gateway URL (blank = ${data?.magpieGatewayResolved ?? "http://127.0.0.1:3425"})`, `网关地址（留空则自动探测 ${data?.magpieGatewayResolved ?? "http://127.0.0.1:3425"}）`)))
                        .child(
                          h_flex()
                            .gap(8)
                            .items_center()
                            .child(div().flex_1().px(8).py(2).rounded(7).border_1().border_color(t.border).bg(t.background).child(Input.new(this.droveMagpieUrlInput).h(26).text_size(12.5).text_color(t.foreground)))
                            .child(this.button(t, "st-dr-mag-save", this.tr("Save URL", "保存地址"), (_e, cx) => {
                              this.saveDrovePatch({ magpie: { enabled: true, gatewayUrl: this.droveMagpieUrlInput.value().trim() } }, cx);
                            }))
                            .child(this.button(t, "st-dr-mag-test", this.droveMagpieTesting ? this.tr("Testing…", "测试中…") : this.tr("Test", "测试连接"), (_e, cx) => this.testDroveMagpie(cx)))
                            .child(this.button(t, "st-dr-mag-refresh", this.droveLoading ? this.tr("Refreshing…", "刷新中…") : this.tr("Refresh Quotas", "刷新额度"), (_e, cx) => {
                              cx.spawn(async (cx) => { await this.loadDrove(); cx.notify(); });
                            })),
                        ),
                    )
                    .when(Boolean(this.droveMagpieResult), (r) => {
                      const mr = this.droveMagpieResult;
                      const prov = (mr.providers ?? []).slice(0, 6).join(", ");
                      return r.child(
                        div()
                          .text_size(12)
                          .text_color(mr.ok ? t.ansi2 : t.blocked)
                          .child(
                            mr.ok
                              ? `✓ ${mr.cardsCount ?? 0} ${this.tr("quota card(s)", "张额度卡片")}${prov ? ` (${prov})` : ""}`
                              : `✗ ${mr.error ?? "Unavailable"}`,
                          ),
                      );
                    })
                    .when(Boolean(data?.magpieError), (r) =>
                      r.child(div().text_size(12).text_color(t.blocked).child(`✗ ${data.magpieError}`)),
                    )
                    .when(magpieQuotas.length > 0, (r) =>
                      r.child(
                        v_flex()
                          .gap(6)
                          .children(
                            magpieQuotas.slice(0, 8).map((card, idx) => {
                              const wins = (card.windows ?? []).filter((w) => !w.text).slice(0, 3);
                              return h_flex()
                                .id(`st-dr-mq-${idx}`)
                                .px(10)
                                .py(7)
                                .rounded(7)
                                .border_1()
                                .border_color(t.border)
                                .bg(t.background)
                                .items_center()
                                .justify_between()
                                .gap(10)
                                .child(
                                  h_flex()
                                    .gap(6)
                                    .items_center()
                                    .min_w(0)
                                    .child(div().text_size(12.5).font_semibold().text_color(t.foreground).child(card.name || card.provider))
                                    .when(Boolean(card.plan), (el) => el.child(div().px(5).py(1).rounded(4).bg(t.raised).text_size(10.5).text_color(t.dim).child(card.plan)))
                                    .when(Boolean(card.balance), (el) => el.child(div().text_size(11.5).text_color(t.muted).child(card.balance))),
                                )
                                .child(
                                  h_flex()
                                    .gap(8)
                                    .items_center()
                                    .children(
                                      wins.map((w) => {
                                        const pct = w.unlimited ? "∞" : `${Math.round(Math.max(0, Math.min(100, w.remaining ?? 0)))}%`;
                                        const color = w.unlimited ? t.ansi2 : (w.remaining ?? 0) <= 0 ? t.blocked : (w.remaining ?? 0) <= 20 ? t.working : t.ansi2;
                                        return div().text_size(11.5).text_color(color).child(`${w.name}: ${pct}`);
                                      }),
                                    ),
                                );
                            }),
                          ),
                      ),
                    ),
                ),
              ),
          ),
    ];
  },
};
