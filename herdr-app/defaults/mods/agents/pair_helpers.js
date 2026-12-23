// Pair Mode sidebar helpers: pair-child classification (sub + reviewer), lineage badges,
// pending-row synthesis for both the sub-agent and the independent reviewer, the eager
// pair sub-agent launcher, and the Pair dialog opener.

import { run, h2, exec, notify, openOverlay, settings } from "herdr";
import { manualPairHint, classifyPairIsolationError, pairIsolationGuidance } from "@herdr/shared/pair.js";

// `typeof` keeps isolation recovery optional for stripped test harnesses that inject no stub.
const classifyIssue = typeof classifyPairIsolationError === "function" ? classifyPairIsolationError : () => null;
const isolationGuidance = typeof pairIsolationGuidance === "function" ? pairIsolationGuidance : () => null;

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

export function qualifyPeerAddr(rawAddr, curAddr) {
  const raw = String(rawAddr || "").trim();
  if (!raw || raw.includes("/")) return raw;
  const cur = String(curAddr || "").trim();
  const slash = cur.lastIndexOf("/");
  return slash > 0 ? `${cur.slice(0, slash + 1)}${raw}` : raw;
}

/** A paired child of some main session: the working sub-agent or the strictly read-only reviewer. */
export function isPairChild(k) {
  const role = k?.labels?.["pair.role"];
  return role === "sub" || role === "reviewer";
}

/**
 * Pair sub-agents and reviewers only expose `idle`, `working`, or `done` — never `blocked`
 * ("待确认") or `starting`, since users normally don't interact with them directly.
 */
export function normalizePairChildStatus(raw, rec = null) {
  const s = typeof raw === "string" ? raw : raw?.state;
  if (s === "working") return "working";
  if (s === "done") return "done";
  if (s === "blocked" || s === "error") {
    return Number(rec?.turn ?? 0) > 0 ? "done" : "idle";
  }
  return "idle";
}

export function lineageBadgeInfo(rec) {
  if (rec?.labels?.["pair.role"] === "reviewer") {
    return { label: tr("Review", "审查"), color: "#06b6d4", bg: "#06b6d422", border: "#06b6d455" };
  }
  if (rec?.labels?.["pair.role"] === "sub") {
    return { label: tr("Pair", "副手"), color: "#f59e0b", bg: "#f59e0b22", border: "#f59e0b55" };
  }
  const kind = String(rec?.lineage?.kind || "").toLowerCase();
  if (kind === "side-chat" || kind === "side_chat") {
    return { label: tr("Side", "旁路"), color: "#14b8a6", bg: "#14b8a622", border: "#14b8a655" };
  }
  if (kind === "fork") {
    return { label: tr("Fork", "分叉"), color: "#a855f7", bg: "#a855f722", border: "#a855f755" };
  }
  if (kind === "handoff") {
    return { label: tr("Handoff", "接力"), color: "#3b82f6", bg: "#3b82f622", border: "#3b82f655" };
  }
  return null;
}

function programForPreset(all, preset) {
  const progKey = preset.toLowerCase() === "agy" ? "antigravity" : preset.toLowerCase();
  return all.find((x) => x.program?.key === progKey)?.program ?? {
    key: progKey,
    name: preset,
    icon: `icons/${progKey}.svg`,
    tint: !["claude", "codex", "antigravity", "kimi"].includes(progKey),
  };
}

/**
 * Synthetic "pending" rows nested under a main session whose pair children are not live yet:
 * `pair-pending:<main>` for the configured sub-agent and `pair-reviewer-pending:<main>` for the
 * configured reviewer. `kids` are the already-filtered live children of `addr`.
 */
