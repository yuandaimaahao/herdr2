// Non-graph Mermaid diagram renderers: Pie, Gantt, Mindmap, GitGraph, Timeline, XYChart.
import { escapeXml, measureTextWidth, wrapLines, mixHex, fmtNum } from "./svg_utils.js";
import { FONT_SANS, FONT_MONO, unquote, renderMultilineText, wrapSvg } from "./mermaid_layout.js";

// ============================================================================
// 6. Pie Chart
// ============================================================================

export function renderPieChart(lines, pal) {
  const showData = /showData/i.test(lines[0]);
  let title = "";
  const slices = [];

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const tM = line.match(/^title\s+(.+)$/i);
    if (tM) { title = tM[1].trim(); continue; }
    const sM = line.match(/^"([^"]+)"\s*:\s*([0-9]+(?:\.[0-9]+)?)$/);
    if (sM) {
      const val = parseFloat(sM[2]);
      if (Number.isFinite(val) && val > 0) slices.push({ label: sM[1], value: val });
    }
  }

  if (slices.length === 0) throw new Error("No data slices found in pie chart");
  const total = slices.reduce((s, item) => s + item.value, 0);

  const r = 100;
  const titleH = title ? 40 : 12;
  const cx = 136;
  const cy = titleH + 124;
  const legendX = cx + r + 46;
  const legendRowH = 28;
  const maxLegendW = Math.max(
    ...slices.map((s) => {
      const pct = Math.round((s.value / total) * 100);
      const txt = showData ? `${s.label} (${s.value})` : `${s.label} (${pct}%)`;
      return measureTextWidth(txt, 12.5);
    }),
    96
  );
  const W = Math.ceil(legendX + 24 + maxLegendW + 32);
  const H = Math.ceil(Math.max(cy + r + 32, titleH + 40 + slices.length * legendRowH + 28));

  let svg = "";
  if (title) {
    svg += `<text x="${fmtNum(W / 2)}" y="28" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="15" font-weight="700">${escapeXml(title)}</text>`;
  }

  let angle = -Math.PI / 2;
  slices.forEach((s, idx) => {
    const frac = s.value / total;
    const sweep = frac * Math.PI * 2;
    const color = pal.series[idx % pal.series.length];
    if (slices.length === 1) {
      svg += `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy)}" r="${fmtNum(r)}" fill="${escapeXml(color)}" stroke="${escapeXml(pal.bg)}" stroke-width="2"/>`;
    } else {
      const x1 = cx + r * Math.cos(angle);
      const y1 = cy + r * Math.sin(angle);
      const x2 = cx + r * Math.cos(angle + sweep);
      const y2 = cy + r * Math.sin(angle + sweep);
      const large = sweep > Math.PI ? 1 : 0;
      svg += `<path d="M ${fmtNum(cx)} ${fmtNum(cy)} L ${fmtNum(x1)} ${fmtNum(y1)} A ${fmtNum(r)} ${fmtNum(r)} 0 ${large} 1 ${fmtNum(x2)} ${fmtNum(y2)} Z" fill="${escapeXml(color)}" stroke="${escapeXml(pal.bg)}" stroke-width="2"/>`;
    }
    if (frac >= 0.05) {
      const mid = angle + sweep / 2;
      const lx = cx + r * 0.65 * Math.cos(mid);
      const ly = cy + r * 0.65 * Math.sin(mid) + 4;
      svg += `<text x="${fmtNum(lx)}" y="${fmtNum(ly)}" text-anchor="middle" fill="#ffffff" font-family="${FONT_SANS}" font-size="12" font-weight="700">${Math.round(frac * 100)}%</text>`;
    }
    angle += sweep;

    const ly = titleH + 44 + idx * legendRowH;
    svg += `<rect x="${fmtNum(legendX)}" y="${fmtNum(ly - 10)}" width="13" height="13" rx="3.5" fill="${escapeXml(color)}"/>`;
    const legendText = showData ? `${s.label} (${s.value})` : `${s.label} (${Math.round(frac * 100)}%)`;
    svg += `<text x="${fmtNum(legendX + 20)}" y="${fmtNum(ly + 1)}" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="12.5">${escapeXml(legendText)}</text>`;
  });

  return { width: W, height: H, svg: wrapSvg(W, H, svg) };
}

