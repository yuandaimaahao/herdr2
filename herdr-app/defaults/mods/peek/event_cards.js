// Conversation-view renderers for Core communication events: structured
// message/task/question/receipt/artifact cards, sequence-gap and degraded
// transcript banners, and the artifact reader panel.

import { div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { run } from "herdr";

const TYPE_STYLE = {
  message: { en: "Message", zh: "消息", color: "#3b82f6" },
  question: { en: "Question", zh: "问题", color: "#f59e0b" },
  task: { en: "Task", zh: "任务", color: "#8b5cf6" },
  receipt: { en: "Receipt", zh: "回执", color: "#10b981" },
  artifact: { en: "Artifact", zh: "Artifact", color: "#06b6d4" },
};

const ACTION_LABELS = {
  cancel: ["Cancel", "取消"],
  interrupt: ["Interrupt", "中断"],
  retry: ["Retry", "重试"],
  view_artifact: ["View Artifact", "查看 Artifact"],
};

export function formatEventTime(ms, now = Date.now()) {
  const value = Number(ms);
  if (!Number.isFinite(value) || value <= 0) return "";
  const d = new Date(value);
  if (Number.isNaN(d.getTime())) return "";
  const pad = (n) => String(n).padStart(2, "0");
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  const nowDate = new Date(Number.isFinite(Number(now)) ? Number(now) : Date.now());
  const sameDay =
    d.getFullYear() === nowDate.getFullYear() &&
    d.getMonth() === nowDate.getMonth() &&
    d.getDate() === nowDate.getDate();
  if (sameDay) return hm;
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${hm.slice(0, 5)}`;
}

function styleFor(type) {
  return TYPE_STYLE[type] ?? TYPE_STYLE.message;
}

function actionLabel(tr, action) {
  const pair = ACTION_LABELS[action];
  return pair ? tr(pair[0], pair[1]) : action;
}

function cardMeta(label, value, ctx) {
  const { t, mono } = ctx;
  if (!value) return null;
  return h_flex()
    .gap(4)
    .items_center()
    .flex_none()
    .child(div().text_size(10.5).text_color(t.dim).child(label))
    .child(div().font_family(mono).text_size(10.5).text_color(t.muted).child(String(value)));
}

function eventActionButton(view, ctx, card, action, cx) {
  const { t, tr, withAlpha, stopMouse } = ctx;
  const danger = action === "cancel" || action === "interrupt";
  const accent = danger ? (t.blocked ?? "#ef4444") : (t.accent ?? "#3b82f6");
  return h_flex()
    .id(`event-action-${card.eventId}-${action}`)
    .h(24)
    .px(8)
    .gap(4)
    .flex_none()
    .items_center()
    .rounded(6)
    .border_1()
    .border_color(withAlpha(accent, "66") ?? t.border)
    .bg(withAlpha(accent, "14") ?? t.raised)
    .text_size(11)
    .font_medium()
    .text_color(danger ? accent : t.foreground)
    .cursor_pointer()
    .hover((s) => s.bg(withAlpha(accent, "28") ?? t.hover))
    .on_mouse_down("left", stopMouse)
    .on_click((_e, clickCx) => {
      clickCx?.stop_propagation?.();
      view.eventCardAction?.(card, action, clickCx ?? cx);
    })
    .child(actionLabel(tr, action));
}

export function renderEventCard(view, card, ctx) {
  const { t, tr, mono, ICONS, withAlpha, stopMouse, LANE_MAX_W } = ctx;
  const style = styleFor(card.type);
  const accent = style.color;
  const actionRow = Array.isArray(card.actions) && card.actions.length > 0
    ? h_flex()
        .w_full()
        .gap(6)
        .flex_wrap()
        .items_center()
        .children(card.actions.map((action) => eventActionButton(view, ctx, card, action, view.cx)))
    : null;
  const artifactIds = Array.isArray(card.artifactIds) ? card.artifactIds : [];
  const metaBits = [
    card.source ? cardMeta(tr("from", "来源"), card.source, ctx) : null,
    card.target ? cardMeta(tr("to", "目标"), card.target, ctx) : null,
    card.taskId
      ? cardMeta(
          tr("task", "任务"),
          card.taskVersion != null ? `${card.taskId} v${card.taskVersion}` : card.taskId,
          ctx,
        )
      : null,
    card.turnId ? cardMeta(tr("turn", "回合"), card.turnId, ctx) : null,
    card.messageId ? cardMeta(tr("message", "消息"), card.messageId, ctx) : null,
  ].filter(Boolean);

  return v_flex()
    .id(`event-card-${card.eventId}`)
    .w_full()
    .min_w(0)
    .gap(7)
    .px(12)
    .py(10)
    .rounded(10)
    .border_1()
    .border_color(card.unread ? (withAlpha(accent, "99") ?? t.border) : t.border)
    .bg(withAlpha(accent, "0d") ?? (t.popover ?? t.surface))
    .on_mouse_down("left", stopMouse)
    .child(
      h_flex()
        .w_full()
        .min_w(0)
        .gap(6)
        .flex_wrap()
        .items_center()
        .child(
          div()
            .flex_none()
            .px(6)
            .py(1)
            .rounded(5)
            .bg(withAlpha(accent, "22") ?? t.raised)
            .text_size(10.5)
            .font_semibold()
            .text_color(accent)
            .child(tr(style.en, style.zh)),
        )
        .child(
          div()
            .flex_none()
            .px(6)
            .py(1)
            .rounded(5)
            .bg(t.raised)
            .border_1()
            .border_color(t.border)
            .text_size(10.5)
            .font_medium()
            .text_color(t.foreground)
            .child(String(card.status || "unknown")),
        )
        .when(Boolean(card.aiExtracted), (row) =>
          row.child(
            div()
              .flex_none()
              .px(6)
              .py(1)
              .rounded(5)
              .bg(withAlpha("#8b5cf6", "22") ?? t.raised)
              .text_size(10.5)
              .font_medium()
              .text_color("#8b5cf6")
              .child(tr("AI Extracted", "AI 提取")),
          ),
        )
        .when(Boolean(card.unread), (row) =>
          row.child(
            h_flex()
              .id(`event-unread-${card.eventId}`)
              .flex_none()
              .gap(4)
              .items_center()
              .px(6)
              .py(1)
              .rounded(5)
              .bg(withAlpha(accent, "26") ?? t.raised)
              .text_size(10.5)
              .font_semibold()
              .text_color(accent)
              .child(div().w(6).h(6).rounded(3).bg(accent))
              .child(tr("Unread", "未读")),
          ),
        )
        .child(
          div()
            .flex_none()
            .font_family(mono)
            .text_size(10.5)
            .text_color(t.dim)
            .child(`#${card.seq}`),
        )
        .child(
          div()
            .min_w(0)
            .flex_shrink(1)
            .truncate()
            .font_family(mono)
            .text_size(10.5)
            .text_color(t.dim)
            .child(card.eventId),
        )
        .when(Boolean(card.createdAt), (row) =>
          row.child(
            div()
              .flex_none()
              .text_size(10.5)
              .text_color(t.dim)
              .child(formatEventTime(card.createdAt)),
          ),
        ),
    )
    .when(metaBits.length > 0, (cardEl) =>
      cardEl.child(h_flex().w_full().min_w(0).gap(10).flex_wrap().items_center().children(metaBits)),
    )
    .when(Boolean(card.bodyText), (cardEl) =>
      cardEl.child(
        div()
          .w_full()
          .min_w(0)
          .whitespace_normal()
          .text_size(12.5)
          .line_height("19px")
          .text_color(t.foreground)
          .child(String(card.bodyText)),
      ),
    )
    .when(artifactIds.length > 0, (cardEl) =>
      cardEl.child(
        h_flex()
          .w_full()
          .gap(6)
          .flex_wrap()
          .items_center()
          .children(
            artifactIds.map((artifactId) =>
              h_flex()
                .id(`event-artifact-ref-${artifactId}`)
                .h(24)
                .px(8)
                .gap(4)
                .flex_none()
                .items_center()
                .rounded(6)
                .border_1()
                .border_color(withAlpha("#06b6d4", "66") ?? t.border)
                .bg(withAlpha("#06b6d4", "14") ?? t.raised)
                .text_size(11)
                .text_color(t.foreground)
                .cursor_pointer()
                .hover((s) => s.bg(withAlpha("#06b6d4", "26") ?? t.hover))
                .on_mouse_down("left", stopMouse)
                .on_click((_e, clickCx) => {
                  clickCx?.stop_propagation?.();
                  view.eventCardAction?.({ ...card, artifactId }, "view_artifact", clickCx ?? view.cx);
                })
                .when(Boolean(ICONS?.fileText), (el) => el.child(svg(ICONS.fileText).size(11).text_color("#06b6d4")))
                .child(artifactId),
            ),
          ),
      ),
    )
    .child(
      div()
        .w_full()
        .font_family(mono)
        .text_size(10)
        .text_color(t.dim)
        .child(
          [
            `event_id=${card.eventId}`,
            `seq=${card.seq}`,
            `kind=${card.eventKind}`,
            card.canContinue ? tr("actionable", "可继续操作") : tr("final", "已结束"),
          ].join(" · "),
        ),
    )
    .when(Boolean(actionRow), (cardEl) => cardEl.child(actionRow));
}

