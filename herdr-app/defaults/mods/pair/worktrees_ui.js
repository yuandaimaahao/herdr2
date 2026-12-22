// Surfaces quarantined / needs_attention / protectionMode Pair worktree alerts inside PairDialog
// with safe retry, copy-path, and digest-confirmed discard controls.
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { settings } from "herdr";

const tr = (en, zh) => (String(settings()?.language || "").toLowerCase().startsWith("zh") ? zh : en);

function normPath(p) {
  const s = String(p || "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
  return s;
}

export function filterAlertWorktrees(report, mainCwd) {
  if (!report || typeof report !== "object") return { protectionMode: false, alerts: [] };
  const protectionMode = Boolean(report.protectionMode);
  const entries = Array.isArray(report.entries) ? report.entries : [];
  const cwdKey = normPath(mainCwd);
  const alerts = entries.filter((e) => {
    if (!e || typeof e !== "object") return false;
    const isAlert = e.state === "quarantined" || e.state === "needs_attention";
    if (!isAlert) return false;
    if (!cwdKey) return true;
    const owner = normPath(e.owner);
    return !owner || owner === cwdKey || cwdKey.startsWith(owner + "/") || owner.startsWith(cwdKey + "/");
  });
  return { protectionMode, alerts };
}

export function formatUncoveredSummary(uncovered) {
  if (!Array.isArray(uncovered) || uncovered.length === 0) return "";
  const head = uncovered.slice(0, 4).map((u) => `${u.path} (${u.reason})`).join(", ");
  return uncovered.length > 4 ? `${head} +${uncovered.length - 4}` : head;
}

export function buildWorktreeGcArgs(entry, mode) {
  const target = entry?.checkoutId || entry?.path;
  if (!target) return null;
  if (mode === "retry") {
    return ["gc", "--apply", "--checkout", target, "--retry"];
  }
  if (mode === "discard") {
    const digest = String(entry?.fingerprint || "").trim();
    if (!digest) return null;
    return ["gc", "--apply", "--checkout", target, "--discard-digest", digest];
  }
  return null;
}

async function runWorktreeAction(d, cx, entry, mode) {
  if (d.busy || d.loading) return;
  const args = buildWorktreeGcArgs(entry, mode);
  if (!args) return;
  const id = entry.checkoutId || entry.path;
  d.busy = `wt-${mode}-${id}`;
  d.error = null;
  d.notice = null;
  cx?.notify?.();
  try {
    const res = await d.callPair(args);
    d.worktreeDiscardConfirmId = null;
    if (res?.remaining) {
      d.worktreeReport = {
        protectionMode: Boolean(res.protectionMode),
        stateLoadStatus: res.stateLoadStatus,
        entries: res.remaining,
      };
    }
    const released = Number(res?.released || 0);
    if (released > 0) {
      d.notice = mode === "discard"
        ? tr("Quarantined worktree discarded.", "已按摘要确认清理隔离工作区。")
        : tr("Retained worktree released safely.", "已安全释放残留工作区。");
    } else {
      d.notice = tr("Worktree still retained for safety — inspect reason below.", "为防止数据丢失，该工作区仍被保留，请查看下方原因。");
    }
  } catch (e) {
    d.worktreeDiscardConfirmId = null;
    d.error = [e?.message || String(e), e?.hint].filter(Boolean).join(" · ");
    const latest = await d.callPair(["worktrees"]).catch(() => null);
    if (latest) d.worktreeReport = latest;
  } finally {
    d.busy = null;
    cx?.notify?.();
  }
}

export function renderWorktreeAlerts(d, t) {
  const { protectionMode, alerts } = filterAlertWorktrees(d.worktreeReport, d.mainCwd);
  if (!protectionMode && alerts.length === 0) return null;

  return v_flex()
    .id("pair-worktree-alerts")
    .p(10)
    .rounded(8)
    .bg("#f59e0b16")
    .border_1()
    .border_color("#f59e0b66")
    .gap(8)
    .when(protectionMode, (el) =>
      el.child(
        div()
          .text_size(11.8)
          .text_color("#ef4444")
          .child(
            tr(
              "Protection mode active (state.json corrupt or unreadable). Automatic worktree cleanup is paused to prevent data loss.",
              "保护模式已启用（state.json 损坏或不可读），已暂停自动清理以防止数据丢失。",
            ),
          ),
      ),
    )
    .when(alerts.length > 0, (el) =>
      el.child(
        div()
          .text_size(12)
          .font_semibold()
          .text_color("#f59e0b")
          .child(
            tr(
              `Protected worktrees retained (${alerts.length})`,
              `受保护的残留 Pair 工作区（${alerts.length}）`,
            ),
          ),
      ),
    )
    .children(
      alerts.map((entry, idx) => {
        const key = entry.checkoutId || entry.path || String(idx);
        const isQuarantined = entry.state === "quarantined";
        const badge = isQuarantined ? tr("Quarantined", "已隔离保护") : tr("Needs attention", "需人工处理");
        const badgeColor = isQuarantined ? "#f59e0b" : "#ef4444";
        const uncoveredText = formatUncoveredSummary(entry.uncovered);
        const refsText = Array.isArray(entry.recoveryRefs) && entry.recoveryRefs.length > 0
          ? entry.recoveryRefs.join(", ")
          : "";
        const canDiscard = isQuarantined && Boolean(entry.fingerprint);
        const confirming = d.worktreeDiscardConfirmId === key;

        return v_flex()
          .id(`pair-wt-alert-${idx}`)
          .p(8)
          .rounded(6)
          .bg(t.raised)
          .border_1()
          .border_color(t.border)
          .gap(4)
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(8)
              .child(div().text_size(11.5).font_semibold().text_color(t.foreground).child(entry.checkoutId || entry.path))
              .child(
                div()
                  .px(6)
                  .py(1)
                  .rounded(999)
                  .bg(`${badgeColor}22`)
                  .text_size(10.5)
                  .text_color(badgeColor)
                  .child(badge),
              ),
          )
          .when(Boolean(entry.lastError || entry.reason), (box) =>
            box.child(div().text_size(11.2).text_color(t.muted).child(entry.lastError || entry.reason)),
          )
          .when(Boolean(uncoveredText), (box) =>
            box.child(
              div()
                .text_size(11)
                .text_color("#f59e0b")
                .child(`${tr("Uncovered: ", "未覆盖文件：")}${uncoveredText}`),
            ),
          )
          .when(Boolean(refsText), (box) =>
            box.child(
              div()
                .text_size(10.8)
                .text_color(t.muted)
                .child(`${tr("Recovery ref: ", "恢复点：")}${refsText}`),
            ),
          )
          .child(div().text_size(10.5).text_color(t.dim).child(entry.path || ""))
          .child(
            h_flex()
              .flex_wrap()
              .gap(6)
              .pt(2)
              .child(
                d.pill(`pair-wt-copy-${idx}`, tr("Copy Path", "复制路径"), false, (_e, cx) => {
                  if (entry.path && typeof cx?.write_to_clipboard === "function") {
                    cx.write_to_clipboard(entry.path);
                    d.notice = tr("Worktree path copied.", "已复制工作区路径。");
                    cx?.notify?.();
                  }
                }),
              )
              .child(
                d.pill(`pair-wt-retry-${idx}`, tr("Retry Cleanup", "重试安全清理"), false, (_e, cx) => {
                  runWorktreeAction(d, cx, entry, "retry");
                }),
              )
              .when(canDiscard && !confirming, (row) =>
                row.child(
                  d.pill(`pair-wt-discard-${idx}`, tr("Discard…", "确认丢弃…"), false, (_e, cx) => {
                    d.worktreeDiscardConfirmId = key;
                    cx?.notify?.();
                  }),
                ),
              )
              .when(canDiscard && confirming, (row) =>
                row
                  .child(
                    d.pill(
                      `pair-wt-discard-confirm-${idx}`,
                      tr("Confirm Discard", "确认永久删除"),
                      true,
                      (_e, cx) => runWorktreeAction(d, cx, entry, "discard"),
                      "#ef4444",
                    ),
                  )
                  .child(
                    d.pill(`pair-wt-discard-cancel-${idx}`, tr("Cancel", "取消"), false, (_e, cx) => {
                      d.worktreeDiscardConfirmId = null;
                      cx?.notify?.();
                    }),
                  ),
              ),
          );
      }),
    );
}
