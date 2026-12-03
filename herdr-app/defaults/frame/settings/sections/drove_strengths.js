import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input, Popup } from "gpui-base";
import { shared, setShared } from "herdr";
import { DROVE_EFFORTS, DROVE_ROLE_STRENGTH_PRESETS } from "../catalog.js";

export const droveStrengthsMethods = {
  drovePicker(t, id, label, items, onSelect, opts = 156, cx) {
    const o = typeof opts === "number" ? { width: opts } : (opts ?? {});
    const width = o.width ?? 156;
    const popupWidth = o.popupWidth ?? Math.max(width + 110, 320);
    const anchor = o.anchor ?? "bottom_left";
    const flex1 = Boolean(o.flex1);
    const allowCustom = Boolean(o.allowCustom);
    const key = `drove:${id}`;
    const open = this.picking === key;
    const trigger = h_flex()
      .id(`st-drp-${id}`)
      .when(flex1, (el) => el.flex_1().min_w(0))
      .when(!flex1, (el) => el.w_full().min_w(0))
      .h(28)
      .px(9)
      .rounded(7)
      .border_1()
      .border_color(open ? t.accent : (o.borderColor ?? t.border))
      .bg(t.raised)
      .cursor_pointer()
      .items_center()
      .justify_between()
      .gap(6)
      .when(Boolean(o.tooltip), (el) => el.tooltip(o.tooltip))
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => {
        this.picking = open ? null : key;
        if (this.picking && allowCustom) {
          this.droveModelFilter = "";
          this.droveModelInput.set_value("");
          this.droveModelSubmit = onSelect;
          this.droveModelInput.focus();
        } else {
          this.droveModelSubmit = null;
          this.handle.focus();
        }
        cx.notify();
      })
      .child(
        h_flex()
          .flex_1()
          .min_w(0)
          .gap(6)
          .items_center()
          .when(Boolean(o.icon), (el) => el.child(this.agentIconEl(t, o.icon, 13)))
          .when(o.dot !== undefined || o.dotColor !== undefined, (el) =>
            el.child(div().w(5).h(5).rounded(3).flex_none().bg(o.dotColor ?? (o.dot ? t.ansi2 : t.dim))),
          )
          .child(div().flex_1().min_w(0).truncate().text_size(12.5).text_color(t.foreground).child(label)),
      )
      .child(div().flex_none().text_size(10).text_color(t.dim).child("▾"));

    const rawQ = allowCustom ? (this.droveModelFilter ?? "") : "";
    const qTrim = rawQ.trim();
    const qLower = qTrim.toLowerCase();
    const filtered = qLower
      ? items.filter((it) => String(it.label ?? "").toLowerCase().includes(qLower) || String(it.value ?? "").toLowerCase().includes(qLower))
      : items;
    const hasExact = qTrim && items.some((it) => String(it.value ?? "") === qTrim);
    const listItems = qTrim && !hasExact
      ? [{ value: qTrim, label: this.tr(`Use "${qTrim}"`, `使用「${qTrim}」`), meta: this.tr("custom", "自定义"), active: false }, ...filtered]
      : filtered;
    const rowH = 30;
    const listH = listItems.length === 0 ? 44 : Math.min(listItems.length * rowH + 8, 280);

    return Popup.new(`st-drpp-${id}`, trigger)
      .anchor(anchor)
      .flex()
      .when(flex1, (el) => el.flex_1().min_w(width))
      .when(!flex1, (el) => el.w(width).min_w(width).max_w(width).flex_none())
      .when(open, (el) =>
        el.content(
          v_flex()
            .w(popupWidth)
            .rounded(8)
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .on_mouse_down_out((_e, cx) => {
              this.picking = null;
              this.droveModelSubmit = null;
              this.handle.focus();
              cx.notify();
            })
            .on_scroll_wheel((_e, cx) => cx.stop_propagation())
            .when(allowCustom, (box) =>
              box.child(
                div()
                  .px(10)
                  .py(7)
                  .border_b(1)
                  .border_color(t.border)
                  .text_size(12.5)
                  .child(Input.new(this.droveModelInput).h(24).text_color(t.foreground)),
              ),
            )
            .child(
              div()
                .id(`st-drpm-${id}`)
                .h(listH)
                .p(4)
                .overflow_y_scrollbar()
                .when(listItems.length === 0, (list) =>
                  list.child(div().px(10).py(8).text_size(12).text_color(t.dim).child(this.tr("No matching options", "没有匹配项"))),
                )
                .children(
                  listItems.map((it, idx) =>
                    h_flex()
                      .id(`st-drpi-${id}-${idx}`)
                      .w_full()
                      .h(rowH)
                      .flex_none()
                      .px(9)
                      .gap(7)
                      .rounded(6)
                      .items_center()
                      .cursor_pointer()
                      .bg(it.active ? t.raised : "#00000000")
                      .hover((s) => s.bg(t.hover))
                      .on_click((_e, cx) => {
                        this.picking = null;
                        this.droveModelSubmit = null;
                        this.handle.focus();
                        onSelect(it.value, cx);
                      })
                      .when(Boolean(it.tooltip), (row) => row.tooltip(it.tooltip))
                      .when(Boolean(it.icon), (row) => row.child(this.agentIconEl(t, it.icon, 13)))
                      .when(it.dot !== undefined || it.dotColor !== undefined, (row) =>
                        row.child(div().w(6).h(6).rounded(3).flex_none().bg(it.dotColor ?? (it.dot ? t.ansi2 : t.dim))),
                      )
                      .child(div().flex_1().min_w(0).truncate().text_size(12.5).text_color(it.active ? t.foreground : t.muted).child(it.label))
                      .when(Boolean(it.meta), (row) => row.child(div().flex_none().text_size(11).text_color(it.metaColor ?? t.dim).child(it.meta))),
                  ),
                ),
            ),
        ),
      );
  },

  modelHasEmbeddedEffort(modelId) {
    const raw = String(modelId ?? "").trim();
    const lower = raw.toLowerCase();
    if (!lower || lower === "auto" || lower === "default" || lower === "default[]") return false;
    let slug = lower;
    const bracketStart = lower.indexOf("[");
    if (bracketStart >= 0 && lower.endsWith("]")) {
      const inner = lower.slice(bracketStart + 1, -1);
      for (const entry of inner.split(",")) {
        const eq = entry.indexOf("=");
        if (eq < 0) continue;
        const k = entry.slice(0, eq).trim();
        const v = entry.slice(eq + 1).trim();
        if (["effort", "reasoning_effort", "reasoning", "thought", "thought_level", "thinking"].includes(k) && v && v !== "auto" && v !== "default") {
          return true;
        }
      }
      slug = lower.slice(0, bracketStart).trim();
    }
    if (slug.endsWith("-fast")) slug = slug.slice(0, -5);
    if (/\(\s*(none|minimal|low|medium|med|high|xhigh|extra[-_ ]?high|max|thinking)\s*\)$/.test(slug)) {
      return true;
    }
    return ["-none", "-minimal", "-low", "-medium", "-med", "-high", "-xhigh", "-extra-high", "-max", "-thinking"].some((s) =>
      slug.endsWith(s),
    );
  },

  normalizeCursorBaseModel(modelId) {
    let base = String(modelId ?? "").trim();
    if (!base) return "";
    const bracketStart = base.indexOf("[");
    if (bracketStart >= 0 && base.endsWith("]")) {
      base = base.slice(0, bracketStart).trim();
    }
    if (base.toLowerCase().startsWith("cursor-")) base = base.slice(7);
    if (base.toLowerCase().endsWith("-fast")) base = base.slice(0, -5);
    if (base.toLowerCase().endsWith("-thinking")) base = base.slice(0, -9);
    for (const suffix of ["-extra-high", "-xhigh", "-minimal", "-medium", "-none", "-high", "-low", "-med", "-max"]) {
      if (base.toLowerCase().endsWith(suffix)) {
        base = base.slice(0, -suffix.length);
        break;
      }
    }
    if (base.toLowerCase().endsWith("-thinking")) base = base.slice(0, -9);
    return base;
  },

  cursorContextChoicesFor(modelId) {
    const probedCursor = this.probedAgents().find((a) => a.id === "cursor" || a.id === "cursor-agent");
    const map = probedCursor?.modelContexts ?? {};
    const m = String(modelId ?? "").trim();
    const base = this.normalizeCursorBaseModel(m);
    const rawKey = m && Array.isArray(map[m]) ? map[m] : (base && Array.isArray(map[base]) ? map[base] : null);
    let raw = rawKey && rawKey.length > 0 ? rawKey : null;
    if (!raw) {
      const lower = (base || m).toLowerCase();
      if (lower.startsWith("grok-4.7")) raw = ["256k", "500k"];
      else if (lower.startsWith("claude-opus-5") || lower.startsWith("claude-sonnet-5") || lower.startsWith("claude-fable-5") || lower.startsWith("muse-")) {
        raw = ["300k", "1m"];
      } else if (lower.startsWith("gpt-5.")) raw = ["272k", "1m"];
      else if (lower.startsWith("claude-sonnet-4") || lower.startsWith("claude-opus-4-6")) raw = ["200k", "1m"];
      else raw = ["200k", "256k", "272k", "300k", "500k", "1m"];
    }
    const seen = new Set();
    const out = [];
    for (const v of raw) {
      const s = String(v ?? "").trim();
      if (!s || seen.has(s.toLowerCase())) continue;
      seen.add(s.toLowerCase());
      out.push(s);
    }
    return out;
  },

  formatContextLabel(ctx, compact = false) {
    const raw = String(ctx ?? "").trim();
    if (!raw || raw.toLowerCase() === "auto") {
      return compact ? this.tr("Ctx Auto", "Ctx 默认") : this.tr("Auto (default)", "默认（随模型）");
    }
    if (raw.toLowerCase() === "max") {
      return compact ? "Ctx Max" : this.tr("Max (500K / 1M)", "最大上下文 (500K / 1M)");
    }
    const pretty = raw.toUpperCase();
    return compact ? `Ctx ${pretty}` : pretty;
  },

  normalizeStrengthList(items) {
    const out = [];
    const seen = new Set();
    const list = Array.isArray(items) ? items : [items];
    for (const raw of list) {
      for (const part of String(raw ?? "").split(/[,，、;；]+/)) {
        const clean = part.trim().slice(0, 64).trim();
        if (!clean) continue;
        const key = clean.toLowerCase();
        if (!seen.has(key)) {
          seen.add(key);
          out.push(clean);
          if (out.length >= 12) return out;
        }
      }
    }
    return out;
  },

  normalizeEffortValues(rawList) {
    const set = new Set();
    for (const raw of rawList ?? []) {
      const s = String(raw ?? "").trim().toLowerCase();
      if (s === "low" || s === "minimal") set.add("low");
      else if (s === "medium" || s === "med") set.add("medium");
      else if (s === "high") set.add("high");
      else if (s === "xhigh" || s === "extra-high" || s === "extra_high" || s === "max" || s === "ultra") set.add("xhigh");
    }
    return DROVE_EFFORTS.filter((e) => set.has(e));
  },

  supportedEffortsFor(agentId, modelId, probedList = null) {
    const three = ["low", "medium", "high"];
    const four = ["low", "medium", "high", "xhigh"];
    const agents = Array.isArray(probedList) ? probedList : this.probedAgents();
    const canon = this.canonicalFixAgentId(agentId);
    const probed = agents.find((a) => a?.id === agentId || this.canonicalFixAgentId(a?.id) === canon);
    const rawModel = String(modelId ?? "").trim();
    const base = this.normalizeCursorBaseModel(rawModel).toLowerCase();

    // 1. Live probed per-model efforts (e.g. Cursor configOptions / Agy variants).
    const meMap = probed?.modelEfforts ?? {};
    for (const [k, vals] of Object.entries(meMap)) {
      if (k.toLowerCase() === rawModel.toLowerCase() || (base && k.toLowerCase() === base)) {
        const norm = this.normalizeEffortValues(vals);
        if (norm.length > 0) return norm;
      }
    }

    // 2. Model-family reasoning effort capability (3 levels vs 4 levels).
    if (rawModel) {
      let slug = (base || rawModel).toLowerCase();
      const slashIdx = slug.lastIndexOf("/");
      if (slashIdx >= 0) slug = slug.slice(slashIdx + 1);
      const colonIdx = slug.lastIndexOf(":");
      if (colonIdx >= 0) slug = slug.slice(colonIdx + 1);
      if (slug && slug !== "default" && slug !== "auto") {
        const supportsXhigh =
          slug === "opus" ||
          slug === "fable" ||
          slug.includes("opus") ||
          slug.includes("fable") ||
          slug.startsWith("claude-sonnet-5") ||
          slug.startsWith("gpt-6") ||
          /^gpt-5\.[2-9]/.test(slug) ||
          slug.startsWith("o3") ||
          slug.startsWith("o4") ||
          slug.startsWith("grok-4.7") ||
          slug.startsWith("grok-4.8") ||
          slug.startsWith("grok-5") ||
          slug.includes("gemini-4-neon");
        if (supportsXhigh) return four;

        const threeOnly =
          slug === "sonnet" ||
          slug === "haiku" ||
          slug.includes("haiku") ||
          slug.includes("sonnet") ||
          slug.includes("flash") ||
          slug.includes("lite") ||
          slug.includes("mini") ||
          slug.includes("nano") ||
          slug.includes("turbo") ||
          slug.includes("composer") ||
          slug.includes("gemini-2.5") ||
          slug.includes("gemini-3") ||
          slug.includes("gemini-4-carbon") ||
          slug.includes("gemini-4-argon") ||
          slug.includes("grok-4.6") ||
          slug.startsWith("gpt-4") ||
          slug.startsWith("gpt-5.0") ||
          slug.startsWith("gpt-5.1") ||
          slug.includes("glm-") ||
          slug.includes("kimi") ||
          slug.includes("qwen") ||
          slug.includes("deepseek") ||
          slug.includes("doubao");
        if (threeOnly) return three;
      }
    }

    // 3. Probed agent-level efforts fallback.
    const agentNorm = this.normalizeEffortValues(probed?.efforts ?? []);
    if (agentNorm.length > 0) return agentNorm;
    return ["claude", "codex", "cursor", "cursor-agent", "grok", "hermes", "agy", "antigravity"].includes(String(agentId ?? "").toLowerCase())
      ? four
      : three;
  },

  clampEffortFor(agentId, modelId, effort, probedList = null) {
    const allowed = this.supportedEffortsFor(agentId, modelId, probedList);
    const cur = effort ?? "high";
    if (allowed.includes(cur)) return cur;
    if (cur === "xhigh" && allowed.includes("high")) return "high";
    return allowed[allowed.length - 1] ?? "high";
  },

  customStrengthsMap() {
    const raw = typeof shared === "function" ? shared("drove.custom_strengths") : null;
    return raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {};
  },

  hiddenStrengthsMap() {
    const raw = typeof shared === "function" ? shared("drove.hidden_strengths") : null;
    return raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {};
  },

  roleStrengthCatalog(roleId) {
    const pairs = DROVE_ROLE_STRENGTH_PRESETS[roleId] ?? DROVE_ROLE_STRENGTH_PRESETS.default;
    const builtins = pairs.map(([en, zh]) => this.tr(en, zh));
    const hidden = new Set((this.hiddenStrengthsMap()[roleId] ?? []).map((s) => String(s).toLowerCase()));
    const customs = Array.isArray(this.customStrengthsMap()[roleId]) ? this.customStrengthsMap()[roleId] : [];
    const seen = new Set();
    const items = [];
    for (const label of builtins) {
      if (hidden.has(label.toLowerCase())) continue;
      seen.add(label.toLowerCase());
      items.push({ label, custom: false });
    }
    for (const raw of customs) {
      const clean = String(raw ?? "").trim();
      if (!clean || seen.has(clean.toLowerCase())) continue;
      seen.add(clean.toLowerCase());
      items.push({ label: clean, custom: true });
    }
    return { items, hasHidden: hidden.size > 0 };
  },

  addStrengthToCatalog(roleId, raw) {
    if (typeof setShared !== "function") return;
    const pairs = DROVE_ROLE_STRENGTH_PRESETS[roleId] ?? DROVE_ROLE_STRENGTH_PRESETS.default;
    const builtinSet = new Set(pairs.map(([en, zh]) => this.tr(en, zh).toLowerCase()));
    const added = this.normalizeStrengthList(raw);
    if (added.length === 0) return;

    const hiddenMap = { ...this.hiddenStrengthsMap() };
    const prevHidden = Array.isArray(hiddenMap[roleId]) ? hiddenMap[roleId] : [];
    const nextHidden = prevHidden.filter((h) => !added.some((a) => a.toLowerCase() === String(h).toLowerCase()));
    if (nextHidden.length !== prevHidden.length) {
      hiddenMap[roleId] = nextHidden;
      setShared("drove.hidden_strengths", hiddenMap);
    }

    const customMap = { ...this.customStrengthsMap() };
    const prevCustom = Array.isArray(customMap[roleId]) ? [...customMap[roleId]] : [];
    let changed = false;
    for (const item of added) {
      const low = item.toLowerCase();
      if (builtinSet.has(low)) continue;
      if (!prevCustom.some((c) => String(c).toLowerCase() === low)) {
        prevCustom.push(item);
        changed = true;
      }
    }
    if (changed) {
      customMap[roleId] = prevCustom;
      setShared("drove.custom_strengths", customMap);
    }
  },

  removeStrengthFromCatalog(roleId, label) {
    if (typeof setShared !== "function") return;
    const low = String(label ?? "").toLowerCase();
    const customMap = { ...this.customStrengthsMap() };
    const prevCustom = Array.isArray(customMap[roleId]) ? customMap[roleId] : [];
    const nextCustom = prevCustom.filter((c) => String(c).toLowerCase() !== low);
    if (nextCustom.length !== prevCustom.length) {
      customMap[roleId] = nextCustom;
      setShared("drove.custom_strengths", customMap);
      return;
    }
    const hiddenMap = { ...this.hiddenStrengthsMap() };
    const prevHidden = Array.isArray(hiddenMap[roleId]) ? [...hiddenMap[roleId]] : [];
    if (!prevHidden.some((h) => String(h).toLowerCase() === low)) {
      prevHidden.push(label);
      hiddenMap[roleId] = prevHidden;
      setShared("drove.hidden_strengths", hiddenMap);
    }
  },

  resetStrengthCatalog(roleId) {
    if (typeof setShared !== "function") return;
    const hiddenMap = { ...this.hiddenStrengthsMap() };
    delete hiddenMap[roleId];
    setShared("drove.hidden_strengths", hiddenMap);
  },

  roleStrengthPresets(roleId) {
    return this.roleStrengthCatalog(roleId).items.map((it) => it.label);
  },

  roleChain(role) {
    const raw = [];
    if (role?.primary?.agent) raw.push(role.primary);
    for (const fb of role?.fallbacks ?? []) {
      if (fb?.agent) raw.push(fb);
    }
    if (raw.length === 0) {
      raw.push({ agent: "claude", model: null, effort: "high", strengths: [] });
    }
    return raw.map((item) => ({
      agent: String(item.agent).trim(),
      model: item.model ? String(item.model) : null,
      effort: item.effort ?? "high",
      ...(item.fast ? { fast: true } : {}),
      ...(item.context ? { context: String(item.context).trim() } : {}),
      strengths: this.normalizeStrengthList(item.strengths ?? []),
      ...(item.note && String(item.note).trim() ? { note: String(item.note).trim() } : {}),
    }));
  },

  applyRoleChain(role, chain) {
    const clean = (chain ?? [])
      .filter((item) => item && String(item.agent ?? "").trim())
      .map((item) => {
        const strengths = this.normalizeStrengthList(item.strengths ?? []);
        const note = String(item.note ?? "").trim();
        return {
          agent: String(item.agent).trim(),
          model: item.model ? String(item.model) : null,
          effort: item.effort ?? "high",
          ...(item.fast ? { fast: true } : {}),
          ...(item.context ? { context: String(item.context).trim() } : {}),
          ...(strengths.length > 0 ? { strengths } : {}),
          ...(note ? { note } : {}),
        };
      });
    if (clean.length === 0) return;
    role.primary = clean[0];
    role.fallbacks = clean.slice(1);
  },

  droveStrengthPicker(t, id, roleId, idx, currentStrengths, onChange, cx) {
    const key = `drove-str:${id}`;
    const open = this.picking === key;
    const aiGenerating = this.droveStrengthAiTarget === `candidate:${roleId}:${idx}`;
    const aiBusy = Boolean(this.droveStrengthAiTarget || this.droveNoteAiTarget || this.droveAiConfiguring);
    const { items: catalogItems, hasHidden } = this.roleStrengthCatalog(roleId);
    const hasTag = (tag) => currentStrengths.some((s) => s.toLowerCase() === tag.toLowerCase());
    const toggleTag = (tag, cx) => {
      if (hasTag(tag)) {
        onChange(currentStrengths.filter((s) => s.toLowerCase() !== tag.toLowerCase()), cx);
      } else {
        onChange(this.normalizeStrengthList([...currentStrengths, tag]), cx);
      }
    };
    const addRaw = (raw, cx) => {
      this.addStrengthToCatalog(roleId, raw);
      const next = this.normalizeStrengthList([...currentStrengths, raw]);
      onChange(next, cx);
    };
    if (open) {
      this.droveStrengthSubmit = addRaw;
    }

    const rawQ = open ? (this.droveStrengthFilter ?? "") : "";
    const qTrim = rawQ.trim();
    const qLower = qTrim.toLowerCase();
    const filteredCatalog = qLower
      ? catalogItems.filter((it) => it.label.toLowerCase().includes(qLower))
      : catalogItems;

    const trigger = h_flex()
      .id(`st-dr-str-add-${id}`)
      .h(20)
      .flex_none()
      .px(6)
      .rounded(4)
      .border_1()
      .border_color(open ? t.accent : t.border)
      .bg(open ? t.raised : t.background)
      .items_center()
      .cursor_pointer()
      .text_size(11)
      .text_color(open ? t.accent : t.muted)
      .hover((s) => s.bg(t.hover).text_color(t.foreground))
      .tooltip(this.tr("Add or remove work types this agent+model excels at", "手动添加或移除此 Agent+模型 擅长的工作类型（编排器会据此选人）"))
      .on_click((_e, cx) => {
        this.picking = open ? null : key;
        if (this.picking) {
          this.droveStrengthFilter = "";
          this.droveStrengthInput.set_value("");
          this.droveStrengthSubmit = addRaw;
          this.droveStrengthInput.focus();
        } else {
          this.droveStrengthSubmit = null;
          this.handle.focus();
        }
        cx.notify();
      })
      .child(this.tr("+ Manage", "+ 添加 / 管理"));

    return Popup.new(`st-dr-strpp-${id}`, trigger)
      .anchor("top_left")
      .flex()
      .flex_none()
      .when(open, (el) =>
        el.content(
          v_flex()
            .id(`st-dr-str-menu-${id}`)
            .w(360)
            .rounded(8)
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .on_mouse_down_out((_e, cx) => {
              this.picking = null;
              this.droveStrengthSubmit = null;
              this.handle.focus();
              cx.notify();
            })
            .on_scroll_wheel((_e, cx) => cx.stop_propagation())
            .child(
              h_flex()
                .w_full()
                .px(8)
                .py(7)
                .gap(8)
                .items_center()
                .justify_between()
                .border_b(1)
                .border_color(t.border)
                .child(
                  div()
                    .text_size(11.5)
                    .font_semibold()
                    .text_color(t.foreground)
                    .child(this.tr("Candidate Strengths", "擅长任务管理")),
                )
                .child(
                  h_flex()
                    .id(`st-dr-str-ai-${id}`)
                    .flex_none()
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
                        "Use AI to automatically configure task strengths for this Agent + Model (optionally type hints below first)",
                        "调用 AI 为当前 Agent + 模型自动配置擅长任务（可先在下方输入补充要求）",
                      ),
                    )
                    .when(aiBusy, (b) => b.opacity(0.6))
                    .when(!aiBusy, (b) =>
                      b
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover))
                        .on_click((_e, cx) => this.aiConfigureCandidateStrengths(roleId, idx, cx)),
                    )
                    .when(aiGenerating, (b) =>
                      b.child(svg("mods/workspace-chrome/spinner.svg").size(11).text_color(t.accent).spin(900)),
                    )
                    .child(aiGenerating ? this.tr("Configuring…", "配置中…") : this.tr("✨ AI Configure", "✨ AI 配置")),
                ),
            )
            .child(
              h_flex()
                .w_full()
                .px(8)
                .py(7)
                .gap(6)
                .items_center()
                .border_b(1)
                .border_color(t.border)
                .child(div().flex_1().min_w(0).text_size(12).child(Input.new(this.droveStrengthInput).h(24).text_color(t.foreground)))
                .child(
                  div()
                    .id(`st-dr-str-addbtn-${id}`)
                    .flex_none()
                    .px(8)
                    .py(3)
                    .rounded(5)
                    .bg(qTrim ? t.accent : t.raised)
                    .text_size(11.5)
                    .text_color(qTrim ? t.accent_foreground : t.dim)
                    .when(Boolean(qTrim), (b) =>
                      b
                        .cursor_pointer()
                        .on_click((_e, cx) => {
                          addRaw(qTrim, cx);
                          this.droveStrengthFilter = "";
                          this.droveStrengthInput.set_value("");
                          cx.notify();
                        }),
                    )
                    .child(this.tr("Add", "添加")),
                ),
            )
            .child(
              div()
                .id(`st-dr-str-body-${id}`)
                .w_full()
                .h(236)
                .p(8)
                .overflow_y_scrollbar()
                .child(
                  v_flex()
                    .w_full()
                    .gap(8)
                    .child(
                      v_flex()
                        .w_full()
                        .gap(6)
                        .child(
                          h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(11).text_color(t.dim).child(this.tr("Task types (click to toggle, × to remove)", "任务类型列表（点击切换，× 可移除类型）")))
                            .when(hasHidden, (row) =>
                              row.child(
                                div()
                                  .id(`st-dr-str-reset-${id}`)
                                  .cursor_pointer()
                                  .text_size(10.5)
                                  .text_color(t.accent)
                                  .on_click((_e, cx) => {
                                    this.resetStrengthCatalog(roleId);
                                    cx.notify();
                                  })
                                  .child(this.tr("Reset", "恢复默认")),
                              ),
                            ),
                        )
                        .child(
                          h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap(5)
                            .when(filteredCatalog.length === 0, (box) =>
                              box.child(div().text_size(11.5).text_color(t.dim).child(this.tr("No matching task types; type above and click Add", "无匹配项，可在上方输入后点击「添加」"))),
                            )
                            .children(
                              filteredCatalog.map((item, pi) => {
                                const preset = item.label;
                                const active = hasTag(preset);
                                return h_flex()
                                  .id(`st-dr-str-pre-${id}-${pi}`)
                                  .px(6)
                                  .py(3)
                                  .gap(5)
                                  .rounded(5)
                                  .border_1()
                                  .border_color(active ? t.accent : t.border)
                                  .bg(active ? t.accent : t.raised)
                                  .items_center()
                                  .cursor_pointer()
                                  .on_click((_e, cx) => toggleTag(preset, cx))
                                  .child(
                                    h_flex()
                                      .id(`st-dr-str-pretog-${id}-${pi}`)
                                      .gap(3)
                                      .items_center()
                                      .child(
                                        div()
                                          .w(10)
                                          .flex_none()
                                          .flex()
                                          .items_center()
                                          .justify_center()
                                          .text_size(10.5)
                                          .text_color(active ? t.accent_foreground : t.dim)
                                          .child(active ? "✓" : "+"),
                                      )
                                      .child(
                                        div()
                                          .text_size(11.5)
                                          .text_color(active ? t.accent_foreground : t.foreground)
                                          .child(preset),
                                      ),
                                  )
                                  .child(
                                    div()
                                      .id(`st-dr-str-predel-${id}-${pi}`)
                                      .cursor_pointer()
                                      .text_size(10.5)
                                      .text_color(active ? t.accent_foreground : t.dim)
                                      .opacity(0.75)
                                      .hover((s) => s.opacity(1.0).text_color(t.blocked))
                                      .tooltip(this.tr("Remove this task type from list", "从任务类型列表中移除"))
                                      .on_click((_e, cx) => {
                                        cx.stop_propagation();
                                        this.removeStrengthFromCatalog(roleId, preset);
                                        if (active) {
                                          onChange(currentStrengths.filter((s) => s.toLowerCase() !== preset.toLowerCase()), cx);
                                        } else {
                                          cx.notify();
                                        }
                                      })
                                      .child("×"),
                                  );
                              }),
                            ),
                        ),
                    )
                    .child(
                      v_flex()
                        .w_full()
                        .pt(7)
                        .gap(5)
                        .border_t(1)
                        .border_color(t.border)
                        .child(div().text_size(11).text_color(t.dim).child(this.tr("Assigned (click × to remove)", "已选擅长任务（点击 × 移除）")))
                        .when(currentStrengths.length === 0, (box) =>
                          box.child(
                            div()
                              .text_size(11)
                              .text_color(t.dim)
                              .child(this.tr("None selected yet — click task types above to add", "暂未选择擅长任务，点击上方任务类型即可添加")),
                          ),
                        )
                        .when(currentStrengths.length > 0, (box) =>
                          box.child(
                            h_flex()
                              .w_full()
                              .flex_wrap()
                              .gap(4)
                              .children(
                                currentStrengths.map((tag, si) =>
                                  h_flex()
                                    .id(`st-dr-str-sel-${id}-${si}`)
                                    .px(6)
                                    .py(2)
                                    .gap(4)
                                    .rounded(5)
                                    .border_1()
                                    .border_color(t.accent)
                                    .bg(t.raised)
                                    .items_center()
                                    .child(div().text_size(11).text_color(t.foreground).child(tag))
                                    .child(
                                      div()
                                        .id(`st-dr-str-selrm-${id}-${si}`)
                                        .cursor_pointer()
                                        .text_size(11)
                                        .text_color(t.muted)
                                        .hover((s) => s.text_color(t.blocked))
                                        .on_click((_e, cx) =>
                                          onChange(currentStrengths.filter((_, i) => i !== si), cx),
                                        )
                                        .child("×"),
                                    ),
                                ),
                              ),
                          ),
                        ),
                    ),
                ),
            ),
        ),
      );
  },
};
