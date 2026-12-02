// 1-to-1 Master / Sub-Agent (Pair Mode) binding and management dialog.
// Main agent may be a CLI terminal (t*) or ACP session (a*); sub-agent is always headless ACP (a*).
// Props: { overlay, main }.

import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { terminals, focused, run, h2, props, closeOverlay, theme, settings, notify } from "herdr";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const ACP_PRESETS = ["codex", "claude", "agy", "cursor", "opencode", "qwen", "kimi", "copilot", "hermes", "glm", "zcode", "pi", "dsh", "trae"];
const EFFORTS = ["", "low", "medium", "high", "xhigh"];
const PERMS = [
  { id: "approve-all", en: "Approve All (Sandbox)", zh: "全放行（配合沙盒）" },
  { id: "approve-reads", en: "Approve Reads", zh: "仅放行只读" },
  { id: "ask", en: "Ask Every Time", zh: "每次确认" },
];

function splitRemoteAddress(raw) {
  const s = String(raw ?? "").trim();
  const idx = s.lastIndexOf("/");
  if (idx > 0) {
    return { machine: s.slice(0, idx), local: s.slice(idx + 1) };
  }
  return { machine: null, local: s };
}

function qualifyAddress(localAddr, machine) {
  const s = String(localAddr ?? "").trim();
  if (!s || s.includes("/") || !machine) return s;
  return `${machine}/${s}`;
}

function statusMeta(status) {
  switch (String(status ?? "ready").toLowerCase()) {
    case "dispatching":
      return { label: tr("Coding…", "编码中…"), color: "#3b82f6" };
    case "blocked":
      return { label: tr("Needs approval", "待确认"), color: "#f59e0b" };
    case "error":
      return { label: tr("Error", "异常"), color: "#ef4444" };
    default:
      return { label: tr("Ready", "就绪"), color: "#22c55e" };
  }
}

export default class PairDialog extends View {
  init(_props, cx) {
    const p = props() ?? {};
    const fallbackMain = typeof focused === "function" ? (focused()?.terminal || "") : "";
    const resolvedMain = p.main || p.terminal || p.source || fallbackMain || "";
    const { machine, local } = splitRemoteAddress(resolvedMain);
    this.machine = machine;
    this.mainLocal = local;
    this.mainFull = resolvedMain;
    this.loading = true;
    this.busy = null;
    this.error = null;
    this.notice = null;
    this.bound = false;
    this.binding = null;
    this.catalog = {};

    this.agent = "codex";
    this.effort = "";
    this.permissions = "approve-all";
    this.sandbox = true;
    this.autoCheckpoint = true;
    this.autoSyncContext = true;

    this.modelInput = InputState.new({
      value: "",
      placeholder: tr("Optional model ID (leave blank for preset default)", "可选模型 ID（留空使用预设默认）"),
    });
    this.modelInput.on("change", (_e, cx) => cx.notify());
    this.handle = cx.focus_handle();
    this.handle.focus();

    cx.spawn(async (cx) => {
      await this.refresh(cx);
    });
  }

  async callPair(args, timeout = 30000) {
    const fullArgs = ["pair", ...args];
    if (this.machine) fullArgs.push("--on", this.machine);
    fullArgs.push("--json");
    const res = await h2(fullArgs, { timeout });
    let parsed = null;
    try {
      parsed = res?.stdout ? JSON.parse(res.stdout) : null;
    } catch {}
    if (res?.code !== 0) {
      const errMsg = parsed?.error?.message || String(res?.stderr || res?.stdout || "").trim() || tr("Command failed", "命令执行失败");
      throw new Error(errMsg);
    }
    return parsed ?? {};
  }

  async refresh(cx) {
    this.loading = true;
    this.error = null;
    cx?.notify?.();
    try {
      const [statusData, probeRes] = await Promise.all([
        this.mainLocal ? this.callPair(["status", "--main", this.mainLocal]) : Promise.resolve({ bound: false }),
        h2(["drove", "probe", ...(this.machine ? ["--on", this.machine] : []), "--json"], { timeout: 15000 }).catch(() => null),
      ]);

      if (probeRes?.code === 0 && probeRes.stdout) {
        try {
          const probe = JSON.parse(probeRes.stdout);
          const list = Array.isArray(probe?.agents) ? probe.agents : [];
          const map = {};
          for (const a of list) {
            const id = String(a?.id ?? "").toLowerCase();
            if (!id) continue;
            map[id] = {
              installed: Boolean(a.installed),
              models: Array.isArray(a.models) ? a.models.map((m) => String(m).trim()).filter(Boolean) : [],
              efforts: Array.isArray(a.efforts) ? a.efforts.map((e) => String(e).trim().toLowerCase()).filter(Boolean) : [],
            };
          }
          this.catalog = map;
        } catch {}
      }

      this.bound = Boolean(statusData?.bound);
      this.binding = statusData?.binding ?? null;
      const spec = this.binding?.spec ?? statusData?.suggestedDefault ?? null;
      if (spec) {
        this.agent = String(spec.agent || "codex");
        this.effort = String(spec.effort || "");
        this.permissions = String(spec.permissions || "approve-all");
        this.sandbox = spec.sandbox !== false;
        this.autoCheckpoint = spec.autoCheckpoint !== false;
        this.autoSyncContext = spec.autoSyncContext !== false;
        this.modelInput?.set_value?.(String(spec.model || ""));
      }
    } catch (e) {
      this.error = String(e?.message || e);
    } finally {
      this.loading = false;
      cx?.notify?.();
    }
  }