// ============================================================================
// 7. Gantt Chart
// ============================================================================

function parseGanttDate(token) {
  const m = String(token ?? "").trim().match(/^(\d{4})-(\d{1,2})-(\d{1,2})$/);
  if (!m) return null;
  return Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) / 86400000;
}

function parseGanttDuration(token) {
  const m = String(token ?? "").trim().match(/^(\d+(?:\.\d+)?)(d|w|h|m)$/i);
  if (!m) return null;
  const v = parseFloat(m[1]);
  const u = m[2].toLowerCase();
  if (u === "w") return v * 7;
  if (u === "h") return v / 24;
  if (u === "m") return v / 1440;
  return v;
}

function formatDayShort(dayNum) {
  const d = new Date(dayNum * 86400000);
  const mm = String(d.getUTCMonth() + 1).padStart(2, "0");
  const dd = String(d.getUTCDate()).padStart(2, "0");
  return `${mm}-${dd}`;
}

export function renderGanttChart(lines, pal) {
  let title = "";
  let currentSection = "";
  const tasks = [];
  const taskById = new Map();
  let lastEnd = 0;

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (/^(?:dateFormat|axisFormat|excludes|includes|todayMarker|tickInterval)\b/i.test(line)) continue;
    const tM = line.match(/^title\s+(.+)$/i);
    if (tM) { title = tM[1].trim(); continue; }
    const sM = line.match(/^section\s+(.+)$/i);
    if (sM) { currentSection = sM[1].trim(); continue; }

    const idx = line.indexOf(":");
    if (idx <= 0) continue;
    const name = line.slice(0, idx).trim();
    const parts = line.slice(idx + 1).split(",").map((s) => s.trim()).filter(Boolean);
    const flags = new Set();
    let id = null;
    let start = null;
    let end = null;
    let dur = null;

    for (const p of parts) {
      const low = p.toLowerCase();
      if (low === "done" || low === "active" || low === "crit" || low === "milestone") {
        flags.add(low);
      } else if (/^after\s+/i.test(p)) {
        const deps = p.slice(6).trim().split(/\s+/);
        let maxEnd = lastEnd;
        for (const dep of deps) {
          const prev = taskById.get(dep);
          if (prev) maxEnd = Math.max(maxEnd, prev.end);
        }
        start = maxEnd;
      } else {
        const dt = parseGanttDate(p);
        if (dt !== null) {
          if (start === null) start = dt;
          else end = dt;
        } else {
          const dd = parseGanttDuration(p);
          if (dd !== null) dur = dd;
          else if (!id) id = p;
        }
      }
    }
    if (start === null) start = lastEnd;
    if (end === null) end = start + (dur ?? (flags.has("milestone") ? 0 : 3));
    if (end < start) end = start + 1;
    lastEnd = end;
    const task = { name, section: currentSection, id, start, end, flags };
    tasks.push(task);
    if (id) taskById.set(id, task);
  }

  if (tasks.length === 0) throw new Error("No tasks found in Gantt chart");

  const minDay = Math.min(...tasks.map((t) => t.start));
  const maxDay = Math.max(...tasks.map((t) => t.end), minDay + 1);
  const span = Math.max(1, maxDay - minDay);
  const useDates = minDay > 10000;

  const labelColW = Math.min(240, Math.max(128, Math.max(...tasks.map((t) => measureTextWidth(t.name, 12.5))) + 30));
  const chartW = 480;
  const W = Math.ceil(labelColW + chartW + 44);
  const titleH = title ? 40 : 14;
  const axisH = 30;
  const rowH = 34;
  const H = Math.ceil(titleH + axisH + tasks.length * rowH + 24);

  let svg = "";
  if (title) {
    svg += `<text x="${fmtNum(W / 2)}" y="28" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="15" font-weight="700">${escapeXml(title)}</text>`;
  }

  const chartX = labelColW + 16;
  const gridTop = titleH + axisH;
  const gridBot = gridTop + tasks.length * rowH;

  const ticks = 5;
  for (let k = 0; k <= ticks; k++) {
    const frac = k / ticks;
    const x = chartX + frac * chartW;
    const dayVal = minDay + frac * span;
    svg += `<line x1="${fmtNum(x)}" y1="${fmtNum(gridTop)}" x2="${fmtNum(x)}" y2="${fmtNum(gridBot)}" stroke="${escapeXml(pal.border)}" stroke-width="0.9" stroke-dasharray="3,3"/>`;
    const lbl = useDates ? formatDayShort(dayVal) : `D${Math.round(dayVal)}`;
    svg += `<text x="${fmtNum(x)}" y="${fmtNum(gridTop - 10)}" text-anchor="middle" fill="${escapeXml(pal.muted)}" font-family="${FONT_SANS}" font-size="11">${escapeXml(lbl)}</text>`;
  }

  const sectionOrder = [...new Set(tasks.map((t) => t.section))];
  tasks.forEach((t, idx) => {
    const y = gridTop + idx * rowH;
    if (idx % 2 === 1) {
      svg += `<rect x="14" y="${fmtNum(y)}" width="${fmtNum(W - 28)}" height="${fmtNum(rowH)}" rx="4" fill="${escapeXml(pal.subFill)}" fill-opacity="0.6"/>`;
    }
    svg += `<text x="${fmtNum(labelColW)}" y="${fmtNum(y + rowH / 2 + 4.5)}" text-anchor="end" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="12.5">${escapeXml(t.name)}</text>`;

    const x1 = chartX + ((t.start - minDay) / span) * chartW;
    const x2 = chartX + ((t.end - minDay) / span) * chartW;
    const secIdx = Math.max(0, sectionOrder.indexOf(t.section));
    let barColor = pal.series[secIdx % pal.series.length];
    if (t.flags.has("crit")) barColor = pal.dark ? "#ff7b72" : "#cf222e";
    else if (t.flags.has("done")) barColor = mixHex(pal.muted, pal.surface, 0.35);

    if (t.flags.has("milestone")) {
      const cy = y + rowH / 2;
      const r = 8;
      svg += `<polygon points="${fmtNum(x1)},${fmtNum(cy - r)} ${fmtNum(x1 + r)},${fmtNum(cy)} ${fmtNum(x1)},${fmtNum(cy + r)} ${fmtNum(x1 - r)},${fmtNum(cy)}" fill="${escapeXml(barColor)}"/>`;
    } else {
      const bw = Math.max(10, x2 - x1);
      svg += `<rect x="${fmtNum(x1)}" y="${fmtNum(y + 6)}" width="${fmtNum(bw)}" height="${fmtNum(rowH - 12)}" rx="5" fill="${escapeXml(barColor)}" fill-opacity="${t.flags.has("done") ? "0.65" : "0.92"}"/>`;
    }
  });

  return { width: W, height: H, svg: wrapSvg(W, H, svg) };
}