export function synthesizePairPendingKids(all, addr, kids = []) {
  const out = [];
  const parentRec = all.find((x) => x.address === addr);
  if (!parentRec) return out;
  // Live children remain accessible. Missing children cannot be started during takeover.
  const parentPhase = String(parentRec.labels?.["pair.phase"] || "").trim().toLowerCase();
  if (parentRec.labels?.["pair.takeover"] === "1" || parentPhase === "taken_over") {
    return out;
  }
  const parentPairStatus = String(parentRec.labels?.["pair.status"] || "").trim().toLowerCase();
  const parentPairError = String(parentRec.labels?.["pair.error"] || "").trim();

  if (!kids.some((k) => k.labels?.["pair.role"] === "sub")) {
    const pairAgent = String(parentRec.labels?.["pair.agent"] || "").trim();
    if (pairAgent) {
      const pairKind = String(parentRec.labels?.["pair.kind"] || "cli").trim().toLowerCase() === "acp" ? "acp" : "cli";
      const rawModel = String(parentRec.labels?.["pair.model"] || "").trim();
      const shortModel = rawModel ? rawModel.split("/").pop() : "";
      const display = shortModel ? `${pairAgent} · ${shortModel}` : pairAgent;
      const labels = {
        "pair.role": "sub",
        "pair.kind": pairKind,
        "pair.pending": "1",
        "pair.main": addr,
        "pair.display": display,
      };
      if (parentPairStatus) labels["pair.status"] = parentPairStatus;
      if (parentPairError) labels["pair.error"] = parentPairError;
      const pendingReason = parentPairStatus === "starting"
        ? tr("Preparing and starting paired sub-agent…", "正在准备并启动副手…")
        : parentPairStatus === "awaiting_user"
          ? tr("Paired sub-agent needs your action in its terminal", "副手等待你在终端中处理启动确认")
          : parentPairStatus === "error"
            ? tr("Paired sub-agent failed to start", "副手启动失败")
            : null;
      out.push({
        address: `pair-pending:${addr}`,
        parent: addr,
        acp: pairKind !== "cli",
        state: "live",
        status: "idle",
        status_reason: parentPairError || pendingReason,
        program: programForPreset(all, pairAgent),
        labels,
      });
    }
  }

  if (!kids.some((k) => k.labels?.["pair.role"] === "reviewer")) {
    const revAgent = String(parentRec.labels?.["pair.reviewer.agent"] || "").trim();
    if (revAgent) {
      const revKind = String(parentRec.labels?.["pair.reviewer.kind"] || "cli").trim().toLowerCase() === "acp" ? "acp" : "cli";
      const rawModel = String(parentRec.labels?.["pair.reviewer.model"] || "").trim();
      const shortModel = rawModel ? rawModel.split("/").pop() : "";
      const display = shortModel ? `${revAgent} · ${shortModel}` : revAgent;
      const hasPairError = parentPairStatus === "error" && Boolean(parentPairError);
      const labels = {
        "pair.role": "reviewer",
        "pair.kind": revKind,
        "pair.pending": "1",
        "pair.main": addr,
        "pair.display": display,
      };
      if (hasPairError) labels["pair.error"] = parentPairError;
      out.push({
        address: `pair-reviewer-pending:${addr}`,
        parent: addr,
        acp: revKind !== "cli",
        state: "live",
        status: "idle",
        status_reason: hasPairError ? parentPairError : null,
        program: programForPreset(all, revAgent),
        labels,
      });
    }
  }

  return out;
}

/** Opens the Pair Mode dialog anchored at the main session behind a pair child row. */
export function openPairDialogFor(k) {
  openOverlay({ mod: "pair", kind: "dialog", width: 540, props: { main: k?.labels?.["pair.main"] || "" } });
}

function launchPendingPairChild(k, ctx, cx, isReviewer) {
  const mainFull = String(k?.labels?.["pair.main"] || "");
  if (k?.labels?.["pair.takeover"] === "1") {
    openPairDialogFor(k);
    return;
  }
  const guardField = isReviewer ? "_spawningPairRev" : "_spawningPairMain";
  if (!mainFull || ctx[guardField] === mainFull) return;
  ctx[guardField] = mainFull;
  const slashIdx = mainFull.lastIndexOf("/");
  const machine = slashIdx > 0 ? mainFull.slice(0, slashIdx) : null;
  const localMain = slashIdx > 0 ? mainFull.slice(slashIdx + 1) : mainFull;
  const errTitle = isReviewer
    ? tr("Pair Reviewer Launch Failed", "启动审查员失败")
    : tr("Pair Sub-Agent Launch Failed", "启动副手失败");
  const errFallback = isReviewer
    ? tr("Could not launch independent reviewer agent.", "无法启动独立审查员 Agent。")
    : tr("Could not launch paired sub-agent.", "无法启动绑定的副手。");
  cx.spawn(async (scx) => {
    try {
      const args = ["pair", "bind", "--main", localMain];
      if (isReviewer) args.push("--spawn-reviewer");
      if (machine) args.push("--on", machine);
      args.push("--json");
      let res = await h2(args, { timeout: 60000 });
      if (
        isReviewer
        && res?.code !== 0
        && typeof exec === "function"
        && /spawn-reviewer/.test(`${res?.stderr || ""} ${res?.stdout || ""}`)
      ) {
        res = await exec("h2", args, { timeout: 60000 }).catch(() => res);
      }
      if (res?.code === 0) {
        let parsed = null;
        try {
          parsed = res.stdout ? JSON.parse(res.stdout) : null;
        } catch {}
        const rawAddr = isReviewer ? parsed?.reviewerAddr : parsed?.subAddr;
        const targetAddr = rawAddr ? qualifyPeerAddr(rawAddr, mainFull) : "";
        if (!targetAddr) {
          const lastError = String(parsed?.lastError || parsed?.last_error || "").trim();
          const hint = String(parsed?.hint || parsed?.error?.hint || parsed?.error?.data?.hint || "").trim();
          const issue = classifyIssue(`${lastError} ${hint}`);
          if (issue) {
            const guidance = isolationGuidance(issue, { cwd: parsed?.cwd || "", mainLabel: mainFull, tr });
            if (typeof notify === "function") {
              notify({ title: errTitle, body: guidance?.detail || guidance?.title || lastError, level: "error" });
            }
            openPairDialogFor(k);
            return;
          }
          const detail = lastError && hint && !lastError.includes(hint) ? `${lastError} — ${hint}` : lastError;
          const fallback = isReviewer
            ? tr(
              "Workspace isolation is not ready; independent reviewer agent could not start.",
              "隔离工作区尚未就绪，无法启动独立审查员 Agent。",
            )
            : tr(
              "Workspace isolation is not ready; paired sub-agent could not start.",
              "隔离工作区尚未就绪，无法启动绑定的副手。",
            );
          if (typeof notify === "function") {
            notify({ title: errTitle, body: detail || fallback, level: "error" });
          }
          return;
        }
        if (typeof ctx?.waitForLiveTerminal === "function" && typeof scx?.sleep === "function") {
          await ctx.waitForLiveTerminal(targetAddr, scx);
        }
        ctx?.selectAgent?.(targetAddr);
        run("terminal.keep", { terminal: targetAddr, place: "tab" });
      } else {
        let errMsg = String(res?.stderr || res?.stdout || "").trim();
        let hint = "";
        for (const raw of [res?.stderr, res?.stdout]) {
          const text = String(raw || "").trim();
          if (!text) continue;
          try {
            const pErr = JSON.parse(text);
            const detail = pErr?.error;
            if (detail?.kind === "manual_cli_main") {
              errMsg = manualPairHint(tr);
              hint = "";
              break;
            }
            if (detail?.message) {
              errMsg = String(detail.message);
              hint = String(detail.hint || detail.data?.hint || "").trim();
              break;
            }
          } catch {}
        }
        const issue = classifyIssue(`${errMsg} ${hint}`);
        if (issue) {
          const guidance = isolationGuidance(issue, { cwd: "", mainLabel: mainFull, tr });
          if (typeof notify === "function") {
            notify({ title: errTitle, body: guidance?.detail || guidance?.title || errMsg, level: "error" });
          }
          openPairDialogFor(k);
          return;
        }
        if (errMsg && hint && !errMsg.includes(hint)) errMsg = `${errMsg} — ${hint}`;
        if (typeof notify === "function") {
          notify({
            title: errTitle,
            body: errMsg || errFallback,
            level: "error",
          });
        }
      }
    } catch (e) {
      if (typeof notify === "function") {
        notify({
          title: errTitle,
          body: String(e?.message || e),
          level: "error",
        });
      }
    } finally {
      ctx[guardField] = null;
    }
  });
}

