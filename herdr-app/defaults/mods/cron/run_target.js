// Run-target resolution & jump controls for the Tasks (cron) Run History list:
// a run's target agent address is resolved against the live UI snapshot and,
// when it still exists, becomes a clickable badge that jumps to that agent.
// Pure JS with zero host-module imports so both the GPUI runtime and Bun tests
// can import this file directly; UI element builders are passed in by callers.

export function splitMachineAddress(addr) {
  const raw = typeof addr === "string" ? addr.trim() : "";
  if (!raw) return { machine: null, local: "" };
  const idx = raw.indexOf("/");
  if (idx > 0) {
    return { machine: raw.slice(0, idx), local: raw.slice(idx + 1) };
  }
  return { machine: null, local: raw };
}

// A run's target address: the recorded `target` when set, else the matching
// job's live `active_target` while that very run is in flight.
export function runTargetOf(runRecord, jobs) {
  const raw = typeof runRecord?.target === "string" ? runRecord.target.trim() : "";
  if (raw) return raw;
  if (runRecord?.status === "running" && Array.isArray(jobs)) {
    const runMachine = typeof runRecord?.machine === "string" && runRecord.machine.trim() ? runRecord.machine.trim() : null;
    const job = jobs.find(
      (j) =>
        j?.id === runRecord.job_id &&
        ((typeof j?.machine === "string" && j.machine.trim() ? j.machine.trim() : null) === runMachine) &&
        j?.active_run_id === runRecord.run_id &&
        typeof j?.active_target === "string" &&
        j.active_target.trim(),
    );
    if (job) return job.active_target.trim();
  }
  return "";
}

// Resolves a raw target against a UI snapshot `{ machine, agents, terminals,
// panes, trashed }`: null when the agent is gone, trashed, or dead, else a
// descriptor telling the caller how to focus it and what to show.
export function resolveExistingRunTarget(rawTarget, snap) {
  const raw = typeof rawTarget === "string" ? rawTarget.trim() : "";
  if (!raw) return null;
  const machine = typeof snap?.machine === "string" && snap.machine ? snap.machine : "";
  const qualified = raw.includes("/") ? raw : machine ? `${machine}/${raw}` : raw;
  if (Array.isArray(snap?.trashed) && snap.trashed.some((it) => it?.address === qualified)) return null;
  const pane = Array.isArray(snap?.panes) ? snap.panes.find((p) => p?.terminal === qualified) : null;
  const agent = Array.isArray(snap?.agents)
    ? snap.agents.find((a) => a?.address === qualified && a?.status !== "ended" && a?.state !== "ended")
    : null;
  const term = Array.isArray(snap?.terminals)
    ? snap.terminals.find(
        (x) =>
          x?.address === qualified &&
          !x?.labels?.["herdr.trashed"] &&
          x?.state !== "finished" &&
          x?.state !== "ended" &&
          x?.status !== "ended",
      )
    : null;
  if (!pane && !agent && !term) return null;
  const { local } = splitMachineAddress(qualified);
  const isAcp = Boolean(pane?.acp || agent?.acp || term?.acp || /^a[0-9a-z]/i.test(local));
  const hasPane = Boolean(pane?.pane || agent?.pane);
  const displayName = String(
    agent?.custom_name || pane?.custom_name || agent?.semantic_title || pane?.semantic_title || term?.name || "",
  ).trim();
  return { address: qualified, local: local || raw, raw, isAcp, hasPane, inAgents: Boolean(agent), displayName };
}

// Jumps to a resolved target: mounted panes / ACP agents / listed agents via
// `agent.focus`, an unmounted live CLI terminal via `terminal.keep` as a tab.
export function focusResolvedTarget(resolved, { run, setShared }) {
  if (!resolved || typeof run !== "function") return false;
  if (typeof setShared === "function") {
    try {
      setShared("agents.selected", resolved.address);
    } catch {}
  }
  if (resolved.hasPane || resolved.isAcp || resolved.inAgents) {
    run("agent.focus", { terminal: resolved.address });
  } else {
    run("terminal.keep", { terminal: resolved.address, place: "tab" });
  }
  return true;
}