function renderArtifactPanel(view, ctx) {
  const { t, tr, mono, ICONS, withAlpha, stopMouse, LANE_MAX_W } = ctx;
  const artifact = view.eventArtifact;
  if (!artifact) return null;
  const artifactId = artifact.artifactId || artifact.artifact_id || "artifact";
  const closeBtn = h_flex()
    .id("event-artifact-close")
    .h(24)
    .px(8)
    .items_center()
    .rounded(6)
    .border_1()
    .border_color(t.border)
    .bg(t.raised)
    .text_size(11)
    .text_color(t.muted)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .on_mouse_down("left", stopMouse)
    .on_click((_e, clickCx) => view.closeEventArtifact?.(clickCx ?? view.cx))
    .child(tr("Close", "关闭"));
  const content = typeof artifact.content === "string" ? artifact.content : "";
  const preview = content.length > 8000 ? `${content.slice(0, 8000)}\n…` : content;
  return v_flex()
    .id("event-artifact-panel")
    .w_full()
    .max_w(LANE_MAX_W)
    .min_w(0)
    .gap(6)
    .px(12)
    .py(10)
    .rounded(10)
    .border_1()
    .border_color(withAlpha("#06b6d4", "88") ?? t.border)
    .bg(withAlpha("#06b6d4", "0e") ?? (t.popover ?? t.surface))
    .on_mouse_down("left", stopMouse)
    .child(
      h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8)
        .child(
          h_flex()
            .min_w(0)
            .gap(6)
            .items_center()
            .when(Boolean(ICONS?.fileText), (row) => row.child(svg(ICONS.fileText).size(12).text_color("#06b6d4")))
            .child(div().min_w(0).truncate().font_family(mono).text_size(12).text_color(t.foreground).child(artifactId)),
        )
        .child(closeBtn),
    )
    .when(Boolean(artifact.loading), (panel) =>
      panel.child(div().text_size(11.5).text_color(t.muted).child(tr("Loading artifact…", "正在读取 Artifact…"))),
    )
    .when(Boolean(artifact.error), (panel) =>
      panel
        .child(div().text_size(11.5).text_color(t.blocked ?? "#ef4444").child(String(artifact.error)))
        .child(div().font_family(mono).text_size(10.5).text_color(t.dim).child(`h2 artifact read ${artifactId}`)),
    )
    .when(!artifact.loading && !artifact.error, (panel) =>
      panel
        .child(
          h_flex()
            .w_full()
            .gap(10)
            .flex_wrap()
            .items_center()
            .when(Boolean(artifact.kind), (row) => row.child(cardMeta(tr("kind", "类型"), artifact.kind, ctx)))
            .when(Boolean(artifact.path_or_ref), (row) => row.child(cardMeta(tr("ref", "引用"), artifact.path_or_ref, ctx)))
            .when(artifact.size != null, (row) => row.child(cardMeta(tr("size", "大小"), `${artifact.size} B`, ctx)))
            .when(Boolean(artifact.sha256), (row) =>
              row.child(cardMeta("sha256", String(artifact.sha256).slice(0, 16), ctx)),
            ),
        )
        .when(Boolean(preview), (inner) =>
          inner.child(
            div()
              .w_full()
              .min_w(0)
              .max_h(220)
              .overflow_y_scrollbar()
              .rounded(8)
              .border_1()
              .border_color(t.border)
              .bg(t.background)
              .p(8)
              .font_family(mono)
              .text_size(11)
              .line_height("17px")
              .text_color(t.foreground)
              .whitespace_normal()
              .child(preview),
          ),
        ),
    );
}

