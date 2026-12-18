import { resolvePairUiState } from "@herdr/shared/pair.js";

/**
 * Renders the persistent top-bar `Pair` button using the explicit focused main session state.
 * Always displays the `Pair` brand label (`Pair` or `Pair · <sub-agent>`) across EN and zh-CN.
 */
export function renderTopPairButton({
  h_flex, div, svg, t, tr, alpha, space, spaces, agents, terminals, panes, focused, stop, openOverlay,
}) {
  const pairUi = typeof resolvePairUiState === "function"
    ? resolvePairUiState({
        spaces: typeof spaces === "function" ? spaces() : [],
        agents: typeof agents === "function" ? agents() : [],
        terminals: typeof terminals === "function" ? terminals() : [],
        panes: typeof panes === "function" ? panes() : [],
        focused: typeof focused === "function" ? focused() : null,
      })
    : { hasSpaces: Boolean(space), targetMain: null, bound: false, pairAgent: "", pairPhase: "", dotColor: null };
  const pairAccent = t.accent ?? "#3b82f6";
  const label = pairUi.bound ? `Pair · ${pairUi.pairAgent}` : "Pair";
  const tip = pairUi.bound
    ? tr(
        `Paired sub-agent: ${pairUi.pairAgent} (${pairUi.pairPhase || "ready"}). Click to manage Pair Mode.`,
        `当前已绑定副手：${pairUi.pairAgent}（${pairUi.pairPhase || "ready"}），点击管理 Pair 主从协同。`,
      )
    : pairUi.targetMain
      ? tr("Bind a 1-to-1 sub-agent to the focused main agent (Pair Mode)", "为当前聚焦的主智能体绑定 1 对 1 副手（Pair 主从协同）")
      : tr("Pair Mode: Start or focus a supported main agent first (click to pick an agent)", "Pair 主从协同：请先启动或聚焦受支持的主智能体（点击新建智能体）");

  return h_flex()
    .id("top-pair-btn")
    .h(26)
    .px(8)
    .gap(5)
    .flex_none()
    .items_center()
    .rounded(6)
    .bg(pairUi.bound ? (alpha(pairUi.dotColor, "20") ?? t.raised) : (alpha(pairAccent, "14") ?? t.chrome))
    .border_1()
    .border_color(pairUi.bound ? (alpha(pairUi.dotColor, "66") ?? t.border) : (alpha(pairAccent, "44") ?? t.border))
    .text_size(11.5)
    .font_medium()
    .text_color(pairUi.bound ? t.foreground : pairAccent)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover).text_color(t.foreground))
    .tooltip(tip)
    .on_mouse_down("left", stop)
    .on_click(() => {
      if (pairUi.targetMain) {
        openOverlay({ mod: "pair", kind: "dialog", width: 540, props: { main: pairUi.targetMain } });
        return;
      }
      openOverlay({ mod: "new-menu", kind: "popup", width: 250, height: 544, props: { pairGuide: true } });
    })
    .when(pairUi.bound && Boolean(pairUi.dotColor), (el) =>
      el.child(div().size(6).rounded(999).flex_none().bg(pairUi.dotColor)),
    )
    .when(!pairUi.bound, (el) =>
      el.child(svg("mods/workspace-chrome/git-compare.svg").size(12.5).flex_none().text_color(pairAccent)),
    )
    .child(label);
}

/** Renders the tab-bar background/pending update pill or spinner when an update is available. */
export function renderTopUpdateButton({ h_flex, div, svg, t, tr, stop, run, updates }) {
  const updateState = typeof updates === "function" ? updates() : null;
  if (!updateState) return null;
  const ui = updateState.ui ?? {};
  const app = updateState.app ?? {};
  const core = updateState.core ?? {};
  const machines = Array.isArray(updateState.machines) ? updateState.machines : [];
  const remoteUpdating = machines.some((m) => m?.updating);
  const remotePending = machines.filter((m) => m && (m.ready || m.raw_state === "needs_update"));
  const avail = updateState.available ?? null;
  const coreCanUpdate = Boolean(core.ready && (core.can_update ?? !core.managed));
  const busy = Boolean(updateState.updating || app.updating || ui.applying || core.updating || remoteUpdating);
  const hasUpdate = Boolean(avail || app.ready || ui.ready || coreCanUpdate || remotePending.length > 0);
  if (!busy && !hasUpdate) return null;
  const accent = t.accent ?? "#3b82f6";
  if (busy) {
    const busyTip = remoteUpdating
      ? tr("Syncing local and SSH remote updates…", "正在后台同步更新本机与远程主机…")
      : tr("Updating in background…", "正在后台更新中…");
    return h_flex()
      .id("top-update-btn")
      .size(26)
      .flex_none()
      .items_center()
      .justify_center()
      .rounded(6)
      .bg(t.raised ?? t.surface ?? "#27272a")
      .border_1()
      .border_color(t.border)
      .text_color(accent)
      .tooltip(busyTip)
      .child(svg("mods/workspace-chrome/spinner.svg").size(14).flex_none().spin(900));
  }
  const nextVer = avail?.version ?? app.ready ?? ui.ready ?? core.ready ?? remotePending[0]?.ready ?? core.version ?? "";
  const hasRemotes = machines.length > 0;
  const tip = app.ready
    ? (hasRemotes
        ? tr(
            `Herdr2 v${nextVer} is available. Click to update this computer and all SSH remote hosts in background.`,
            `发现新版本 v${nextVer}，点击后后台自动同步更新本机与所有 SSH 远程主机。`,
          )
        : tr(
            `Herdr2 v${nextVer} is available. Click to download and update in background.`,
            `发现新版本 v${nextVer}，点击后后台自动更新。`,
          ))
    : ui.ready
      ? tr(
          `UI hot-update v${nextVer} is available. Click to update live without restarting.`,
          `发现 UI 热更新 v${nextVer}，点击后后台自动免重启更新。`,
        )
      : coreCanUpdate
        ? (hasRemotes
            ? tr(
                `h2 Core v${nextVer} is available. Click to update local and all SSH remote hosts in background.`,
                `发现 Core 更新 v${nextVer}，点击后后台自动同步更新本机与所有 SSH 远程主机。`,
              )
            : tr(
                `h2 Core v${nextVer} is available. Click to update in background.`,
                `发现 Core 更新 v${nextVer}，点击后后台自动更新。`,
              ))
        : tr(
            `${remotePending.length} SSH remote host(s) need herdr2-core update${nextVer ? ` (v${nextVer})` : ""}. Click to sync in background.`,
            `检测到 ${remotePending.length} 台 SSH 远程主机需要更新 herdr2-core${nextVer ? `（v${nextVer}）` : ""}，点击后后台自动同步更新。`,
          );
  return h_flex()
    .id("top-update-btn")
    .h(26)
    .px(10)
    .gap(5)
    .flex_none()
    .items_center()
    .rounded(6)
    .bg(accent)
    .text_color(t.accent_foreground ?? "#ffffff")
    .text_size(12)
    .font_semibold()
    .tooltip(tip)
    .cursor_pointer()
    .hover((s) => s.opacity(0.9))
    .on_mouse_down("left", stop)
    .on_click(() => run("app.update"))
    .child(svg("frame/settings/refresh.svg").size(12).flex_none())
    .child(tr("Update", "更新"));
}
