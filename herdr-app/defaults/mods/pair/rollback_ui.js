import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { settings } from "herdr";

const tr = (en, zh) => String(settings()?.language || "").startsWith("zh") ? zh : en;

function heading(pv) {
  if (pv.mode === "v2-manual-preview") return tr("Manual reversal required", "需要手动撤销");
  if (pv.conflicts.length) return tr("Rollback blocked", "回滚存在冲突");
  if (pv.mode === "v2-discard-preview") return tr("Discard checkout edits", "丢弃隔离目录中的改动");
  if (pv.mode === "v2-revert-preview") return tr("Create a revert commit", "生成撤销提交");
  if (pv.mode === "v2-worktree-revert-preview") return tr("Undo applied changes", "撤销应用到工作区的改动");
  return pv.force ? tr("Overwrite the entire snapshot", "覆盖完整快照") : tr("Reverse the Pair patch", "反转 Pair 补丁");
}

export function renderRollbackPreview(d, t) {
  const pv = d.rollbackPreview;
  const panel = v_flex().id("pair-rollback-preview").p(10).rounded(7).bg("#f59e0b14").border_1().border_color("#f59e0b55").gap(5);
  const text = (label, color) => div().text_size(11.5).text_color(color).child(label);
  panel.child(text(heading(pv), "#f59e0b"))
    .child(text(pv.dispatchId + " · " + pv.affectedFiles.length + tr(" files", " 个文件"), t.muted));
  if (pv.affectedFiles.length) panel.child(text(pv.affectedFiles.join(", "), t.foreground));
  for (const error of pv.conflicts) panel.child(text(error, "#ef4444"));
  for (const warning of pv.warnings) panel.child(text(warning, t.muted));
  const actions = h_flex().gap(6).flex_wrap();
  const confirm = (cx, force) => {
    if (d.rollbackPreview !== pv) return;
    return d.executeRollback(cx, pv.dispatchId, force);
  };
  if (pv.conflicts.length || pv.mode === "v2-manual-preview") {
    if (!pv.mode.startsWith("v2-")) actions.child(d.pill("pair-act-rb-force", tr("Force Rollback", "强制回滚"), true,
      (_e,cx) => d.rollbackPreview === pv && d.doRollbackDispatch(cx, pv.dispatchId, true), "#ef4444"));
  } else {
    actions.child(d.pill("pair-act-rb-confirm", pv.force ? tr("Confirm Force Rollback", "确认强制回滚") : tr("Confirm Rollback", "确认回滚"),
      true, (_e,cx) => confirm(cx, pv.force), pv.force ? "#ef4444" : null));
  }
  return panel.child(actions.child(d.pill("pair-act-rb-cancel", tr("Dismiss", "取消"), false, (_e,cx) => d.dismissRollbackPreview(cx))));
}