export function renderEventStreamPanel(view, ctx) {
  const { t, terminal, tr, ICONS, withAlpha, stopMouse, LANE_MAX_W, projection } = ctx;
  if (!projection) return null;
  const cards = Array.isArray(projection.cards) ? projection.cards : [];
  const markRead = h_flex()
    .id("event-stream-mark-read")
    .h(26)
    .px(9)
    .items_center()
    .rounded(7)
    .border_1()
    .border_color(t.border)
    .bg(t.raised)
    .text_size(11.5)
    .text_color(t.muted)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .on_mouse_down("left", stopMouse)
    .on_click((_e, clickCx) => view.markEventsRead?.(terminal, clickCx ?? view.cx))
    .child(tr(`Mark read (${projection.unreadCount})`, `标记已读（${projection.unreadCount}）`));
  const terminalBtn = h_flex()
    .id("event-stream-open-terminal")
    .h(26)
    .px(9)
    .gap(5)
    .items_center()
    .rounded(7)
    .border_1()
    .border_color(t.border)
    .bg(t.raised)
    .text_size(11.5)
    .text_color(t.muted)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .on_mouse_down("left", stopMouse)
    .on_click((_e, clickCx) => {
      clickCx?.stop_propagation?.();
      if (terminal) run("terminal.view", { terminal, view: "terminal" });
    })
    .when(Boolean(ICONS?.terminal), (el) => el.child(svg(ICONS.terminal).size(12).text_color(t.dim)))
    .child(tr("Terminal view", "终端视图"));
  const refreshBtn = h_flex()
    .id("event-stream-refresh")
    .h(26)
    .px(9)
    .items_center()
    .rounded(7)
    .border_1()
    .border_color(t.border)
    .bg(t.raised)
    .text_size(11.5)
    .text_color(t.muted)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .on_mouse_down("left", stopMouse)
    .on_click((_e, clickCx) => {
      clickCx?.stop_propagation?.();
      if (typeof view.refreshEventStream === "function") view.refreshEventStream(clickCx ?? view.cx);
      else view.scheduleReload?.(clickCx ?? view.cx, { forceDetail: true });
    })
    .child(tr("Refresh", "刷新"));

  const gapBanner = projection.hasGap
    ? h_flex()
        .id("event-stream-gap")
        .w_full()
        .gap(8)
        .px(10)
        .py(7)
        .items_center()
        .justify_between()
        .rounded(8)
        .border_1()
        .border_color(withAlpha(t.working ?? "#f59e0b", "88") ?? t.border)
        .bg(withAlpha(t.working ?? "#f59e0b", "14") ?? t.raised)
        .child(
          div()
            .flex_1()
            .min_w(0)
            .text_size(11.5)
            .text_color(t.foreground)
            .whitespace_normal()
            .child(
              tr(
                `Sequence gap detected: missing seq ${projection.gap?.gapFrom ?? "?"}–${projection.gap?.gapTo ?? "?"}. Reload full history to replay.`,
                `检测到序列缺口：缺少 seq ${projection.gap?.gapFrom ?? "?"}–${projection.gap?.gapTo ?? "?"}，请重新加载完整历史。`,
              ),
            ),
        )
        .child(
          h_flex()
            .id("event-stream-reload-history")
            .h(24)
            .px(8)
            .flex_none()
            .items_center()
            .rounded(6)
            .border_1()
            .border_color(t.border)
            .bg(t.raised)
            .text_size(11)
            .text_color(t.muted)
            .cursor_pointer()
            .hover((s) => s.bg(t.hover).text_color(t.foreground))
            .on_mouse_down("left", stopMouse)
            .on_click((_e, clickCx) => {
              clickCx?.stop_propagation?.();
              view.reloadEventHistory?.(clickCx ?? view.cx);
            })
            .child(tr("Reload history", "重新加载历史")),
        )
    : null;

  return v_flex()
    .id("event-stream-panel")
    .w_full()
    .max_w(LANE_MAX_W)
    .min_w(0)
    .gap(8)
    .child(
      h_flex()
        .id("event-stream-header")
        .w_full()
        .min_w(0)
        .gap(8)
        .flex_wrap()
        .items_center()
        .justify_between()
        .child(
          h_flex()
            .min_w(0)
            .gap(6)
            .flex_wrap()
            .items_center()
            .child(
              div()
                .text_size(12)
                .font_semibold()
                .text_color(t.foreground)
                .child(tr("Core event stream", "Core 事件流")),
            )
            .child(
              div()
                .font_family(ctx.mono)
                .text_size(10.5)
                .text_color(t.dim)
                .child(`${cards.length} ${tr("events", "条事件")} · seq ${projection.nextSeq ?? 0}`),
            )
            .when((projection.unreadCount ?? 0) > 0, (row) =>
              row.child(
                div()
                  .px(6)
                  .py(1)
                  .rounded(5)
                  .bg(withAlpha(t.accent ?? "#3b82f6", "20") ?? t.raised)
                  .text_size(10.5)
                  .font_semibold()
                  .text_color(t.accent ?? "#3b82f6")
                  .child(tr(`${projection.unreadCount} unread`, `${projection.unreadCount} 条未读`)),
              ),
            ),
        )
        .child(
          h_flex()
            .gap(6)
            .items_center()
            .flex_none()
            .when((projection.unreadCount ?? 0) > 0, (row) => row.child(markRead))
            .child(refreshBtn)
            .child(terminalBtn),
        ),
    )
    .when(Boolean(gapBanner), (panel) => panel.child(gapBanner))
    .when(Boolean(view.eventArtifact), (panel) => panel.child(renderArtifactPanel(view, ctx)))
    .children(cards.map((card) => renderEventCard(view, card, ctx)));
}

