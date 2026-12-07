// Workspace grouping for the Tasks (cron) list, matching `mods/agents` group styling.
// Pure JS with zero host-module imports so both the GPUI runtime and Bun tests
// can import this file directly; UI element builders are passed in by callers.

export const SPACE_MARK = { ansi6: "#22a99a", ansi3: "#e3814f", ansi4: "#5b8def", ansi5: "#8b7cf6", ansi2: "#3fae6a", ansi1: "#d9649a" };

export function normalizeWorkspacePath(raw) {
  let s = typeof raw === "string" ? raw.trim() : "";
  if (!s) return "";
  s = s.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!s) return "/";
  if (/^[A-Za-z]:$/.test(s)) return s.toLowerCase() + "/";
  return /^[A-Za-z]:\//.test(s) ? s.toLowerCase() : s;
}

export function withAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

export function statusColor(status, t) {
  switch (status) {
    case "running":
      return t.warning ?? "#e5a93c";
    case "manual":
      return t.accent ?? "#5b8def";
    case "scheduled":
    case "completed":
      return t.success ?? "#4ec95f";
    case "failed":
    case "error":
    case "timeout":
      return t.danger ?? "#e5534b";
    case "missed":
    case "cancelled":
    case "paused":
    default:
      return t.dim ?? t.muted;
  }
}

const basename = (p) => {
  const parts = String(p ?? "").replace(/\\/g, "/").replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] ?? "";
};

const FAILED_STATES = ["failed", "error", "timeout"];

// Groups jobs by workspace: open spaces in `spaces()` order first (with their
// color), then standalone cwd groups in first-seen order, unassigned last.
// Job order inside each group follows the input order.
export function groupJobsByWorkspace(jobs, spaceList, spaceColors, isZh) {
  const byFolder = new Map();
  (Array.isArray(spaceList) ? spaceList : []).forEach((space, idx) => {
    const norm = normalizeWorkspacePath(typeof space?.folder === "string" ? space.folder : "");
    if (norm && norm !== "/" && !byFolder.has(norm)) byFolder.set(norm, { space, spaceIndex: idx });
  });

  const groups = new Map();
  const nonSpaceOrder = [];
  const ensure = (key, make) => {
    let g = groups.get(key);
    if (!g) {
      g = make();
      groups.set(key, g);
      if (key !== "unassigned") nonSpaceOrder.push(key);
    }
    return g;
  };

  for (const job of Array.isArray(jobs) ? jobs : []) {
    const cwd = typeof job?.cwd === "string" ? job.cwd.trim() : "";
    const normCwd = normalizeWorkspacePath(cwd);
    const hit = normCwd ? byFolder.get(normCwd) : null;
    if (hit) {
      ensure(`sp:${hit.space.id}`, () => ({
        key: `sp:${hit.space.id}`,
        spaceId: hit.space.id,
        label: hit.space.name || basename(cwd) || cwd,
        path: cwd,
        color: spaceColors?.[hit.space.id] ?? null,
        rank: hit.spaceIndex,
        jobs: [],
      })).jobs.push(job);
    } else if (normCwd) {
      ensure(`cwd:${normCwd}`, () => ({
        key: `cwd:${normCwd}`,
        spaceId: null,
        label: basename(cwd) || cwd,
        path: cwd,
        color: null,
        rank: Infinity,
        jobs: [],
      })).jobs.push(job);
    } else {
      ensure("unassigned", () => ({
        key: "unassigned",
        spaceId: null,
        label: isZh ? "未指定工作区" : "No workspace",
        path: "",
        color: null,
        rank: Infinity,
        unassigned: true,
        jobs: [],
      })).jobs.push(job);
    }
  }

  // Disambiguate duplicate labels among cwd groups by growing the path suffix (e.g. /a/app vs /b/app).
  const cwdGroups = [...groups.values()].filter((g) => g.key.startsWith("cwd:"));
  const byLabel = new Map();
  for (const g of cwdGroups) {
    if (!byLabel.has(g.label)) byLabel.set(g.label, []);
    byLabel.get(g.label).push(g);
  }
  for (const dup of [...byLabel.values()].filter((gs) => gs.length > 1)) {
    const others = new Set(cwdGroups.filter((g) => !dup.includes(g)).map((g) => g.label));
    for (let depth = 2; depth <= 12; depth++) {
      const labels = dup.map((g) => {
        const parts = g.key.slice(4).replace(/\/+$/, "").split("/").filter(Boolean);
        return parts.slice(Math.max(0, parts.length - depth)).join("/") || g.label;
      });
      if (new Set(labels).size === labels.length && !labels.some((l) => others.has(l))) {
        dup.forEach((g, i) => (g.label = labels[i]));
        break;
      }
    }
  }

  const ordered = [...groups.values()].filter((g) => g.key.startsWith("sp:")).sort((a, b) => a.rank - b.rank);
  for (const key of nonSpaceOrder) if (key.startsWith("cwd:")) ordered.push(groups.get(key));
  if (groups.has("unassigned")) ordered.push(groups.get("unassigned"));

  const slugSeen = new Set();
  const sanitize = (s) => String(s ?? "").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "g";
  return ordered.map((g) => {
    let slug = g.spaceId ? sanitize(g.spaceId) : g.unassigned ? "unassigned" : sanitize(g.path || g.label);
    for (let n = 2; slugSeen.has(slug); n++) slug = `${sanitize(g.spaceId ?? g.path ?? g.label)}-${n}`;
    slugSeen.add(slug);
    return {
      ...g,
      slug,
      runningCount: g.jobs.filter((j) => j?.running).length,
      failedCount: g.jobs.filter((j) =>
        FAILED_STATES.some((st) => String(j?.state ?? "").toLowerCase() === st || String(j?.last_status ?? "").toLowerCase() === st),
      ).length,
    };
  });
}

