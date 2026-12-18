// A pane's header, for layouts that frame their panes:
//   { "tab": "active", "pane": { "header": { "content": { "mod": "pane" } } } }
// Shows the program's icon (the app's program table), the agent's name or
// the terminal's title, the folder, and the agent's status; buttons split, zoom and close
// this pane. Props from the app: { pane, terminal }. Click: focus the pane.

import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { panes, terminals, spaces, props, run, h2, exec, openOverlay, theme, home, layout, settings, shared, keys, notify, window as appWindow } from "herdr";
import { formatTokens, formatElapsed, GIT_STATUS_ARGS, parseGitPorcelainV2, formatGitSummary } from "./git_helpers.js";
import { isSessionWorktree, mergeSessionWorktree } from "./worktree_merge.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const PAIR_SUPPORTED_CLI_KEYS = new Set(["claude", "codex", "antigravity", "agy", "zcode", "codebuddy", "codebuddy-code", "cbc", "codebuddy-cli", "dsh-tui", "dsh", "dst"]);

export function supportsPairMain(term, paneInfo = null) {
  if (!term && !paneInfo) return false;
  const lineageKind = String(term?.lineage?.kind || "").toLowerCase().replace("_", "-");
  if (lineageKind === "side-chat") return false;
  const role = term?.labels?.["pair.role"];
  if (role === "sub" || role === "reviewer" || role === "explorer") return false;
  if (String(term?.labels?.["drove.worker"] || "").trim() || String(term?.labels?.["drove.run"] || "").trim()) return false;
  if (String(term?.labels?.["pair.agent"] || "").trim()) return true;
  const addr = String(term?.address || paneInfo?.terminal || "").trim();
  const localAddr = addr.includes("/") ? addr.slice(addr.lastIndexOf("/") + 1) : addr;
  if (Boolean(term?.acp || paneInfo?.acp) || /^a\d+$/.test(localAddr)) return true;
  const prog = paneInfo?.program ?? term?.program ?? null;
  if (typeof prog?.pairCapable === "boolean") return prog.pairCapable;
  const progKey = String(prog?.key || term?.report?.app || "").trim().toLowerCase();
  return PAIR_SUPPORTED_CLI_KEYS.has(progKey);
}

function shortcutFor(action) {
  if (typeof keys !== "function" || !action) return "";
  const list = keys();
  if (!Array.isArray(list)) return "";
  const k = list.find((b) => b.section === "global" && b.action === action);
  if (!k?.keys?.trim()) return "";
  const mac = typeof appWindow === "function" && appWindow()?.platform === "macos";
  const names = mac ? { ctrl: "⌃", alt: "⌥", shift: "⇧", cmd: "⌘", fn: "fn" } : { ctrl: "Ctrl", alt: "Alt", shift: "Shift", cmd: "Super", fn: "Fn" };
  const alias = { secondary: mac ? "cmd" : "ctrl", super: "cmd", win: "cmd" };
  return k.keys.trim().split(/\s+/).map((stroke) => {
    const parts = stroke.split("-");
    let key = parts.pop();
    if (key === "") { key = "-"; parts.pop(); }
    const held = new Set(parts.map((m) => alias[m.toLowerCase()] ?? m.toLowerCase()));
    if (/^[A-Z]$/.test(key)) held.add("shift");
    const label = key.length === 1 ? key.toUpperCase() : key[0].toUpperCase() + key.slice(1).toLowerCase();
    return [...Object.keys(names).filter((m) => held.has(m)).map((m) => names[m]), label].join(mac ? "" : "+");
  }).join(" ");
}

function withShortcut(text, action) {
  const sc = shortcutFor(action);
  return sc ? `${text} (${sc})` : text;
}

// Match the first visible tab frame, including the active child of a stack.
function paneFrame(node) {
  if (!node || node.hidden) return null;
  if (node.content?.tab && node.content.pane) return node.content.pane;
  let children = node.children ?? [];
  if (node.type === "stack") {
    const visible = children.filter(child => !child.hidden);
    children = [visible.find(child => child.id === node.active) ?? visible[0]];
  }
  for (const child of children) {
    const frame = paneFrame(child);
    if (frame) return frame;
  }
  return null;
}

function icon(p, size, color) {
  if (!p?.icon) return null;
  return p.tint ? svg(p.icon).size(size).flex_none().text_color(color) : image(p.icon).w(size).h(size).flex_none();
}

function folder(cwd) {
  if (!cwd) return "";
  const h = home();
  return cwd === h ? "~" : cwd.startsWith(h + "/") ? "~" + cwd.slice(h.length) : cwd;
}

function buildWorkSummary(p, term, isAgent, displayName) {
  if (!isAgent) {
    const text = p.title && p.title !== displayName ? p.title : tr("Interactive terminal", "交互式终端");
    return { text, tone: "dim", tooltip: text };
  }
  const rawSt = p.manual_status ?? term?.manual_status ?? p.status ?? term?.status ?? "idle";
  const isPairWorker = term?.labels?.["pair.role"] === "sub" || term?.labels?.["pair.role"] === "reviewer";
  const st = isPairWorker && (rawSt === "blocked" || rawSt === "error")
    ? (Number(term?.turn ?? 0) > 0 ? "done" : "idle")
    : (isPairWorker && rawSt === "starting" ? "idle" : rawSt);
  const manual = Boolean(p.manual_status || term?.manual_status);
  const permTitle = !manual && term?.pending_permission?.title ? String(term.pending_permission.title).trim() : "";
  const micro = String(term?.micro_summary ?? p.micro_summary ?? "").trim();
  const semantic = String(term?.semantic_title ?? p.semantic_title ?? "").trim();
  const aiSummary = !manual
    ? String(p.status_reason ?? term?.status_reason ?? term?.ai_status_summary ?? p.ai_status_summary ?? "").trim()
    : "";
  const statusKind = !manual
    ? String(p.status_kind ?? term?.status_kind ?? term?.ai_status_kind ?? p.ai_status_kind ?? "").trim()
    : "";
  const turn = Number(term?.turn ?? 0);

  let text = "";
  let tone = "muted";
  const semPrefix = semantic && semantic !== displayName ? `${semantic} · ` : "";
  if (permTitle) {
    text = tr(`Waiting approval: ${permTitle}`, `等待审批：${permTitle}`);
    tone = "blocked";
  } else if (st === "blocked" && aiSummary) {
    text = statusKind === "error"
      ? tr(`Error: ${aiSummary}`, `异常：${aiSummary}`)
      : tr(`Needs you: ${aiSummary}`, `待确认：${aiSummary}`);
    tone = "blocked";
  } else if (micro) {
    const prefix = semPrefix && !micro.startsWith(semantic) ? semPrefix : "";
    text = `${prefix}${micro}`;
    tone = st === "working" ? "working" : st === "blocked" ? "blocked" : st === "done" ? "done" : "muted";
  } else if (aiSummary) {
    text = `${semPrefix}${aiSummary}`;
    tone = st === "blocked" ? "blocked" : st === "done" ? "done" : st === "working" ? "working" : "muted";
  } else if (st === "working") {
    const base = turn > 0
      ? tr(`Working on turn ${turn}…`, `正在执行中（第 ${turn} 轮）…`)
      : tr("Working in progress…", "正在执行任务…");
    text = `${semPrefix}${base}`;
    tone = "working";
  } else if (st === "done") {
    text = `${semPrefix}${tr("Completed — ready to inspect changes", "本轮已完成，可检视改动 Diff")}`;
    tone = "done";
  } else if (st === "blocked") {
    text = `${semPrefix}${tr("Paused — reply or confirm to advance", "已暂停，需你的具体确认或输入后继续")}`;
    tone = "blocked";
  } else if (st === "ended") {
    text = tr("Session ended", "会话已结束");
    tone = "dim";
  } else {
    text = semantic
      ? `${semantic} · ${tr("Idle, ready for next prompt", "空闲中，随时可发新指令")}`
      : tr("Idle — ready for next prompt", "空闲中，随时可发新指令");
    tone = "dim";
  }

  const tipLines = [];
  if (semantic) tipLines.push(tr(`Task: ${semantic}`, `任务：${semantic}`));
  tipLines.push(text);
  if (manual) {
    tipLines.push(tr("Manual status · resumes auto-detect on next action", "手动设置状态 · 有新操作后自动恢复实时识别"));
  } else if (st === "blocked") {
    tipLines.push(tr("Locked until you submit a reply, confirm, or approve", "待确认锁定中 · 产生具体操作后自动进入下一状态"));
  }
  if (turn > 0) tipLines.push(tr(`Turn ${turn}`, `当前第 ${turn} 轮`));
  return { text, tone, tooltip: tipLines.join("\n") };
}