export function renderEventDegradedBanner(view, ctx) {
  const { t, terminal, tr, ICONS, withAlpha, stopMouse, LANE_MAX_W, reason, message } = ctx;
  const reasonText = reason === "empty"
    ? tr("Event stream is empty — showing the transcript instead.", "事件流为空 — 已自动降级显示原有对话记录。")
    : tr(
        "Event stream unavailable — showing raw transcript output.",
        "事件流不可用或解析失败 — 已自动降级显示原始对话输出。",
      );
  return h_flex()
    .id("event-stream-degraded")
    .w_full()
    .max_w(LANE_MAX_W)
    .min_w(0)
    .gap(8)
    .px(10)
    .py(7)
    .items_center()
    .justify_between()
    .rounded(8)
    .border_1()
    .border_color(withAlpha(t.working ?? "#f59e0b", "66") ?? t.border)
    .bg(withAlpha(t.working ?? "#f59e0b", "12") ?? t.raised)
    .on_mouse_down("left", stopMouse)
    .child(
      v_flex()
        .flex_1()
        .min_w(0)
        .gap(2)
        .child(div().text_size(11.5).text_color(t.foreground).whitespace_normal().child(reasonText))
        .when(Boolean(message), (col) =>
          col.child(
            div()
              .font_family(ctx.mono)
              .text_size(10.5)
              .text_color(t.dim)
              .truncate()
              .child(String(message)),
          ),
        ),
    )
    .child(
      h_flex()
        .id("event-stream-degraded-open-terminal")
        .h(26)
        .px(9)
        .gap(5)
        .flex_none()
        .items_center()
        .rounded(7)
        .border_1()
        .border_color(t.border)
        .bg(t.raised)
        .text_size(11.5)
        .text_color(t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_mouse_down("left", stopMouse)
        .on_click((_e, clickCx) => {
          clickCx?.stop_propagation?.();
          if (terminal) run("terminal.view", { terminal, view: "terminal" });
        })
        .when(Boolean(ICONS?.terminal), (el) => el.child(svg(ICONS.terminal).size(12).text_color(t.dim)))
        .child(tr("Open terminal view", "跳转终端视图")),
    );
}
