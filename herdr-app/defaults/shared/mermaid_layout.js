// Shared palette, typography, SVG primitives, and layered DAG layout engine for Mermaid diagrams.
import { escapeXml, measureTextWidth, splitBrLines, mixHex, fmtNum } from "./svg_utils.js";

export const FONT_SANS = "sans-serif";
export const FONT_MONO = "monospace";

export function buildPalette(theme) {
  const dark = Boolean(theme?.dark ?? theme?.textView?.dark ?? false);
  const bg = theme?.background || (dark ? "#0d1117" : "#ffffff");
  const surface = theme?.surface || (dark ? "#161b22" : "#f6f8fa");
  const fg = theme?.foreground || theme?.textView?.foreground || (dark ? "#e6edf3" : "#1f2328");
  const muted = theme?.muted || theme?.textView?.muted || (dark ? "#8b949e" : "#656d76");
  const border = theme?.border || theme?.textView?.border || (dark ? "#30363d" : "#d0d7de");
  const accent = theme?.accent || theme?.textView?.link || (dark ? "#58a6ff" : "#0969da");

  const nodeFill = dark
    ? mixHex(surface, accent, 0.16)
    : mixHex("#ffffff", accent, 0.06);
  const nodeStroke = mixHex(border, accent, dark ? 0.62 : 0.52);
  const subFill = dark
    ? mixHex(bg, surface, 0.52)
    : mixHex(bg, surface, 0.72);
  const subStroke = mixHex(border, accent, dark ? 0.42 : 0.36);
  const edgeStroke = mixHex(muted, fg, dark ? 0.36 : 0.32);
  const labelBg = dark
    ? mixHex(bg, surface, 0.82)
    : mixHex("#ffffff", bg, 0.45);
  const labelFg = mixHex(fg, muted, 0.18);
  const shadow = dark ? "#000000" : "#0f172a";
  const shadowOpacity = dark ? "0.28" : "0.07";
  const noteFill = dark ? "#2c2516" : "#fffbeb";
  const noteStroke = dark ? "#b08932" : "#d4a72c";
  const series = dark
    ? ["#58a6ff", "#3fb950", "#d2a8ff", "#ffa657", "#ff7b72", "#39c5cf", "#f2cc60", "#f778ba"]
    : ["#0969da", "#1a7f37", "#8250df", "#bc4c00", "#cf222e", "#0891b2", "#9a6700", "#bf3989"];

  return {
    dark,
    bg,
    surface,
    fg,
    muted,
    border,
    accent,
    nodeFill,
    nodeStroke,
    subFill,
    subStroke,
    edgeStroke,
    labelBg,
    labelFg,
    shadow,
    shadowOpacity,
    noteFill,
    noteStroke,
    series,
  };
}

export function stripDirectivesAndComments(raw) {
  const cleaned = String(raw ?? "").replace(/%%\{[\s\S]*?\}%%/g, "");
  const out = [];
  for (const line of cleaned.split(/\r?\n/)) {
    let inQuote = false;
    let cut = line.length;
    for (let i = 0; i < line.length - 1; i++) {
      if (line[i] === '"') inQuote = !inQuote;
      if (!inQuote && line[i] === "%" && line[i + 1] === "%") {
        cut = i;
        break;
      }
    }
    const trimmed = line.slice(0, cut).trim();
    if (trimmed) out.push(trimmed);
  }
  return out;
}

export function unquote(str) {
  const s = String(str ?? "").trim();
  if (s.length >= 2 && ((s.startsWith('"') && s.endsWith('"')) || (s.startsWith("'") && s.endsWith("'")))) {
    return s.slice(1, -1).replace(/\\"/g, '"').replace(/\\'/g, "'");
  }
  if (s.length >= 4 && s.startsWith('"`') && s.endsWith('`"')) {
    return s.slice(2, -2);
  }
  return s;
}