// ============================================================================
// 8. Mindmap
// ============================================================================

function parseMindmapNodeLabel(raw) {
  let s = raw.trim();
  let shape = "round";
  if (s.startsWith("((") && s.endsWith("))")) { s = s.slice(2, -2); shape = "circle"; }
  else if (s.startsWith("(") && s.endsWith(")")) { s = s.slice(1, -1); shape = "stadium"; }
  else if (s.startsWith("[") && s.endsWith("]")) { s = s.slice(1, -1); shape = "rect"; }
  else if (s.startsWith("))") && s.endsWith("((")) { s = s.slice(2, -2); shape = "round"; }
  else if (s.startsWith(")") && s.endsWith("(")) { s = s.slice(1, -1); shape = "round"; }
  else if (/^root\s*\(/i.test(s)) {
    const m = s.match(/^root\s*\(+(.+?)\)+$/i);
    if (m) { s = m[1]; shape = "circle"; }
  }
  return { label: unquote(s.trim()), shape };
}

export function renderMindmap(rawLines, pal) {
  const items = [];
  for (let i = 1; i < rawLines.length; i++) {
    const raw = rawLines[i];
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith("%%") || trimmed.startsWith("::icon(")) continue;
    const indent = raw.search(/\S/);
    const { label, shape } = parseMindmapNodeLabel(trimmed);
    items.push({ indent, label, shape, children: [] });
  }
  if (items.length === 0) throw new Error("No nodes found in mindmap");

  const root = items[0];
  const stack = [root];
  for (let i = 1; i < items.length; i++) {
    const node = items[i];
    while (stack.length > 1 && stack[stack.length - 1].indent >= node.indent) stack.pop();
    stack[stack.length - 1].children.push(node);
    stack.push(node);
  }

  const sibGap = 22;
  const levelGap = 62;

  const assignMetrics = (node, depth, branchIdx) => {
    node.depth = depth;
    node.branchIdx = branchIdx;
    const fs = depth === 0 ? 14.5 : depth === 1 ? 13.5 : 12.5;
    node.fs = fs;
    node.lines = wrapLines(node.label, 200, fs);
    node.w = Math.max(78, Math.max(...node.lines.map((l) => measureTextWidth(l, fs, { bold: depth <= 1 }))) + 34);
    node.h = Math.max(38, node.lines.length * (fs * 1.42) + 18);
    if (node.children.length === 0) {
      node.subH = node.h;
    } else {
      let sum = 0;
      node.children.forEach((ch, idx) => {
        assignMetrics(ch, depth + 1, depth === 0 ? idx : branchIdx);
        sum += ch.subH;
      });
      node.subH = Math.max(node.h, sum + (node.children.length - 1) * sibGap);
    }
  };
  assignMetrics(root, 0, 0);

  let maxX = 0;
  let maxY = 0;
  const place = (node, x, topY) => {
    node.x = x;
    node.y = topY + (node.subH - node.h) / 2;
    maxX = Math.max(maxX, node.x + node.w);
    maxY = Math.max(maxY, node.y + node.h);
    let cy = topY;
    for (const ch of node.children) {
      place(ch, x + node.w + levelGap, cy);
      cy += ch.subH + sibGap;
    }
  };
  place(root, 32, 32);

  let edgesSvg = "";
  let nodesSvg = "";
  const draw = (node) => {
    const accent = node.depth === 0 ? pal.accent : pal.series[node.branchIdx % pal.series.length];
    const fill = node.depth === 0 ? accent : mixHex(pal.surface, accent, pal.dark ? 0.2 : 0.12);
    const textCol = node.depth === 0 ? "#ffffff" : pal.fg;
    const rx = node.shape === "rect" ? 6 : node.shape === "stadium" || node.shape === "circle" ? node.h / 2 : 10;
    nodesSvg += `<rect x="${fmtNum(node.x)}" y="${fmtNum(node.y + 2)}" width="${fmtNum(node.w)}" height="${fmtNum(node.h)}" rx="${fmtNum(rx)}" fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"/>`;
    nodesSvg += `<rect x="${fmtNum(node.x)}" y="${fmtNum(node.y)}" width="${fmtNum(node.w)}" height="${fmtNum(node.h)}" rx="${fmtNum(rx)}" fill="${escapeXml(fill)}" stroke="${escapeXml(accent)}" stroke-width="1.6"/>`;
    nodesSvg += renderMultilineText(node.lines, node.x + node.w / 2, node.y + node.h / 2, node.fs, textCol, { bold: node.depth <= 1 });

    for (const ch of node.children) {
      const chAccent = pal.series[ch.branchIdx % pal.series.length];
      const x1 = node.x + node.w;
      const y1 = node.y + node.h / 2;
      const x2 = ch.x;
      const y2 = ch.y + ch.h / 2;
      const mx = (x1 + x2) / 2;
      edgesSvg += `<path d="M ${fmtNum(x1)} ${fmtNum(y1)} C ${fmtNum(mx)} ${fmtNum(y1)}, ${fmtNum(mx)} ${fmtNum(y2)}, ${fmtNum(x2)} ${fmtNum(y2)}" fill="none" stroke="${escapeXml(chAccent)}" stroke-width="1.8" stroke-linecap="round"/>`;
      draw(ch);
    }
  };
  draw(root);

  const W = Math.ceil(maxX + 34);
  const H = Math.ceil(maxY + 34);
  return { width: W, height: H, svg: wrapSvg(W, H, edgesSvg + nodesSvg) };
}