export default class Pane extends View {
  init(_props, cx) {
    this.hovered = false;
    this.editing = false;
    this.editingTerminal = null;
    this.renameText = "";
    this.localWorkingSince = {};
    this.localWorkMs = {};
    this.gitStatus = null;
    this.gitKey = "";
    this.gitLoading = false;
    this.gitLastAt = 0;
    this.renameInput = InputState.new({
      placeholder: tr("Pane name (empty: default)", "分栏名称（留空恢复默认）"),
    });
    this.renameInput.on("change", () => {
      this.renameText = this.renameInput.value();
    });
    this.renameInput.on("submit", (_e, cx) => this.commitRename(cx));
    this.renameInput.on("blur", (_e, cx) => this.commitRename(cx));
    this.handle = cx?.focus_handle?.() ?? null;
    this.refreshGit(cx, true);
    cx?.timer?.every?.(1000, (tcx) => {
      const p = this.me();
      if (p?.status === "working" && (p.acp || p.structured || p.program?.agent)) {
        tcx?.notify?.();
      }
    });
    cx?.timer?.every?.(8000, (tcx) => this.refreshGit(tcx, false));
  }

  gitScope(p) {
    const cwd = String(p?.cwd || "").trim();
    if (!cwd) return null;
    const addr = String(p?.terminal || "");
    const slash = addr.indexOf("/");
    const on = slash > 0 ? addr.slice(0, slash) : (spaces().find((s) => s.active)?.machine ?? null);
    return { cwd, on };
  }

  refreshGit(cx, force = false) {
    if (this.gitLoading || typeof exec !== "function" || typeof cx?.spawn !== "function") return;
    const p = this.me();
    const scope = this.gitScope(p);
    if (!scope) return;
    const syncToken = String(shared("checkpoint.sync") ?? "");
    const key = `${scope.on ?? ""}|${scope.cwd}|${p?.status ?? ""}|${syncToken}`;
    const now = Date.now();
    if (!force && this.gitKey === key && now - this.gitLastAt < 6000) return;
    this.gitKey = key;
    this.gitLoading = true;
    this.gitLastAt = now;
    cx.spawn(async (acx) => {
      try {
        const res = await exec("git", GIT_STATUS_ARGS, scope.on ? { cwd: scope.cwd, on: scope.on } : { cwd: scope.cwd });
        if (this.gitKey !== key) return;
        if (res && res.code === 0) {
          this.gitStatus = parseGitPorcelainV2(res.stdout);
        } else {
          this.gitStatus = { ok: false };
        }
      } catch {
        if (this.gitKey === key) this.gitStatus = { ok: false };
      } finally {
        this.gitLoading = false;
        acx?.notify?.();
      }
    });
  }

  agentElapsed(key, status, workingSince, workMs, totalWorkMs, now) {
    const hasWs = typeof workingSince === "number" && workingSince > 0;
    const hasWork = typeof workMs === "number" && workMs >= 0;
    if (status === "working") {
      const start = hasWs ? workingSince : (this.localWorkingSince[key] ?? (this.localWorkingSince[key] = now));
      const ms = Math.max(0, now - start);
      this.localWorkMs[key] = ms;
      return { ms, totalMs: Math.max(ms, Number(totalWorkMs) || 0), working: true, ran: true };
    }
    if (this.localWorkingSince[key]) {
      if (!hasWork) {
        this.localWorkMs[key] = Math.max(this.localWorkMs[key] ?? 0, now - this.localWorkingSince[key]);
      }
      delete this.localWorkingSince[key];
    }
    if (hasWork) {
      this.localWorkMs[key] = workMs;
      return { ms: workMs, totalMs: Math.max(workMs, Number(totalWorkMs) || 0), working: false, ran: true };
    }
    if (typeof this.localWorkMs[key] === "number") {
      const ms = this.localWorkMs[key];
      return { ms, totalMs: Math.max(ms, Number(totalWorkMs) || 0), working: false, ran: true };
    }
    return { ms: 0, totalMs: Number(totalWorkMs) || 0, working: false, ran: false };
  }

  startRename(terminal, current, cx) {
    if (!terminal) return;
    this.editing = true;
    this.editingTerminal = terminal;
    this.renameText = current ?? "";
    this.renameInput.set_value(this.renameText);
    if (this.renameText) {
      this.renameInput.set_selected_range({ start: 0, end: this.renameText.length });
    }
    this.renameInput.focus();
    cx?.notify?.();
  }

  commitRename(cx) {
    if (!this.editing || !this.editingTerminal) return;
    const terminal = this.editingTerminal;
    const name = this.renameText.trim();
    this.editing = false;
    this.editingTerminal = null;
    run("agent.rename", { terminal, name });
    cx?.notify?.();
  }

