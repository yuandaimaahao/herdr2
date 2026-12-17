// Pair Mode sidebar helpers: pair-child classification (sub + reviewer), lineage badges,
// pending-row synthesis for both the sub-agent and the independent reviewer, the lazy
// pair sub-agent launcher, and the Pair dialog opener.

import { run, h2, exec, notify, openOverlay, settings } from "herdr";
import { manualPairHint } from "@herdr/shared/pair.js";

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

  if (!kids.some((k) => k.labels?.["pair.role"] === "sub")) {
    const pairAgent = String(parentRec.labels?.["pair.agent"] || "").trim();
    if (pairAgent) {
      const pairKind = String(parentRec.labels?.["pair.kind"] || "acp").trim().toLowerCase() === "cli" ? "cli" : "acp";
      const rawModel = String(parentRec.labels?.["pair.model"] || "").trim();
      const shortModel = rawModel ? rawModel.split("/").pop() : "";
      const display = shortModel ? `${pairAgent} · ${shortModel}` : pairAgent;
      const parentPairStatus = String(parentRec.labels?.["pair.status"] || "").trim().toLowerCase();
      out.push({
        address: `pair-pending:${addr}`,
        parent: addr,
        acp: pairKind !== "cli",
        state: "live",
        status: "idle",
        status_reason: parentPairStatus === "error" ? tr("Paired sub-agent failed to start", "副手启动失败") : null,
        program: programForPreset(all, pairAgent),
        labels: {
          "pair.role": "sub",
          "pair.kind": pairKind,
          "pair.pending": "1",
          "pair.main": addr,
          "pair.display": display,
        },
      });
    }
  }

  if (!kids.some((k) => k.labels?.["pair.role"] === "reviewer")) {
    const revAgent = String(parentRec.labels?.["pair.reviewer.agent"] || "").trim();
    if (revAgent) {
      const revKind = String(parentRec.labels?.["pair.reviewer.kind"] || "acp").trim().toLowerCase() === "cli" ? "cli" : "acp";
      const rawModel = String(parentRec.labels?.["pair.reviewer.model"] || "").trim();
      const shortModel = rawModel ? rawModel.split("/").pop() : "";
      const display = shortModel ? `${revAgent} · ${shortModel}` : revAgent;
      out.push({
        address: `pair-reviewer-pending:${addr}`,
        parent: addr,
        acp: revKind !== "cli",
        state: "live",
        status: "idle",
        program: programForPreset(all, revAgent),
        labels: {
          "pair.role": "reviewer",
          "pair.kind": revKind,
          "pair.pending": "1",
          "pair.main": addr,
          "pair.display": display,
        },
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
      if (isReviewer) args.push("--lazy", "--spawn-reviewer");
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
      if (res?.code === 0 && res.stdout) {
        const parsed = JSON.parse(res.stdout);
        const rawAddr = isReviewer ? parsed?.reviewerAddr : parsed?.subAddr;
        const targetAddr = rawAddr ? qualifyPeerAddr(rawAddr, mainFull) : "";
        if (targetAddr) {
          if (typeof ctx?.waitForLiveTerminal === "function" && typeof scx?.sleep === "function") {
            await ctx.waitForLiveTerminal(targetAddr, scx);
          }
          ctx?.selectAgent?.(targetAddr);
          run("terminal.keep", { terminal: targetAddr, place: "tab" });
        }
      } else {
        let errMsg = String(res?.stderr || res?.stdout || "").trim();
        try {
          const pErr = JSON.parse(errMsg);
          if (pErr?.error?.kind === "manual_cli_main") errMsg = manualPairHint(tr);
          else if (pErr?.error?.message) errMsg = pErr.error.message;
        } catch {}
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

/** Lazily launches a configured-but-not-live pair sub-agent (bind re-run) and mounts it into a tab. */
export function launchPendingPairSub(k, ctx, cx) {
  launchPendingPairChild(k, ctx, cx, false);
}

/** Lazily launches a configured-but-not-live independent reviewer agent and mounts its conversation view into a tab. */
export function launchPendingPairReviewer(k, ctx, cx) {
  launchPendingPairChild(k, ctx, cx, true);
}
