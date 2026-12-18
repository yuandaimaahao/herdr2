import { View, div, svg, image } from "gpui-kit";
import { h_flex, v_flex, InputState, Input } from "gpui-base";
import { theme, spaces, panes, knownAgents, run, h2, openOverlay, closeOverlay, props, window, keys, shared, setShared, settings, exec, checking } from "herdr";
import { PAIR_SUPPORTED_CLI_KEYS } from "@herdr/shared/pair.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

// The last agents each machine reported, shown at once while knownAgents() checks again.
const KNOWN = "new-menu.agents";
const MODE_KEY = "new-menu.agent-mode";
const WORKTREE_KEY = "new-menu.worktree-mode";
const GIT_KEY = "new-menu.git-repo";
const GIT_CACHE_LIMIT = 32;

function normalizeWorktreeMode(raw) {
  const v = String(raw ?? "").trim().toLowerCase();
  if (v === "always" || v === "worktree" || v === "isolate" || v === "isolated") return "always";
  return "off";
}

function worktreeMode() {
  const saved = shared(WORKTREE_KEY);
  if (saved !== undefined && saved !== null && String(saved).trim()) return normalizeWorktreeMode(saved);
  let configured = "off";
  try { configured = settings()?.worktrees?.agentMode ?? "off"; } catch { configured = "off"; }
  return normalizeWorktreeMode(configured);
}
const ACP_PRESETS = new Set(["claude", "codex", "antigravity", "agy", "opencode", "copilot", "cursor", "grok", "kimi", "qwen", "pi", "hermes", "glm", "zcode", "trae", "qodercn", "codebuddy", "dsh-tui", "dsh"]);
const ACP_AGENT_KEY = { antigravity: "agy", "dsh-tui": "dsh", "codebuddy-code": "codebuddy", cbc: "codebuddy", "codebuddy-cli": "codebuddy" };
function canPairMainPreset(agent, acpMode) {
  const k = String(agent?.key ?? "").trim().toLowerCase();
  if (!k) return false;
  if (acpMode) return ACP_PRESETS.has(k);
  if (typeof agent?.pairCapable === "boolean") return agent.pairCapable;
  return typeof PAIR_SUPPORTED_CLI_KEYS !== "undefined" ? PAIR_SUPPORTED_CLI_KEYS.has(k) : false;
}
const WIN_SHELLS = () => [
  { id: "powershell", label: "PowerShell" },
  { id: "pwsh", label: "PowerShell 7" },
  { id: "git-bash", label: "Git Bash" },
  { id: "cmd", label: "CMD" },
];

function currentTargetContext() {
  const space = spaces().find((s) => s.active) ?? null;
  const paneList = panes();
  const tabs = space?.tabs ?? [];
  const tabIds = new Set(tabs.map((t) => t.id));
  const activeTab = tabs.find((t) => t.active)?.id ?? null;
  const currentPane =
    paneList.find((p) => p.focused && tabIds.has(p.tab) && p.cwd) ||
    (activeTab == null ? null : paneList.find((p) => p.tab === activeTab && p.tab_focused && p.cwd)) ||
    (activeTab == null ? null : paneList.find((p) => p.tab === activeTab && p.cwd)) ||
    paneList.find((p) => tabIds.has(p.tab) && p.cwd) ||
    paneList.find((p) => p.focused && p.cwd) ||
    null;
  return {
    space,
    currentPane,
    currentDir: currentPane?.cwd || space?.folder || null,
    machine: space?.machine || undefined,
  };
}

function isManagedWorkerWorktreePath(path) {
  if (typeof path !== "string" || !path.trim()) return false;
  const segs = path.trim().replace(/\\/g, "/").split("/").filter(Boolean);
  for (let i = 0; i < segs.length; i++) {
    const seg = segs[i];
    if (seg.startsWith("herdr2-wt-")) {
      if (seg.startsWith("herdr2-wt-provider-") || seg.startsWith("herdr2-wt-harness-")) return true;
      if (i >= 1 && (segs[i - 1] === "worktrees" || segs[i - 1] === "explore" || segs[i - 1] === "verify")
        && segs.slice(0, i - 1).some((p) => p === "pair" || p === "drove" || p.includes("herdr2"))) return true;
      if (i >= 2 && segs[i - 2] === "worktrees" && segs.slice(0, i - 2).includes("drove")) return true;
    }
    if (seg.startsWith("drove-") && i >= 1 && segs[i - 1].endsWith(".worktrees")) return true;
  }
  return false;
}

