// Localized recovery card for Pair bind failures caused by the bound workspace's Git state
// (a freshly `git init` repository with no commits, or a non-Git directory).
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { run, props, closeOverlay, settings } from "herdr";
import { pairIsolationGuidance, classifyPairIsolationError } from "@herdr/shared/pair.js";

const localTr = (en, zh) => (String(settings()?.language || "").toLowerCase().startsWith("zh") ? zh : en);
const pickTr = (tr) => (typeof tr === "function" ? tr : localTr);

/** Bilingual recovery copy for a classified isolation issue, using the dialog's context. */
export function bindIsolationGuidance(issue, d, tr = localTr) {
  return pairIsolationGuidance(issue, { cwd: d?.mainCwd, mainLabel: d?.mainFull, tr: pickTr(tr) });
}

// Only an actual CLI/RPC flag rejection counts (e.g. clap's "unexpected argument '--init-empty-commit'
// found"). A real `empty_initial_commit` failure *mentions* the flag in its Core hint
// ("re-run `h2 pair bind --init-empty-commit`"), so match the wording against `msg` alone.
const UNKNOWN_FLAG_RE = /unexpected argument|unknown (argument|flag|option)|unrecognized (option|argument|flag)/i;

/**
 * Turns a thrown `callPair` error (or a bind result's `lastError`) into the dialog's error
 * state. Isolation failures keep a classified issue so the recovery card renders immediately;
 * `--init-empty-commit` rejected by an older Core becomes a plain localized message.
 */
export function bindFailureState(e, opts = {}) {
  const tr = pickTr(opts.tr);
  const msg = String(e?.message || e || "");
  const hint = String(e?.hint || "").trim();
  const issue = classifyPairIsolationError(`${msg} ${hint}`);
  if (opts.initEmptyCommit && !issue && UNKNOWN_FLAG_RE.test(msg)) {
    return {
      issue: null,
      message: tr(
        "This Core does not support --init-empty-commit yet. Update Core on the target machine, or ask the main agent to make the initial commit.",
        "当前 Core 尚不支持 --init-empty-commit。请先更新目标机器上的 Core，或让主 Agent 完成初始提交。",
      ),
      toast: null,
    };
  }
  if (issue) {
    const guidance = pairIsolationGuidance(issue, { cwd: opts.cwd, mainLabel: opts.mainLabel, tr });
    return { issue, message: guidance?.title || msg, toast: guidance?.detail || msg };
  }
  return { issue: null, message: hint && !msg.includes(hint) ? `${msg}\n${hint}` : msg, toast: null };
}

function actionButton(t, busy, id, label, primary, onClick) {
  const bg = primary ? (t.accent || "#3b82f6") : t.raised;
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
    .text_color(primary ? (t.solid_foreground || "#ffffff") : t.foreground)
    .border_1()
    .border_color(primary ? bg : t.border)
    .when(busy, (el) => el.opacity(0.5))
    .on_click((_e, cx) => {
      if (busy) return;
      onClick(cx);
    })
    .child(label);
}

/**
 * Renders the recovery card for a classified `no_commits` / `not_git_repo` bind failure.
 * Returns null when the issue is unknown so the caller keeps the plain error banner.
 */
export function renderPairIsolationCard(d, t, issue, tr = localTr) {
  const guidance = bindIsolationGuidance(issue, d, tr);
  if (!guidance) return null;
  const busy = Boolean(d?.busy);
  const showInit = guidance.canInitEmptyCommit && typeof d?.doBind === "function";
  const showAskMain = Boolean(guidance.mainLabel);
  const branchLine = guidance.branchLabel
    ? tr(`Branch: ${String(guidance.branch).trim()}`, `分支：${String(guidance.branch).trim()}`)
    : "";

  return v_flex()
    .id("pair-isolation-card")
    .w_full()
    .gap(6)
    .p(10)
    .rounded(7)
    .bg("#f59e0b18")
    .border_1()
    .border_color("#f59e0b66")
    .child(div().text_size(12).font_semibold().text_color("#f59e0b").child(guidance.title))
    .child(div().text_size(11.5).text_color(t.muted).child(guidance.detail))
    .when(Boolean(branchLine), (el) => el.child(div().text_size(11).text_color(t.dim).child(branchLine)))
    .when(showInit || showAskMain, (el) =>
      el.child(
        h_flex()
          .gap(6)
          .flex_wrap()
          .when(showInit, (row) =>
            row.child(
              actionButton(
                t,
                busy,
                "pair-init-empty-commit",
                tr("Create Empty Initial Commit & Bind", "创建空初始提交并绑定"),
                true,
                (cx) => d.doBind(cx, "bind", { initEmptyCommit: true }),
              ),
            ),
          )
          .when(showAskMain, (row) =>
            row.child(
              actionButton(
                t,
                busy,
                "pair-ask-main-init",
                guidance.canInitEmptyCommit
                  ? tr("Ask Main Agent to Make Initial Commit", "发消息让主 Agent 完成初始提交")
                  : tr("Ask Main Agent to Init & Commit", "发消息让主 Agent 初始化并提交"),
                false,
                () => {
                  run("agent.send", { agent: guidance.mainLabel, text: guidance.askMainPrompt, focus: true });
                  closeOverlay(props()?.overlay);
                },
              ),
            ),
          ),
      ),
    );
}
