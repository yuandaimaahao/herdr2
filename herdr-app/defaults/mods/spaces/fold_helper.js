// Pure helpers for per-workspace collapse/expand state, row filtering,
// active-row resolution, and the right-side fold toggle control in the Spaces
// sidebar. Kept free of GPUI/herdr imports for direct Bun unit testing and to
// keep spaces/main.js comfortably under the 48 KiB cap.

export const FOLDED_SPACES_KEY = "spaces.folded";

export function loadFoldedSpaces(storage) {
  try {
    const raw = storage?.getItem?.(FOLDED_SPACES_KEY);
    const parsed = JSON.parse(raw ?? "[]");
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((id) => typeof id === "string" && id.length > 0));
  } catch {
    return new Set();
  }
}

export function saveFoldedSpaces(storage, foldedSpaces) {
  try {
    storage?.setItem?.(FOLDED_SPACES_KEY, JSON.stringify([...(foldedSpaces ?? [])]));
  } catch {}
}

export function toggleFoldedSpace(foldedSpaces, spaceId, storage) {
  const next = foldedSpaces instanceof Set ? foldedSpaces : new Set();
  if (typeof spaceId !== "string" || !spaceId) return next;
  if (next.has(spaceId)) next.delete(spaceId);
  else next.add(spaceId);
  saveFoldedSpaces(storage, next);
  return next;
}

export function filterFoldedWorkspaceRows(rows, foldedSpaces) {
  if (!Array.isArray(rows) || !(foldedSpaces instanceof Set) || foldedSpaces.size === 0) return rows;
  return rows.filter((r) => !(r?.parentSpaceId && foldedSpaces.has(r.parentSpaceId)));
}

export function isFoldedActiveParent(r, foldedSpaces, collapsed = false) {
  return Boolean(!collapsed && r?.childCount > 0 && foldedSpaces?.has?.(r.w?.id) && r?.hasActiveChild);
}

export function renderSpaceFoldToggle(h_flex, div, svg, {
  w,
  childCount = 0,
  hasActiveChild = false,
  isFolded = false,
  interactive = true,
  t,
  tr,
  onToggle,
}) {
  if (!(childCount > 0)) return null;
  const highlight = Boolean(isFolded && hasActiveChild && !w?.active);
  const tip = isFolded
    ? tr(`Expand workspace (${childCount})`, `展开工作区（${childCount}）`)
    : tr("Collapse workspace", "收起工作区");
  const color = highlight ? (t.accent ?? t.foreground) : t.dim;
  const stop = (_e, cx) => cx?.stop_propagation?.();
  return h_flex()
    .id(`space-fold-${w.id}`)
    .flex_none()
    .gap(3)
    .px(3)
    .py(2)
    .rounded(4)
    .items_center()
    .text_size(10.5)
    .text_color(color)
    .when(highlight, (s) => s.font_semibold())
    .when(interactive, (s) => s
      .cursor_pointer()
      .hover((h) => h.bg(t.hover).text_color(highlight ? (t.accent ?? t.foreground) : t.foreground))
      .tooltip(tip)
      .on_mouse_down("left", stop)
      .on_mouse_up("left", stop)
      .on_click((_e, cx) => {
        cx?.stop_propagation?.();
        onToggle?.(cx);
      }))
    .when(isFolded, (s) => s.child(div().flex_none().child(String(childCount))))
    .child(svg(`mods/workspace-chrome/chevron-${isFolded ? "right" : "down"}.svg`).size(11).flex_none());
}
