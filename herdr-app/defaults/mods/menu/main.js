// Context menus (Herdr's items). Opened as a popup with
// props { tab: "pane" | "tab" | "space" | "agent" | "file" | "session" | "global", target }.
// ↑/↓ move, Enter runs, Esc closes. An item is [label, command, args];
// a command "worktree" opens the worktree dialog instead.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { run, props, closeOverlay, openOverlay, theme, keys, terminals, spaces, panes, exec, settings, h2, notify } from "herdr";
import { buildSessionResumeTabArgs } from "@herdr/shared/session_resume.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

function editorDisplayName() {
  const raw = typeof settings === "function" ? String(settings()?.editor ?? "code").trim() : "code";
  const base = (raw.split(/[\\/]/).pop() || "code").replace(/\.(exe|cmd|bat)$/i, "").toLowerCase();
  if (!base || base === "code") return "VS Code";
  if (base === "code-insiders") return "VS Code Insiders";
  if (base === "cursor") return "Cursor";
  if (base === "windsurf") return "Windsurf";
  if (base === "trae") return "Trae";
  if (base === "codium" || base === "vscodium") return "VSCodium";
  return raw;
}

const PAIR_SUPPORTED_CLI_KEYS = new Set(["claude", "codex", "antigravity", "agy", "zcode", "codebuddy", "codebuddy-code", "cbc", "codebuddy-cli", "dsh-tui", "dsh", "dst"]);

function supportsPairMain(term, paneInfo = null) {
  if (!term && !paneInfo) return false;
  const lineageKind = String(term?.lineage?.kind || "").toLowerCase().replace("_", "-");
  if (lineageKind === "side-chat") return false;
  if (term?.labels?.["pair.role"] === "sub" || term?.labels?.["pair.role"] === "reviewer" || term?.labels?.["drove.worker"]) return false;
  if (String(term?.labels?.["pair.agent"] || "").trim()) return true;
  const addr = String(term?.address || paneInfo?.terminal || "").trim();
  const localAddr = addr.includes("/") ? addr.slice(addr.lastIndexOf("/") + 1) : addr;
  if (Boolean(term?.acp || paneInfo?.acp) || /^a\d+$/.test(localAddr)) return true;
  const prog = paneInfo?.program ?? term?.program ?? null;
  if (typeof prog?.pairCapable === "boolean") return prog.pairCapable;
  const progKey = String(prog?.key || term?.report?.app || "").trim().toLowerCase();
  return PAIR_SUPPORTED_CLI_KEYS.has(progKey);
}

function acpPermItem(term) {
  if (!term?.acp || term?.state === "finished") return null;
  const isClaude = term?.agent === "claude"
    || term?.program?.key === "claude"
    || (Array.isArray(term?.argv) && String(term.argv[0] ?? "").toLowerCase().includes("claude"));
  const isBypass = term?.mode === "bypassPermissions"
    || term?.mode === "dangerously-skip-permissions"
    || term?.permission_mode === "approve-all";
  return [
    isBypass
      ? tr("✓ dangerously-skip-permissions (Reset)", "✓ dangerously-skip-permissions（恢复默认）")
      : tr("Permissions: dangerously-skip-permissions", "权限：dangerously-skip-permissions"),
    "acp.config",
    {
      terminal: term.address,
      id: isClaude ? "mode" : "permissions",
      value: isBypass ? (isClaude ? "default" : "approve-reads") : (isClaude ? "bypassPermissions" : "dangerously-skip-permissions"),
    },
  ];
}

// Where a space is now: its first terminal's live folder, else where it was made.
function place(s) {
  const tabs = new Set((s.tabs ?? []).map((c) => c.id));
  return panes().find((p) => tabs.has(p.tab) && p.cwd)?.cwd || s.folder;
}