export function topRoundedRectPath(x, y, w, h, r) {
  const rr = Math.min(r, w / 2, h);
  return (
    `M ${fmtNum(x + rr)} ${fmtNum(y)}` +
    ` L ${fmtNum(x + w - rr)} ${fmtNum(y)}` +
    ` Q ${fmtNum(x + w)} ${fmtNum(y)} ${fmtNum(x + w)} ${fmtNum(y + rr)}` +
    ` L ${fmtNum(x + w)} ${fmtNum(y + h)}` +
    ` L ${fmtNum(x)} ${fmtNum(y + h)}` +
    ` L ${fmtNum(x)} ${fmtNum(y + rr)}` +
    ` Q ${fmtNum(x)} ${fmtNum(y)} ${fmtNum(x + rr)} ${fmtNum(y)} Z`
  );
}

export function renderMultilineText(lines, cx, cy, fontSize, fill, opts = {}) {
  const lh = opts.lineHeight || fontSize * 1.42;
  const weight = opts.bold ? ' font-weight="600"' : "";
  const italic = opts.italic ? ' font-style="italic"' : "";
  const anchor = opts.anchor || "middle";
  const family = opts.mono ? FONT_MONO : FONT_SANS;
  const totalH = (lines.length - 1) * lh;
  const firstY = cy - totalH / 2 + fontSize * 0.35;
  return lines
    .map(
      (line, idx) =>
        `<text x="${fmtNum(cx)}" y="${fmtNum(firstY + idx * lh)}" text-anchor="${anchor}" fill="${escapeXml(fill)}" font-family="${family}" font-size="${fmtNum(fontSize)}"${weight}${italic}>${escapeXml(line)}</text>`
    )
    .join("");
}

export function drawArrowhead(tipX, tipY, fromX, fromY, color, style = "arrow", size = 9, bgFill = "#ffffff") {
  const dx = tipX - fromX;
  const dy = tipY - fromY;
  const len = Math.hypot(dx, dy) || 1;
  const ux = dx / len;
  const uy = dy / len;
  const px = -uy;
  const py = ux;

  if (style === "circle") {
    const cx = tipX - ux * (size * 0.55);
    const cy = tipY - uy * (size * 0.55);
    return `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy)}" r="${fmtNum(size * 0.44)}" fill="${escapeXml(color)}"/>`;
  }
  if (style === "cross") {
    const cx = tipX - ux * (size * 0.55);
    const cy = tipY - uy * (size * 0.55);
    const r = size * 0.44;
    return `<line x1="${fmtNum(cx - r)}" y1="${fmtNum(cy - r)}" x2="${fmtNum(cx + r)}" y2="${fmtNum(cy + r)}" stroke="${escapeXml(color)}" stroke-width="1.75" stroke-linecap="round"/><line x1="${fmtNum(cx - r)}" y1="${fmtNum(cy + r)}" x2="${fmtNum(cx + r)}" y2="${fmtNum(cy - r)}" stroke="${escapeXml(color)}" stroke-width="1.75" stroke-linecap="round"/>`;
  }
  if (style === "open") {
    const bx = tipX - ux * size;
    const by = tipY - uy * size;
    const w = size * 0.5;
    return `<path d="M ${fmtNum(bx + px * w)} ${fmtNum(by + py * w)} L ${fmtNum(tipX)} ${fmtNum(tipY)} L ${fmtNum(bx - px * w)} ${fmtNum(by - py * w)}" fill="none" stroke="${escapeXml(color)}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>`;
  }
  if (style === "hollow_triangle") {
    const bx = tipX - ux * (size * 1.25);
    const by = tipY - uy * (size * 1.25);
    const w = size * 0.62;
    const pts = `${fmtNum(tipX)},${fmtNum(tipY)} ${fmtNum(bx + px * w)},${fmtNum(by + py * w)} ${fmtNum(bx - px * w)},${fmtNum(by - py * w)}`;
    return `<polygon points="${pts}" fill="${escapeXml(bgFill)}" stroke="${escapeXml(color)}" stroke-width="1.6" stroke-linejoin="round"/>`;
  }
  if (style === "diamond" || style === "hollow_diamond") {
    const half = size * 0.72;
    const mx = tipX - ux * half;
    const my = tipY - uy * half;
    const tailX = tipX - ux * (half * 2);
    const tailY = tipY - uy * (half * 2);
    const w = size * 0.46;
    const pts = `${fmtNum(tipX)},${fmtNum(tipY)} ${fmtNum(mx + px * w)},${fmtNum(my + py * w)} ${fmtNum(tailX)},${fmtNum(tailY)} ${fmtNum(mx - px * w)},${fmtNum(my - py * w)}`;
    return `<polygon points="${pts}" fill="${escapeXml(style === "hollow_diamond" ? bgFill : color)}" stroke="${escapeXml(color)}" stroke-width="1.5" stroke-linejoin="round"/>`;
  }

  // Refined concave dart arrowhead
  const bx = tipX - ux * size;
  const by = tipY - uy * size;
  const notchX = tipX - ux * (size * 0.74);
  const notchY = tipY - uy * (size * 0.74);
  const w = size * 0.46;
  const pts = `${fmtNum(tipX)},${fmtNum(tipY)} ${fmtNum(bx + px * w)},${fmtNum(by + py * w)} ${fmtNum(notchX)},${fmtNum(notchY)} ${fmtNum(bx - px * w)},${fmtNum(by - py * w)}`;
  return `<polygon points="${pts}" fill="${escapeXml(color)}"/>`;
}