  async doBind(cx, saveAsDefault = false) {
    if (this.busy) return;
    this.busy = saveAsDefault ? "save_default" : "bind";
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      const model = String(this.modelInput?.value?.() ?? "").trim();
      const common = [
        "--agent", this.agent,
        "--permissions", this.permissions,
        "--sandbox", String(this.sandbox),
        "--auto-checkpoint", String(this.autoCheckpoint),
        "--auto-sync-context", String(this.autoSyncContext),
      ];
      if (model) common.push("--model", model);
      if (this.effort) common.push("--effort", this.effort);

      if (saveAsDefault) {
        await this.callPair(["config-set", ...common]);
        this.notice = tr("Saved as global default Pair sub-agent.", "已保存为全局默认副 Agent 配置。");
        if (typeof notify === "function") {
          notify({ title: tr("Pair Default Saved", "默认副手已保存"), body: `${this.agent}${model ? ` (${model})` : ""}`, level: "info" });
        }
      } else {
        await this.callPair(["bind", "--main", this.mainLocal, ...common]);
        if (typeof notify === "function") {
          notify({
            title: tr("Paired ACP Sub-Agent", "已绑定 ACP 副 Agent"),
            body: `${this.mainFull} → ${this.agent}${model ? ` (${model})` : ""}`,
            level: "info",
          });
        }
        closeOverlay(props()?.overlay);
        return;
      }
      await this.refresh(cx);
    } catch (e) {
      this.error = String(e?.message || e);
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  async doSimpleAction(cx, action, args, successMsg, closeAfter = false) {
    if (this.busy) return;
    this.busy = action;
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      await this.callPair(args);
      this.notice = successMsg;
      if (typeof notify === "function") {
        notify({ title: tr("Pair Mode", "主从协同"), body: successMsg, level: "info" });
      }
      if (closeAfter) {
        closeOverlay(props()?.overlay);
        return;
      }
      await this.refresh(cx);
    } catch (e) {
      this.error = String(e?.message || e);
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  pill(id, label, active, onClick, accentColor = null) {
    const t = theme();
    const bg = active ? (accentColor || t.accent || t.selected) : t.raised;
    const fg = active ? (t.solid_foreground || "#ffffff") : t.foreground;
    return div()
      .id(id)
      .px(9)
      .h(26)
      .rounded(6)
      .flex()
      .items_center()
      .justify_center()
      .text_size(12)
      .cursor_pointer()
      .bg(bg)
      .text_color(fg)
      .border_1()
      .border_color(active ? bg : t.border)
      .hover((s) => s.bg(active ? bg : t.hover))
      .on_click(onClick)
      .child(label);
  }

  toggleRow(id, title, desc, checked, onToggle) {
    const t = theme();
    return h_flex()
      .id(id)
      .px(10)
      .py(7)
      .rounded(8)
      .bg(t.raised)
      .border_1()
      .border_color(t.border)
      .items_center()
      .justify_between()
      .gap(10)
      .cursor_pointer()
      .on_click(onToggle)
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(2)
          .child(div().text_size(12.5).text_color(t.foreground).child(title))
          .child(div().text_size(11.2).text_color(t.muted).child(desc)),
      )
      .child(
        h_flex()
          .w(30)
          .h(17)
          .p(2)
          .flex_none()
          .items_center()
          .when(checked, (s) => s.justify_end())
          .when(!checked, (s) => s.justify_start())
          .rounded(999)
          .bg(checked ? (t.accent ?? "#3b82f6") : t.popover)
          .border_1()
          .border_color(checked ? (t.accent ?? "#3b82f6") : t.border)
          .child(div().size(11).rounded(999).bg(checked ? "#ffffff" : t.dim)),
      );
  }

  render(cx) {
    const t = theme();
    const curTerm = terminals().find((x) => x.address === this.mainFull);
    const mainTitle = curTerm?.labels?.["herdr.name"] || curTerm?.name || this.mainFull || tr("Current Agent", "当前 Agent");
    const subAddrFull = this.binding?.subAddr ? qualifyAddress(this.binding.subAddr, this.machine) : null;
    const subLive = Boolean(this.binding?.subLive && subAddrFull);
    const st = statusMeta(this.binding?.status);
    const knownModels = this.catalog?.[this.agent]?.models ?? [];
    const history = Array.isArray(this.binding?.history) ? [...this.binding.history].reverse().slice(0, 4) : [];
    const hasRollback = history.some((r) => Boolean(r?.preRef));

    return v_flex()
      .id("pair-dialog")
      .track_focus(this.handle)
      .w_full()
      .p(16)
      .gap(12)
      .bg(t.popover)
      .text_color(t.foreground)
      .on_key_down((e) => {
        if (e.key === "escape") closeOverlay(props()?.overlay);
      })
      .child(
        h_flex()
          .items_center()
          .justify_between()
          .child(
            v_flex()
              .gap(2)
              .child(div().text_size(14.5).font_semibold().child(tr("Pair Mode · ACP Sub-Agent", "主从双 Agent 协同（ACP 副手）")))
              .child(div().text_size(11.8).text_color(t.muted).child(tr(`Main session: ${mainTitle} · Sub-agent is headless ACP only`, `主会话：${mainTitle} · 副 Agent 固定为无头 ACP 形态`))),
          )
          .when(this.bound, (el) =>
            el.child(
              h_flex()
                .px(8)
                .h(22)
                .gap(5)
                .rounded(999)
                .items_center()
                .bg(`${st.color}22`)
                .border_1()
                .border_color(`${st.color}66`)
                .child(div().size(6).rounded(999).bg(st.color))
                .child(div().text_size(11.2).text_color(st.color).child(st.label)),
            ),
          ),
      )
      .when(Boolean(this.error), (el) =>
        el.child(
          div()
            .px(10)
            .py(7)
            .rounded(7)
            .bg("#ef444420")
            .border_1()
            .border_color("#ef444466")
            .text_size(12)
            .text_color("#ef4444")
            .child(this.error),
        ),
      )
      .when(Boolean(this.notice), (el) =>
        el.child(
          div()
            .px(10)
            .py(7)
            .rounded(7)
            .bg("#22c55e20")
            .border_1()
            .border_color("#22c55e55")
            .text_size(12)
            .text_color("#22c55e")
            .child(this.notice),
        ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(div().text_size(12).text_color(t.muted).child(tr("ACP Sub-Agent Preset", "选择 ACP 副 Agent 预设")))
          .child(
            h_flex()
              .flex_wrap()
              .gap(6)
              .children(
                ACP_PRESETS.map((preset) => {
                  const inst = this.catalog?.[preset]?.installed;
                  const label = inst ? `${preset} ●` : preset;
                  return this.pill(`pair-ag-${preset}`, label, this.agent === preset, (_e, cx) => {
                    this.agent = preset;
                    cx.notify();
                  });
                }),
              ),
          ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(div().text_size(12).text_color(t.muted).child(tr("Model Override (optional)", "模型覆盖（可选）")))
          .child(
            Input.new(this.modelInput)
              .id("pair-model-input")
              .w_full()
              .h(28)
              .px(8)
              .rounded(6)
              .border_1()
              .border_color(t.input ?? t.border)
              .bg(t.raised)
              .text_size(12)
              .text_color(t.foreground),
          )
          .when(knownModels.length > 0, (el) =>
            el.child(
              h_flex()
                .flex_wrap()
                .gap(5)
                .children(
                  knownModels.slice(0, 6).map((m, idx) =>
                    this.pill(`pair-mdl-${idx}`, m, String(this.modelInput?.value?.() ?? "").trim() === m, (_e, cx) => {
                      this.modelInput?.set_value?.(m);
                      cx.notify();
                    }),
                  ),
                ),
            ),
          ),
      )
      .child(
        h_flex()
          .gap(12)
          .child(
            v_flex()
              .flex_1()
              .gap(6)
              .child(div().text_size(12).text_color(t.muted).child(tr("Reasoning Effort", "思考强度")))
              .child(
                h_flex()
                  .flex_wrap()
                  .gap(5)
                  .children(
                    EFFORTS.map((ef) =>
                      this.pill(`pair-ef-${ef || "def"}`, ef || tr("Default", "默认"), this.effort === ef, (_e, cx) => {
                        this.effort = ef;
                        cx.notify();
                      }),
                    ),
                  ),
              ),
          )
          .child(
            v_flex()
              .flex_1()
              .gap(6)
              .child(div().text_size(12).text_color(t.muted).child(tr("Permissions", "权限策略")))
              .child(
                h_flex()
                  .flex_wrap()
                  .gap(5)
                  .children(
                    PERMS.map((pm) =>
                      this.pill(`pair-pm-${pm.id}`, tr(pm.en, pm.zh), this.permissions === pm.id, (_e, cx) => {
                        this.permissions = pm.id;
                        cx.notify();
                      }),
                    ),
                  ),
              ),
          ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(
            this.toggleRow(
              "pair-tg-cp",
              tr("Auto Checkpoint & Diff", "派发前后自动快照与增量 Diff"),
              tr("Capture hidden Git Refs around every dispatch for clean review & 1-click rollback.", "每次委派自动记录隐藏 Git Ref，返回精准 Diff 并支持一键回滚。"),
              this.autoCheckpoint,
              (_e, cx) => { this.autoCheckpoint = !this.autoCheckpoint; cx.notify(); },
            ),
          )
          .child(
            this.toggleRow(
              "pair-tg-sync",
              tr("Auto Sync Main Context on First Turn", "首次委派自动同步主会话上下文"),
              tr("Distill recent main-agent decisions into the sub-agent on first dispatch.", "首次派发时自动蒸馏主会话近期设计结论，避免副手冷启动失忆。"),
              this.autoSyncContext,
              (_e, cx) => { this.autoSyncContext = !this.autoSyncContext; cx.notify(); },
            ),
          )
          .child(
            this.toggleRow(
              "pair-tg-sb",
              tr("OS Process Sandbox", "OS 级进程沙盒隔离"),
              tr("Isolate daemon secrets while keeping the current workspace writable.", "屏蔽敏感密钥与后台状态目录写入，同时保留当前工作区可写。"),
              this.sandbox,
              (_e, cx) => { this.sandbox = !this.sandbox; cx.notify(); },
            ),
          ),
      )
      .when(history.length > 0, (el) =>
        el.child(
          v_flex()
            .gap(4)
            .child(div().text_size(12).text_color(t.muted).child(tr("Recent Dispatches", "近期委派记录")))
            .children(
              history.map((rec, i) =>
                h_flex()
                  .id(`pair-hist-${i}`)
                  .px(8)
                  .py(5)
                  .rounded(6)
                  .bg(t.raised)
                  .items_center()
                  .justify_between()
                  .gap(8)
                  .text_size(11.6)
                  .child(div().flex_1().min_w(0).truncate().child(rec.taskTitle || rec.id))
                  .child(div().flex_none().text_color(t.muted).child(`${(rec.files || []).length}f · ${rec.status}`)),
              ),
            ),
        ),
      )
      .child(
        h_flex()
          .pt(4)
          .items_center()
          .justify_between()
          .gap(8)
          .child(
            h_flex()
              .gap(6)
              .when(subLive, (el) =>
                el.child(
                  this.pill("pair-act-peek", tr("Peek Sub-Agent", "查看副手"), false, () => {
                    closeOverlay(props()?.overlay);
                    run("terminal.peek", { terminal: subAddrFull });
                  }),
                ),
              )
              .when(this.bound && hasRollback, (el) =>
                el.child(
                  this.pill("pair-act-rb", tr("Rollback Last", "回滚上次"), false, (_e, cx) => {
                    this.doSimpleAction(cx, "rollback", ["rollback", "--main", this.mainLocal], tr("Rolled back last dispatch.", "已回滚上次副手改动。"));
                  }),
                ),
              )
              .when(this.bound, (el) =>
                el.child(
                  this.pill("pair-act-reset", tr("Reset", "重置上下文"), false, (_e, cx) => {
                    this.doSimpleAction(cx, "reset", ["reset", "--main", this.mainLocal], tr("Sub-agent context reset.", "已重置副手上下文。"));
                  }),
                ),
              )
              .when(this.bound, (el) =>
                el.child(
                  this.pill("pair-act-unbind", tr("Unbind", "解绑"), false, (_e, cx) => {
                    this.doSimpleAction(cx, "unbind", ["unbind", "--main", this.mainLocal], tr("Unbound paired sub-agent.", "已解绑副 Agent。"), true);
                  }),
                ),
              ),
          )
          .child(
            h_flex()
              .gap(6)
              .child(
                this.pill("pair-act-def", tr("Save Default", "设为默认"), false, (_e, cx) => {
                  this.doBind(cx, true);
                }),
              )
              .child(
                this.pill(
                  "pair-act-bind",
                  this.busy === "bind"
                    ? tr("Binding…", "绑定中…")
                    : this.bound
                      ? tr("Update Pair", "更新副手")
                      : tr("Bind Sub-Agent", "绑定副手"),
                  true,
                  (_e, cx) => {
                    this.doBind(cx, false);
                  },
                ),
              ),
          ),
      );
  }
}