function isSessionWorktreePath(path) {
  if (typeof path !== "string" || !path.trim()) return false;
  const segs = path.trim().replace(/\\/g, "/").split("/").filter(Boolean);
  for (let i = 1; i < segs.length; i++) {
    if (segs[i - 1] === "worktrees" && segs[i] === "sessions") return true;
  }
  return false;
}

function shortcut(name) {
  const k = keys().find(b => b.section === "global" && b.action === name);
  if (!k?.keys.trim()) return "";
  const mac = window()?.platform === "macos";
  const names = mac ? { ctrl: "⌃", alt: "⌥", shift: "⇧", cmd: "⌘", fn: "fn" } : { ctrl: "Ctrl", alt: "Alt", shift: "Shift", cmd: "Super", fn: "Fn" };
  const alias = { secondary: mac ? "cmd" : "ctrl", super: "cmd", win: "cmd" };
  return k.keys.trim().split(/\s+/).map(stroke => {
    const parts = stroke.split("-");
    let key = parts.pop();
    if (key === "") { key = "-"; parts.pop(); }
    const held = new Set(parts.map(m => alias[m.toLowerCase()] ?? m.toLowerCase()));
    if (/^[A-Z]$/.test(key)) held.add("shift");
    const label = key.length === 1 ? key.toUpperCase() : key[0].toUpperCase() + key.slice(1).toLowerCase();
    return [...Object.keys(names).filter(m => held.has(m)).map(m => names[m]), label].join(mac ? "" : "+");
  }).join(" ");
}

