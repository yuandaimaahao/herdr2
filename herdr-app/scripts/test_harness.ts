// Shared helpers for mod tests: lightweight element descriptions that execute conditional
// builders without native GPUI layout, tree search, and a strip loader for mod files that
// import from "herdr" (their imports are stripped and dependencies injected as stubs).

import { readFile } from "node:fs/promises";
import { buildWorktreeCloseOverlaySpec, tempWorktreeSubLabel, formatTempWorktreeTooltip } from "../defaults/mods/agents/worktree_tree.js";

/** Lightweight element description: execute conditional builders and retain text,
 * without running input callbacks or pretending to exercise native GPUI layout. */
export function element() {
  const node = { id: "", children: [] as any[] };
  const el: any = new Proxy(node, { get: (_, method) => {
    if (method === "node") return node;
    return (...args: any[]) => {
      if (method === "id") node.id = args[0];
      if (method === "on_click") (node as any).click = args[0];
      if (method === "on_mouse_down") (node as any).mouseDown = args;
      if (method === "on_hover") (node as any).hover = args[0];
      if (method === "bg") (node as any).bg = args[0];
      if (method === "text_color") (node as any).color = args[0];
      if (method === "h") (node as any).height = args[0];
      if (method === "tooltip") (node as any).tooltip = args[0];
      if (method === "size_full") (node as any).sizeFull = true;
      if (method === "child") node.children.push(args[0]?.node ?? args[0]);
      if (method === "children") node.children.push(...args[0].map((child: any) => child?.node ?? child));
      if (method === "when" && args[0]) args[1](el);
      return el;
    };
  } });
  return el;
}

export function textOf(node: any): string {
  return typeof node === "string" ? node : (node?.children ?? []).map(textOf).join(" ");
}

export function findById(node: any, id: string): any {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const hit = findById(child, id);
    if (hit) return hit;
  }
  return null;
}

/** Loads a mod file whose imports were stripped, injecting `deps` stubs and returning `exports`. */
export async function loadStrippedMod(rel: string, deps: string[], stubs: unknown[], exports: string[]) {
  const src = (await readFile(new URL(rel, import.meta.url), "utf8"))
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];?\s*\n/gm, "").replace(/^export /gm, "");
  return new Function(...deps, `${src}; return { ${exports.join(", ")} };`)(...stubs);
}

/** Loads `mods/agents/space_headers.js` with injected `run` / `openOverlay` and worktree helpers. */
export async function loadSpaceHeaders(
  { formatWorktreeMergeStatus, summarizeGroupWorktreeMerge }: { formatWorktreeMergeStatus: unknown; summarizeGroupWorktreeMerge: unknown },
  run: unknown = () => {},
  openOverlay: unknown = () => {},
  shared: unknown = () => null,
) {
  return loadStrippedMod(
    "../defaults/mods/agents/space_headers.js",
    ["div", "svg", "h_flex", "run", "openOverlay", "shared", "buildWorktreeCloseOverlaySpec", "formatWorktreeMergeStatus", "summarizeGroupWorktreeMerge", "tempWorktreeSubLabel", "formatTempWorktreeTooltip"],
    [element, element, element, run, openOverlay, shared, buildWorktreeCloseOverlaySpec, formatWorktreeMergeStatus, summarizeGroupWorktreeMerge, tempWorktreeSubLabel, formatTempWorktreeTooltip],
    ["renderSpaceGroupHeader", "renderWorktreeSubHeader", "renderWorktreeCategoryChildren"],
  );
}

export const STALE_CX_MESSAGE =
  "cx is no longer valid: it was captured during an earlier call and used later. " +
  "Use cx.spawn or take cx from the callback arguments instead.";

/** Creates a strict gpui-kit-like `cx` whose outer `notify()` throws StaleContext after the
 * current synchronous turn completes, while `tcx` passed into `cx.spawn` stays valid. */
export function makeStrictCx(onNotify: () => void = () => {}) {
  let alive = true;
  const tasks: Promise<unknown>[] = [];
  const cx = {
    focus_handle: () => ({ focus() {} }),
    notify() {
      if (!alive) throw new Error(STALE_CX_MESSAGE);
      onNotify();
    },
    spawn(fn: (tcx: any) => Promise<unknown>) {
      const tcx = {
        notify: () => onNotify(),
        sleep: (ms: number) => new Promise((r) => setTimeout(r, ms)),
      };
      const p = Promise.resolve().then(() => fn(tcx));
      tasks.push(p);
      return p;
    },
  };
  return {
    cx,
    tasks,
    expire() { alive = false; },
    async flush() {
      alive = false;
      await Promise.all(tasks);
    },
  };
}
