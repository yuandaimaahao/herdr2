// Sub-agent configuration form helpers extracted from `pair/main.js` so the dialog
// stays modular and comfortably below the 48 KiB source file cap.

import { div } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { settings } from "herdr";
import { CLI_PRESETS, EFFORT_LABELS } from "./reviewer_ui.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const CLI_PERMS = [
  { id: "approve-all", en: "Auto-Approve (YOLO + Sandbox)", zh: "自主放行（YOLO + 沙盒）" },
  { id: "ask", en: "Interactive Confirm", zh: "交互确认" },
];

/** Builds the sub-agent CLI args for `h2 pair bind` / `config-set`, explicitly clearing
 * previously set `--model` / `--effort` overrides when reset back to default (#9). */
export function buildSubBindArgs(d, caps) {
  const model = String(d.model ?? "").trim();
  const common = [
    "--kind", "cli",
    "--agent", d.agent,
    "--permissions", d.permissions,
    "--sandbox", String(d.sandbox),
    "--auto-checkpoint", String(d.autoCheckpoint),
    "--auto-sync-context", String(d.autoSyncContext),
  ];
  if (model) common.push("--model", model);
  else if (d.hadModel) common.push("--model", "");
  if (!caps.disableEffort) {
    if (d.effort) common.push("--effort", d.effort);
    else if (d.hadEffort) common.push("--effort", "");
  }
  const rawArgs = String(d.customArgsInput?.value?.() ?? "").trim();
  const extraArgs = rawArgs ? rawArgs.split(/\s+/).filter(Boolean) : [];
  if (extraArgs.length > 0) {
    for (const a of extraArgs) common.push("--arg", a);
  } else {
    common.push("--clear-args");
  }
  return common;
}