// ============================================================================
// 9. GitGraph
// ============================================================================

export function renderGitGraph(lines, pal) {
  const branches = ["main"];
  const branchHead = new Map([["main", null]]);
  let curBranch = "main";
  const commits = [];

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const brM = line.match(/^branch\s+(\S+)/i);
    if (brM) {
      const name = unquote(brM[1]);
      if (!branches.includes(name)) {
        branches.push(name);
        branchHead.set(name, branchHead.get(curBranch));
      }
      curBranch = name;
      continue;
    }
    const coM = line.match(/^(?:checkout|switch)\s+(\S+)/i);
    if (coM) {
      const name = unquote(coM[1]);
      if (branches.includes(name)) curBranch = name;
      continue;
    }
    const mergeM = line.match(/^merge\s+(\S+)(.*)$/i);
    if (mergeM) {
      const fromBr = unquote(mergeM[1]);
      const tagM = mergeM[2].match(/tag:\s*"([^"]+)"/i);
      const idM = mergeM[2].match(/id:\s*"([^"]+)"/i);
      const parents = [branchHead.get(curBranch), branchHead.get(fromBr)].filter((p) => p !== null && p !== undefined);
      const c = { idx: commits.length, branch: curBranch, parents, id: idM ? idM[1] : `m${commits.length + 1}`, tag: tagM ? tagM[1] : "", isMerge: true };
      commits.push(c);
      branchHead.set(curBranch, c.idx);
      continue;
    }
    if (/^commit\b/i.test(line)) {
      const idM = line.match(/id:\s*"([^"]+)"/i);
      const tagM = line.match(/tag:\s*"([^"]+)"/i);
      const typeM = line.match(/type:\s*(NORMAL|REVERSE|HIGHLIGHT)/i);
      const parent = branchHead.get(curBranch);
      const c = {
        idx: commits.length,
        branch: curBranch,
        parents: parent !== null && parent !== undefined ? [parent] : [],
        id: idM ? idM[1] : `c${commits.length + 1}`,
        tag: tagM ? tagM[1] : "",
        kind: typeM ? typeM[1].toUpperCase() : "NORMAL",
      };
      commits.push(c);
      branchHead.set(curBranch, c.idx);
    }
  }

  if (commits.length === 0) throw new Error("No commits found in gitGraph");

  const labelW = Math.max(84, Math.max(...branches.map((b) => measureTextWidth(b, 12, { bold: true }))) + 30);
  const stepX = 80;
  const laneH = 56;
  const topPad = 36;
  const W = Math.ceil(labelW + commits.length * stepX + 44);
  const H = Math.ceil(topPad + branches.length * laneH + 34);

  const laneY = (br) => topPad + branches.indexOf(br) * laneH + laneH / 2;
  const commitX = (idx) => labelW + 32 + idx * stepX;

  let svg = "";
  branches.forEach((br, idx) => {
    const y = laneY(br);
    const col = pal.series[idx % pal.series.length];
    svg += `<rect x="14" y="${fmtNum(y - 13)}" width="${fmtNum(labelW - 20)}" height="26" rx="13" fill="${escapeXml(mixHex(pal.surface, col, 0.2))}" stroke="${escapeXml(col)}" stroke-width="1.3"/>`;
    svg += `<text x="${fmtNum(14 + (labelW - 20) / 2)}" y="${fmtNum(y + 4.5)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="12" font-weight="600">${escapeXml(br)}</text>`;
    svg += `<line x1="${fmtNum(labelW + 4)}" y1="${fmtNum(y)}" x2="${fmtNum(W - 20)}" y2="${fmtNum(y)}" stroke="${escapeXml(col)}" stroke-opacity="0.28" stroke-width="1.6" stroke-dasharray="4,4"/>`;
  });

  for (const c of commits) {
    const x2 = commitX(c.idx);
    const y2 = laneY(c.branch);
    const col = pal.series[branches.indexOf(c.branch) % pal.series.length];
    for (const pIdx of c.parents) {
      const p = commits[pIdx];
      if (!p) continue;
      const x1 = commitX(p.idx);
      const y1 = laneY(p.branch);
      const edgeCol = p.branch === c.branch ? col : pal.series[branches.indexOf(p.branch) % pal.series.length];
      if (Math.abs(y1 - y2) < 1) {
        svg += `<line x1="${fmtNum(x1)}" y1="${fmtNum(y1)}" x2="${fmtNum(x2)}" y2="${fmtNum(y2)}" stroke="${escapeXml(edgeCol)}" stroke-width="2.4"/>`;
      } else {
        const mx = (x1 + x2) / 2;
        svg += `<path d="M ${fmtNum(x1)} ${fmtNum(y1)} C ${fmtNum(mx)} ${fmtNum(y1)}, ${fmtNum(mx)} ${fmtNum(y2)}, ${fmtNum(x2)} ${fmtNum(y2)}" fill="none" stroke="${escapeXml(edgeCol)}" stroke-width="2.4"/>`;
      }
    }
  }

  for (const c of commits) {
    const x = commitX(c.idx);
    const y = laneY(c.branch);
    const col = pal.series[branches.indexOf(c.branch) % pal.series.length];
    if (c.kind === "HIGHLIGHT") {
      svg += `<rect x="${fmtNum(x - 8)}" y="${fmtNum(y - 8)}" width="16" height="16" rx="4" fill="${escapeXml(col)}" stroke="${escapeXml(pal.bg)}" stroke-width="2.2"/>`;
    } else if (c.isMerge) {
      svg += `<circle cx="${fmtNum(x)}" cy="${fmtNum(y)}" r="9" fill="${escapeXml(pal.bg)}" stroke="${escapeXml(col)}" stroke-width="2.6"/><circle cx="${fmtNum(x)}" cy="${fmtNum(y)}" r="4" fill="${escapeXml(col)}"/>`;
    } else {
      svg += `<circle cx="${fmtNum(x)}" cy="${fmtNum(y)}" r="8" fill="${escapeXml(col)}" stroke="${escapeXml(pal.bg)}" stroke-width="2.2"/>`;
    }
    svg += `<text x="${fmtNum(x)}" y="${fmtNum(y + 24)}" text-anchor="middle" fill="${escapeXml(pal.labelFg)}" font-family="${FONT_MONO}" font-size="11">${escapeXml(c.id)}</text>`;
    if (c.tag) {
      const tw = measureTextWidth(c.tag, 10.5, { bold: true }) + 14;
      svg += `<rect x="${fmtNum(x - tw / 2)}" y="${fmtNum(y - 30)}" width="${fmtNum(tw)}" height="18" rx="5" fill="${escapeXml(pal.noteFill)}" stroke="${escapeXml(pal.noteStroke)}" stroke-width="1.1"/>`;
      svg += `<text x="${fmtNum(x)}" y="${fmtNum(y - 17.5)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="10.5" font-weight="600">${escapeXml(c.tag)}</text>`;
    }
  }

  return { width: W, height: H, svg: wrapSvg(W, H, svg) };
}