// The agent address to run a task in ("current" mode): the focused pane's
// agent when live, else the snapshot-focused, shared-selected, or focused-info
// fallbacks. `agentsList`/`focusedInfo` come straight from the host snapshots.
export function pickFocusedAgent(agentsList, focusedInfo, selectedAddr) {
  const liveAgents = Array.isArray(agentsList)
    ? agentsList.filter((a) => a?.address && a.status !== "ended" && a.state !== "ended")
    : null;
  const liveSet = liveAgents ? new Set(liveAgents.map((a) => a.address)) : null;
  const termAddr =
    typeof focusedInfo?.terminal === "string" && focusedInfo.terminal.trim() ? focusedInfo.terminal.trim() : null;
  const agentAddr = typeof focusedInfo?.agent === "string" && focusedInfo.agent.trim() ? focusedInfo.agent.trim() : null;
  if (liveSet) {
    // 1) Currently focused tab/pane is a live ACP or CLI agent.
    if (termAddr && liveSet.has(termAddr)) return termAddr;
    // 2) An agent is marked focused in the agents snapshot (and not overridden by a plain shell tab).
    if (!termAddr) {
      const focAgent = liveAgents.find((a) => a.focused);
      if (focAgent?.address) return focAgent.address;
      if (selectedAddr && liveSet.has(selectedAddr)) return selectedAddr;
      if (agentAddr && liveSet.has(agentAddr)) return agentAddr;
    }
    return null;
  }
  return agentAddr || termAddr || selectedAddr || null;
}

export function jumpToAgentTooltip(liveTarget, tr) {
  const name = liveTarget.displayName ? ` (${liveTarget.displayName})` : "";
  return tr(
    `Jump to Agent ${liveTarget.address}${name}`,
    `跳转到 Agent ${liveTarget.address}${liveTarget.displayName ? `（${liveTarget.displayName}）` : ""}`,
  );
}

// Row tooltip: expanding the row also jumps to the agent when it is live.
export function runRowTooltip(isTrashView, liveTarget, tr) {
  if (!isTrashView && liveTarget) {
    return tr(
      `Click to view output & jump to Agent ${liveTarget.address}`,
      `点击查看执行输出并跳转到 Agent ${liveTarget.address}`,
    );
  }
  return tr("Click to inspect run output", "点击展开查看执行输出");
}

// The output viewer's "jump to agent" button, built with the pane-local miniBtn.
export function outputFocusBtn(miniBtn, runTargetRaw, liveTarget, tr, onFocus) {
  return miniBtn("cron-output-focus-agent", tr(`Agent ${runTargetRaw} ↗`, `跳转 ${runTargetRaw} ↗`), onFocus, {
    accent: true,
    tooltip: jumpToAgentTooltip(liveTarget, tr),
  });
}

// Renders a run's target badge: a clickable accent pill that jumps to the live
// agent, or plain muted `[target]` text when the agent no longer exists.
export function renderRunTargetBadge(ui, opts) {
  const { div, h_flex } = ui;
  const { runId, rawTarget, liveTarget, isTrashView, accent, theme, tr, withAlpha, onFocus } = opts;
  if (!rawTarget) return null;
  if (liveTarget) {
    return h_flex()
      .id(isTrashView ? `cron-trash-target-${runId}` : `cron-run-target-${runId}`)
      .flex_none()
      .h(18)
      .px(5)
      .gap(2)
      .items_center()
      .rounded(4)
      .bg(withAlpha(accent, "16") ?? theme.raised)
      .border_1()
      .border_color(withAlpha(accent, "44") ?? theme.border)
      .text_size(10.5)
      .font_medium()
      .text_color(accent)
      .cursor_pointer()
      .hover((s) => s.bg(withAlpha(accent, "2c") ?? theme.hover).text_color(theme.foreground))
      .tooltip(jumpToAgentTooltip(liveTarget, tr))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => {
        cx.stop_propagation();
        onFocus(cx);
      })
      .child(`${rawTarget} ↗`);
  }
  return div().flex_none().text_color(theme.dim ?? theme.muted).child(`[${rawTarget}]`);
}