export function renderEffortAndFastRow(d, t, caps) {
  const accent = t.accent ?? "#3b82f6";
  const effortLabels = EFFORT_LABELS();
  const effortChoices = ["", ...caps.efforts];

  return h_flex()
    .gap(10)
    .items_end()
    .child(
      v_flex()
        .flex_1()
        .min_w(0)
        .gap(5)
        .child(
          h_flex()
            .items_center()
            .gap(6)
            .child(div().text_size(12).text_color(caps.disableEffort ? t.dim : t.muted).child(tr("Reasoning Effort", "思考强度")))
            .when(caps.disableEffort, (el) =>
              el.child(
                div()
                  .text_size(10.5)
                  .text_color(t.dim)
                  .child(tr("(decided by model)", "（由模型本身决定）")),
              ),
            ),
        )
        .child(
          h_flex()
            .id("pair-effort-group")
            .w_full()
            .h(28)
            .p(2)
            .gap(2)
            .items_center()
            .rounded(7)
            .border_1()
            .border_color(t.border)
            .bg(t.raised)
            .when(caps.disableEffort, (el) =>
              el.opacity(0.35).tooltip(caps.disabledEffortTip),
            )
            .children(
              effortChoices.map((ef) => {
                const active = !caps.disableEffort && d.effort === ef;
                return div()
                  .id(`pair-ef-${ef || "def"}`)
                  .flex_1()
                  .min_w(0)
                  .h(22)
                  .px(4)
                  .flex()
                  .items_center()
                  .justify_center()
                  .rounded(5)
                  .bg(active ? accent : "#00000000")
                  .text_size(11.2)
                  .when(active, (s) => s.font_semibold())
                  .text_color(caps.disableEffort ? t.dim : (active ? (t.solid_foreground ?? "#ffffff") : t.muted))
                  .when(!caps.disableEffort, (el) =>
                    el
                      .cursor_pointer()
                      .when(!active, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                      .on_click((_e, cx) => {
                        d._userEdited = true;
                        d.effort = ef;
                        cx.notify();
                      }),
                  )
                  .child(effortLabels[ef] ?? ef);
              }),
            ),
        ),
    );
}

export function renderSubConfigFields(d, t, caps) {
  return v_flex()
    .gap(12)
    .child(
      v_flex()
        .gap(6)
        .child(
          div()
            .text_size(12)
            .text_color(t.muted)
            .child(tr("CLI Pair Preset", "选择 CLI Pair 预设")),
        )
        .child(
          h_flex()
            .flex_wrap()
            .gap(6)
            .children(
              CLI_PRESETS.map((preset) => {
                const inst = d.catalog?.[preset]?.installed;
                const label = inst ? `${preset} ●` : preset;
                return d.pill(`pair-ag-${preset}`, label, d.agent === preset, (_e, cx) => {
                  d.selectAgent(preset);
                  cx.notify();
                });
              }),
            ),
        ),
    )
    .child(d.renderModelDropdown(t, caps))
    .child(renderEffortAndFastRow(d, t, caps))
    .child(
      v_flex()
        .gap(5)
        .child(div().text_size(12).text_color(t.muted).child(tr("Custom CLI Arguments (optional)", "自定义 CLI 参数（可选）")))
        .child(
          Input.new(d.customArgsInput)
            .id("pair-cli-args-input")
            .w_full()
            .h(28)
            .px(9)
            .rounded(7)
            .border_1()
            .border_color(t.input ?? t.border)
            .bg(t.raised)
            .text_size(11.8)
            .text_color(t.foreground),
        ),
    )
    .child(
      v_flex()
        .gap(6)
        .child(div().text_size(12).text_color(t.muted).child(tr("Permissions", "权限策略")))
        .child(
          h_flex()
            .flex_wrap()
            .gap(6)
            .children(
              CLI_PERMS.map((pm) =>
                d.pill(`pair-pm-${pm.id}`, tr(pm.en, pm.zh), d.permissions === pm.id, (_e, cx) => {
                  d._userEdited = true;
                  d.permissions = pm.id;
                  cx.notify();
                }),
              ),
            ),
        ),
    )
    .child(
      v_flex()
        .gap(6)
        .child(
          d.toggleRow(
            "pair-tg-cp",
            tr("Auto Checkpoint & Diff", "派发前后自动快照与增量 Diff"),
            tr("Capture hidden Git Refs around every dispatch for clean review & 1-click rollback.", "每次委派自动记录隐藏 Git Ref，返回精准 Diff 并支持一键回滚。"),
            d.autoCheckpoint,
            (_e, cx) => { d._userEdited = true; d.autoCheckpoint = !d.autoCheckpoint; cx.notify(); },
          ),
        )
        .child(
          d.toggleRow(
            "pair-tg-sync",
            tr("Auto Sync Main Context on First Turn", "首次委派自动同步主会话上下文"),
            tr("Distill recent main-agent decisions into the sub-agent on first dispatch.", "首次派发时自动蒸馏主会话近期设计结论，避免 Pair 冷启动失忆。"),
            d.autoSyncContext,
            (_e, cx) => { d._userEdited = true; d.autoSyncContext = !d.autoSyncContext; cx.notify(); },
          ),
        )
        .child(
          d.toggleRow(
            "pair-tg-sb",
            tr("OS Process Sandbox", "OS 级进程沙盒隔离"),
            tr("Isolate daemon secrets while keeping the current workspace writable.", "屏蔽敏感密钥与后台状态目录写入，同时保留当前工作区可写。"),
            d.sandbox,
            (_e, cx) => { d._userEdited = true; d.sandbox = !d.sandbox; cx.notify(); },
          ),
        )
        .child(
          d.toggleRow(
            "pair-tg-autobind",
            tr("Auto-Bind New Main Sessions", "新开主会话自动绑定默认 Pair"),
            tr("Bind and immediately start your default sub-agent for new supported CLI sessions.", "新启动的受支持 CLI 主会话自动绑定并立即启动默认 Pair。"),
            d.autoBindNew,
            (_e, cx) => { d.toggleAutoBindNew(cx); },
          ),
        )
        .child(
          d.toggleRow(
            "pair-tg-reviewer",
            tr("Independent Reviewer Agent", "开启独立审查员 Agent"),
            tr("Review the work before integration. Choose access below.", "合入前独立审查 Pair 产出，可在下方选择权限。"),
            d.reviewerEnabled,
            (_e, cx) => { d.toggleReviewer(cx); },
          ),
        ),
    );
}