export function wrapSvg(width, height, inner, scale = 1) {
  const sw = Math.max(16, Math.round(width * scale));
  const sh = Math.max(16, Math.round(height * scale));
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${sw}" height="${sh}" viewBox="0 0 ${width} ${height}">${inner}</svg>`;
}

// ============================================================================
// Shared Layered DAG Layout Engine (Flowchart, State, Class, ER)
// ============================================================================

function measureEdgeLabelBox(label) {
  if (!label) return { w: 0, h: 0, lines: [] };
  const lines = splitBrLines(label);
  const fs = 11.5;
  const lw = Math.max(...lines.map((l) => measureTextWidth(l, fs)), 12) + 18;
  const lh = lines.length * 16 + 10;
  return { w: lw, h: lh, lines, fs };
}

export function layoutLayeredGraph(nodesMap, edges, opts = {}) {
  const dir = opts.direction || "TD"; // TD, TB, BT, LR, RL
  const horizontal = dir === "LR" || dir === "RL";
  const reverse = dir === "BT" || dir === "RL";
  const baseRankGap = opts.rankGap ?? (horizontal ? 88 : 74);
  const nodeGap = opts.nodeGap ?? (horizontal ? 44 : 48);
  const pad = opts.pad ?? 36;
  const groups = opts.groups || []; // [{ id, nodes: Set }]

  const nodeIds = [...nodesMap.keys()];
  if (nodeIds.length === 0) {
    return {
      width: 120,
      height: 60,
      positions: new Map(),
      backEdges: new Set(),
      rankOf: new Map(),
      layers: [],
      horizontal,
      reverse,
      maxRight: 120,
      minTop: 0,
    };
  }

  // Group membership key per node (used to keep subgraph siblings separated from outsiders)
  const groupKeyOf = new Map();
  if (groups.length > 0) {
    for (const id of nodeIds) {
      const keys = [];
      for (let gi = 0; gi < groups.length; gi++) {
        if (groups[gi].nodes?.has(id)) keys.push(gi);
      }
      groupKeyOf.set(id, keys.join(","));
    }
  }

  // Build adjacency for DFS cycle breaking
  const adj = new Map(nodeIds.map((id) => [id, []]));
  edges.forEach((e, idx) => {
    if (nodesMap.has(e.from) && nodesMap.has(e.to)) {
      adj.get(e.from).push({ to: e.to, idx });
    }
  });

  const visited = new Set();
  const inStack = new Set();
  const backEdges = new Set();

  function dfs(u) {
    visited.add(u);
    inStack.add(u);
    for (const { to, idx } of adj.get(u) ?? []) {
      if (to === u || inStack.has(to)) {
        backEdges.add(idx);
      } else if (!visited.has(to)) {
        dfs(to);
      }
    }
    inStack.delete(u);
  }
  for (const id of nodeIds) {
    if (!visited.has(id)) dfs(id);
  }

  // DAG topological rank assignment (longest path from sources)
  const inDeg = new Map(nodeIds.map((id) => [id, 0]));
  const dagOut = new Map(nodeIds.map((id) => [id, []]));
  const dagIn = new Map(nodeIds.map((id) => [id, []]));
  edges.forEach((e, idx) => {
    if (backEdges.has(idx)) return;
    if (!nodesMap.has(e.from) || !nodesMap.has(e.to)) return;
    dagOut.get(e.from).push(e.to);
    dagIn.get(e.to).push(e.from);
    inDeg.set(e.to, (inDeg.get(e.to) ?? 0) + 1);
  });

  const queue = nodeIds.filter((id) => (inDeg.get(id) ?? 0) === 0);
  const rank = new Map(nodeIds.map((id) => [id, 0]));
  const topo = [];
  while (queue.length > 0) {
    const u = queue.shift();
    topo.push(u);
    const ru = rank.get(u) ?? 0;
    for (const v of dagOut.get(u) ?? []) {
      if ((rank.get(v) ?? 0) < ru + 1) rank.set(v, ru + 1);
      inDeg.set(v, (inDeg.get(v) ?? 1) - 1);
      if (inDeg.get(v) === 0) queue.push(v);
    }
  }
  for (const id of nodeIds) {
    if (!topo.includes(id)) topo.push(id);
  }

  // Group nodes by rank
  let maxRank = 0;
  for (const r of rank.values()) if (r > maxRank) maxRank = r;
  const layers = Array.from({ length: maxRank + 1 }, () => []);
  const orderIdx = new Map(nodeIds.map((id, i) => [id, i]));
  for (const id of nodeIds) {
    layers[rank.get(id) ?? 0].push(id);
  }
  for (const layer of layers) {
    layer.sort((a, b) => (orderIdx.get(a) ?? 0) - (orderIdx.get(b) ?? 0));
  }

  // Barycenter crossing minimization (4 sweeps)
  for (let sweep = 0; sweep < 4; sweep++) {
    for (let r = 1; r < layers.length; r++) {
      const prevPos = new Map(layers[r - 1].map((id, i) => [id, i]));
      layers[r].sort((a, b) => {
        const score = (id) => {
          const parents = (dagIn.get(id) ?? []).filter((p) => prevPos.has(p));
          if (!parents.length) return (orderIdx.get(id) ?? 0) * 0.001 + 1000;
          return parents.reduce((s, p) => s + prevPos.get(p), 0) / parents.length;
        };
        return score(a) - score(b);
      });
    }
    for (let r = layers.length - 2; r >= 0; r--) {
      const nextPos = new Map(layers[r + 1].map((id, i) => [id, i]));
      layers[r].sort((a, b) => {
        const score = (id) => {
          const kids = (dagOut.get(id) ?? []).filter((k) => nextPos.has(k));
          if (!kids.length) return (orderIdx.get(id) ?? 0) * 0.001 + 1000;
          return kids.reduce((s, k) => s + nextPos.get(k), 0) / kids.length;
        };
        return score(a) - score(b);
      });
    }
  }

  if (reverse) layers.reverse();

  // Visual rank index after optional reversal
  const rankOf = new Map();
  layers.forEach((layer, r) => {
    for (const id of layer) rankOf.set(id, r);
  });

  // Dynamic per-gap sizing between adjacent visual layers (r -> r+1)
  const rankGaps = [];
  for (let r = 0; r < layers.length - 1; r++) {
    let gap = baseRankGap;
    for (let i = 0; i < edges.length; i++) {
      if (backEdges.has(i)) continue;
      const e = edges[i];
      const rf = rankOf.get(e.from);
      const rt = rankOf.get(e.to);
      if (rf === undefined || rt === undefined) continue;
      if (Math.min(rf, rt) === r && Math.max(rf, rt) === r + 1 && e.label) {
        const box = measureEdgeLabelBox(e.label);
        const need = horizontal ? box.w + 52 : box.h + 52;
        if (need > gap) gap = need;
      }
    }
    // Extra clearance when subgraph boundaries start or end between layers
    if (groups.length > 0) {
      const curSet = new Set(layers[r].map((id) => groupKeyOf.get(id) || ""));
      const nextSet = new Set(layers[r + 1].map((id) => groupKeyOf.get(id) || ""));
      let boundaryChange = false;
      for (const k of nextSet) {
        if (k && !curSet.has(k)) boundaryChange = true;
      }
      for (const k of curSet) {
        if (k && !nextSet.has(k)) boundaryChange = true;
      }
      if (boundaryChange) gap += horizontal ? 28 : 34;
    }
    rankGaps.push(gap);
  }

  // Compute per-pair cross gaps within each layer (wider between distinct subgraphs)
  const pairCrossGap = (a, b) => {
    if (groups.length > 0 && groupKeyOf.get(a) !== groupKeyOf.get(b)) {
      return nodeGap + 30;
    }
    return nodeGap;
  };

  // Compute layer extents & centered coordinates
  const layerPrimarySize = layers.map((layer) =>
    Math.max(...layer.map((id) => (horizontal ? nodesMap.get(id).w : nodesMap.get(id).h)), 42)
  );
  const layerCrossSize = layers.map((layer) => {
    let total = 0;
    for (let i = 0; i < layer.length; i++) {
      const n = nodesMap.get(layer[i]);
      total += horizontal ? n.h : n.w;
      if (i > 0) total += pairCrossGap(layer[i - 1], layer[i]);
    }
    return total;
  });
  const maxCross = Math.max(...layerCrossSize, 120);

  const positions = new Map();
  let primaryCursor = pad;
  let maxRight = 0;
  let minTop = Infinity;
  for (let r = 0; r < layers.length; r++) {
    const layer = layers[r];
    const pSize = layerPrimarySize[r];
    let crossCursor = pad + (maxCross - layerCrossSize[r]) / 2;
    for (let i = 0; i < layer.length; i++) {
      const id = layer[i];
      const n = nodesMap.get(id);
      if (i > 0) crossCursor += pairCrossGap(layer[i - 1], id);
      if (horizontal) {
        const x = primaryCursor + (pSize - n.w) / 2;
        const y = crossCursor;
        positions.set(id, { x, y, w: n.w, h: n.h, cx: x + n.w / 2, cy: y + n.h / 2, rank: r });
        crossCursor += n.h;
        if (x + n.w > maxRight) maxRight = x + n.w;
        if (y < minTop) minTop = y;
      } else {
        const x = crossCursor;
        const y = primaryCursor + (pSize - n.h) / 2;
        positions.set(id, { x, y, w: n.w, h: n.h, cx: x + n.w / 2, cy: y + n.h / 2, rank: r });
        crossCursor += n.w;
        if (x + n.w > maxRight) maxRight = x + n.w;
        if (y < minTop) minTop = y;
      }
    }
    if (r < layers.length - 1) {
      primaryCursor += pSize + rankGaps[r];
    } else {
      primaryCursor += pSize;
    }
  }

  const totalPrimary = primaryCursor + pad;
  const totalCross = maxCross + pad * 2;
  return {
    width: Math.ceil(horizontal ? totalPrimary : totalCross),
    height: Math.ceil(horizontal ? totalCross : totalPrimary),
    positions,
    backEdges,
    rankOf,
    layers,
    horizontal,
    reverse,
    maxRight,
    minTop: Number.isFinite(minTop) ? minTop : pad,
  };
}