// ============================================================================
// 10. Timeline
// ============================================================================

export function renderTimeline(lines, pal) {
  let title = "";
  const periods = [];
  let cur = null;

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const tM = line.match(/^title\s+(.+)$/i);
    if (tM) { title = tM[1].trim(); continue; }
    if (/^section\s+/i.test(line)) continue;
    if (line.startsWith(":") && cur) {
      cur.events.push(line.slice(1).trim());
      continue;
    }
    const parts = line.split(":").map((s) => s.trim()).filter(Boolean);
    if (parts.length >= 1) {
      cur = { label: parts[0], events: parts.slice(1) };
      periods.push(cur);
    }
  }
  if (periods.length === 0) throw new Error("No entries found in timeline");

  const colW = 176;
  const gap = 22;
  const pad = 28;
  const titleH = title ? 42 : 14;
  const evGap = 12;

  // Pre-measure wrapped events per period so cards never clip or collide
  const colHeights = periods.map((p) => {
    p.measured = p.events.map((ev) => {
      const evLines = wrapLines(ev, colW - 22, 12);
      const h = Math.max(38, evLines.length * 16.5 + 16);
      return { lines: evLines, h };
    });
    const sum = p.measured.reduce((acc, m) => acc + m.h, 0);
    return sum + Math.max(0, p.measured.length - 1) * evGap;
  });
  const maxColH = Math.max(40, ...colHeights);

  const W = Math.ceil(pad * 2 + periods.length * colW + (periods.length - 1) * gap);
  const axisY = titleH + 48;
  const H = Math.ceil(axisY + 20 + maxColH + 28);

  let svg = "";
  if (title) {
    svg += `<text x="${fmtNum(W / 2)}" y="28" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="15" font-weight="700">${escapeXml(title)}</text>`;
  }

  svg += `<line x1="${fmtNum(pad)}" y1="${fmtNum(axisY)}" x2="${fmtNum(W - pad)}" y2="${fmtNum(axisY)}" stroke="${escapeXml(pal.accent)}" stroke-width="2.2" stroke-linecap="round"/>`;

  periods.forEach((p, idx) => {
    const col = pal.series[idx % pal.series.length];
    const x = pad + idx * (colW + gap);
    const cx = x + colW / 2;
    svg += `<rect x="${fmtNum(x)}" y="${fmtNum(titleH)}" width="${fmtNum(colW)}" height="32" rx="8" fill="${escapeXml(mixHex(pal.surface, col, 0.22))}" stroke="${escapeXml(col)}" stroke-width="1.4"/>`;
    svg += `<text x="${fmtNum(cx)}" y="${fmtNum(titleH + 20.5)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="13" font-weight="700">${escapeXml(p.label)}</text>`;
    svg += `<circle cx="${fmtNum(cx)}" cy="${fmtNum(axisY)}" r="6" fill="${escapeXml(col)}" stroke="${escapeXml(pal.bg)}" stroke-width="2"/>`;
    let ey = axisY + 20;
    p.measured.forEach((ev) => {
      svg += `<rect x="${fmtNum(x)}" y="${fmtNum(ey + 2)}" width="${fmtNum(colW)}" height="${fmtNum(ev.h)}" rx="7" fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"/>`;
      svg += `<rect x="${fmtNum(x)}" y="${fmtNum(ey)}" width="${fmtNum(colW)}" height="${fmtNum(ev.h)}" rx="7" fill="${escapeXml(pal.surface)}" stroke="${escapeXml(pal.border)}" stroke-width="1.1"/>`;
      svg += renderMultilineText(ev.lines, cx, ey + ev.h / 2, 12, pal.fg, { lineHeight: 16.5 });
      ey += ev.h + evGap;
    });
  });

  return { width: W, height: H, svg: wrapSvg(W, H, svg) };
}

