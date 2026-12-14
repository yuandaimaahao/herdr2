// ACP interactive question card: renders one question per step with selectable
// option rows, custom write-in input, multi-question stepper tabs, and keyboard hints.

import { div, svg } from "gpui-kit";
import { h_flex, v_flex, Input } from "gpui-base";
import {
  getQuestionFocusIndex,
  isQuestionItemAnswered,
  buildQuestionSubmission,
} from "./question_model.js";

export function renderAcpQuestionCard(
  view,
  {
    t,
    activeQuestion,
    terminal,
    mono = "JetBrains Mono",
    isDark,
    LANE_MAX_W,
    ICONS,
    tr,
    withAlpha,
    stopMouse,
    stopScroll,
  },
) {
  const accentBorder = isDark ? "#3b82f6" : (t.accent ?? "#2563eb");
  const questions = activeQuestion.questions ?? [];
  const totalSteps = questions.length;
  const stepIdx = Math.max(0, Math.min(view.questionDraft?.stepIndex || 0, Math.max(0, totalSteps - 1)));
  const qItem = questions[stepIdx] ?? questions[0];
  if (!qItem) return null;
  if (typeof view.questionCustomInput?.set_placeholder === "function") {
    view.questionCustomInput.set_placeholder(
      tr("Type your own answer or ask a question", "输入你自己的回答或提问"),
    );
  }

  const entryDraft = view.questionDraft?.answers?.[qItem.id] ?? { selected: [], customText: "" };
  const selectedSet = new Set(Array.isArray(entryDraft.selected) ? entryDraft.selected : []);
  const customVal = String(entryDraft.customText ?? "").trim();
  const customActive = view.questionCustomFocused || Boolean(customVal);
  const showCustomRow = Boolean(qItem.allow_custom || qItem.options.length === 0);
  const customRowNum = qItem.options.length + 1;
  const focusIdx = getQuestionFocusIndex(qItem, view.questionDraft);
  const subPreview = buildQuestionSubmission(activeQuestion, view.questionDraft);
  const canSubmit = Boolean(subPreview) && !view.busyAction;
  const onLastStep = stepIdx >= totalSteps - 1;
  const keyHint = qItem.multi_select
    ? tr("↑↓ move · Space toggle · Enter next", "↑↓ 移动 · Space 勾选 · Enter 确认")
    : totalSteps > 1 && !onLastStep
      ? tr("↑↓ select · ←→ steps · Enter next", "↑↓ 选择 · ←→ 切换问题 · Enter 下一步")
      : tr("↑↓ select · Enter submit · Esc cancel", "↑↓ 选择 · Enter 提交 · Esc 取消");

  return v_flex()
    .id("acp-question-card")
    .w_full()
    .max_w(LANE_MAX_W)
    .px(18)
    .py(16)
    .gap(12)
    .rounded(14)
    .border(1.5)
    .border_color(accentBorder)
    .bg(t.popover ?? t.surface)
    .shadow_xl()
    .on_mouse_down("left", (e, cx) => {
      stopMouse(e, cx);
      if (!view.questionCustomFocused) view.handle?.focus?.();
    })
    .on_scroll_wheel(stopScroll)
    .when(totalSteps > 1, (card) =>
      card.child(
        h_flex()
          .id("acp-q-stepper")
          .w_full()
          .gap(6)
          .flex_wrap()
          .items_center()
          .justify_between()
          .pb(4)
          .border_b(1)
          .border_color(withAlpha(t.border, "99"))
          .child(
            h_flex()
              .gap(5)
              .flex_wrap()
              .items_center()
              .children(
                questions.map((qStep, idx) => {
                  const active = idx === stepIdx;
                  const answered = isQuestionItemAnswered(qStep, view.questionDraft?.answers?.[qStep.id]);
                  const rawTab = qStep.header || `${tr("Question", "问题")} ${idx + 1}`;
                  const tabLabel = rawTab.length > 22 ? `${rawTab.slice(0, 21)}…` : rawTab;
                  return h_flex()
                    .id(`acp-q-tab-${idx}`)
                    .h(24)
                    .px(9)
                    .gap(5)
                    .items_center()
                    .rounded(999)
                    .border_1()
                    .border_color(active ? accentBorder : t.border)
                    .bg(active ? withAlpha(accentBorder, isDark ? "22" : "14") : t.raised)
                    .text_size(11.5)
                    .when(active, (s) => s.font_semibold())
                    .text_color(active ? t.foreground : t.muted)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover).text_color(t.foreground))
                    .on_mouse_down("left", stopMouse)
                    .on_click((_e, cx) => view.switchQuestionStep(activeQuestion, idx, cx))
                    .when(answered && !active, (s) => s.child(svg(ICONS.check).size(11).text_color(accentBorder)))
                    .child(`${idx + 1}. ${tabLabel}`);
                }),
              ),
          )
          .child(
            div()
              .font_family(mono)
              .text_size(11)
              .text_color(t.dim)
              .child(`${stepIdx + 1} / ${totalSteps}`),
          ),
      ),
    )
    .child(
      v_flex()
        .w_full()
        .gap(4)
        .child(
          div()
            .id("acp-q-prompt")
            .w_full()
            .text_size(13.5)
            .line_height("21px")
            .font_semibold()
            .text_color(t.foreground)
            .whitespace_normal()
            .child(qItem.question),
        )
        .when(Boolean(qItem.multi_select), (el) =>
          el.child(
            div()
              .text_size(11.5)
              .text_color(t.muted)
              .child(tr("Select one or more options", "可多选（点击或按空格切换选中状态）")),
          ),
        ),
    )
    .child(
      v_flex()
        .id("acp-q-options")
        .w_full()
        .gap(8)
        .children(
          qItem.options.map((opt, idx) => {
            const selected = (qItem.multi_select || !customVal) && selectedSet.has(opt.value);
            const focusedRow = !customActive && focusIdx === idx;
            const showDesc = Boolean(opt.description && opt.description !== opt.label);
            return h_flex()
              .id(`acp-q-opt-${idx}`)
              .w_full()
              .gap(10)
              .items_center()
              .cursor_pointer()
              .on_mouse_down("left", stopMouse)
              .on_click((_e, cx) => view.selectQuestionOption(activeQuestion, qItem, opt.value, cx))
              .child(
                div()
                  .w(20)
                  .flex_none()
                  .text_right()
                  .text_size(12.5)
                  .text_color(selected || focusedRow ? t.foreground : t.muted)
                  .child(`${idx + 1}.`),
              )
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .px(16)
                  .py(showDesc ? 8 : 7)
                  .gap(2)
                  .justify_center()
                  .rounded(showDesc ? 16 : 999)
                  .border(selected || (qItem.multi_select && focusedRow) ? 1.5 : 1)
                  .border_color(
                    selected
                      ? accentBorder
                      : qItem.multi_select && focusedRow
                        ? withAlpha(accentBorder, "99")
                        : t.border,
                  )
                  .bg(
                    selected
                      ? withAlpha(accentBorder, isDark ? "1e" : "12")
                      : qItem.multi_select && focusedRow
                        ? t.hover
                        : withAlpha(t.raised ?? t.background, isDark ? "55" : "88"),
                  )
                  .hover((s) =>
                    s
                      .border_color(selected ? accentBorder : withAlpha(accentBorder, "88"))
                      .bg(selected ? withAlpha(accentBorder, isDark ? "28" : "18") : t.hover),
                  )
                  .child(
                    h_flex()
                      .w_full()
                      .gap(8)
                      .items_center()
                      .justify_between()
                      .child(
                        div()
                          .flex_1()
                          .min_w(0)
                          .text_size(13)
                          .font_medium()
                          .text_color(t.foreground)
                          .whitespace_normal()
                          .child(opt.label),
                      )
                      .when(Boolean(qItem.multi_select && selected), (s) =>
                        s.child(svg(ICONS.check).size(13).flex_none().text_color(accentBorder)),
                      ),
                  )
                  .when(showDesc, (s) =>
                    s.child(
                      div()
                        .w_full()
                        .text_size(11.5)
                        .text_color(t.muted)
                        .whitespace_normal()
                        .child(opt.description),
                    ),
                  ),
              );
          }),
        )
        .when(showCustomRow, (list) =>
          list.child(
            h_flex()
              .id("acp-q-custom-row")
              .w_full()
              .gap(10)
              .items_center()
              .child(
                div()
                  .w(20)
                  .flex_none()
                  .text_right()
                  .text_size(12.5)
                  .text_color(customActive ? t.foreground : t.muted)
                  .child(`${customRowNum}.`),
              )
              .child(
                h_flex()
                  .id("acp-q-custom-box")
                  .flex_1()
                  .min_w(0)
                  .min_h(36)
                  .px(14)
                  .py(4)
                  .items_center()
                  .rounded(8)
                  .border(customActive ? 1.5 : 1)
                  .border_color(customActive ? accentBorder : t.border)
                  .bg(isDark ? withAlpha("#000000", "28") : (t.canvas ?? t.background))
                  .cursor_text()
                  .on_mouse_down("left", stopMouse)
                  .on_click(() => view.questionCustomInput?.focus?.())
                  .on_key_down((e, cx) => {
                    if (e.key === "escape") {
                      view.cancelActiveQuestion(activeQuestion, terminal, cx);
                      cx.stop_propagation();
                    }
                  })
                  .child(
                    Input.new(view.questionCustomInput)
                      .w_full()
                      .text_size(13)
                      .text_color(t.foreground),
                  ),
              ),
          ),
        ),
    )
    .child(
      h_flex()
        .id("acp-q-footer")
        .w_full()
        .pt(4)
        .gap(8)
        .items_center()
        .justify_between()
        .child(
          h_flex()
            .gap(12)
            .items_center()
            .min_w(0)
            .child(
              div()
                .id("acp-q-cancel")
                .px(4)
                .py(4)
                .flex_none()
                .rounded(6)
                .text_size(12.5)
                .font_medium()
                .text_color(accentBorder)
                .cursor_pointer()
                .hover((s) => s.opacity(0.8))
                .on_mouse_down("left", stopMouse)
                .on_click((_e, cx) => view.cancelActiveQuestion(activeQuestion, terminal, cx))
                .child(tr("Cancel", "取消")),
            )
            .child(
              div()
                .min_w(0)
                .truncate()
                .text_size(11)
                .text_color(t.dim)
                .child(keyHint),
            ),
        )
        .child(
          h_flex()
            .gap(8)
            .flex_none()
            .items_center()
            .when(totalSteps > 1 && stepIdx > 0, (el) =>
              el.child(
                h_flex()
                  .id("acp-q-back")
                  .h(32)
                  .px(12)
                  .items_center()
                  .justify_center()
                  .rounded(8)
                  .border_1()
                  .border_color(t.border)
                  .bg(t.raised)
                  .text_size(12.5)
                  .font_medium()
                  .text_color(t.foreground)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover))
                  .on_mouse_down("left", stopMouse)
                  .on_click((_e, cx) => view.switchQuestionStep(activeQuestion, stepIdx - 1, cx))
                  .child(tr("Back", "上一步")),
              ),
            )
            .when(totalSteps > 1 && !onLastStep, (el) =>
              el.child(
                h_flex()
                  .id("acp-q-next")
                  .h(32)
                  .px(16)
                  .items_center()
                  .justify_center()
                  .rounded(8)
                  .border_1()
                  .border_color(accentBorder)
                  .bg(accentBorder)
                  .text_size(12.5)
                  .font_medium()
                  .text_color("#ffffff")
                  .cursor_pointer()
                  .hover((s) => s.opacity(0.9))
                  .on_mouse_down("left", stopMouse)
                  .on_click((_e, cx) => view.switchQuestionStep(activeQuestion, stepIdx + 1, cx))
                  .child(tr("Next", "下一步")),
              ),
            )
            .when(onLastStep, (el) =>
              el.child(
                h_flex()
                  .id("acp-q-submit")
                  .h(32)
                  .px(16)
                  .items_center()
                  .justify_center()
                  .rounded(8)
                  .border_1()
                  .border_color(canSubmit ? accentBorder : t.border)
                  .bg(canSubmit ? accentBorder : t.raised)
                  .text_size(12.5)
                  .font_medium()
                  .text_color(canSubmit ? "#ffffff" : t.dim)
                  .when(canSubmit, (btn) =>
                    btn
                      .cursor_pointer()
                      .hover((s) => s.opacity(0.9))
                      .on_mouse_down("left", stopMouse)
                      .on_click((_e, cx) => view.submitActiveQuestion(activeQuestion, terminal, cx)),
                  )
                  .child(tr("Submit", "提交")),
              ),
            ),
        ),
    );
}