/**
 * Assigns distributed source/target port fractions along node edges so multiple
 * edges entering or leaving the same node fan out cleanly instead of overlapping.
 */
export function computeEdgePorts(edges, layout) {
  const outByNode = new Map();
  const inByNode = new Map();
  const horizontal = layout.horizontal;

  edges.forEach((e, idx) => {
    if (e.from === e.to || layout.backEdges.has(idx)) return;
    const fp = layout.positions.get(e.from);
    const tp = layout.positions.get(e.to);
    if (!fp || !tp) return;
    if (!outByNode.has(e.from)) outByNode.set(e.from, []);
    if (!inByNode.has(e.to)) inByNode.set(e.to, []);
    outByNode.get(e.from).push({ idx, otherCross: horizontal ? tp.cy : tp.cx });
    inByNode.get(e.to).push({ idx, otherCross: horizontal ? fp.cy : fp.cx });
  });

  const outOffset = new Map();
  const inOffset = new Map();

  const assignOffsets = (bucketMap, targetMap) => {
    for (const [nodeId, list] of bucketMap) {
      if (list.length <= 1) continue;
      list.sort((a, b) => a.otherCross - b.otherCross);
      const pos = layout.positions.get(nodeId);
      const span = Math.min((horizontal ? pos.h : pos.w) * 0.54, (list.length - 1) * 18);
      list.forEach((item, i) => {
        const t = list.length === 1 ? 0 : i / (list.length - 1) - 0.5;
        targetMap.set(item.idx, t * span);
      });
    }
  };

  assignOffsets(outByNode, outOffset);
  assignOffsets(inByNode, inOffset);
  return { outOffset, inOffset };
}