// A space's checkout: "main" (a repo's own), "linked" (a worktree), or null.
async function checkout(folder, on) {
  const top = await exec("git", ["rev-parse", "--show-toplevel"], { cwd: folder, on });
  const common = await exec("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { cwd: folder, on });
  if (top.code !== 0 || common.code !== 0) return null;
  return common.stdout.trim() === `${top.stdout.trim()}/.git` ? "main" : "linked";
}

function viewItems(target, panes) {
  const chat = panes.every((p) => p.structured && !p.splitView);
  const split = panes.every((p) => p.splitView === true);
  return [
    [tr("Structured chat view", "结构化对话视图"), "terminal.view", { ...target, view: chat ? "terminal" : "peek" }, { toggle: chat }],
    [tr("Side by side", "终端与对话并排"), "terminal.view", { ...target, view: split ? "terminal" : "split" }, { toggle: split, icon: "mods/workspace-chrome/panel-right.svg" }],
  ];
}

function items(p, git) {
  p = p ?? {};
  const tg = p.target ?? {};
  switch (p.tab) {
    case "pane": {
      // A kept sub-agent can go back under its parent, still running.
      const all = terminals();
      const term = all.find((t) => t.address === tg.terminal);
      const paneInfo = panes().find((pane) => pane.pane === tg.pane);
      const isAcp = Boolean(term?.acp ?? paneInfo?.acp);
      const isEnded = paneInfo?.status === "ended";
      const parent = term?.parent && all.find((t) => t.address === term.parent);
      // Once they go to the program, Shift+right-click still opens this menu.
      const toProgram = term?.labels?.["herdr.right-click"] === "program";
      // A terminal shown outside a tab (a layout terminal block, a window) has
      // no pane to split, zoom or close: its pane is the block's id.
      const inTab = Boolean(paneInfo);
      const tabPaneCount = inTab ? panes().filter((pane) => pane.tab === paneInfo.tab).length : 0;
      const rawLineageParent = (term?.lineage?.parent || "").trim();
      const isSideChat = String(term?.lineage?.kind || "").toLowerCase().replace("_", "-") === "side-chat";
      const hasWorktree = Boolean(term?.lineage?.worktree_path);
      const termSlash = typeof term?.address === "string" ? term.address.lastIndexOf("/") : -1;
      const lineageParent = rawLineageParent
        ? (!rawLineageParent.includes("/") && termSlash > 0 ? `${term.address.slice(0, termSlash + 1)}${rawLineageParent}` : rawLineageParent)
        : null;
      return [
        ...(tg.terminal
          ? [
              [tr("Rename", "重命名"), "agent.rename", { terminal: tg.terminal }],
            ]
          : []),
        ...(term && !isEnded
          ? [
              [tr("Context handoff…", "上下文接力…"), "agent.handoff", { source: term.address, kind: "handoff" }],
              ...(!isSideChat ? [[tr("Fork session…", "会话分叉…"), "agent.handoff", { source: term.address, kind: "fork" }]] : []),
              ...(!isSideChat ? [[tr("Side chat (right panel)…", "旁路讨论（右侧面板）…"), "agent.handoff", { source: term.address, kind: "side-chat" }]] : []),
              ...(supportsPairMain(term, paneInfo)
                ? [[term?.labels?.["pair.agent"] ? tr(`Pair sub-agent (${term.labels["pair.agent"]})…`, `管理副 Agent（${term.labels["pair.agent"]}）…`) : tr("Pair CLI sub-agent…", "绑定 CLI 副手…"), "pair.dialog", { main: term.address }]]
                : []),
              ...(lineageParent
                ? [[tr(`Merge back into ${lineageParent}`, `合回 ${lineageParent}`), "agent.handoff", { source: term.address, into: lineageParent, kind: "merge-back" }]]
                : []),
            ]
          : []),
        ...(inTab && !isSideChat
          ? [
              [tr("Split right", "向右分栏"), "pane.split", { direction: "right", pane: tg.pane }],
              [tr("Split down", "向下分栏"), "pane.split", { direction: "down", pane: tg.pane }],
              ...(tabPaneCount > 1
                ? [
                    [tr("Maximize to new tab", "最大化为独立标签页"), "pane.detach", { pane: tg.pane }],
                    [tr("Zoom in tab", "标签内放大/还原"), "pane.zoom", { pane: tg.pane }],
                  ]
                : []),
            ]
          : []),
        ...(inTab && term && !isAcp ? viewItems({ terminal: term.address }, [paneInfo]) : []),
        ...(term && !isAcp
          ? [
              toProgram
                ? [tr("Use Herdr right-click menu", "使用 Herdr2 右键菜单"), "terminal.right_click", { terminal: term.address, to: "menu" }]
                : [tr("Send right-clicks to pane", "右键直接传给终端程序"), "terminal.right_click", { terminal: term.address, to: "program" }],
              ...(term.mouseTracking
                ? [[tr("Release mouse tracking", "释放鼠标捕获"), "terminal.release_mouse", { terminal: term.address }]]
                : []),
            ]
          : []),
        ...(parent && !isAcp ? [[tr(`Send back to ${parent.name || parent.address}`, `放回 ${parent.name || parent.address} 下`), "terminal.park", { terminal: term.address }]] : []),
        ...(term && isAcp && !isEnded ? [acpPermItem(term)].filter(Boolean) : []),
        ...(term?.manual_status ? [[tr("Reset status to Auto", "恢复自动识别状态"), "agent.status", { terminal: term.address, status: "auto" }]] : []),
        ...(inTab ? [[(isAcp || term?.program?.agent || paneInfo?.status) && !isEnded ? tr("Close pane (keep agent in background)", "关闭窗格（转入后台）") : tr("Close pane", "关闭窗格"), "pane.close", { pane: tg.pane }]] : []),
        ...(term && (isAcp || term?.program?.agent || paneInfo?.status)
          ? [[
              term?.labels?.["pair.role"] === "reviewer"
                ? tr("Close & disable reviewer", "关闭并停用审查员")
                : term?.labels?.["pair.role"] === "sub"
                  ? tr("Close & unbind sub-agent", "关闭并解绑副手")
                  : tr("Move to recycle bin", "移入回收站"),
              "agent.trash",
              { terminal: term.address },
            ]]
          : []),
      ];
    }
    case "agent": {
      const term = terminals().find((t) => t.address === tg.terminal);
      const isAcp = Boolean(term?.acp);
      const isEnded = term?.state === "finished" || term?.status === "ended";
      const rawLineageParent = (term?.lineage?.parent || "").trim();
      const isSideChat = String(term?.lineage?.kind || "").toLowerCase().replace("_", "-") === "side-chat";
      const hasWorktree = Boolean(term?.lineage?.worktree_path);
      const termSlash = typeof term?.address === "string" ? term.address.lastIndexOf("/") : -1;
      const lineageParent = rawLineageParent
        ? (!rawLineageParent.includes("/") && termSlash > 0 ? `${term.address.slice(0, termSlash + 1)}${rawLineageParent}` : rawLineageParent)
        : null;
      const pinned = Boolean(term?.labels?.["herdr.pinned"]);
      return [
        [tr("Rename", "重命名"), "agent.rename", { terminal: tg.terminal }],
        ...(tg.terminal && !isEnded
          ? [
              [tr("Context handoff…", "上下文接力…"), "agent.handoff", { source: tg.terminal, kind: "handoff" }],
              ...(!isSideChat ? [[tr("Fork session…", "会话分叉…"), "agent.handoff", { source: tg.terminal, kind: "fork" }]] : []),
              ...(!isSideChat ? [[tr("Side chat (right panel)…", "旁路讨论（右侧面板）…"), "agent.handoff", { source: tg.terminal, kind: "side-chat" }]] : []),
              ...(supportsPairMain(term, tg.pane ? panes().find((p) => p.pane === tg.pane) : null)
                ? [[term?.labels?.["pair.agent"] ? tr(`Pair sub-agent (${term.labels["pair.agent"]})…`, `管理副 Agent（${term.labels["pair.agent"]}）…`) : tr("Pair CLI sub-agent…", "绑定 CLI 副手…"), "pair.dialog", { main: tg.terminal }]]
                : []),
              ...(lineageParent
                ? [[tr(`Merge back into ${lineageParent}`, `合回 ${lineageParent}`), "agent.handoff", { source: tg.terminal, into: lineageParent, kind: "merge-back" }]]
                : []),
            ]
          : []),
        ...(term
          ? [
              ...(isSideChat
                ? [[tr("Open in side panel", "在右侧旁路面板打开"), "terminal.peek", { terminal: tg.terminal }]]
                : [
                    ...(!tg.pane ? [[tr("Open as Tab", "挂载为标签页"), "terminal.keep", { terminal: tg.terminal, place: "tab" }]] : []),
                    ...(isAcp || !tg.pane ? [[tr("Split right", "右侧分栏"), "terminal.keep", { terminal: tg.terminal, place: "right" }], [tr("Split down", "下方分栏"), "terminal.keep", { terminal: tg.terminal, place: "down" }]] : []),
                  ]),
              ...(isAcp ? [acpPermItem(term)] : []),
            ].filter(Boolean)
          : []),
        ...(term ? [[pinned ? tr("Unpin agent", "取消置顶") : tr("Pin to top", "置顶"), "terminal.pin", { terminal: tg.terminal, pinned: !pinned }]] : []),
        ...(tg.pane && !isSideChat ? [[!isEnded ? tr("Close pane (keep in background)", "关闭窗格（转入后台）") : tr("Close pane", "关闭窗格"), "pane.close", { pane: tg.pane }]] : []),
        [
          term?.labels?.["pair.role"] === "reviewer"
            ? tr("Close & disable reviewer", "关闭并停用审查员")
            : term?.labels?.["pair.role"] === "sub"
              ? tr("Close & unbind sub-agent", "关闭并解绑副手")
              : tr("Move to recycle bin", "移入回收站"),
          "agent.trash",
          { terminal: tg.terminal },
        ],
      ];
    }
    case "tab": {
      const tabPanes = panes().filter((pane) => pane.tab === tg.id);
      const allAcp = tabPanes.length > 0 && tabPanes.every((pane) => pane.acp);
      const allEnded = allAcp && tabPanes.every((pane) => pane.status === "ended");
      const acpPane = tabPanes.find((pane) => pane.acp && pane.terminal && pane.status !== "ended");
      const acpTerm = acpPane ? terminals().find((t) => t.address === acpPane.terminal) : null;
      const ptyPanes = tabPanes.filter((pane) => !pane.acp && pane.terminal);
      const agentPanes = tabPanes.filter((pane) => {
        if (!pane.terminal) return false;
        if (pane.acp) return true;
        const tRec = terminals().find((t) => t.address === pane.terminal);
        return Boolean(pane.program?.agent || pane.status || tRec?.program?.agent || tRec?.status);
      });
      const primaryAgentPane = agentPanes.find((p) => p.focused) || agentPanes[0] || null;
      return [
        [tr("Rename", "重命名"), "tab.rename", { id: tg.id }],
        [tr("New tab", "新建标签页"), "tab.new", { space: tg.space }],
        ...(ptyPanes.length > 0 ? viewItems({ tab: tg.id }, ptyPanes) : []),
        ...(acpTerm ? [acpPermItem(acpTerm)].filter(Boolean) : []),
        [agentPanes.length > 0 && !allEnded ? tr("Close tab (keep agent)", "关闭标签页（保留 Agent）") : tr("Close tab", "关闭标签页"), "tab.close", { id: tg.id }],
        ...(primaryAgentPane
          ? (() => {
              const primaryRec = terminals().find((t) => t.address === primaryAgentPane.terminal);
              const label = primaryRec?.labels?.["pair.role"] === "reviewer"
                ? tr("Close & disable reviewer", "关闭并停用审查员")
                : primaryRec?.labels?.["pair.role"] === "sub"
                  ? tr("Close & unbind sub-agent", "关闭并解绑副手")
                  : tr("Move to recycle bin", "移入回收站");
              return [[label, "agent.trash", { terminal: primaryAgentPane.terminal }]];
            })()
          : []),
      ];
    }
    case "space": {
      const ed = editorDisplayName();
      return [
        [tr("Rename", "重命名"), "space.rename", { id: tg.id }],
        [tr(`Open in ${ed}`, `在 ${ed} 中打开`), "space.open_vscode", { id: tg.id }],
        ...(git ? [[tr("New worktree", "新建工作树"), "worktree", { space: tg.id, action: "new" }], [tr("Open worktree", "打开工作树"), "worktree", { space: tg.id, action: "open" }]] : []),
        ...(git === "linked" ? [[tr("Remove worktree", "移除工作树"), "worktree", { space: tg.id, action: "remove" }]] : []),
        git === "linked"
          ? [tr("Close", "关闭"), "worktree", { space: tg.id, worktreeSpaceId: tg.id, action: "close" }]
          : [tr("Close", "关闭"), "space.close", { id: tg.id }],
      ];
    }
    case "file": {
      const ed = editorDisplayName();
      const abs = String(tg.absolutePath ?? "").trim();
      const rel = String(tg.relativePath ?? "").trim();
      const rawPath = String(tg.path ?? abs ?? rel ?? "").trim();
      const openPath = abs || rawPath;
      const isLocal = !tg.on;
      const openArgs = {
        path: rawPath || openPath,
        ...(tg.line ? { line: tg.line } : {}),
        ...(tg.endLine ? { end_line: tg.endLine } : {}),
        ...(tg.on ? { on: tg.on } : {}),
        ...(tg.cwd ? { cwd: tg.cwd } : {}),
      };
      const vscodeArgs = {
        path: openPath || rawPath,
        ...(tg.line ? { line: tg.line } : {}),
        ...(tg.dir ? { dir: true } : {}),
        ...(tg.on ? { on: tg.on } : {}),
        ...(tg.cwd ? { cwd: tg.cwd } : {}),
      };
      const localArgs = {
        path: openPath,
        ...(tg.cwd ? { cwd: tg.cwd } : {}),
      };
      const createArgs = {
        parent: String(tg.createParent ?? ""),
        ...(tg.on ? { on: tg.on } : {}),
        ...(tg.cwd ? { cwd: tg.cwd } : {}),
      };
      return [
        ...(tg.inFilesTree
          ? [
              [tr("New file", "新建文件"), "files.new_file", createArgs],
              [tr("New folder", "新建文件夹"), "files.new_folder", createArgs],
            ]
          : []),
        ...(tg.fromLink && openArgs.path
          ? [[tr("Open in Files panel", "在文件面板中打开"), "files.open", openArgs]]
          : []),
        ...(vscodeArgs.path
          ? [[tr(`Open in ${ed}`, `在 ${ed} 中打开`), "files.open_vscode", vscodeArgs]]
          : []),
        ...(isLocal && openPath && !tg.dir
          ? [[tr("Open with default app", "用默认应用打开"), "files.open_external", localArgs]]
          : []),
        ...(isLocal && openPath
          ? [[
              tg.dir
                ? tr("Open in file manager", "在文件管理器中打开")
                : tr("Reveal in file manager", "在文件管理器中显示"),
              "files.reveal",
              localArgs,
            ]]
          : []),
        ...(abs
          ? [[tr("Copy absolute path", "复制绝对路径"), "clipboard.copy", { text: abs, notice: tr("Copied absolute path", "已复制绝对路径") }]]
          : rawPath
            ? [[tr("Copy path", "复制路径"), "clipboard.copy", { text: rawPath, notice: tr("Copied path", "已复制路径") }]]
            : []),
        ...(rel && rel !== abs ? [[tr("Copy relative path", "复制相对路径"), "clipboard.copy", { text: rel, notice: tr("Copied relative path", "已复制相对路径") }]] : []),
        ...(tg.inFilesTree && rel
          ? [
              [tr("Rename", "重命名"), "files.rename", { path: rel, ...(tg.on ? { on: tg.on } : {}), ...(tg.cwd ? { cwd: tg.cwd } : {}) }],
              [tr("Delete", "删除"), "files.delete", { path: rel, dir: Boolean(tg.dir), ...(tg.on ? { on: tg.on } : {}), ...(tg.cwd ? { cwd: tg.cwd } : {}) }],
            ]
          : []),
      ];
    }
    case "session": {
      const cmd = String(tg.resumeCommand ?? "").trim();
      const sid = String(tg.sessionId ?? "").trim();
      const activeSpace = spaces().find((s) => s?.active) ?? null;
      const resumeArgs = buildSessionResumeTabArgs({
        resumeCommand: cmd,
        agentName: tg.agentName || tg.agent || "",
        space: tg.space || activeSpace?.id || "",
        cwd: tg.cwd || activeSpace?.folder || "",
      });
      return [
        ...(resumeArgs
          ? [[
              tr("Resume session", "恢复会话"),
              "session.resume",
              resumeArgs,
            ]]
          : []),
        ...(cmd
          ? [[
              tr("Copy resume command (full access)", "复制恢复对话命令（Full Access）"),
              "clipboard.copy",
              {
                text: cmd,
                notice: tr("Copied resume command (full access)", "已复制恢复对话命令（Full Access）"),
              },
            ]]
          : []),
        ...(sid
          ? [[
              tr("Copy session ID", "复制会话 ID"),
              "clipboard.copy",
              {
                text: sid,
                notice: tr("Copied session ID", "已复制会话 ID"),
              },
            ]]
          : []),
      ];
    }
    default:
      return [
        [tr("New space", "新建工作区"), "space.new", {}],
        [tr("Keybinds", "快捷键"), "app.help", {}],
        [tr("Theme: graphite", "主题：graphite"), "app.theme", { name: "graphite" }],
        [tr("Theme: ink", "主题：ink"), "app.theme", { name: "ink" }],
        [tr("Theme: moss", "主题：moss"), "app.theme", { name: "moss" }],
        [tr("Theme: atom one dark", "主题：atom one dark"), "app.theme", { name: "atom-one-dark" }],
        ["Language: English", "app.language", { language: "en" }],
        ["Language: 简体中文", "app.language", { language: "zh-CN" }],
      ];
  }
}

function menuIcon(command, args) {
  if (command === "files.new_file") {
    return "mods/files/file-plus.svg";
  }
  if (command === "files.new_folder") {
    return "mods/files/folder-plus.svg";
  }
  if (command === "files.rename") {
    return "mods/files/square-pen.svg";
  }
  if (command === "files.delete") {
    return "mods/files/trash.svg";
  }
  if (command === "files.open") {
    return "mods/workspace-chrome/file-text.svg";
  }
  if (command === "files.open_external") {
    return "mods/files/external-link.svg";
  }
  if (command === "space.open_vscode" || command === "files.open_vscode") {
    return "mods/tabs/code.svg";
  }
  if (command === "files.reveal") {
    return "mods/workspace-chrome/folder.svg";
  }
  if (command === "clipboard.copy") {
    return "mods/peek/copy.svg";
  }
  if (command === "agent.trash") {
    return "mods/workspace-chrome/archive.svg";
  }
  if (command === "acp.config") {
    return "frame/settings/shield.svg";
  }
  if (command === "agent.status") {
    const s = args?.status;
    return `mods/workspace-chrome/${s === "working" ? "spinner" : s === "done" ? "circle-check" : s === "auto" ? "clock" : "check"}.svg`;
  }
  if (command === "terminal.keep") {
    return `mods/workspace-chrome/${args?.place === "right" ? "panel-right" : args?.place === "down" ? "panel-bottom" : "plus"}.svg`;
  }
  if (command === "terminal.pin") {
    return `mods/workspace-chrome/${args?.pinned === false ? "pin-off" : "pin"}.svg`;
  }
  if (command === "terminal.view") {
    return "mods/workspace-chrome/layers.svg";
  }
  const name = command.endsWith(".close") || command === "terminal.kill" || (command === "worktree" && args?.action === "close") ? "x" : command.endsWith(".rename") ? "square-pen" : command.endsWith(".new") ? "plus" : command === "worktree" ? "git-branch" : command === "app.help" ? "terminal" : command === "app.theme" || command === "app.language" ? "settings" : command === "pane.split" ? (args?.direction === "down" ? "panel-bottom" : "panel-right") : command === "pane.zoom" || command === "pane.detach" ? "square" : "terminal";
  return `mods/workspace-chrome/${name}.svg`;
}

// The key bound to a command, for the hint on the right.
function shortcut(name, args) {
  if (name === "agent.rename") {
    const direct = keys().find((b) => b.section === "global" && b.action === "agent.rename");
    if (direct?.keys) return direct.keys;
    return keys().find((b) => b.section === "global" && b.action === "tab.rename")?.keys ?? "";
  }
  if (name === "space.rename") {
    const f2 = keys().find((b) => b.section === "global" && b.action === "tab.rename")?.keys;
    const shiftF2 = keys().find((b) => b.section === "global" && b.action === "space.rename")?.keys;
    return f2 || shiftF2 || "";
  }
  if (name === "files.rename") {
    return keys().find((b) => b.section === "global" && b.action === "tab.rename")?.keys ?? "f2";
  }
  // `pane.split:right` binds pane.split with { direction: "right" }.
  const value = args && Object.values(args)[0];
  const k = keys().find((b) => b.section === "global" && (b.action === name || b.action === `${name}:${value}`));
  return k ? k.keys : "";
}

export default class Menu extends View {
  init(_props, cx) {
    this.at = 0;
    this.git = null;
    this.handle = cx.focus_handle();
    this.handle.focus();
    const p = props();
    const space = p?.tab === "space" && spaces().find((s) => s.id === p.target?.id);
    const folder = space && place(space);
    if (folder)
      cx.spawn(async (cx) => {
        this.git = await checkout(folder, space.machine).catch(() => null);
        cx.notify();
      });
  }

  choose(i, cx) {
    const it = items(props(), this.git)[i];
    if (!it) return;
    closeOverlay(props()?.overlay);
    if (it[1] === "worktree") openOverlay({ mod: "worktree", kind: "dialog", ...(it[2].action === "open" ? { width: 560, height: 480 } : it[2].action === "remove" ? { width: 460 } : it[2].action === "close" ? { width: 580, height: 540 } : { width: 440, height: 260 }), props: it[2] });
    else if (it[1] === "pair.dialog") openOverlay({ mod: "pair", kind: "dialog", width: 540, props: it[2] });
    else if (it[1] === "session.resume") run("tab.new", it[2]);
    else if (it[1] === "acp.config") Promise.resolve(h2(["config", "--json", it[2].terminal, "--id", it[2].id, "--value", String(it[2].value)])).catch(() => {});
    else if (it[1] === "clipboard.copy") {
      const text = String(it[2]?.text ?? "");
      if (text) {
        try { cx?.write_to_clipboard?.(text); } catch {}
        if (typeof notify === "function") {
          notify({ title: it[2]?.notice || tr("Copied", "已复制"), body: text, level: "info" });
        }
      }
    }
    else run(it[1], it[2]);
  }

  render(cx) {
    const t = theme();
    const list = items(props(), this.git);
    return v_flex()
      .id("menu")
      .track_focus(this.handle)
      .w_full()
      .min_h(0)
      .p(5)
      .bg(t.popover)
      .text_size(12.8)
      .on_key_down((e, cx) => {
        if (e.key === "down") this.at = (this.at + 1) % list.length;
        else if (e.key === "up") this.at = (this.at + list.length - 1) % list.length;
        else if (e.key === "enter") this.choose(this.at, cx);
        else if (e.key === "escape") closeOverlay(props().overlay);
        else return;
        cx.notify();
      })
      .children(
        list.map((it, i) => {
          const hasToggle = typeof it[3]?.toggle === "boolean";
          const keyHint = hasToggle ? "" : shortcut(it[1], it[2]);
          return v_flex()
            .when(
              i > 0 && (
                it[1].endsWith(".close")
                || (it[1] === "worktree" && it[2]?.action === "close")
                || (it[1] === "terminal.keep" && list[i - 1][1] === "agent.rename")
                || (it[1] === "acp.config" && list[i - 1][1] !== "acp.config")
                || ((it[1] === "files.open_vscode" || it[1] === "files.open_external" || it[1] === "files.reveal") && (list[i - 1][1] === "files.new_file" || list[i - 1][1] === "files.new_folder"))
                || (it[1] === "files.rename" && list[i - 1][1] !== "files.rename")
                || (it[1] === "clipboard.copy" && (list[i - 1][1].startsWith("files.") || list[i - 1][1] === "session.resume"))
                || ((it[1] === "terminal.kill" || it[1] === "agent.trash") && !list[i - 1][1].endsWith(".close"))
                || it[1] === "terminal.pin"
                || (it[1] === "terminal.view" && list[i - 1][1] !== "terminal.view")
                || (it[1] === "agent.status" && (it[2]?.status === "auto" || list[i - 1][1] === "terminal.keep" || list[i - 1][1] === "acp.config"))
                || it[1] === "app.help"
                || (it[1] === "app.theme" && list[i - 1][1] !== "app.theme")
                || (it[1] === "app.language" && list[i - 1][1] !== "app.language")
              ),
              el => el.child(div().mx(7).my(4).h(1).bg(t.border)),
            )
            .child(h_flex()
              .id(`mi-${i}`)
              .h(31)
              .px(8)
              .gap(9)
              .rounded(7)
              .items_center()
              .justify_between()
              .text_color(it[1] === "files.delete" ? (t.danger ?? t.ansi1 ?? t.foreground) : t.foreground)
              .when(i === this.at, (el) => el.bg(t.selected))
              .hover((s) => s.bg(t.hover))
              .on_click((_e, cx) => this.choose(i, cx))
              .child(svg(it[3]?.icon ?? menuIcon(it[1], it[2])).size(14).flex_none().text_color(it[1] === "files.delete" ? (t.danger ?? t.ansi1 ?? t.muted) : t.muted))
              .child(div().flex_1().min_w(0).truncate().child(it[0]))
              .when(hasToggle || Boolean(keyHint), (el) =>
                el.child(
                  hasToggle
                    ? h_flex()
                        .id(`mi-sw-${i}`)
                        .w(28)
                        .h(16)
                        .p(2)
                        .flex_none()
                        .items_center()
                        .when(it[3].toggle, (s) => s.justify_end())
                        .when(!it[3].toggle, (s) => s.justify_start())
                        .rounded(999)
                        .bg(it[3].toggle ? (t.accent ?? t.selected) : t.raised)
                        .border_1()
                        .border_color(it[3].toggle ? (t.accent ?? t.border) : t.border)
                        .child(div().size(10).rounded(999).bg(it[3].toggle ? (t.solid_foreground ?? "#ffffff") : t.dim))
                    : div().flex_none().text_size(11).text_color(t.dim).child(keyHint),
                ),
              ));
        }),
      );
  }
}