// ============================================================================
// 11. XY Chart (xychart-beta)
// ============================================================================

export function renderXyChart(lines, pal) {
  let title = "";
  let xLabels = [];
  let yTitle = "";
  let yMin = null;
  let yMax = null;
  const bars = [];
  const lineSeries = [];

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const tM = line.match(/^title\s+(.+)$/i);
    if (tM) { title = unquote(tM[1]); continue; }
    const xM = line.match(/^x-axis\s+(?:(?:"[^"]+")?\s*)?\[([^\]]+)\]/i);
    if (xM) { xLabels = xM[1].split(",").map((s) => unquote(s.trim())); continue; }
    const yM = line.match(/^y-axis\s+(?:"([^"]+)"\s*)?(?:(-?\d+(?:\.\d+)?)\s*-->\s*(-?\d+(?:\.\d+)?))?/i);
    if (yM) {
      if (yM[1]) yTitle = yM[1];
      if (yM[2] !== undefined) yMin = parseFloat(yM[2]);
      if (yM[3] !== undefined) yMax = parseFloat(yM[3]);
      continue;
    }
    const barM = line.match(/^bar\s+\[([^\]]+)\]/i);
    if (barM) { bars.push(barM[1].split(",").map((v) => parseFloat(v.trim())).filter(Number.isFinite)); continue; }
    const lnM = line.match(/^line\s+\[([^\]]+)\]/i);
    if (lnM) { lineSeries.push(lnM[1].split(",").map((v) => parseFloat(v.trim())).filter(Number.isFinite)); continue; }
  }

  const allVals = [...bars.flat(), ...lineSeries.flat()];
  if (allVals.length === 0) throw new Error("No data series found in xychart");
  const count = Math.max(xLabels.length, ...bars.map((b) => b.length), ...lineSeries.map((l) => l.length));
  if (xLabels.length === 0) xLabels = Array.from({ length: count }, (_, i) => String(i + 1));

  const lo = yMin !== null ? yMin : Math.min(0, ...allVals);
  const hi = yMax !== null ? yMax : Math.max(...allVals, lo + 1);
  const span = Math.max(1e-6, hi - lo);

  const W = Math.max(440, Math.min(760, 112 + count * 60));
  const H = 290;
  const padL = 64, padR = 30, padT = title ? 48 : 26, padB = 46;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  const yOf = (v) => padT + plotH - ((v - lo) / span) * plotH;
  const xOf = (i) => padL + ((i + 0.5) / count) * plotW;

  let svg = "";
  if (title) {
    svg += `<text x="${fmtNum(W / 2)}" y="28" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="14.5" font-weight="700">${escapeXml(title)}</text>`;
  }

  for (let k = 0; k <= 4; k++) {
    const val = lo + (span * k) / 4;
    const y = yOf(val);
    svg += `<line x1="${fmtNum(padL)}" y1="${fmtNum(y)}" x2="${fmtNum(W - padR)}" y2="${fmtNum(y)}" stroke="${escapeXml(pal.border)}" stroke-width="0.9"/>`;
    svg += `<text x="${fmtNum(padL - 10)}" y="${fmtNum(y + 4)}" text-anchor="end" fill="${escapeXml(pal.muted)}" font-family="${FONT_SANS}" font-size="11">${fmtNum(val)}</text>`;
  }
  if (yTitle) {
    svg += `<text x="16" y="${fmtNum(padT + plotH / 2)}" text-anchor="middle" fill="${escapeXml(pal.muted)}" font-family="${FONT_SANS}" font-size="11.5" transform="rotate(-90 16 ${fmtNum(padT + plotH / 2)})">${escapeXml(yTitle)}</text>`;
  }

  const slotW = plotW / count;
  bars.forEach((series, sIdx) => {
    const col = pal.series[sIdx % pal.series.length];
    const bw = Math.max(10, (slotW * 0.62) / Math.max(1, bars.length));
    series.forEach((v, i) => {
      const bx = xOf(i) - (bw * bars.length) / 2 + sIdx * bw;
      const by = yOf(v);
      const baseY = yOf(Math.max(0, lo));
      const bh = Math.max(1, Math.abs(baseY - by));
      svg += `<rect x="${fmtNum(bx)}" y="${fmtNum(Math.min(by, baseY))}" width="${fmtNum(bw - 3)}" height="${fmtNum(bh)}" rx="4" fill="${escapeXml(col)}" fill-opacity="0.88"/>`;
    });
  });

  lineSeries.forEach((series, sIdx) => {
    const col = pal.series[(bars.length + sIdx) % pal.series.length];
    const pts = series.map((v, i) => `${fmtNum(xOf(i))},${fmtNum(yOf(v))}`).join(" ");
    svg += `<polyline points="${pts}" fill="none" stroke="${escapeXml(col)}" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/>`;
    series.forEach((v, i) => {
      svg += `<circle cx="${fmtNum(xOf(i))}" cy="${fmtNum(yOf(v))}" r="4" fill="${escapeXml(col)}" stroke="${escapeXml(pal.bg)}" stroke-width="1.5"/>`;
    });
  });

  svg += `<line x1="${fmtNum(padL)}" y1="${fmtNum(padT + plotH)}" x2="${fmtNum(W - padR)}" y2="${fmtNum(padT + plotH)}" stroke="${escapeXml(pal.edgeStroke)}" stroke-width="1.3"/>`;
  svg += `<line x1="${fmtNum(padL)}" y1="${fmtNum(padT)}" x2="${fmtNum(padL)}" y2="${fmtNum(padT + plotH)}" stroke="${escapeXml(pal.edgeStroke)}" stroke-width="1.3"/>`;
  xLabels.forEach((lbl, i) => {
    svg += `<text x="${fmtNum(xOf(i))}" y="${fmtNum(padT + plotH + 20)}" text-anchor="middle" fill="${escapeXml(pal.muted)}" font-family="${FONT_SANS}" font-size="11.5">${escapeXml(lbl)}</text>`;
  });

  return { width: W, height: H, svg: wrapSvg(W, H, svg) };
}