export default class NewMenu extends View {
  init(_props, cx) {
    const machine = spaces().find(s => s.active)?.machine;
    const where = machine ?? "";
    this.agents = shared(KNOWN)?.[where] ?? [];
    this.gitRepo = false;
    this.gitKey = "";
    this.gitProbe = 0;
    this.wtName = "";
    this.wtNameFocused = false;
    this.wtNameInput = InputState.new({
      value: "",
      placeholder: tr("Custom worktree / branch name (optional)", "自定义 Worktree / 分支名（留空自动生成）"),
    });
    this.wtNameInput.on("change", (_e, icx) => {
      this.wtName = String(this.wtNameInput?.value?.() ?? "");
      icx?.notify?.();
    });
    this.wtNameInput.on("focus", (_e, icx) => {
      this.wtNameFocused = true;
      icx?.notify?.();
    });
    this.wtNameInput.on("blur", (_e, icx) => {
      this.wtNameFocused = false;
      icx?.notify?.();
    });
    this.handle = cx.focus_handle();
    this.handle.focus();
    this.syncGitRepo(cx, true);
    cx.spawn(async cx => {
      try {
        this.agents = await knownAgents({ on: machine });
        setShared(KNOWN, { ...shared(KNOWN), [where]: this.agents });
      }
      catch { this.failed = true; }
      cx.notify();
    });
  }
  row(id, icon, name, action, hint = "", enabled = true) {
    const t = theme();
    return h_flex().id(id).h(31).px(9).gap(10).rounded(7).items_center().flex_none()
      .text_color(enabled ? t.foreground : t.dim).when(enabled, el => el.hover(s => s.bg(t.selected)))
      .on_click(() => { if (enabled) { closeOverlay(props().overlay); action(); } })
      .child(icon).child(div().flex_1().child(name)).child(div().text_size(11).text_color(t.dim).child(hint));
  }
  customWorktreeName() {
    const raw = typeof this.wtNameInput?.value === "function" ? this.wtNameInput.value() : this.wtName;
    return String(raw ?? "").trim();
  }
  gitCache() {
    const raw = shared(GIT_KEY);
    return raw && typeof raw === "object" && !Array.isArray(raw) ? { ...raw } : {};
  }
  seedGitRepo(ctx, key) {
    const cache = this.gitCache();
    if (typeof cache[key] === "boolean") return cache[key];
    if (ctx.currentPane && ctx.currentPane.cwd === ctx.currentDir && String(ctx.currentPane.branch ?? "").trim()) return true;
    if (!ctx.currentPane && String(ctx.space?.branch ?? "").trim()) return true;
    return false;
  }
  cacheGitRepo(key, isGit) {
    const cache = this.gitCache();
    cache[key] = Boolean(isGit);
    const keys = Object.keys(cache);
    if (keys.length > GIT_CACHE_LIMIT) {
      for (const old of keys.slice(0, keys.length - GIT_CACHE_LIMIT)) delete cache[old];
    }
    setShared(GIT_KEY, cache);
  }
  syncGitRepo(cx, force = false) {
    const ctx = currentTargetContext();
    const key = JSON.stringify([ctx.machine ?? "", ctx.currentDir ?? ""]);
    const changed = force || key !== this.gitKey;
    if (key !== this.gitKey) {
      this.gitKey = key;
      this.gitRepo = this.seedGitRepo(ctx, key);
    }
    if (!changed) return ctx;
    const token = (this.gitProbe = (this.gitProbe ?? 0) + 1);
    if (!ctx.currentDir) {
      this.gitRepo = false;
      return ctx;
    }
    if (typeof exec !== "function" || (typeof checking === "function" && checking())) return ctx;
    const probe = async (acx) => {
      let res = null;
      try {
        res = await exec("git", ["rev-parse", "--show-toplevel"], { cwd: ctx.currentDir, on: ctx.machine });
      } catch { res = null; }
      if (token !== this.gitProbe) return;
      const isGit = Boolean(res) && res.code === 0 && Boolean(String(res.stdout ?? "").trim());
      this.gitRepo = isGit;
      if (!isGit) this.wtNameFocused = false;
      if (res) this.cacheGitRepo(key, isGit);
      acx?.notify?.();
    };
    if (typeof cx?.spawn === "function") cx.spawn(probe);
    else probe(null);
    return ctx;
  }
  launchAgent(a, space, acpMode) {
    closeOverlay(props().overlay);
    const ctx = this.syncGitRepo();
    const canUseWorktree = Boolean(this.gitRepo);
    const worktree = canUseWorktree ? worktreeMode() : "off";
    const worktreeName = canUseWorktree && worktree === "always" ? this.customWorktreeName() : "";
    const mainFolder = space?.folder || null;
    const liveDir = ctx.currentDir && !isManagedWorkerWorktreePath(ctx.currentDir) ? ctx.currentDir : null;
    const folder = worktree === "always"
      ? (liveDir && isSessionWorktreePath(liveDir) ? (mainFolder || liveDir) : (liveDir || mainFolder))
      : (liveDir || mainFolder);
    if (acpMode && ACP_PRESETS.has(a.key)) {
      const preset = ACP_AGENT_KEY[a.key] ?? a.key;
      const args = { space: space?.id, acp: true, agent: preset, worktree };
      if (worktreeName) args.worktree_name = worktreeName;
      if (folder) args.folder = folder;
      run("tab.new", args);
      return;
    }
    const runArgv = a.key === "cursor" && Array.isArray(a.run) && a.run[0] === "agent"
      ? ["cursor-agent", ...a.run.slice(1)]
      : a.run;
    const args = { name: a.name, space: space?.id, argv: runArgv, worktree };
    if (worktreeName) args.worktree_name = worktreeName;
    if (folder) args.folder = folder;
    run("tab.new", args);
  }
  render(cx) {
    const t = theme();
    const { space, currentDir } = this.syncGitRepo(cx);
    const canUseWorktree = Boolean(this.gitRepo);
    const acpMode = (shared(MODE_KEY) ?? "terminal") === "acp";
    const winInfo = window();
    const isWinLocal = winInfo?.platform === "windows" && !space?.machine;
    const installedWinShells = Array.isArray(winInfo?.shells)
      ? new Set(winInfo.shells.map((s) => String(s).trim().toLowerCase()))
      : null;
    const winShells = isWinLocal
      ? (installedWinShells ? WIN_SHELLS().filter((sh) => installedWinShells.has(sh.id)) : WIN_SHELLS())
      : [];
    const showWinShells = winShells.length > 0;
    const rawShell = String(this.selectedShell ?? (typeof settings === "function" ? settings()?.shell : undefined) ?? "auto").trim().toLowerCase();
    const activeShell = rawShell === "windows-powershell"
      ? "powershell"
      : rawShell === "powershell7"
        ? "pwsh"
        : (rawShell === "gitbash" || rawShell === "bash")
          ? "git-bash"
          : rawShell;
    const activeShellLabel = winShells.find((sh) => sh.id === activeShell)?.label ?? "";
    const pairGuide = Boolean(props()?.pairGuide);
    const baseAgents = pairGuide ? this.agents.filter((a) => canPairMainPreset(a, acpMode)) : this.agents;
    const installed = baseAgents.filter(a => a.installed);
    const choices = this.failed ? installed : [...installed, ...baseAgents.filter(a => !a.installed).slice(0, 2)];
    const worktreeModeId = canUseWorktree ? worktreeMode() : "off";
    const modeChip = (id, label, active, key = MODE_KEY, prefix = "nm-mode", disabled = false) => div()
      .id(`${prefix}-${id}`)
      .px(6)
      .py(2)
      .rounded(5)
      .text_size(10.5)
      .font_medium()
      .bg(active && !disabled ? t.selected : t.popover)
      .border_1()
      .border_color(disabled ? t.border : active ? (t.accent ?? t.border) : t.border)
      .text_color(active && !disabled ? t.foreground : t.dim)
      .when(disabled, (el) => el
        .opacity(0.45)
        .cursor_default()
        .tooltip(tr("Current directory is not a Git repository", "当前目录不是 Git 仓库，无法新建 Worktree")))
      .when(!disabled, (el) => el.cursor_pointer())
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => {
        cx.stop_propagation();
        if (disabled) return;
        setShared(key, id);
        if (key === WORKTREE_KEY && id !== "always") {
          this.wtNameFocused = false;
        }
        cx.notify();
      })
      .child(label);
    const showWtNameInput = canUseWorktree && worktreeModeId === "always";
    return v_flex().min_h(0).w_full().h(Math.min(560, (pairGuide ? 1 : 0) + 202 + (showWinShells && !pairGuide ? 28 : 0) + (showWtNameInput ? 34 : 0) + Math.max(1, choices.length + (this.failed ? 1 : 0)) * 31)).bg(t.popover).p(5).text_size(12.8)
      .id("new-menu").track_focus(this.handle)
      .on_key_down((e) => {
        if (this.wtNameFocused) return;
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        const agent = /^[1-9]$/.test(e.key) ? installed[Number(e.key) - 1] : null;
        if (!agent) return;
        this.launchAgent(agent, space, acpMode);
      })
      .when(pairGuide, (el) =>
        el.child(
          div()
            .id("nm-pair-guide")
            .mx(4)
            .mb(4)
            .px(8)
            .py(5)
            .rounded(6)
            .bg(t.selected ?? t.raised)
            .border_1()
            .border_color(t.accent ?? t.border)
            .text_size(11)
            .text_color(t.foreground)
            .child(tr("Pair: start an agent below, then attach a sub-agent.", "Pair：请先启动一个智能体作为主会话，即可绑定副手。")),
        ),
      )
      .when(!pairGuide, (el) =>
        el.child(this.row(
          "terminal",
          svg("icons/shell.svg").size(14),
          activeShellLabel ? `${tr("Terminal", "终端")} · ${activeShellLabel}` : tr("Terminal", "终端"),
          () => run("tab.new", { space: space?.id }),
          shortcut("tab.new"),
        )),
      )
      .when(showWinShells && !pairGuide, (el) => el.child(
        h_flex()
          .id("nm-win-shells")
          .px(9)
          .pt(2)
          .pb(4)
          .gap(4)
          .flex_wrap()
          .items_center()
          .children(winShells.map((sh) => {
            const active = activeShell === sh.id;
            return div()
              .id(`nm-shell-${sh.id}`)
              .px(6)
              .py(2)
              .rounded(5)
              .bg(active ? t.selected : t.raised)
              .border_1()
              .border_color(active ? (t.accent ?? t.border) : t.border)
              .text_size(10.5)
              .when(active, (el) => el.font_medium())
              .text_color(active ? t.foreground : t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.selected).text_color(t.foreground))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click((_e, cx) => {
                cx.stop_propagation();
                this.selectedShell = sh.id;
                run("app.shell", { shell: sh.id });
                cx.notify();
              })
              .child(sh.label);
          })),
      ))
      .child(
        h_flex()
          .px(9)
          .pt(8)
          .pb(4)
          .items_center()
          .justify_between()
          .child(div().text_size(11).text_color(t.dim).child(tr("Start an agent", "启动智能体")))
          .child(h_flex().gap(4).items_center().child(modeChip("terminal", tr("CLI", "终端"), !acpMode)).child(modeChip("acp", "ACP", acpMode))),
      )
      .child(
        h_flex()
          .id("nm-worktree-row")
          .px(9)
          .pb(4)
          .items_center()
          .justify_between()
          .child(div().text_size(11).text_color(t.dim).child(tr("Worktree", "工作树")))
          .child(h_flex().gap(4).items_center()
            .child(modeChip("always", tr("New worktree", "新建 Worktree"), worktreeModeId === "always", WORKTREE_KEY, "nm-wt", !canUseWorktree))
            .child(modeChip("off", tr("Current dir", "当前目录"), worktreeModeId === "off", WORKTREE_KEY, "nm-wt"))),
      )
      .when(showWtNameInput && Boolean(this.wtNameInput), (el) => el.child(
        h_flex()
          .id("nm-wt-name-row")
          .px(9)
          .pb(6)
          .items_center()
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .child(
            Input.new(this.wtNameInput)
              .id("nm-wt-name")
              .flex_1()
              .h(26)
              .px(8)
              .items_center()
              .rounded(6)
              .border_1()
              .border_color(this.wtNameFocused ? (t.accent ?? t.border) : (t.input ?? t.border))
              .bg(t.background)
              .text_size(11.5)
              .text_color(t.foreground),
          ),
      ))
      .child(v_flex().flex_1().min_h(0).overflow_y_scrollbar()
        .children(choices.map((a, i) => {
          const canAcp = ACP_PRESETS.has(a.key);
          const enabled = a.installed && (!acpMode || canAcp);
          const hint = !a.installed ? tr("not installed", "未安装") : (acpMode && !canAcp) ? tr("CLI only", "仅终端") : (i < 9 ? String(i + 1) : "");
          return this.row(
            a.key,
            a.tint ? svg(a.icon).size(14).text_color(t.foreground) : image(a.icon).size(14),
            a.name,
            () => this.launchAgent(a, space, acpMode),
            hint,
            enabled,
          );
        }))
        .when(this.failed || this.agents.length === 0, el => el.child(div().px(9).py(6).text_color(t.dim).child(this.failed ? tr("Could not check installed agents", "无法检查已安装的智能体") : tr("Checking installed agents…", "正在检查已安装的智能体…")))))
      .child(div().h(1).mx(4).my(5).bg(t.border))
      .child(this.row("space", div().w(14).child("+"), tr("New space", "新建工作区"), () => run("space.new"), shortcut("space.new")))
      .child(this.row("worktree", svg("mods/workspace-chrome/branch.svg").size(14), tr("New worktree…", "新建工作树…"), () => openOverlay({ mod: "worktree", kind: "dialog", width: 460, height: 280, props: { space: space?.id, folder: currentDir, action: "new" } }), "", Boolean(space) && canUseWorktree))
      .child(this.row("worktree-open", svg("mods/workspace-chrome/branch.svg").size(14), tr("Open worktree\u2026", "打开工作树…"), () => openOverlay({ mod: "worktree", kind: "dialog", width: 560, height: 480, props: { space: space?.id, folder: panes().find(p => p.focused)?.cwd, action: "open" } }), "", Boolean(space)));
  }
}