function lineHitsIntermediateNode(edge, fromPos, toPos, layout) {
  const r1 = fromPos.rank ?? 0;
  const r2 = toPos.rank ?? 0;
  const lo = Math.min(r1, r2);
  const hi = Math.max(r1, r2);
  if (hi - lo < 2) return false;
  const horizontal = layout.horizontal;
  const minC = Math.min(horizontal ? fromPos.cy : fromPos.cx, horizontal ? toPos.cy : toPos.cx) - 12;
  const maxC = Math.max(horizontal ? fromPos.cy : fromPos.cx, horizontal ? toPos.cy : toPos.cx) + 12;
  for (let r = lo + 1; r < hi; r++) {
    for (const id of layout.layers[r] || []) {
      const p = layout.positions.get(id);
      if (!p) continue;
      const pLo = horizontal ? p.y : p.x;
      const pHi = horizontal ? p.y + p.h : p.x + p.w;
      if (pHi >= minC && pLo <= maxC) return true;
    }
  }
  return false;
}

export function drawLayeredEdge(edge, fromPos, toPos, isBack, horizontal, pal, opts = {}) {
  const stroke = edge.color || pal.edgeStroke;
  const sw = edge.style === "thick" ? 2.6 : 1.65;
  const dash = edge.style === "dotted" ? ' stroke-dasharray="5,4"' : "";
  const strokeAttrs = `stroke="${escapeXml(stroke)}" stroke-width="${fmtNum(sw)}" fill="none" stroke-linecap="round" stroke-linejoin="round"${dash}`;

  const layout = opts.layout || null;
  const outShift = opts.outShift || 0;
  const inShift = opts.inShift || 0;

  let pathD = "";
  let labelX = 0;
  let labelY = 0;
  let endFromX = fromPos.cx;
  let endFromY = fromPos.cy;
  let endTipX = toPos.cx;
  let endTipY = toPos.cy;
  let startFromX = toPos.cx;
  let startFromY = toPos.cy;
  let startTipX = fromPos.cx;
  let startTipY = fromPos.cy;

  let extraBounds = null;

  if (edge.from === edge.to) {
    // Clean rounded self-loop to the right
    const x1 = fromPos.x + fromPos.w;
    const y1 = fromPos.cy - Math.min(11, fromPos.h * 0.26);
    const y2 = fromPos.cy + Math.min(11, fromPos.h * 0.26);
    const loopX = x1 + 42;
    pathD = `M ${fmtNum(x1)} ${fmtNum(y1)} C ${fmtNum(loopX)} ${fmtNum(y1 - 18)}, ${fmtNum(loopX)} ${fmtNum(y2 + 18)}, ${fmtNum(x1)} ${fmtNum(y2)}`;
    labelX = loopX + 8;
    labelY = fromPos.cy;
    endFromX = loopX;
    endFromY = y2 + 4;
    endTipX = x1;
    endTipY = y2;
    extraBounds = { maxX: loopX + 16 };
  } else if (isBack) {
    // Route back-edges outside the graph envelope so they never cross intermediate nodes
    const offset = (edge.parallelIdx ?? 0) * 28;
    if (horizontal) {
      const start = { x: fromPos.cx, y: fromPos.y };
      const end = { x: toPos.cx, y: toPos.y };
      const topAnchor = layout ? Math.min(layout.minTop, fromPos.y, toPos.y) : Math.min(fromPos.y, toPos.y);
      const arcY = topAnchor - 42 - offset;
      pathD = `M ${fmtNum(start.x)} ${fmtNum(start.y)} C ${fmtNum(start.x)} ${fmtNum(arcY)}, ${fmtNum(end.x)} ${fmtNum(arcY)}, ${fmtNum(end.x)} ${fmtNum(end.y)}`;
      labelX = (start.x + end.x) / 2;
      labelY = arcY + 10;
      endFromX = end.x;
      endFromY = arcY;
      endTipX = end.x;
      endTipY = end.y;
      startFromX = start.x;
      startFromY = arcY;
      startTipX = start.x;
      startTipY = start.y;
      extraBounds = { minY: arcY - 14 };
    } else {
      const start = { x: fromPos.x + fromPos.w, y: fromPos.cy };
      const end = { x: toPos.x + toPos.w, y: toPos.cy };
      const rightAnchor = layout ? Math.max(layout.maxRight, start.x, end.x) : Math.max(start.x, end.x);
      const arcX = rightAnchor + 56 + offset;
      pathD = `M ${fmtNum(start.x)} ${fmtNum(start.y)} C ${fmtNum(arcX)} ${fmtNum(start.y)}, ${fmtNum(arcX)} ${fmtNum(end.y)}, ${fmtNum(end.x)} ${fmtNum(end.y)}`;
      labelX = arcX + 4;
      labelY = (start.y + end.y) / 2;
      endFromX = arcX;
      endFromY = end.y;
      endTipX = end.x;
      endTipY = end.y;
      startFromX = arcX;
      startFromY = start.y;
      startTipX = start.x;
      startTipY = start.y;
      extraBounds = { maxX: arcX + 20 };
    }
  } else {
    const bend = (edge.parallelOffset ?? 0) * 26;
    const isLongBlocked = layout ? lineHitsIntermediateNode(edge, fromPos, toPos, layout) : false;

    if (horizontal) {
      const forward = toPos.cx >= fromPos.cx;
      const start = {
        x: forward ? fromPos.x + fromPos.w : fromPos.x,
        y: fromPos.cy + outShift,
      };
      const end = {
        x: forward ? toPos.x : toPos.x + toPos.w,
        y: toPos.cy + inShift,
      };
      if (isLongBlocked) {
        const detourY = (layout ? layout.minTop : Math.min(fromPos.y, toPos.y)) - 26;
        const c1x = start.x + (forward ? 28 : -28);
        const c2x = end.x + (forward ? -28 : 28);
        pathD = `M ${fmtNum(start.x)} ${fmtNum(start.y)} C ${fmtNum(c1x)} ${fmtNum(detourY)}, ${fmtNum(c2x)} ${fmtNum(detourY)}, ${fmtNum(end.x)} ${fmtNum(end.y)}`;
        labelX = (start.x + end.x) / 2;
        labelY = detourY + 12;
        endFromX = c2x;
        endFromY = detourY;
        startFromX = c1x;
        startFromY = detourY;
        extraBounds = { minY: detourY - 12 };
      } else {
        const dx = Math.abs(end.x - start.x);
        const handle = Math.max(24, dx * 0.45);
        const dirSign = forward ? 1 : -1;
        const c1x = start.x + dirSign * handle;
        const c1y = start.y + bend;
        const c2x = end.x - dirSign * handle;
        const c2y = end.y + bend;
        pathD = `M ${fmtNum(start.x)} ${fmtNum(start.y)} C ${fmtNum(c1x)} ${fmtNum(c1y)}, ${fmtNum(c2x)} ${fmtNum(c2y)}, ${fmtNum(end.x)} ${fmtNum(end.y)}`;
        labelX = (start.x + end.x) / 2;
        labelY = (start.y + end.y) / 2 + bend * 0.75;
        endFromX = c2x;
        endFromY = c2y;
        startFromX = c1x;
        startFromY = c1y;
      }
      endTipX = end.x;
      endTipY = end.y;
      startTipX = start.x;
      startTipY = start.y;
    } else {
      const forward = toPos.cy >= fromPos.cy;
      const start = {
        x: fromPos.cx + outShift,
        y: forward ? fromPos.y + fromPos.h : fromPos.y,
      };
      const end = {
        x: toPos.cx + inShift,
        y: forward ? toPos.y : toPos.y + toPos.h,
      };
      if (isLongBlocked) {
        const detourX = (layout ? layout.maxRight : Math.max(fromPos.x + fromPos.w, toPos.x + toPos.w)) + 30;
        const c1y = start.y + (forward ? 28 : -28);
        const c2y = end.y + (forward ? -28 : 28);
        pathD = `M ${fmtNum(start.x)} ${fmtNum(start.y)} C ${fmtNum(detourX)} ${fmtNum(c1y)}, ${fmtNum(detourX)} ${fmtNum(c2y)}, ${fmtNum(end.x)} ${fmtNum(end.y)}`;
        labelX = detourX - 6;
        labelY = (start.y + end.y) / 2;
        endFromX = detourX;
        endFromY = c2y;
        startFromX = detourX;
        startFromY = c1y;
        extraBounds = { maxX: detourX + 18 };
      } else {
        const dy = Math.abs(end.y - start.y);
        const handle = Math.max(22, dy * 0.45);
        const dirSign = forward ? 1 : -1;
        const c1x = start.x + bend;
        const c1y = start.y + dirSign * handle;
        const c2x = end.x + bend;
        const c2y = end.y - dirSign * handle;
        pathD = `M ${fmtNum(start.x)} ${fmtNum(start.y)} C ${fmtNum(c1x)} ${fmtNum(c1y)}, ${fmtNum(c2x)} ${fmtNum(c2y)}, ${fmtNum(end.x)} ${fmtNum(end.y)}`;
        labelX = (start.x + end.x) / 2 + bend * 0.75;
        labelY = (start.y + end.y) / 2;
        endFromX = c2x;
        endFromY = c2y;
        startFromX = c1x;
        startFromY = c1y;
      }
      endTipX = end.x;
      endTipY = end.y;
      startTipX = start.x;
      startTipY = start.y;
    }
  }

  let out = `<path d="${pathD}" ${strokeAttrs}/>`;
  const endMarker = edge.endMarker ?? (edge.hasArrow !== false ? "arrow" : "none");
  const startMarker = edge.startMarker ?? "none";
  const arrowSize = opts.arrowSize || 9;
  if (endMarker !== "none") {
    out += drawArrowhead(endTipX, endTipY, endFromX, endFromY, stroke, endMarker, arrowSize, pal.bg);
  }
  if (startMarker !== "none") {
    out += drawArrowhead(startTipX, startTipY, startFromX, startFromY, stroke, startMarker, arrowSize, pal.bg);
  }

  if (edge.label) {
    const box = measureEdgeLabelBox(edge.label);
    const rx = labelX - box.w / 2;
    const ry = labelY - box.h / 2;
    out += `<rect x="${fmtNum(rx)}" y="${fmtNum(ry)}" width="${fmtNum(box.w)}" height="${fmtNum(box.h)}" rx="6" fill="${escapeXml(pal.labelBg)}" stroke="${escapeXml(pal.border)}" stroke-width="0.9"/>`;
    out += renderMultilineText(box.lines, labelX, labelY, box.fs, pal.labelFg, { lineHeight: 16 });
    extraBounds = {
      minX: Math.min(extraBounds?.minX ?? Infinity, rx - 8),
      minY: Math.min(extraBounds?.minY ?? Infinity, ry - 8),
      maxX: Math.max(extraBounds?.maxX ?? -Infinity, rx + box.w + 8),
      maxY: Math.max(extraBounds?.maxY ?? -Infinity, ry + box.h + 8),
    };
  }

  if (opts.bounds && extraBounds) {
    if (Number.isFinite(extraBounds.minX)) opts.bounds.minX = Math.min(opts.bounds.minX, extraBounds.minX);
    if (Number.isFinite(extraBounds.minY)) opts.bounds.minY = Math.min(opts.bounds.minY, extraBounds.minY);
    if (Number.isFinite(extraBounds.maxX)) opts.bounds.maxX = Math.max(opts.bounds.maxX, extraBounds.maxX);
    if (Number.isFinite(extraBounds.maxY)) opts.bounds.maxY = Math.max(opts.bounds.maxY, extraBounds.maxY);
  }

  return out;
}