/** Eagerly starts a configured-but-not-live pair sub-agent (bind re-run) and mounts it into a tab. */
export function launchPendingPairSub(k, ctx, cx) {
  launchPendingPairChild(k, ctx, cx, false);
}

/** Starts a configured-but-not-live independent reviewer agent (reusing an eager worker bind) and mounts its conversation view into a tab. */
export function launchPendingPairReviewer(k, ctx, cx) {
  launchPendingPairChild(k, ctx, cx, true);
}

/** Renders the compact Pair Mode onboarding card in an empty Agents sidebar. */
export function renderEmptyPairCard({ v_flex, h_flex, div, svg, t, tr, pairUi, onOpenPair, onNewSpace }) {
  const accent = t.accent ?? "#3b82f6";
  return v_flex()
    .id("ag-pair-empty-card")
    .p(10)
    .gap(6)
    .rounded(8)
    .bg(t.raised)
    .border_1()
    .border_color(`${accent}44`)
    .child(
      h_flex()
        .gap(6)
        .items_center()
        .child(svg("mods/workspace-chrome/git-compare.svg").size(13).text_color(accent))
        .child(div().text_size(12).font_semibold().text_color(t.foreground).child(tr("Pair Mode (1-to-1)", "Pair 主从协同"))),
    )
    .child(
      div()
        .text_size(11)
        .text_color(t.muted)
        .child(
          pairUi.hasSpaces
            ? tr("Start or focus a CLI agent, then attach a dedicated sub-agent with isolated worktrees.", "启动或聚焦 CLI 主智能体，即可绑定独立 Worktree 副手。")
            : tr("Open a workspace or start a main agent to pair with a dedicated sub-agent.", "新建工作区或启动主智能体，即可开启 1 对 1 Pair 协同。"),
        ),
    )
    .child(
      h_flex()
        .gap(6)
        .flex_wrap()
        .child(
          h_flex()
            .id("ag-pair-empty-cta")
            .h(24)
            .px(8)
            .gap(4)
            .items_center()
            .rounded(6)
            .bg(accent)
            .text_size(11)
            .font_semibold()
            .text_color(t.accent_foreground ?? "#ffffff")
            .cursor_pointer()
            .hover((s) => s.opacity(0.9))
            .on_click(onOpenPair)
            .child(pairUi.targetMain ? tr("Bind Pair", "绑定副手") : tr("+ Start Agent", "+ 启动智能体")),
        )
        .when(!pairUi.hasSpaces, (b) =>
          b.child(
            h_flex()
              .id("ag-pair-empty-space")
              .h(24)
              .px(8)
              .items_center()
              .rounded(6)
              .bg(t.surface)
              .border_1()
              .border_color(t.border)
              .text_size(11)
              .text_color(t.foreground)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover))
              .on_click(onNewSpace)
              .child(tr("+ New Space", "+ 新建工作区")),
          ),
        ),
    );
}