  cancelRename(cx) {
    if (!this.editing) return;
    this.editing = false;
    this.editingTerminal = null;
    this.handle?.focus?.();
    cx?.notify?.();
  }

  me() {
    return panes().find((p) => p.pane === props()?.pane);
  }

  button(t, id, icon, command, args, tip = null, danger = false) {
    return div()
      .id(id)
      .p(3)
      .rounded(4)
      .text_color(t.dim)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover).text_color(danger ? (t.blocked ?? "#ef4444") : t.foreground))
      .when(Boolean(tip), (el) => el.tooltip(tip))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => {
        cx.stop_propagation();
        run(command, args);
      })
      .child(svg(`mods/pane/${icon}.svg`).size(14));
  }

  render(cx) {
    const t = theme();
    const p = this.me();
    if (!p) return div();
    const isAcp = Boolean(p.acp);
    const isStructured = isAcp || Boolean(p.structured);
    const isTermAgent = !isAcp && Boolean(p.structured || p.program?.agent);
    const isAgent = isAcp || isTermAgent;
    const term = p.terminal ? terminals().find((x) => x.address === p.terminal) : null;
    const parent = term?.parent ? terminals().find((x) => x.address === term.parent) : null;
    const rawLineageParent = (term?.lineage?.parent || "").trim();
    const curSlash = typeof p.terminal === "string" ? p.terminal.lastIndexOf("/") : -1;
    const lineageParent = rawLineageParent
      ? (!rawLineageParent.includes("/") && curSlash > 0 ? `${p.terminal.slice(0, curSlash + 1)}${rawLineageParent}` : rawLineageParent)
      : null;
    const rawTermParent = typeof term?.parent === "string" ? term.parent.trim() : "";
    const termParentAddr = rawTermParent
      ? (!rawTermParent.includes("/") && curSlash > 0 ? `${p.terminal.slice(0, curSlash + 1)}${rawTermParent}` : rawTermParent)
      : null;
    const upstreamAddr = lineageParent || parent?.address || termParentAddr || null;
    const upstreamTerm = upstreamAddr
      ? (parent?.address === upstreamAddr ? parent : terminals().find((x) => x.address === upstreamAddr) ?? null)
      : null;
    const upstreamCustom = upstreamTerm?.labels?.["herdr.name"] || upstreamTerm?.name || null;
    const upstreamLabel = upstreamCustom && upstreamCustom !== upstreamAddr
      ? `${upstreamCustom} (${upstreamAddr})`
      : upstreamAddr;
    const rawLineageKind = String(term?.lineage?.kind || "").toLowerCase();
    const lineageKindInfo = rawLineageKind === "fork"
      ? { label: tr("Fork", "会话分叉"), color: "#a855f7", tip: tr("Forked session from upstream", "由上游会话分叉而来") }
      : rawLineageKind === "side-chat" || rawLineageKind === "side_chat"
        ? { label: tr("Side Chat", "旁路讨论"), color: "#14b8a6", tip: tr("Read-only side-channel discussion", "隔离的旁路讨论会话") }
        : rawLineageKind === "handoff"
          ? { label: tr("Handoff", "上下文接力"), color: "#3b82f6", tip: tr("Context handoff from upstream", "由上游会话上下文接力而来") }
          : null;
    const worktreePath = term?.lineage?.worktree_path || null;
    const sessionWorktree = isSessionWorktree(term);
    const worktreeMerged = sessionWorktree && Boolean(term?.lineage?.worktree_merged);
    const tabPaneCount = panes().filter((x) => x.tab === p.tab).length;
    const singleStructuredTab = isStructured && tabPaneCount <= 1;
    const customName = p.custom_name || term?.labels?.["herdr.name"];
    const name = isStructured
      ? (customName || term?.name || term?.template || p.program?.name || p.title || p.terminal || "Agent")
      : (customName || ((p.program?.agent || p.program?.shell) && p.program.name) || p.title || p.program?.name || "shell");
    const isEditing = this.editing && Boolean(p.terminal) && this.editingTerminal === p.terminal;
    const pic = icon(p.program, 14, t.dim);
    const isPairWorker = term?.labels?.["pair.role"] === "sub" || term?.labels?.["pair.role"] === "reviewer";
    const st = isPairWorker && (p.status === "blocked" || p.status === "error")
      ? (Number(term?.turn ?? 0) > 0 ? "done" : "idle")
      : (isPairWorker && p.status === "starting" ? "idle" : p.status);
    const pane = p.pane;
    const usage = p.context_usage ?? term?.context_usage ?? null;
    const hasUsage = (isAcp || isStructured) && usage && typeof usage.size === "number" && usage.size > 0;
    const showViewToggle = !isAcp && Boolean(p.terminal) && (isStructured || Boolean(p.program?.agent) || this.hovered);
    const pct = hasUsage ? Math.min(100, Math.round(((usage.used ?? 0) / usage.size) * 100)) : 0;
    const pctColor = pct >= 85 ? (t.blocked ?? "#ef4444") : pct >= 65 ? (t.done ?? "#f59e0b") : t.muted;
    const alpha = (hex, a) => (typeof hex === "string" && /^#[0-9a-fA-F]{6}$/.test(hex) ? hex + a : null);
    const accent = t.accent ?? "#3b82f6";
    const showHandoffBtns = Boolean(p.terminal) && st !== "ended" && (isAgent || isStructured || Boolean(lineageParent));
    const headerPill = (id, label, iconPath, command, args, tip, highlighted = false) =>
      h_flex()
        .id(id)
        .flex_none()
        .h(20)
        .px(6)
        .gap(4)
        .items_center()
        .rounded(6)
        .bg(highlighted ? (alpha(accent, "18") ?? t.raised) : t.raised)
        .border_1()
        .border_color(highlighted ? (alpha(accent, "66") ?? t.border) : t.border)
        .text_size(10.5)
        .font_medium()
        .text_color(highlighted ? accent : t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(highlighted ? (alpha(accent, "2a") ?? t.hover) : t.hover).text_color(highlighted ? accent : t.foreground))
        .when(Boolean(tip), (el) => el.tooltip(tip))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          run(command, args);
        })
        .when(Boolean(iconPath), (el) => el.child(svg(iconPath).size(11).flex_none().when(highlighted, (s) => s.text_color(accent))))
        .child(label);
    const elapsedKey = p.terminal || pane;
    if (!isAgent) {
      delete this.localWorkingSince[elapsedKey];
      delete this.localWorkMs[elapsedKey];
    }
    const elapsed = isAgent
      ? this.agentElapsed(
          elapsedKey,
          st,
          p.working_since ?? term?.working_since,
          p.work_ms ?? term?.work_ms,
          p.total_work_ms ?? term?.total_work_ms,
          Date.now(),
        )
      : null;
    const timeTooltip = (info) => {
      if (!info) return "";
      const cur = formatElapsed(info.ms);
      const base = info.working
        ? tr(`Execution time: ${cur} (running)`, `执行时间：${cur}（运行中）`)
        : info.ran
          ? tr(`Execution time: ${cur}`, `执行时间：${cur}`)
          : tr("Execution time: 0:00 (idle)", "执行时间：0:00（尚未执行）");
      if (info.totalMs > info.ms + 1000) {
        return `${base} · ${tr(`Total ${formatElapsed(info.totalMs)}`, `累计 ${formatElapsed(info.totalMs)}`)}`;
      }
      return base;
    };
    const bottom = paneFrame(layout())?.header?.position === "bottom";
    // Trigger git refresh lazily when cwd / status / checkpoint sync changes.
    this.refreshGit(cx, false);
    const workSummary = buildWorkSummary(p, term, isAgent, name);
    const gitSummary = formatGitSummary(this.gitStatus, p.branch, tr);
    const workDotColor =
      workSummary.tone === "working"
        ? (t.working ?? accent)
        : workSummary.tone === "blocked"
          ? (t.blocked ?? "#f59e0b")
          : workSummary.tone === "done"
            ? (t.done ?? "#22c55e")
            : t.dim;
    const gitColor =
      gitSummary?.statusKind === "conflict"
        ? "#ef4444"
        : gitSummary?.statusKind === "dirty"
          ? "#f59e0b"
          : gitSummary?.statusKind === "clean"
            ? (t.done ?? "#22c55e")
            : t.muted;
    const topRow = h_flex()
      .w_full()
      .h(30)
      .px(10)
      .gap(8)
      .items_center()
      .when(!singleStructuredTab && Boolean(pic), (el) => el.child(pic))
      .when(!singleStructuredTab && isEditing, (el) =>
        el.child(
          div()
            .flex_none()
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_key_down((e, cx) => {
              if (e.key === "escape") {
                cx.stop_propagation();
                this.cancelRename(cx);
              }
            })
            .child(
              Input.new(this.renameInput)
                .id(`ph-ren-input-${pane}`)
                .w(160)
                .h(22)
                .px(6)
                .rounded(4)
                .border_1()
                .border_color(t.accent ?? t.border)
                .bg(t.raised)
                .text_size(11.5)
                .text_color(t.foreground),
            ),
        ),
      )
      .when(!singleStructuredTab && !isEditing, (el) =>
        el.child(
          div()
            .id(`ph-name-${pane}`)
            .flex_none()
            .truncate()
            .max_w(220)
            .font_medium()
            .text_color(t.foreground)
            .when(Boolean(p.terminal), (el) =>
              el.on_mouse_down("left", (e, cx) => {
                if (e?.click_count === 2) {
                  cx.stop_propagation();
                  this.startRename(p.terminal, customName ?? name, cx);
                }
              }),
            )
            .child(name),
        ),
      )
      .when(!singleStructuredTab && !isEditing && Boolean(p.terminal) && (tabPaneCount > 1 || this.hovered), (el) =>
        el.child(
          div()
            .id(`ph-ren-${pane}`)
            .p(2)
            .rounded(4)
            .flex_none()
            .cursor_pointer()
            .text_color(t.dim)
            .hover((s) => s.bg(t.hover).text_color(t.foreground))
            .tooltip(tr("Rename pane", "重命名分栏"))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => {
              cx.stop_propagation();
              this.startRename(p.terminal, customName ?? name, cx);
            })
            .child(svg("mods/workspace-chrome/square-pen.svg").size(12)),
        ),
      )
      .when(isAcp, el => el.child(
        div()
          .id(`ph-type-${pane}`)
          .flex_none()
          .px(5)
          .h(16)
          .flex()
          .items_center()
          .rounded(4)
          .bg(alpha(accent, "22") ?? t.raised)
          .border_1()
          .border_color(alpha(accent, "66") ?? t.border)
          .text_size(10)
          .font_semibold()
          .text_color(accent)
          .tooltip(tr("ACP Agent", "ACP 智能体"))
          .child("ACP"),
      ))
      .when(isTermAgent, el => el.child(
        div()
          .id(`ph-type-${pane}`)
          .flex_none()
          .px(5)
          .h(16)
          .flex()
          .items_center()
          .rounded(4)
          .bg(isStructured ? (alpha(accent, "22") ?? t.raised) : t.raised)
          .border_1()
          .border_color(isStructured ? (alpha(accent, "66") ?? t.border) : t.border)
          .text_size(10)
          .font_semibold()
          .text_color(isStructured ? accent : t.muted)
          .tooltip(isStructured ? tr("Terminal Agent (Structured View)", "终端智能体（结构化视图）") : tr("Terminal Agent", "终端智能体"))
          .child(tr("CLI", "终端")),
      ))
      .when((isAgent || isStructured) && Boolean(p.terminal), (el) =>
        el.child(
          div()
            .id(`ph-addr-${pane}`)
            .flex_none()
            .px(5)
            .py(1)
            .rounded(4)
            .bg(t.raised)
            .border_1()
            .border_color(t.border)
            .text_size(10.5)
            .text_color(t.muted)
            .tooltip(tr(`Agent ID: ${p.terminal}`, `智能体编号：${p.terminal}`))
            .child(p.terminal),
        ),
      )
      .when(Boolean(lineageKindInfo), (el) =>
        el.child(
          div()
            .id(`ph-kind-${pane}`)
            .flex_none()
            .px(5)
            .h(18)
            .flex()
            .items_center()
            .rounded(4)
            .bg(alpha(lineageKindInfo.color, "20") ?? t.raised)
            .border_1()
            .border_color(alpha(lineageKindInfo.color, "66") ?? t.border)
            .text_size(10)
            .font_semibold()
            .text_color(lineageKindInfo.color)
            .tooltip(lineageKindInfo.tip)
            .child(lineageKindInfo.label),
        ),
      )
      .when(Boolean(worktreePath), (el) =>
        el.child(
          div()
            .id(`ph-wt-${pane}`)
            .flex_none()
            .px(5)
            .h(18)
            .flex()
            .items_center()
            .rounded(4)
            .bg(alpha(worktreeMerged ? "#22c55e" : "#f59e0b", "20") ?? t.raised)
            .border_1()
            .border_color(alpha(worktreeMerged ? "#22c55e" : "#f59e0b", "66") ?? t.border)
            .text_size(10)
            .font_semibold()
            .text_color(worktreeMerged ? "#22c55e" : "#f59e0b")
            .tooltip(worktreeMerged
              ? tr("Merged into origin; worktree cleans up when session closes", "已合入主分支，关闭会话时自动清理")
              : tr(`Isolated Git Worktree: ${worktreePath}`, `独立 Git Worktree 隔离目录：${worktreePath}`))
            .child("Worktree"),
        ),
      )
      .when(Boolean(upstreamAddr), (el) =>
        el.child(
          h_flex()
            .id(`ph-lin-${pane}`)
            .flex_none()
            .h(20)
            .px(6)
            .gap(3)
            .items_center()
            .rounded(5)
            .bg(alpha(accent, "14") ?? t.raised)
            .border_1()
            .border_color(alpha(accent, "44") ?? t.border)
            .text_size(10.5)
            .font_medium()
            .text_color(accent)
            .cursor_pointer()
            .hover((s) => s.bg(alpha(accent, "28") ?? t.hover).text_color(t.foreground))
            .tooltip(tr(`Click to return to upstream agent ${upstreamAddr}`, `点击返回上游智能体 ${upstreamAddr}`))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => {
              cx.stop_propagation();
              run("agent.focus", { terminal: upstreamAddr });
            })
            .child(tr(`↳ from ${upstreamLabel}`, `↳ 来自 ${upstreamLabel}`)),
        ),
      )
      .child(div().flex_1().min_w(0).truncate().text_color(t.dim).child(folder(p.cwd)))
      .when(isAgent && !isStructured && st !== "ended" && Boolean(p.terminal), el => {
        const isPolishing = shared("polish.active") === p.terminal;
        const isPredicting = shared("predict.active") === p.terminal;
        const polishUndoMap = shared("polish.undo");
        const canUndoPolish = !isPolishing && Boolean(polishUndoMap && typeof polishUndoMap === "object" && polishUndoMap[p.terminal]);
        return el
          .child(
            h_flex()
              .id(`ph-predict-${pane}`)
              .flex_none()
              .h(20)
              .px(7)
              .gap(4)
              .items_center()
              .rounded(6)
              .bg(alpha("#0ea5e9", isPredicting ? "2e" : "18") ?? t.raised)
              .border_1()
              .border_color(alpha("#0ea5e9", isPredicting ? "99" : "55") ?? t.border)
              .text_size(11)
              .font_medium()
              .text_color("#0ea5e9")
              .cursor_pointer()
              .hover((s) => s.bg(alpha("#0ea5e9", "2e") ?? t.hover))
              .tooltip(withShortcut(tr("Predict next prompt or complete current CLI input with Core AI", "使用 Core AI 预测下一步提示词或补全当前 CLI 输入"), "prompt.predict"))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click((_e, cx) => {
                cx.stop_propagation();
                if (!isPolishing) run("prompt.predict", { terminal: p.terminal, bypass_cache: isPredicting });
              })
              .child(
                isPredicting
                  ? svg("mods/workspace-chrome/spinner.svg").size(11).flex_none().spin(900).text_color("#0ea5e9")
                  : svg("mods/peek/zap.svg").size(11).flex_none().text_color("#0ea5e9"),
              )
              .child(isPredicting ? tr("Predicting…", "预测中…") : tr("Predict", "预测")),
          )
          .child(
            h_flex()
              .id(`ph-polish-${pane}`)
              .flex_none()
              .h(20)
              .px(7)
              .gap(4)
              .items_center()
              .rounded(6)
              .bg(alpha("#a855f7", isPolishing ? "2e" : "1a") ?? t.raised)
              .border_1()
              .border_color(alpha("#a855f7", isPolishing ? "99" : "55") ?? t.border)
              .text_size(11)
              .font_medium()
              .text_color("#a855f7")
              .cursor_pointer()
              .hover((s) => s.bg(alpha("#a855f7", "2e") ?? t.hover))
              .tooltip(withShortcut(tr("Polish current CLI input in-place with Core AI", "使用 Core AI 直接润色当前 CLI Agent 中的输入"), "prompt.polish"))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click((_e, cx) => {
                cx.stop_propagation();
                if (!isPolishing) run("prompt.polish", { terminal: p.terminal });
              })
              .child(
                isPolishing
                  ? svg("mods/workspace-chrome/spinner.svg").size(11).flex_none().spin(900).text_color("#a855f7")
                  : svg("mods/peek/sparkles.svg").size(11).flex_none().text_color("#a855f7"),
              )
              .child(isPolishing ? tr("Polishing…", "润色中…") : tr("Polish", "润色输入")),
          )
          .when(canUndoPolish, (e2) =>
            e2.child(
              h_flex()
                .id(`ph-polish-undo-${pane}`)
                .flex_none()
                .h(20)
                .px(7)
                .gap(4)
                .items_center()
                .rounded(6)
                .bg(t.raised)
                .border_1()
                .border_color(alpha("#a855f7", "55") ?? t.border)
                .text_size(11)
                .font_medium()
                .text_color(t.foreground)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover))
                .tooltip(withShortcut(tr("Undo last polish and restore original input", "撤销本次润色并恢复润色前的内容"), "prompt.polish_undo"))
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .on_click((_e, cx) => {
                  cx.stop_propagation();
                  run("prompt.polish_undo", { terminal: p.terminal });
                })
                .child(tr("↩ Undo", "↩ 反悔恢复")),
            ),
          );
      })
      .when(Boolean(p.terminal) && sessionWorktree && !worktreeMerged && !lineageParent, (el) =>
        el.child(
          h_flex()
            .id(`ph-wt-merge-${pane}`)
            .flex_none()
            .h(20)
            .px(6)
            .gap(4)
            .items_center()
            .rounded(6)
            .bg(alpha(accent, "18") ?? t.raised)
            .border_1()
            .border_color(alpha(accent, "66") ?? t.border)
            .text_size(10.5)
            .font_medium()
            .text_color(accent)
            .cursor_pointer()
            .hover((s) => s.bg(alpha(accent, "2a") ?? t.hover))
            .tooltip(tr("Merge this session worktree back into the origin checkout", "把当前会话 worktree 合回主分支"))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => {
              cx.stop_propagation();
              const address = String(p.terminal || "");
              const slash = address.indexOf("/");
              const machine = slash > 0 ? address.slice(0, slash) : null;
              mergeSessionWorktree({ address, machine, h2, run, tr })
                .then((res) => {
                  if (typeof notify === "function") {
                    notify({
                      title: res.ok ? tr("Worktree merged", "Worktree 已合回") : tr("Worktree merge", "Worktree 合回"),
                      body: res.message,
                      level: res.ok ? "success" : res.status === "conflict_delegated" ? "warning" : "error",
                    });
                  }
                })
                .catch((e) => {
                  if (typeof notify === "function") {
                    notify({ title: tr("Worktree merge failed", "Worktree 合回失败"), body: String(e?.message || e), level: "error" });
                  }
                });
            })
            .child(tr("Merge", "合回主分支")),
        ),
      )
      .when(showHandoffBtns && Boolean(lineageParent), (el) =>
        el.child(
          headerPill(
            `ph-merge-${pane}`,
            tr("Merge", "合回"),
            "mods/peek/corner-up-right.svg",
            "agent.handoff",
            worktreePath
              ? { source: p.terminal, kind: "merge-back" }
              : { source: p.terminal, into: lineageParent, kind: "merge-back" },
            worktreePath
              ? tr(`Notify ${lineageParent} to merge Worktree branch (keeps worktree)`, `通知 ${lineageParent} 合并 Worktree 分支代码（保留 Worktree 与分支）`)
              : tr(`Merge conclusions back into ${lineageParent}`, `一键将结论合回 ${lineageParent}`),
            true,
          ),
        ),
      )
      .when(
        showHandoffBtns && supportsPairMain(term, p),
        (el) => {
          const pairAgent = String(term?.labels?.["pair.agent"] || "").trim();
          const pairKind = String(term?.labels?.["pair.kind"] || "acp").trim().toLowerCase() === "cli" ? "CLI" : "ACP";
          const pairStatus = String(term?.labels?.["pair.status"] || "").trim().toLowerCase();
          const pairTakeover = term?.labels?.["pair.takeover"] === "1";
          const pairPhase = String(term?.labels?.["pair.phase"] || (pairTakeover ? "taken_over" : pairStatus) || "").trim().toLowerCase();
          const pairSubRaw = String(term?.labels?.["pair.sub"] || "").trim();
          const addrStr = String(p.terminal || "");
          const slashIdx = addrStr.lastIndexOf("/");
          const pairSubFull = pairSubRaw
            ? (!pairSubRaw.includes("/") && slashIdx > 0 ? `${addrStr.slice(0, slashIdx + 1)}${pairSubRaw}` : pairSubRaw)
            : "";
          const pairRevAgent = String(term?.labels?.["pair.reviewer.agent"] || "").trim();
          const pairRevRaw = String(term?.labels?.["pair.reviewer"] || "").trim();
          const pairRevFull = pairRevRaw
            ? (!pairRevRaw.includes("/") && slashIdx > 0 ? `${addrStr.slice(0, slashIdx + 1)}${pairRevRaw}` : pairRevRaw)
            : "";
          const bound = Boolean(pairAgent);
          const dotColor = pairPhase === "dispatching"
            ? "#3b82f6"
            : pairPhase === "reviewing"
              ? "#06b6d4"
              : ["blocked", "changes_requested", "pending", "taken_over", "rejected"].includes(pairPhase)
                ? "#f59e0b"
                : ["error", "verify_failed", "workspace_changed", "recovery_failed", "timeout"].includes(pairPhase)
                  ? "#ef4444"
                  : "#22c55e";
          const statusSuffix = pairPhase === "dispatching"
            ? tr(" · coding…", " · 编码中…")
            : pairPhase === "reviewing"
              ? tr(" · reviewing…", " · 审查中…")
              : pairPhase === "blocked"
                ? tr(" · blocked", " · 待确认")
                : pairPhase === "taken_over"
                  ? tr(" · takeover", " · 主会话接管")
                  : pairPhase === "pending"
                    ? tr(" · pending", " · 待合入")
                    : pairPhase === "changes_requested" || pairPhase === "rejected"
                      ? tr(" · rework", " · 返修中")
                      : pairPhase === "verify_failed"
                        ? tr(" · verify failed", " · 验证失败")
                        : ["workspace_changed", "recovery_failed"].includes(pairPhase)
                          ? tr(" · needs attention", " · 待处理")
                          : pairPhase === "error" || pairPhase === "timeout"
                            ? tr(" · error", " · 异常")
                            : "";
          const label = bound
            ? `${tr("Pair", "副手")} · ${pairAgent}${pairRevAgent ? ` + ${tr("Rev", "审")}:${pairRevAgent}` : ""}${statusSuffix}`
            : tr("+ Pair", "+ 副手");
          const tip = bound
            ? (pairSubFull && (pairStatus === "dispatching" || pairStatus === "blocked")
              ? tr(`Click to Peek live ${pairKind} sub-agent (${pairSubFull}); right-click to manage Pair`, `点击直接 Peek ${pairKind} 副手 (${pairSubFull})；右键管理主从配置`)
              : tr(`Paired ${pairKind} sub-agent: ${pairAgent} (${pairPhase || "ready"}). Click to manage or Peek.`, `已绑定 ${pairKind} 副手：${pairAgent}（${pairPhase || "ready"}）。点击配置、Peek 或回滚。`))
            : tr("Bind a paired ACP or CLI sub-agent to this main session (1-to-1 Pair Mode)", "为当前主会话绑定一个 ACP 或 CLI 副 Agent（1 对 1 主从协同）");
          return el.child(
            h_flex()
              .id(`ph-pair-${pane}`)
              .flex_none()
              .h(20)
              .px(7)
              .gap(4)
              .items_center()
              .rounded(6)
              .bg(bound ? (alpha(dotColor, "22") ?? t.raised) : (alpha(accent, "18") ?? t.raised))
              .border_1()
              .border_color(bound ? (alpha(dotColor, "66") ?? t.border) : (alpha(accent, "55") ?? t.border))
              .text_size(11)
              .font_semibold()
              .text_color(bound ? t.foreground : accent)
              .cursor_pointer()
              .hover((s) => s.bg(bound ? t.hover : (alpha(accent, "2a") ?? t.hover)).text_color(bound ? t.foreground : accent))
              .tooltip(tip)
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_mouse_down("right", (_e, cx) => {
                cx.stop_propagation();
                openOverlay({ mod: "pair", kind: "dialog", width: 540, props: { main: p.terminal } });
              })
              .on_click((_e, cx) => {
                cx.stop_propagation();
                if (bound && pairSubFull && (pairStatus === "dispatching" || pairStatus === "blocked")) {
                  run("terminal.peek", { terminal: pairSubFull });
                } else if (bound && pairRevFull && pairStatus === "reviewing") {
                  run("terminal.peek", { terminal: pairRevFull });
                } else {
                  openOverlay({ mod: "pair", kind: "dialog", width: 540, props: { main: p.terminal } });
                }
              })
              .when(bound, (s) => s.child(div().size(6).rounded(999).flex_none().bg(dotColor)))
              .when(!bound, (s) => s.child(svg("mods/workspace-chrome/git-compare.svg").size(11).flex_none().text_color(accent)))
              .child(label),
          );
        },
      )
      .when(showHandoffBtns, (el) =>
        el.child(
          headerPill(
            `ph-side-${pane}`,
            tr("Side", "旁路"),
            "mods/peek/messages-square.svg",
            "agent.handoff",
            { source: p.terminal, kind: "side-chat" },
            tr("Open Side Chat in the right panel (read-only)", "在右侧面板打开旁路讨论（只读参谋，不改代码）"),
          ),
        ),
      )
      .when(showHandoffBtns && String(term?.lineage?.kind || "").toLowerCase().replace("_", "-") !== "side-chat", (el) =>
        el.child(
          headerPill(
            `ph-fork-${pane}`,
            tr("Fork", "分叉"),
            "mods/workspace-chrome/git-branch.svg",
            "agent.handoff",
            { source: p.terminal, kind: "fork" },
            tr("Fork Session (optional Git Worktree isolation)", "会话分叉（支持原生无损克隆与可选 Worktree 隔离）"),
          ),
        ),
      )
      .when(showHandoffBtns, (el) =>
        el.child(
          headerPill(
            `ph-ho-${pane}`,
            tr("Handoff", "接力"),
            "mods/peek/corner-up-right.svg",
            "agent.handoff",
            { source: p.terminal, kind: "handoff" },
            withShortcut(tr("Context Handoff to another agent / provider", "上下文接力给其他 Agent 或模型继续执行"), "agent.handoff"),
          ),
        ),
      )
      .when(showHandoffBtns, (el) =>
        el.child(
          headerPill(
            `ph-send-ctx-${pane}`,
            tr("Send Context", "发送上下文"),
            "mods/peek/send.svg",
            "agent.handoff",
            { source: p.terminal, kind: "send-context" },
            tr(
              "Send recent conversation context (with optional note) directly to an open CLI or ACP agent",
              "将当前会话的近期上下文直接发送给已开启的 CLI / ACP Agent（可附带备注信息）",
            ),
          ),
        ),
      )
      .when(showViewToggle, el => el
        .child(headerPill(
          `ph-view-${pane}`,
          isStructured ? tr("Terminal", "终端") : tr("Chat view", "对话视图"),
          isStructured ? "mods/workspace-chrome/terminal.svg" : "mods/workspace-chrome/layers.svg",
          "terminal.view", { terminal: p.terminal, view: "toggle" },
          withShortcut(isStructured ? tr("Switch back to raw terminal view", "切回原始终端视图") : tr("Switch to structured chat view", "切换到结构化对话视图"), "terminal.view:toggle"),
        ))
        .child(headerPill(
          `ph-view-split-${pane}`,
          p.splitView ? tr("Chat view", "对话视图") : tr("Side by side", "并排"),
          p.splitView ? "mods/workspace-chrome/layers.svg" : "mods/workspace-chrome/panel-right.svg",
          "terminal.view", { terminal: p.terminal, view: p.splitView ? "peek" : "split" },
          p.splitView ? tr("Show chat only", "仅显示对话") : tr("Show terminal and chat side by side", "左右并排显示终端和对话"),
        )))
      .when(hasUsage, el => el.child(
        div()
          .id(`ph-ctx-${pane}`)
          .flex_none()
          .px(6)
          .h(18)
          .flex()
          .items_center()
          .rounded(5)
          .bg(t.raised)
          .border_1()
          .border_color(t.border)
          .text_size(10.5)
          .font_medium()
          .text_color(pctColor)
          .tooltip(tr(`Context window: ${formatTokens(usage.used ?? 0)} / ${formatTokens(usage.size)} (${pct}%)`, `上下文占用：${formatTokens(usage.used ?? 0)} / ${formatTokens(usage.size)} (${pct}%)`))
          .child(tr(`Ctx ${pct}%`, `上下文 ${pct}%`)),
      ))
      .when(Boolean(elapsed), el => el.child(
        h_flex()
          .id(`ph-time-${pane}`)
          .flex_none()
          .h(18)
          .px(6)
          .gap(4)
          .items_center()
          .rounded(5)
          .bg(elapsed.working ? (alpha(t.working, "1f") ?? t.raised) : t.raised)
          .border_1()
          .border_color(elapsed.working ? (alpha(t.working, "55") ?? t.border) : t.border)
          .text_size(10.5)
          .font_medium()
          .text_color(elapsed.working ? (t.working ?? accent) : (elapsed.ran ? t.muted : t.dim))
          .tooltip(timeTooltip(elapsed))
          .child(svg("mods/workspace-chrome/clock.svg").size(10.5).flex_none())
          .child(formatElapsed(elapsed.ms)),
      ))
      .when(isStructured && st === "working" && Boolean(p.terminal), el =>
        el.child(
          div()
            .id(`ph-stop-${pane}`)
            .px(7)
            .py(2)
            .rounded(5)
            .flex_none()
            .bg(t.raised)
            .border_1()
            .border_color(t.border)
            .text_size(10.5)
            .text_color(t.blocked ?? "#ef4444")
            .cursor_pointer()
            .hover((s) => s.bg(t.hover))
            .tooltip(tr("Stop generation (Esc)", "停止生成 (Esc)"))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => {
              cx.stop_propagation();
              h2(["interrupt", "--json", p.terminal]);
            })
            .child(tr("Stop", "停止")),
        ),
      )
      .when(st === "ended", el => el.child(div().flex_none().px(6).h(18).flex().items_center().rounded(5).bg(t.raised).border_1().border_color(t.border).text_size(10.5).font_medium().text_color(t.muted).child(tr("Ended", "已结束"))))
      .when(isAgent && Boolean(st) && st !== "ended" && Boolean(p.terminal), el => {
        const isManual = Boolean(p.manual_status || term?.manual_status);
        const permTitle = !isManual && term?.pending_permission?.title ? String(term.pending_permission.title).trim() : "";
        const statusReason = !isManual
          ? (permTitle || String(p.status_reason ?? term?.status_reason ?? term?.ai_status_summary ?? p.ai_status_summary ?? "").trim())
          : "";
        const statusKind = !isManual
          ? String(p.status_kind ?? term?.status_kind ?? term?.ai_status_kind ?? p.ai_status_kind ?? "").trim()
          : "";
        const stColor = t[st] ?? t.dim;
        const stNames = {
          working: tr("Working", "运行中"),
          blocked: statusKind === "error"
            ? tr("Error", "异常")
            : permTitle || statusKind === "permission"
              ? tr("Needs approval", "待审批")
              : tr("Needs you", "待确认"),
          done: tr("Done", "已完成"),
          idle: tr("Idle", "空闲"),
        };
        const pillText = st === "blocked" && statusReason
          ? statusReason
          : (stNames[st] ?? st);
        const showPillLabel = st === "blocked" || st === "done" || isManual;
        const stTip = [
          `${tr("Status", "状态")}: ${stNames[st] ?? st}${isManual ? tr(" (manual · resumes on next action)", "（手动 · 新操作后自动恢复）") : ""}`,
          statusReason ? `▸ ${statusReason}` : "",
          !isManual && st === "blocked"
            ? tr("Requires your reply, confirmation, or approval to advance", "需产生实际回复、确认或审批操作后进入下一状态")
            : "",
          tr("Click to change status", "点击切换状态"),
        ].filter(Boolean).join("\n");
        return el.child(
          h_flex()
            .id(`ph-status-${pane}`)
            .flex_none()
            .h(18)
            .px(showPillLabel ? 6 : 5)
            .gap(4)
            .items_center()
            .rounded(5)
            .bg(st === "blocked" ? (alpha(t.blocked, "26") ?? t.raised) : st === "done" ? (alpha(t.done, "1f") ?? t.raised) : t.raised)
            .border_1()
            .border_color(isManual ? (t.accent ?? t.border) : st === "blocked" ? (alpha(t.blocked, "55") ?? t.border) : t.border)
            .text_size(10.5)
            .font_medium()
            .text_color(st === "idle" ? t.muted : stColor)
            .cursor_pointer()
            .hover((s) => s.bg(t.hover))
            .tooltip(stTip)
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => {
              cx.stop_propagation();
              openOverlay({ mod: "agents", kind: "popup", width: 236, height: 244, props: { statusMenu: true, terminal: p.terminal } });
            })
            .when(st === "working", (b) => b.child(svg("mods/workspace-chrome/spinner.svg").size(11).flex_none().text_color(t.working).spin(900)))
            .when(st !== "working", (b) =>
              b.child(
                st === "idle"
                  ? div().size(6).flex_none().rounded(3).border(1.5).border_color(t.idle ?? t.dim)
                  : div().size(6).flex_none().rounded(3).bg(stColor),
              ),
            )
            .when(showPillLabel, (b) => b.child(div().max_w(130).truncate().child(pillText)))
            .when(isManual, (b) => b.child(div().text_size(9.5).font_semibold().text_color(t.accent ?? t.muted).child(tr("M", "手")))),
        );
      })
      .when(this.hovered || isStructured, el => el
        .child(this.button(t, `ph-r-${pane}`, "split-right", "pane.split", { direction: "right", pane }, withShortcut(tr("Split right", "向右分栏"), "pane.split:right")))
        .child(this.button(t, `ph-d-${pane}`, "split-down", "pane.split", { direction: "down", pane }, withShortcut(tr("Split down", "向下分栏"), "pane.split:down")))
        .when(tabPaneCount > 1, el => el.child(this.button(t, `ph-z-${pane}`, "zoom", "pane.detach", { pane }, withShortcut(tr("Maximize to new tab", "最大化为独立标签页"), "pane.detach"))))
        .when(Boolean(p.terminal), el => el.child(this.button(
          t,
          `ph-trash-${pane}`,
          "trash",
          "agent.trash",
          { terminal: p.terminal },
          term?.labels?.["pair.role"] === "reviewer"
            ? tr("Close & disable reviewer", "关闭并停用审查员")
            : term?.labels?.["pair.role"] === "sub"
              ? tr("Close & unbind sub-agent", "关闭并解绑副手")
              : tr("Move to recycle bin", "移入回收站"),
          true,
        )))
        .child(this.button(t, `ph-x-${pane}`, "close", "pane.close", { pane }, withShortcut(isAgent && st !== "ended" ? tr("Close tab (keep agent in background)", "关闭标签页（Agent 保留在后台）") : tr("Close pane", "关闭窗格"), "pane.close"))));

    const summaryRow = h_flex()
      .id(`ph-brief-row-${pane}`)
      .w_full()
      .flex_1()
      .min_h(22)
      .px(10)
      .gap(10)
      .items_center()
      .bg(t.raised)
      .border_t(1)
      .border_color(t.border)
      .text_size(11)
      .child(
        h_flex()
          .id(`ph-work-summary-${pane}`)
          .flex_1()
          .min_w(0)
          .gap(6)
          .items_center()
          .tooltip(workSummary.tooltip)
          .child(
            workSummary.tone === "working"
              ? svg("mods/workspace-chrome/spinner.svg").size(10).flex_none().text_color(workDotColor).spin(900)
              : div().size(6).flex_none().rounded(3).bg(workDotColor),
          )
          .child(
            div()
              .flex_1()
              .min_w(0)
              .truncate()
              .text_color(workSummary.tone === "dim" ? t.dim : t.muted)
              .child(workSummary.text),
          ),
      )
      .when(Boolean(gitSummary), (el) =>
        el.child(
          h_flex()
            .id(`ph-git-${pane}`)
            .flex_none()
            .h(18)
            .px(6)
            .gap(4)
            .items_center()
            .rounded(5)
            .bg(gitSummary.statusKind === "clean" || gitSummary.statusKind === "unknown" ? t.background : (alpha(gitColor, "18") ?? t.background))
            .border_1()
            .border_color(gitSummary.statusKind === "clean" || gitSummary.statusKind === "unknown" ? t.border : (alpha(gitColor, "55") ?? t.border))
            .text_size(10.5)
            .font_medium()
            .text_color(gitColor)
            .cursor_pointer()
            .hover((s) => s.bg(t.hover))
            .tooltip(gitSummary.tooltip)
            .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
            .on_click((_e, evCx) => {
              evCx.stop_propagation();
              run("layout.select", { stack: "panel-body", child: "changes" });
              run("layout.show", { id: "panel" });
            })
            .child(svg("mods/workspace-chrome/git-branch.svg").size(10.5).flex_none().text_color(gitColor))
            .child(gitSummary.text),
        ),
      );

    return v_flex()
      .id(`pane-head-${pane}`)
      .when(Boolean(this.handle), (el) => el.track_focus(this.handle))
      .size_full()
      .bg(t.background)
      .when(bottom, el => el.border_t(1))
      .when(!bottom, el => el.border_b(1))
      .border_color(t.border)
      .text_size(12)
      .on_hover((hovered, cx) => { this.hovered = hovered; cx.notify(); })
      .on_mouse_down("right", (_e, cx) => {
        cx.stop_propagation();
        openOverlay({ mod: "menu", kind: "popup", width: isAcp ? 340 : 220, props: { tab: "pane", target: { pane, terminal: p.terminal } } });
      })
      .on_click(() => run("pane.focus", { pane }))
      .child(topRow)
      .child(summaryRow);
  }
}