// Renders the grouped jobs list. `ui` = { div, svg, v_flex, h_flex } from the
// caller's UI kit; `opts.theme`/`opts.isZh`/`opts.tr` style and translate it.
export function renderGroupedJobsList(ui, opts) {
  const { div, svg, v_flex, h_flex } = ui;
  const t = opts.theme ?? {};
  const T = typeof opts.tr === "function" ? opts.tr : (en, zh) => (opts.isZh ? zh : en);
  return groupJobsByWorkspace(opts.jobs, opts.spaces, opts.spaceColors, opts.isZh).map((g) => {
    const open = !opts.foldedGroups?.has?.(g.key);
    const rawColor = typeof g.color === "string" ? g.color : null;
    const dotColor = rawColor
      ? rawColor.startsWith("#")
        ? rawColor
        : (SPACE_MARK[rawColor] ?? t[rawColor] ?? t.dim ?? null)
      : null;
    const tip = [
      ...(g.path ? [g.path] : []),
      T(`${g.jobs.length} task(s)`, `${g.jobs.length} 个任务`),
      ...(g.runningCount > 0 ? [T(`${g.runningCount} running`, `${g.runningCount} 个运行中`)] : []),
    ].join(" · ");
    const header = h_flex()
      .id(`cron-ws-group-${g.slug}`)
      .w_full()
      .h(30)
      .px(10)
      .gap(6)
      .flex_none()
      .items_center()
      .text_size(11)
      .font_medium()
      .cursor_pointer()
      .bg(t.raised ?? t.background)
      .border_b(1)
      .border_color(t.border)
      .hover((s) => s.bg(t.hover).text_color(t.foreground))
      .tooltip(tip)
      .on_click((_e, cx) => opts.onToggleGroup?.(g.key, cx))
      .when(Boolean(dotColor), (el) => el.child(div().size(7).rounded(2).flex_none().bg(dotColor)))
      .when(!dotColor, (el) => el.child(svg("mods/workspace-chrome/folder.svg").size(11).flex_none().text_color(t.dim)))
      .child(div().truncate().text_color(t.dim).child(g.label))
      .child(div().flex_none().text_size(10.5).text_color(t.dim).child(String(g.jobs.length)))
      .child(div().flex_1())
      .when(!open && g.runningCount > 0, (el) =>
        el.child(svg("mods/workspace-chrome/spinner.svg").size(10).flex_none().text_color(t.warning ?? t.working ?? "#e5a93c").spin(900)),
      )
      .when(!open && g.runningCount === 0 && g.failedCount > 0, (el) =>
        el.child(div().size(6).rounded(3).flex_none().bg(t.danger ?? "#e5534b")),
      )
      .child(svg(`mods/workspace-chrome/chevron-${open ? "down" : "right"}.svg`).size(11).flex_none().text_color(t.dim));
    return v_flex()
      .id(`cron-ws-section-${g.slug}`)
      .flex_none()
      .w_full()
      .min_w(0)
      .child(header)
      .when(open, (el) =>
        el.child(
          v_flex()
            .id(`cron-ws-body-${g.slug}`)
            .flex_none()
            .w_full()
            .min_w(0)
            .pl(8)
            .border_l(1)
            .border_color(t.border)
            .children(g.jobs.map((job) => opts.renderJobRow(job, t))),
        ),
      );
  });
}
