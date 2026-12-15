// Pure-JS Mermaid diagram parser, layout engine, and usvg-compatible SVG renderer.
import { escapeXml, svgToDataUrl, measureTextWidth, splitBrLines, wrapLines, mixHex, fmtNum } from "./svg_utils.js";
import {
  FONT_SANS,
  FONT_MONO,
  buildPalette,
  stripDirectivesAndComments,
  unquote,
  topRoundedRectPath,
  renderMultilineText,
  drawArrowhead,
  wrapSvg,
  layoutLayeredGraph,
  computeEdgePorts,
  drawLayeredEdge,
} from "./mermaid_layout.js";
import {
  renderPieChart,
  renderGanttChart,
  renderMindmap,
  renderGitGraph,
  renderTimeline,
  renderXyChart,
} from "./mermaid_charts.js";

const DIAGRAM_LABELS = {
  flowchart: "Flowchart",
  sequence: "Sequence",
  state: "State",
  class: "Class",
  er: "ER Diagram",
  pie: "Pie Chart",
  gantt: "Gantt",
  mindmap: "Mindmap",
  gitgraph: "Git Graph",
  timeline: "Timeline",
  xychart: "XY Chart",
};

// ============================================================================
// 1. Flowchart / Graph
// ============================================================================

const FLOW_SHAPES = [
  { open: "(((", close: ")))", shape: "double_circle" },
  { open: "([", close: "])", shape: "stadium" },
  { open: "[[", close: "]]", shape: "subroutine" },
  { open: "[(", close: ")]", shape: "cylinder" },
  { open: "((", close: "))", shape: "circle" },
  { open: "{{", close: "}}", shape: "hexagon" },
  { open: "[/", close: "/]", shape: "parallelogram" },
  { open: "[\\", close: "\\]", shape: "parallelogram_alt" },
  { open: "[/", close: "\\]", shape: "trapezoid" },
  { open: "[\\", close: "/]", shape: "trapezoid_alt" },
  { open: "[", close: "]", shape: "rect" },
  { open: "(", close: ")", shape: "round" },
  { open: "{", close: "}", shape: "diamond" },
  { open: ">", close: "]", shape: "asymmetric" },
];

function parseFlowNodeToken(rawToken) {
  let token = String(rawToken ?? "").trim();
  if (!token) return null;
  let className = null;
  const clsIdx = token.indexOf(":::");
  if (clsIdx > 0) {
    className = token.slice(clsIdx + 3).trim();
    token = token.slice(0, clsIdx).trim();
  }
  const idMatch = token.match(/^([A-Za-z0-9_\-\u4e00-\u9fff.]+)/);
  if (!idMatch) return null;
  const id = idMatch[1];
  const rest = token.slice(id.length).trim();
  if (!rest) return { id, label: null, shape: null, className };

  for (const spec of FLOW_SHAPES) {
    if (rest.startsWith(spec.open) && rest.endsWith(spec.close) && rest.length >= spec.open.length + spec.close.length) {
      const inner = rest.slice(spec.open.length, rest.length - spec.close.length).trim();
      return { id, label: unquote(inner), shape: spec.shape, className };
    }
  }
  return { id, label: unquote(rest), shape: "rect", className };
}

function splitFlowChain(line) {
  const parts = [];
  let i = 0;
  let buf = "";
  let depthParen = 0;
  let depthBracket = 0;
  let depthBrace = 0;
  let inQuote = false;

  while (i < line.length) {
    const ch = line[i];
    if (ch === '"') {
      inQuote = !inQuote;
      buf += ch;
      i++;
      continue;
    }
    if (!inQuote) {
      if (ch === "(") depthParen++;
      else if (ch === ")" && depthParen > 0) depthParen--;
      else if (ch === "[") depthBracket++;
      else if (ch === "]" && depthBracket > 0) depthBracket--;
      else if (ch === "{") depthBrace++;
      else if (ch === "}" && depthBrace > 0) depthBrace--;

      if (depthParen === 0 && depthBracket === 0 && depthBrace === 0) {
        const slice = line.slice(i);
        const inlineLbl =
          slice.match(/^--\s+(.+?)\s+(--+>|---|--+[ox])/) ||
          slice.match(/^-\.\s+(.+?)\s+(\.-+>|-\.-)/) ||
          slice.match(/^==\s+(.+?)\s+(==+>|===)/);
        if (inlineLbl && buf.trim()) {
          parts.push({ kind: "nodes", text: buf.trim() });
          buf = "";
          parts.push({ kind: "edge", raw: inlineLbl[2], label: unquote(inlineLbl[1]) });
          i += inlineLbl[0].length;
          continue;
        }
        const arrowM = slice.match(/^([<ox]?)(-\.+->|-\.+-|==+>|===+|--+[>ox]|---+)(?:\|([^|]*)\|)?/);
        if (arrowM && buf.trim()) {
          parts.push({ kind: "nodes", text: buf.trim() });
          buf = "";
          parts.push({
            kind: "edge",
            raw: arrowM[1] + arrowM[2],
            label: arrowM[3] !== undefined ? unquote(arrowM[3]) : "",
          });
          i += arrowM[0].length;
          continue;
        }
      }
    }
    buf += ch;
    i++;
  }
  if (buf.trim()) parts.push({ kind: "nodes", text: buf.trim() });
  return parts;
}

function classifyFlowEdge(raw) {
  const s = String(raw ?? "");
  const style = s.includes("=") ? "thick" : s.includes(".") ? "dotted" : "solid";
  const startMarker = s.startsWith("<") ? "arrow" : s.startsWith("o") ? "circle" : s.startsWith("x") ? "cross" : "none";
  const endMarker = s.endsWith(">") ? "arrow" : s.endsWith("o") ? "circle" : s.endsWith("x") ? "cross" : "none";
  return { style, startMarker, endMarker };
}

function parseStyleProps(propStr) {
  const out = {};
  for (const part of String(propStr ?? "").split(",")) {
    const idx = part.indexOf(":");
    if (idx > 0) {
      out[part.slice(0, idx).trim().toLowerCase()] = part.slice(idx + 1).trim();
    }
  }
  return out;
}

function renderFlowNodeShape(node, pos, pal) {
  const fill = node.style?.fill || pal.nodeFill;
  const stroke = node.style?.stroke || pal.nodeStroke;
  const textColor = node.style?.color || pal.fg;
  const sw = node.style?.["stroke-width"] ? parseFloat(node.style["stroke-width"]) || 1.6 : 1.6;
  const dash = node.style?.["stroke-dasharray"] ? ` stroke-dasharray="${escapeXml(node.style["stroke-dasharray"])}"` : "";
  const { x, y, w, h, cx, cy } = pos;
  const attrs = `fill="${escapeXml(fill)}" stroke="${escapeXml(stroke)}" stroke-width="${fmtNum(sw)}"${dash}`;
  const shAttr = `fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"`;
  let shapeSvg = "";

  switch (node.shape) {
    case "round":
      shapeSvg =
        `<rect x="${fmtNum(x)}" y="${fmtNum(y + 2)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="12" ${shAttr}/>` +
        `<rect x="${fmtNum(x)}" y="${fmtNum(y)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="12" ${attrs}/>`;
      break;
    case "stadium":
      shapeSvg =
        `<rect x="${fmtNum(x)}" y="${fmtNum(y + 2)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="${fmtNum(h / 2)}" ${shAttr}/>` +
        `<rect x="${fmtNum(x)}" y="${fmtNum(y)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="${fmtNum(h / 2)}" ${attrs}/>`;
      break;
    case "subroutine":
      shapeSvg =
        `<rect x="${fmtNum(x)}" y="${fmtNum(y + 2)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="5" ${shAttr}/>` +
        `<rect x="${fmtNum(x)}" y="${fmtNum(y)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="5" ${attrs}/>` +
        `<line x1="${fmtNum(x + 10)}" y1="${fmtNum(y)}" x2="${fmtNum(x + 10)}" y2="${fmtNum(y + h)}" stroke="${escapeXml(stroke)}" stroke-width="${fmtNum(sw)}"/>` +
        `<line x1="${fmtNum(x + w - 10)}" y1="${fmtNum(y)}" x2="${fmtNum(x + w - 10)}" y2="${fmtNum(y + h)}" stroke="${escapeXml(stroke)}" stroke-width="${fmtNum(sw)}"/>`;
      break;
    case "cylinder": {
      const ry = Math.min(9, h * 0.18);
      const topY = y + ry;
      const botY = y + h - ry;
      shapeSvg =
        `<path d="M ${fmtNum(x)} ${fmtNum(topY + 2)} L ${fmtNum(x)} ${fmtNum(botY + 2)} A ${fmtNum(w / 2)} ${fmtNum(ry)} 0 0 0 ${fmtNum(x + w)} ${fmtNum(botY + 2)} L ${fmtNum(x + w)} ${fmtNum(topY + 2)} Z" ${shAttr}/>` +
        `<path d="M ${fmtNum(x)} ${fmtNum(topY)} L ${fmtNum(x)} ${fmtNum(botY)} A ${fmtNum(w / 2)} ${fmtNum(ry)} 0 0 0 ${fmtNum(x + w)} ${fmtNum(botY)} L ${fmtNum(x + w)} ${fmtNum(topY)} Z" ${attrs}/>` +
        `<ellipse cx="${fmtNum(cx)}" cy="${fmtNum(topY)}" rx="${fmtNum(w / 2)}" ry="${fmtNum(ry)}" ${attrs}/>`;
      break;
    }
    case "circle": {
      const r = Math.max(w, h) / 2;
      shapeSvg =
        `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy + 2)}" r="${fmtNum(r)}" ${shAttr}/>` +
        `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy)}" r="${fmtNum(r)}" ${attrs}/>`;
      break;
    }
    case "double_circle": {
      const r = Math.max(w, h) / 2;
      shapeSvg =
        `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy + 2)}" r="${fmtNum(r)}" ${shAttr}/>` +
        `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy)}" r="${fmtNum(r)}" ${attrs}/>` +
        `<circle cx="${fmtNum(cx)}" cy="${fmtNum(cy)}" r="${fmtNum(Math.max(4, r - 5))}" fill="none" stroke="${escapeXml(stroke)}" stroke-width="${fmtNum(sw)}"/>`;
      break;
    }
    case "diamond": {
      const shPts = `${fmtNum(cx)},${fmtNum(y + 2)} ${fmtNum(x + w)},${fmtNum(cy + 2)} ${fmtNum(cx)},${fmtNum(y + h + 2)} ${fmtNum(x)},${fmtNum(cy + 2)}`;
      const pts = `${fmtNum(cx)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(cy)} ${fmtNum(cx)},${fmtNum(y + h)} ${fmtNum(x)},${fmtNum(cy)}`;
      shapeSvg = `<polygon points="${shPts}" ${shAttr}/><polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    case "hexagon": {
      const dx = Math.min(18, w * 0.18);
      const pts = `${fmtNum(x + dx)},${fmtNum(y)} ${fmtNum(x + w - dx)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(cy)} ${fmtNum(x + w - dx)},${fmtNum(y + h)} ${fmtNum(x + dx)},${fmtNum(y + h)} ${fmtNum(x)},${fmtNum(cy)}`;
      shapeSvg = `<polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    case "parallelogram": {
      const dx = 14;
      const pts = `${fmtNum(x + dx)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(y)} ${fmtNum(x + w - dx)},${fmtNum(y + h)} ${fmtNum(x)},${fmtNum(y + h)}`;
      shapeSvg = `<polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    case "parallelogram_alt": {
      const dx = 14;
      const pts = `${fmtNum(x)},${fmtNum(y)} ${fmtNum(x + w - dx)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(y + h)} ${fmtNum(x + dx)},${fmtNum(y + h)}`;
      shapeSvg = `<polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    case "trapezoid": {
      const dx = 14;
      const pts = `${fmtNum(x + dx)},${fmtNum(y)} ${fmtNum(x + w - dx)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(y + h)} ${fmtNum(x)},${fmtNum(y + h)}`;
      shapeSvg = `<polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    case "trapezoid_alt": {
      const dx = 14;
      const pts = `${fmtNum(x)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(y)} ${fmtNum(x + w - dx)},${fmtNum(y + h)} ${fmtNum(x + dx)},${fmtNum(y + h)}`;
      shapeSvg = `<polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    case "asymmetric": {
      const notch = 12;
      const pts = `${fmtNum(x)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(y)} ${fmtNum(x + w)},${fmtNum(y + h)} ${fmtNum(x)},${fmtNum(y + h)} ${fmtNum(x + notch)},${fmtNum(cy)}`;
      shapeSvg = `<polygon points="${pts}" ${attrs} stroke-linejoin="round"/>`;
      break;
    }
    default:
      shapeSvg =
        `<rect x="${fmtNum(x)}" y="${fmtNum(y + 2)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="8" ${shAttr}/>` +
        `<rect x="${fmtNum(x)}" y="${fmtNum(y)}" width="${fmtNum(w)}" height="${fmtNum(h)}" rx="8" ${attrs}/>`;
      break;
  }

  return shapeSvg + renderMultilineText(node.lines, cx, cy, 13.5, textColor, { lineHeight: 19 });
}

function renderFlowchart(lines, pal) {
  const header = lines[0];
  const dirMatch = header.match(/^(?:flowchart|graph)\s+(TD|TB|BT|LR|RL)/i);
  const direction = dirMatch ? dirMatch[1].toUpperCase() : "TD";

  const nodes = new Map();
  const edges = [];
  const subgraphs = [];
  const subStack = [];
  const classDefs = new Map();
  const nodeClasses = new Map();
  const nodeStyles = new Map();

  const ensureNode = (spec) => {
    if (!spec?.id) return null;
    let existing = nodes.get(spec.id);
    if (!existing) {
      existing = { id: spec.id, label: spec.label ?? spec.id, shape: spec.shape || "rect" };
      nodes.set(spec.id, existing);
    } else {
      if (spec.label !== null && spec.label !== undefined) existing.label = spec.label;
      if (spec.shape) existing.shape = spec.shape;
    }
    if (spec.className) nodeClasses.set(spec.id, spec.className);
    if (subStack.length > 0) {
      for (const sg of subStack) sg.nodes.add(spec.id);
    }
    return existing;
  };

  const stmts = [];
  for (let i = 1; i < lines.length; i++) {
    for (const part of lines[i].split(";")) {
      const t = part.trim();
      if (t) stmts.push(t);
    }
  }

  for (const stmt of stmts) {
    if (/^subgraph\b/i.test(stmt)) {
      const rest = stmt.slice(8).trim();
      const mBracket = rest.match(/^([A-Za-z0-9_\-\u4e00-\u9fff]+)\s*\[(.+)\]$/);
      const id = mBracket ? mBracket[1] : rest || `sg_${subgraphs.length}`;
      const title = unquote(mBracket ? mBracket[2] : rest || "");
      const sg = { id, title, nodes: new Set(), depth: subStack.length };
      subgraphs.push(sg);
      subStack.push(sg);
      continue;
    }
    if (/^end$/i.test(stmt)) {
      subStack.pop();
      continue;
    }
    if (/^direction\s+(TD|TB|BT|LR|RL)/i.test(stmt)) continue;
    if (/^classDef\s+/i.test(stmt)) {
      const m = stmt.match(/^classDef\s+(\S+)\s+(.+)$/i);
      if (m) classDefs.set(m[1], parseStyleProps(m[2]));
      continue;
    }
    if (/^class\s+/i.test(stmt)) {
      const m = stmt.match(/^class\s+(.+?)\s+(\S+)$/i);
      if (m) {
        for (const id of m[1].split(",").map((s) => s.trim()).filter(Boolean)) {
          nodeClasses.set(id, m[2]);
        }
      }
      continue;
    }
    if (/^style\s+/i.test(stmt)) {
      const m = stmt.match(/^style\s+(\S+)\s+(.+)$/i);
      if (m) nodeStyles.set(m[1], parseStyleProps(m[2]));
      continue;
    }
    if (/^(?:linkStyle|click)\s+/i.test(stmt)) continue;

    const chain = splitFlowChain(stmt);
    if (chain.length === 1 && chain[0].kind === "nodes") {
      for (const rawNode of chain[0].text.split("&")) {
        ensureNode(parseFlowNodeToken(rawNode));
      }
      continue;
    }
    for (let k = 0; k + 2 < chain.length; k += 2) {
      const leftGroup = chain[k];
      const edgePart = chain[k + 1];
      const rightGroup = chain[k + 2];
      if (leftGroup.kind !== "nodes" || edgePart.kind !== "edge" || rightGroup.kind !== "nodes") continue;
      const fromNodes = leftGroup.text.split("&").map((s) => ensureNode(parseFlowNodeToken(s))).filter(Boolean);
      const toNodes = rightGroup.text.split("&").map((s) => ensureNode(parseFlowNodeToken(s))).filter(Boolean);
      const edgeMeta = classifyFlowEdge(edgePart.raw);
      for (const f of fromNodes) {
        for (const t of toNodes) {
          edges.push({ from: f.id, to: t.id, label: edgePart.label, ...edgeMeta });
        }
      }
    }
  }

  if (nodes.size === 0) {
    throw new Error("No nodes found in flowchart");
  }

  // Generous node sizing for clear, breathable typography
  for (const node of nodes.values()) {
    const cls = nodeClasses.get(node.id);
    node.style = { ...(cls ? classDefs.get(cls) : null), ...(nodeStyles.get(node.id) || null) };
    node.lines = wrapLines(node.label || node.id, 220, 13.5);
    const textW = Math.max(...node.lines.map((l) => measureTextWidth(l, 13.5)), 28);
    const textH = node.lines.length * 19;
    if (node.shape === "diamond") {
      node.w = Math.max(96, textW * 1.56 + 38);
      node.h = Math.max(66, textH * 1.72 + 28);
    } else if (node.shape === "circle" || node.shape === "double_circle") {
      const d = Math.max(58, Math.hypot(textW, textH) + 28);
      node.w = d;
      node.h = d;
    } else if (
      node.shape === "hexagon" ||
      node.shape === "parallelogram" ||
      node.shape === "parallelogram_alt" ||
      node.shape === "trapezoid" ||
      node.shape === "trapezoid_alt"
    ) {
      node.w = Math.max(96, textW + 52);
      node.h = Math.max(46, textH + 24);
    } else if (node.shape === "cylinder") {
      node.w = Math.max(90, textW + 38);
      node.h = Math.max(54, textH + 32);
    } else {
      node.w = Math.max(84, textW + 38);
      node.h = Math.max(44, textH + 22);
    }
  }

  const pad = subgraphs.length > 0 ? 44 : 36;
  const layout = layoutLayeredGraph(nodes, edges, { direction, pad, groups: subgraphs });
  const ports = computeEdgePorts(edges, layout);

  // Detect parallel edges between same node pair
  const pairCount = new Map();
  for (const e of edges) {
    const key = e.from < e.to ? `${e.from}|${e.to}` : `${e.to}|${e.from}`;
    pairCount.set(key, (pairCount.get(key) ?? 0) + 1);
  }
  const pairSeen = new Map();
  for (const e of edges) {
    const key = e.from < e.to ? `${e.from}|${e.to}` : `${e.to}|${e.from}`;
    const total = pairCount.get(key) ?? 1;
    const idx = pairSeen.get(key) ?? 0;
    pairSeen.set(key, idx + 1);
    e.parallelOffset = total > 1 ? idx - (total - 1) / 2 : 0;
  }

  const bounds = { minX: 0, minY: 0, maxX: layout.width, maxY: layout.height };

  // Subgraph boxes with generous padding & crisp header labels
  let sgSvg = "";
  for (const sg of subgraphs) {
    const memberPos = [...sg.nodes].map((id) => layout.positions.get(id)).filter(Boolean);
    if (!memberPos.length) continue;
    const padX = 24 + sg.depth * 8;
    const padTop = sg.title ? 40 : 22;
    const padBot = 20 + sg.depth * 8;
    const x1 = Math.min(...memberPos.map((p) => p.x)) - padX;
    const y1 = Math.min(...memberPos.map((p) => p.y)) - padTop;
    const x2 = Math.max(...memberPos.map((p) => p.x + p.w)) + padX;
    const y2 = Math.max(...memberPos.map((p) => p.y + p.h)) + padBot;
    bounds.minX = Math.min(bounds.minX, x1 - 16);
    bounds.minY = Math.min(bounds.minY, y1 - 16);
    bounds.maxX = Math.max(bounds.maxX, x2 + 16);
    bounds.maxY = Math.max(bounds.maxY, y2 + 16);
    sgSvg += `<rect x="${fmtNum(x1)}" y="${fmtNum(y1)}" width="${fmtNum(x2 - x1)}" height="${fmtNum(y2 - y1)}" rx="10" fill="${escapeXml(pal.subFill)}" stroke="${escapeXml(pal.subStroke)}" stroke-width="1.3" stroke-dasharray="6,4"/>`;
    if (sg.title) {
      sgSvg += `<text x="${fmtNum(x1 + 14)}" y="${fmtNum(y1 + 22)}" fill="${escapeXml(pal.labelFg)}" font-family="${FONT_SANS}" font-size="12" font-weight="600">${escapeXml(sg.title)}</text>`;
    }
  }

  let edgeSvg = "";
  let backIdx = 0;
  edges.forEach((e, idx) => {
    const fp = layout.positions.get(e.from);
    const tp = layout.positions.get(e.to);
    if (!fp || !tp) return;
    const isBack = layout.backEdges.has(idx);
    if (isBack) e.parallelIdx = backIdx++;
    edgeSvg += drawLayeredEdge(e, fp, tp, isBack, layout.horizontal, pal, {
      layout,
      bounds,
      outShift: ports.outOffset.get(idx) || 0,
      inShift: ports.inOffset.get(idx) || 0,
    });
  });

  let nodeSvg = "";
  for (const [id, node] of nodes) {
    const pos = layout.positions.get(id);
    if (pos) nodeSvg += renderFlowNodeShape(node, pos, pal);
  }

  const W = Math.max(140, Math.ceil(bounds.maxX - bounds.minX));
  const H = Math.max(80, Math.ceil(bounds.maxY - bounds.minY));
  const tx = bounds.minX < 0 ? -bounds.minX : 0;
  const ty = bounds.minY < 0 ? -bounds.minY : 0;
  const body = tx || ty ? `<g transform="translate(${fmtNum(tx)},${fmtNum(ty)})">${sgSvg}${edgeSvg}${nodeSvg}</g>` : sgSvg + edgeSvg + nodeSvg;
  return { width: W, height: H, svg: wrapSvg(W, H, body) };
}

// ============================================================================
// 2. Sequence Diagram
// ============================================================================

function renderSequenceDiagram(lines, pal) {
  const participants = [];
  const pMap = new Map();
  let autonumber = false;

  const ensureParticipant = (id, label = null, kind = "participant") => {
    const cleanId = String(id ?? "").trim();
    if (!cleanId) return null;
    if (!pMap.has(cleanId)) {
      const p = { id: cleanId, label: label ? unquote(label) : cleanId, kind };
      pMap.set(cleanId, p);
      participants.push(p);
    } else if (label) {
      pMap.get(cleanId).label = unquote(label);
      if (kind === "actor") pMap.get(cleanId).kind = "actor";
    }
    return pMap.get(cleanId);
  };

  const events = [];
  const blockStack = [];
  let msgSeq = 0;

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (/^autonumber$/i.test(line)) {
      autonumber = true;
      continue;
    }
    const pMatch = line.match(/^(participant|actor)\s+(.+?)(?:\s+as\s+(.+))?$/i);
    if (pMatch) {
      ensureParticipant(pMatch[2].trim(), pMatch[3]?.trim() || null, pMatch[1].toLowerCase());
      continue;
    }
    const actMatch = line.match(/^(activate|deactivate)\s+(.+)$/i);
    if (actMatch) {
      const p = ensureParticipant(actMatch[2].trim());
      if (p) events.push({ type: actMatch[1].toLowerCase(), target: p.id });
      continue;
    }
    const noteMatch = line.match(/^Note\s+(left of|right of|over)\s+([^:]+):(.*)$/i);
    if (noteMatch) {
      const where = noteMatch[1].toLowerCase();
      const targets = noteMatch[2].split(",").map((s) => ensureParticipant(s.trim())?.id).filter(Boolean);
      if (targets.length) {
        events.push({ type: "note", where, targets, text: noteMatch[3].trim() });
      }
      continue;
    }
    const blkStart = line.match(/^(loop|alt|opt|par|critical|break|rect)\b(.*)$/i);
    if (blkStart) {
      const blk = {
        type: "block",
        kind: blkStart[1].toLowerCase(),
        label: blkStart[2].trim(),
        startIdx: events.length,
        dividers: [],
      };
      blockStack.push(blk);
      events.push({ type: "block_open", block: blk });
      continue;
    }
    const blkDiv = line.match(/^(else|and|option)\b(.*)$/i);
    if (blkDiv && blockStack.length > 0) {
      const top = blockStack[blockStack.length - 1];
      const divEvt = { type: "block_div", block: top, kind: blkDiv[1].toLowerCase(), label: blkDiv[2].trim() };
      top.dividers.push(divEvt);
      events.push(divEvt);
      continue;
    }
    if (/^end$/i.test(line) && blockStack.length > 0) {
      const closed = blockStack.pop();
      events.push({ type: "block_close", block: closed });
      continue;
    }

    const msgMatch = line.match(/^(.+?)(<<?-->>|<<?->>|-->>|->>|-->|->|--x|-x|--\)|-\))([+-]?)(.+?):(.*)$/);
    if (msgMatch) {
      const from = ensureParticipant(msgMatch[1].trim());
      const arrow = msgMatch[2];
      const actMod = msgMatch[3];
      const to = ensureParticipant(msgMatch[4].trim());
      const text = msgMatch[5].trim();
      if (from && to) {
        msgSeq++;
        events.push({
          type: "msg",
          from: from.id,
          to: to.id,
          arrow,
          text: autonumber ? `${msgSeq}. ${text}` : text,
          activate: actMod === "+" ? to.id : null,
          deactivate: actMod === "-" ? from.id : null,
        });
      }
    }
  }

  if (participants.length === 0) {
    throw new Error("No participants found in sequence diagram");
  }

  const padX = 36;
  const topY = 24;
  const headerH = 44;
  const minGap = 160;
  const idxOf = new Map(participants.map((p, i) => [p.id, i]));

  const pWidths = participants.map((p) => {
    const ls = splitBrLines(p.label);
    return Math.max(96, Math.max(...ls.map((l) => measureTextWidth(l, 13.5, { bold: true }))) + 34);
  });

  // Base adjacent gaps from participant boxes
  const gaps = [];
  for (let i = 1; i < participants.length; i++) {
    const need = (pWidths[i - 1] + pWidths[i]) / 2 + 56;
    gaps.push(Math.max(minGap, need));
  }

  // Expand participant gaps dynamically so long message labels never collide with lifelines
  for (const ev of events) {
    if (ev.type !== "msg" || ev.from === ev.to) continue;
    const i1 = idxOf.get(ev.from);
    const i2 = idxOf.get(ev.to);
    if (i1 === undefined || i2 === undefined) continue;
    const lo = Math.min(i1, i2);
    const hi = Math.max(i1, i2);
    const msgLines = splitBrLines(ev.text);
    const maxLineW = Math.max(...msgLines.map((l) => measureTextWidth(l, 12)), 0);
    const required = Math.min(maxLineW + 64, 380);
    let currentSpan = 0;
    for (let k = lo; k < hi; k++) currentSpan += gaps[k];
    if (required > currentSpan) {
      const extraPerSlot = (required - currentSpan) / (hi - lo);
      for (let k = lo; k < hi; k++) gaps[k] += extraPerSlot;
    }
  }

  const pX = [];
  let cursorX = padX + pWidths[0] / 2;
  for (let i = 0; i < participants.length; i++) {
    if (i > 0) cursorX += gaps[i - 1];
    pX.push(cursorX);
  }

  // Walk events to assign y coordinates with breathable vertical rhythm
  let y = topY + headerH + 34;
  const activeStacks = new Map(participants.map((p) => [p.id, []]));
  const activations = [];
  const blockRects = [];
  const openBlocks = [];
  const placedEvents = [];

  for (const ev of events) {
    if (ev.type === "activate") {
      activeStacks.get(ev.target)?.push(y - 8);
    } else if (ev.type === "deactivate") {
      const st = activeStacks.get(ev.target);
      if (st?.length) activations.push({ id: ev.target, y1: st.pop(), y2: y + 4 });
    } else if (ev.type === "block_open") {
      ev.block.y1 = y - 8;
      ev.block.depth = openBlocks.length;
      openBlocks.push(ev.block);
      y += 34;
    } else if (ev.type === "block_div") {
      ev.y = y;
      y += 32;
    } else if (ev.type === "block_close") {
      ev.block.y2 = y + 8;
      blockRects.push(ev.block);
      const i = openBlocks.indexOf(ev.block);
      if (i >= 0) openBlocks.splice(i, 1);
      y += 24;
    } else if (ev.type === "note") {
      const noteLines = wrapLines(ev.text, 190, 12);
      const nh = Math.max(34, noteLines.length * 17 + 16);
      const nw = Math.max(88, Math.max(...noteLines.map((l) => measureTextWidth(l, 12))) + 24);
      placedEvents.push({ ...ev, y, nw, nh, noteLines });
      y += nh + 22;
    } else if (ev.type === "msg") {
      const msgLines = splitBrLines(ev.text);
      const selfLoop = ev.from === ev.to;
      const stepH = selfLoop ? Math.max(58, msgLines.length * 17 + 40) : Math.max(48, msgLines.length * 17 + 28);
      const msgY = y + msgLines.length * 16 + 6;
      placedEvents.push({ ...ev, y: msgY, msgLines, selfLoop });
      if (ev.activate) activeStacks.get(ev.activate)?.push(msgY);
      if (ev.deactivate) {
        const st = activeStacks.get(ev.deactivate);
        if (st?.length) activations.push({ id: ev.deactivate, y1: st.pop(), y2: msgY });
      }
      y += stepH;
    }
  }
  for (const [id, st] of activeStacks) {
    while (st.length) activations.push({ id, y1: st.pop(), y2: y });
  }
  while (openBlocks.length) {
    const b = openBlocks.pop();
    b.y2 = y + 8;
    blockRects.push(b);
  }

  const bottomBoxY = y + 18;
  const totalH = bottomBoxY + headerH + 26;
  let rightBound = pX[pX.length - 1] + pWidths[pWidths.length - 1] / 2 + padX;
  let leftBound = 0;

  for (const ev of placedEvents) {
    if (ev.type === "note") {
      const x0 = pX[idxOf.get(ev.targets[0])];
      if (ev.where === "left of") leftBound = Math.min(leftBound, x0 - ev.nw - 28);
      if (ev.where === "right of") rightBound = Math.max(rightBound, x0 + ev.nw + 28);
    } else if (ev.type === "msg" && ev.selfLoop) {
      const x0 = pX[idxOf.get(ev.from)];
      const tw = Math.max(...ev.msgLines.map((l) => measureTextWidth(l, 12)));
      rightBound = Math.max(rightBound, x0 + 62 + tw + 24);
    }
  }

  const shiftX = leftBound < 0 ? -leftBound + 16 : 0;
  const totalW = Math.ceil(rightBound + shiftX);

  const drawParticipantBox = (p, cx, boxY, w) => {
    const linesArr = splitBrLines(p.label);
    if (p.kind === "actor") {
      const headY = boxY + 10;
      return (
        `<circle cx="${fmtNum(cx)}" cy="${fmtNum(headY)}" r="6.5" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>` +
        `<line x1="${fmtNum(cx)}" y1="${fmtNum(headY + 6.5)}" x2="${fmtNum(cx)}" y2="${fmtNum(headY + 20)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>` +
        `<line x1="${fmtNum(cx - 10)}" y1="${fmtNum(headY + 12)}" x2="${fmtNum(cx + 10)}" y2="${fmtNum(headY + 12)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>` +
        `<line x1="${fmtNum(cx)}" y1="${fmtNum(headY + 20)}" x2="${fmtNum(cx - 8)}" y2="${fmtNum(headY + 29)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>` +
        `<line x1="${fmtNum(cx)}" y1="${fmtNum(headY + 20)}" x2="${fmtNum(cx + 8)}" y2="${fmtNum(headY + 29)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>` +
        renderMultilineText(linesArr, cx, boxY + headerH + 6, 12.5, pal.fg, { bold: true })
      );
    }
    return (
      `<rect x="${fmtNum(cx - w / 2)}" y="${fmtNum(boxY + 2)}" width="${fmtNum(w)}" height="${fmtNum(headerH)}" rx="8" fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"/>` +
      `<rect x="${fmtNum(cx - w / 2)}" y="${fmtNum(boxY)}" width="${fmtNum(w)}" height="${fmtNum(headerH)}" rx="8" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>` +
      renderMultilineText(linesArr, cx, boxY + headerH / 2, 13.5, pal.fg, { bold: true })
    );
  };

  let svgParts = "";

  // Combined fragment blocks
  for (const blk of blockRects) {
    const bx1 = 20 + blk.depth * 10;
    const bx2 = totalW - 20 - blk.depth * 10;
    const fill = blk.kind === "rect" ? mixHex(pal.bg, pal.accent, 0.1) : pal.subFill;
    svgParts += `<rect x="${fmtNum(bx1)}" y="${fmtNum(blk.y1)}" width="${fmtNum(bx2 - bx1)}" height="${fmtNum(blk.y2 - blk.y1)}" rx="7" fill="${escapeXml(fill)}" fill-opacity="0.6" stroke="${escapeXml(pal.subStroke)}" stroke-width="1.3"/>`;
    if (blk.kind !== "rect") {
      const tagW = Math.max(52, measureTextWidth(blk.kind, 11, { bold: true }) + 20);
      svgParts += `<path d="M ${fmtNum(bx1)} ${fmtNum(blk.y1)} L ${fmtNum(bx1 + tagW)} ${fmtNum(blk.y1)} L ${fmtNum(bx1 + tagW)} ${fmtNum(blk.y1 + 16)} L ${fmtNum(bx1 + tagW - 8)} ${fmtNum(blk.y1 + 23)} L ${fmtNum(bx1)} ${fmtNum(blk.y1 + 23)} Z" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.subStroke)}" stroke-width="1.1"/>`;
      svgParts += `<text x="${fmtNum(bx1 + 9)}" y="${fmtNum(blk.y1 + 15.5)}" fill="${escapeXml(pal.accent)}" font-family="${FONT_SANS}" font-size="11" font-weight="700">${escapeXml(blk.kind)}</text>`;
      if (blk.label) {
        svgParts += `<text x="${fmtNum(bx1 + tagW + 10)}" y="${fmtNum(blk.y1 + 15.5)}" fill="${escapeXml(pal.labelFg)}" font-family="${FONT_SANS}" font-size="11.5">[${escapeXml(blk.label)}]</text>`;
      }
    }
    for (const d of blk.dividers) {
      svgParts += `<line x1="${fmtNum(bx1)}" y1="${fmtNum(d.y)}" x2="${fmtNum(bx2)}" y2="${fmtNum(d.y)}" stroke="${escapeXml(pal.subStroke)}" stroke-width="1.1" stroke-dasharray="5,4"/>`;
      if (d.label || d.kind) {
        const lbl = d.label ? `${d.kind} [${d.label}]` : d.kind;
        svgParts += `<text x="${fmtNum(bx1 + 12)}" y="${fmtNum(d.y + 17)}" fill="${escapeXml(pal.labelFg)}" font-family="${FONT_SANS}" font-size="11" font-weight="600">${escapeXml(lbl)}</text>`;
      }
    }
  }

  // Lifelines
  for (let i = 0; i < participants.length; i++) {
    const cx = pX[i] + shiftX;
    svgParts += `<line x1="${fmtNum(cx)}" y1="${fmtNum(topY + headerH)}" x2="${fmtNum(cx)}" y2="${fmtNum(bottomBoxY)}" stroke="${escapeXml(pal.border)}" stroke-width="1.4" stroke-dasharray="6,4"/>`;
  }

  // Activation bars
  for (const act of activations) {
    const cx = pX[idxOf.get(act.id)] + shiftX;
    const h = Math.max(16, act.y2 - act.y1);
    svgParts += `<rect x="${fmtNum(cx - 5.5)}" y="${fmtNum(act.y1)}" width="11" height="${fmtNum(h)}" rx="3" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.accent)}" stroke-width="1.3"/>`;
  }

  // Messages & notes
  for (const ev of placedEvents) {
    if (ev.type === "note") {
      const xs = ev.targets.map((id) => pX[idxOf.get(id)] + shiftX);
      let nx;
      let nw = ev.nw;
      if (ev.where === "left of") nx = xs[0] - nw - 18;
      else if (ev.where === "right of") nx = xs[0] + 18;
      else {
        const lo = Math.min(...xs);
        const hi = Math.max(...xs);
        nw = Math.max(nw, hi - lo + 48);
        nx = (lo + hi) / 2 - nw / 2;
      }
      svgParts += `<rect x="${fmtNum(nx)}" y="${fmtNum(ev.y)}" width="${fmtNum(nw)}" height="${fmtNum(ev.nh)}" rx="6" fill="${escapeXml(pal.noteFill)}" stroke="${escapeXml(pal.noteStroke)}" stroke-width="1.2"/>`;
      svgParts += renderMultilineText(ev.noteLines, nx + nw / 2, ev.y + ev.nh / 2, 12, pal.fg, { lineHeight: 17 });
    } else if (ev.type === "msg") {
      const x1 = pX[idxOf.get(ev.from)] + shiftX;
      const x2 = pX[idxOf.get(ev.to)] + shiftX;
      const dashed = ev.arrow.startsWith("--") || ev.arrow.includes("--");
      const dashAttr = dashed ? ' stroke-dasharray="6,4"' : "";
      const markerStyle = ev.arrow.endsWith("x") ? "cross" : ev.arrow.endsWith(")") ? "open" : ev.arrow.endsWith(">>") ? "arrow" : "open";
      const bidir = ev.arrow.startsWith("<<");
      if (ev.selfLoop) {
        const loopW = 44;
        const y1 = ev.y;
        const y2 = ev.y + 26;
        svgParts += `<path d="M ${fmtNum(x1)} ${fmtNum(y1)} L ${fmtNum(x1 + loopW)} ${fmtNum(y1)} L ${fmtNum(x1 + loopW)} ${fmtNum(y2)} L ${fmtNum(x1)} ${fmtNum(y2)}" fill="none" stroke="${escapeXml(pal.edgeStroke)}" stroke-width="1.65" stroke-linejoin="round"${dashAttr}/>`;
        svgParts += drawArrowhead(x1, y2, x1 + loopW, y2, pal.edgeStroke, markerStyle, 8.5, pal.bg);
        svgParts += renderMultilineText(ev.msgLines, x1 + loopW + 10, (y1 + y2) / 2, 12, pal.fg, { anchor: "start", lineHeight: 16.5 });
      } else {
        svgParts += `<line x1="${fmtNum(x1)}" y1="${fmtNum(ev.y)}" x2="${fmtNum(x2)}" y2="${fmtNum(ev.y)}" stroke="${escapeXml(pal.edgeStroke)}" stroke-width="1.65"${dashAttr}/>`;
        svgParts += drawArrowhead(x2, ev.y, x1, ev.y, pal.edgeStroke, markerStyle, 8.5, pal.bg);
        if (bidir) svgParts += drawArrowhead(x1, ev.y, x2, ev.y, pal.edgeStroke, "arrow", 8.5, pal.bg);
        if (ev.msgLines.some(Boolean)) {
          const midX = (x1 + x2) / 2;
          const textCy = ev.y - 13 - (ev.msgLines.length - 1) * 8.5;
          const tw = Math.max(...ev.msgLines.map((l) => measureTextWidth(l, 12)), 10) + 12;
          const th = ev.msgLines.length * 16.5 + 4;
          // Subtle pill backing so vertical dashed lifelines never cut through message text
          svgParts += `<rect x="${fmtNum(midX - tw / 2)}" y="${fmtNum(textCy - th / 2)}" width="${fmtNum(tw)}" height="${fmtNum(th)}" rx="4" fill="${escapeXml(pal.bg)}" fill-opacity="0.88"/>`;
          svgParts += renderMultilineText(ev.msgLines, midX, textCy, 12, pal.fg, { lineHeight: 16.5 });
        }
      }
    }
  }

  // Top & bottom participant headers
  for (let i = 0; i < participants.length; i++) {
    const cx = pX[i] + shiftX;
    svgParts += drawParticipantBox(participants[i], cx, topY, pWidths[i]);
    svgParts += drawParticipantBox(participants[i], cx, bottomBoxY, pWidths[i]);
  }

  return { width: totalW, height: Math.ceil(totalH), svg: wrapSvg(totalW, Math.ceil(totalH), svgParts) };
}

// ============================================================================
// 3. State Diagram (stateDiagram / stateDiagram-v2)
// ============================================================================

function renderStateDiagram(lines, pal) {
  let direction = "TD";
  const nodes = new Map();
  const edges = [];
  const compositeStack = [];
  const composites = [];
  let startCount = 0;
  let endCount = 0;

  const ensureState = (rawId, label = null) => {
    const id = rawId.trim();
    if (!nodes.has(id)) {
      nodes.set(id, { id, label: label ?? id, desc: [], kind: "state" });
    } else if (label) {
      nodes.get(id).label = label;
    }
    for (const c of compositeStack) c.nodes.add(id);
    return id;
  };

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const dirM = line.match(/^direction\s+(TD|TB|BT|LR|RL)/i);
    if (dirM) { direction = dirM[1].toUpperCase(); continue; }
    if (/^note\b/i.test(line) || /^end note$/i.test(line)) continue;
    if (line === "}") { compositeStack.pop(); continue; }

    const compM = line.match(/^state\s+(?:"([^"]+)"\s+as\s+)?([A-Za-z0-9_\-\u4e00-\u9fff]+)\s*\{$/i);
    if (compM) {
      const c = { id: compM[2], title: compM[1] || compM[2], nodes: new Set() };
      composites.push(c);
      compositeStack.push(c);
      continue;
    }
    const aliasM = line.match(/^state\s+"([^"]+)"\s+as\s+([A-Za-z0-9_\-\u4e00-\u9fff]+)$/i);
    if (aliasM) {
      ensureState(aliasM[2], aliasM[1]);
      continue;
    }
    const trM = line.match(/^(\[\*\]|[A-Za-z0-9_\-\u4e00-\u9fff]+)\s*-->\s*(\[\*\]|[A-Za-z0-9_\-\u4e00-\u9fff]+)(?:\s*:\s*(.+))?$/);
    if (trM) {
      let fromId = trM[1];
      let toId = trM[2];
      if (fromId === "[*]") {
        fromId = `__start_${startCount++}`;
        nodes.set(fromId, { id: fromId, label: "", desc: [], kind: "start" });
        for (const c of compositeStack) c.nodes.add(fromId);
      } else {
        ensureState(fromId);
      }
      if (toId === "[*]") {
        toId = `__end_${endCount++}`;
        nodes.set(toId, { id: toId, label: "", desc: [], kind: "end" });
        for (const c of compositeStack) c.nodes.add(toId);
      } else {
        ensureState(toId);
      }
      edges.push({ from: fromId, to: toId, label: trM[3]?.trim() || "", style: "solid", endMarker: "arrow" });
      continue;
    }
    const descM = line.match(/^([A-Za-z0-9_\-\u4e00-\u9fff]+)\s*:\s*(.+)$/);
    if (descM) {
      const id = ensureState(descM[1]);
      nodes.get(id).desc.push(descM[2].trim());
    }
  }

  if (nodes.size === 0) throw new Error("No states found in state diagram");

  for (const n of nodes.values()) {
    if (n.kind === "start" || n.kind === "end") {
      n.w = 24;
      n.h = 24;
    } else {
      const titleW = measureTextWidth(n.label, 13.5, { bold: true });
      const descW = n.desc.length ? Math.max(...n.desc.map((d) => measureTextWidth(d, 12))) : 0;
      n.w = Math.max(98, Math.max(titleW, descW) + 38);
      n.h = n.desc.length ? 36 + n.desc.length * 19 + 14 : 44;
    }
  }

  const layout = layoutLayeredGraph(nodes, edges, {
    direction,
    pad: composites.length ? 44 : 36,
    groups: composites,
  });
  const ports = computeEdgePorts(edges, layout);
  const bounds = { minX: 0, minY: 0, maxX: layout.width, maxY: layout.height };

  let compSvg = "";
  for (const c of composites) {
    const ps = [...c.nodes].map((id) => layout.positions.get(id)).filter(Boolean);
    if (!ps.length) continue;
    const x1 = Math.min(...ps.map((p) => p.x)) - 24;
    const y1 = Math.min(...ps.map((p) => p.y)) - 38;
    const x2 = Math.max(...ps.map((p) => p.x + p.w)) + 24;
    const y2 = Math.max(...ps.map((p) => p.y + p.h)) + 22;
    bounds.minX = Math.min(bounds.minX, x1 - 14);
    bounds.minY = Math.min(bounds.minY, y1 - 14);
    bounds.maxX = Math.max(bounds.maxX, x2 + 14);
    bounds.maxY = Math.max(bounds.maxY, y2 + 14);
    compSvg += `<rect x="${fmtNum(x1)}" y="${fmtNum(y1)}" width="${fmtNum(x2 - x1)}" height="${fmtNum(y2 - y1)}" rx="12" fill="${escapeXml(pal.subFill)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.4"/>`;
    compSvg += `<line x1="${fmtNum(x1)}" y1="${fmtNum(y1 + 28)}" x2="${fmtNum(x2)}" y2="${fmtNum(y1 + 28)}" stroke="${escapeXml(pal.border)}" stroke-width="1"/>`;
    compSvg += `<text x="${fmtNum(x1 + 14)}" y="${fmtNum(y1 + 19)}" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="12.5" font-weight="600">${escapeXml(c.title)}</text>`;
  }

  let edgeSvg = "";
  let backIdx = 0;
  edges.forEach((e, idx) => {
    const fp = layout.positions.get(e.from);
    const tp = layout.positions.get(e.to);
    if (!fp || !tp) return;
    const isBack = layout.backEdges.has(idx);
    if (isBack) e.parallelIdx = backIdx++;
    edgeSvg += drawLayeredEdge(e, fp, tp, isBack, layout.horizontal, pal, {
      layout,
      bounds,
      outShift: ports.outOffset.get(idx) || 0,
      inShift: ports.inOffset.get(idx) || 0,
    });
  });

  let nodeSvg = "";
  for (const [id, n] of nodes) {
    const pos = layout.positions.get(id);
    if (!pos) continue;
    if (n.kind === "start") {
      nodeSvg += `<circle cx="${fmtNum(pos.cx)}" cy="${fmtNum(pos.cy)}" r="10" fill="${escapeXml(pal.accent)}"/>`;
    } else if (n.kind === "end") {
      nodeSvg += `<circle cx="${fmtNum(pos.cx)}" cy="${fmtNum(pos.cy)}" r="11" fill="none" stroke="${escapeXml(pal.accent)}" stroke-width="2.2"/><circle cx="${fmtNum(pos.cx)}" cy="${fmtNum(pos.cy)}" r="6" fill="${escapeXml(pal.accent)}"/>`;
    } else {
      nodeSvg += `<rect x="${fmtNum(pos.x)}" y="${fmtNum(pos.y + 2)}" width="${fmtNum(pos.w)}" height="${fmtNum(pos.h)}" rx="11" fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"/>`;
      nodeSvg += `<rect x="${fmtNum(pos.x)}" y="${fmtNum(pos.y)}" width="${fmtNum(pos.w)}" height="${fmtNum(pos.h)}" rx="11" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>`;
      if (n.desc.length === 0) {
        nodeSvg += renderMultilineText(splitBrLines(n.label), pos.cx, pos.cy, 13.5, pal.fg, { bold: true });
      } else {
        nodeSvg += `<text x="${fmtNum(pos.cx)}" y="${fmtNum(pos.y + 22)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="13.5" font-weight="600">${escapeXml(n.label)}</text>`;
        nodeSvg += `<line x1="${fmtNum(pos.x)}" y1="${fmtNum(pos.y + 32)}" x2="${fmtNum(pos.x + pos.w)}" y2="${fmtNum(pos.y + 32)}" stroke="${escapeXml(pal.border)}" stroke-width="1"/>`;
        n.desc.forEach((d, idx) => {
          nodeSvg += `<text x="${fmtNum(pos.x + 14)}" y="${fmtNum(pos.y + 50 + idx * 19)}" fill="${escapeXml(pal.labelFg)}" font-family="${FONT_SANS}" font-size="12">${escapeXml(d)}</text>`;
        });
      }
    }
  }

  const W = Math.max(140, Math.ceil(bounds.maxX - bounds.minX));
  const H = Math.max(80, Math.ceil(bounds.maxY - bounds.minY));
  const tx = bounds.minX < 0 ? -bounds.minX : 0;
  const ty = bounds.minY < 0 ? -bounds.minY : 0;
  const body = tx || ty ? `<g transform="translate(${fmtNum(tx)},${fmtNum(ty)})">${compSvg}${edgeSvg}${nodeSvg}</g>` : compSvg + edgeSvg + nodeSvg;
  return { width: W, height: H, svg: wrapSvg(W, H, body) };
}

// ============================================================================
// 4. Class Diagram
// ============================================================================

function renderClassDiagram(lines, pal) {
  let direction = "TD";
  const classes = new Map();
  const edges = [];
  let activeClass = null;

  const ensureClass = (name) => {
    const clean = name.trim().replace(/~[^~]+~/g, "");
    if (!classes.has(clean)) {
      classes.set(clean, { id: clean, name: name.trim(), stereotype: "", fields: [], methods: [] });
    }
    return classes.get(clean);
  };

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const dirM = line.match(/^direction\s+(TD|TB|BT|LR|RL)/i);
    if (dirM) { direction = dirM[1].toUpperCase(); continue; }
    if (activeClass) {
      if (line === "}") { activeClass = null; continue; }
      if (/^<<.+>>$/.test(line)) { activeClass.stereotype = line; continue; }
      if (line.includes("(")) activeClass.methods.push(line);
      else activeClass.fields.push(line);
      continue;
    }
    const blkM = line.match(/^class\s+([A-Za-z0-9_~<>,\u4e00-\u9fff]+)\s*\{$/);
    if (blkM) {
      activeClass = ensureClass(blkM[1]);
      continue;
    }
    const clsOnly = line.match(/^class\s+([A-Za-z0-9_~<>,\u4e00-\u9fff]+)$/);
    if (clsOnly) { ensureClass(clsOnly[1]); continue; }

    const relM = line.match(/^([A-Za-z0-9_\u4e00-\u9fff]+)(?:\s+"([^"]+)")?\s*(<\|--|--\|>|<\|\.\.|\.\.\|>|\*--|--\*|o--|--o|<--|-->|<\.\.|\.\.>|<\.\.\.|\.\.\.>|---?|\.\.)\s*(?:"([^"]+)"\s+)?([A-Za-z0-9_\u4e00-\u9fff]+)(?:\s*:\s*(.+))?$/);
    if (relM) {
      const left = ensureClass(relM[1]);
      const right = ensureClass(relM[5]);
      const op = relM[3];
      const dashed = op.includes(".");
      const startMarker = op.startsWith("<|") ? "hollow_triangle" : op.startsWith("*") ? "diamond" : op.startsWith("o") ? "hollow_diamond" : op.startsWith("<") ? "arrow" : "none";
      const endMarker = op.endsWith("|>") ? "hollow_triangle" : op.endsWith("*") ? "diamond" : op.endsWith("o") ? "hollow_diamond" : op.endsWith(">") ? "arrow" : "none";
      const labelParts = [relM[2], relM[6]?.trim(), relM[4]].filter(Boolean);
      edges.push({ from: left.id, to: right.id, label: labelParts.join(" "), style: dashed ? "dotted" : "solid", startMarker, endMarker });
      continue;
    }
    const memberM = line.match(/^([A-Za-z0-9_\u4e00-\u9fff]+)\s*:\s*(.+)$/);
    if (memberM) {
      const c = ensureClass(memberM[1]);
      const m = memberM[2].trim();
      if (/^<<.+>>$/.test(m)) c.stereotype = m;
      else if (m.includes("(")) c.methods.push(m);
      else c.fields.push(m);
    }
  }

  if (classes.size === 0) throw new Error("No classes found in class diagram");

  for (const c of classes.values()) {
    const widths = [
      measureTextWidth(c.name, 13.5, { bold: true }),
      c.stereotype ? measureTextWidth(c.stereotype, 11) : 0,
      ...c.fields.map((f) => measureTextWidth(f, 12, { mono: true })),
      ...c.methods.map((m) => measureTextWidth(m, 12, { mono: true })),
    ];
    c.w = Math.max(144, Math.max(...widths) + 36);
    const headerH = c.stereotype ? 48 : 34;
    const fieldsH = c.fields.length ? c.fields.length * 21 + 14 : 0;
    const methodsH = c.methods.length ? c.methods.length * 21 + 14 : 0;
    c.headerH = headerH;
    c.fieldsH = fieldsH;
    c.h = headerH + fieldsH + methodsH + (fieldsH === 0 && methodsH === 0 ? 8 : 0);
  }

  const layout = layoutLayeredGraph(classes, edges, { direction, rankGap: 82, nodeGap: 52, pad: 36 });
  const ports = computeEdgePorts(edges, layout);
  const bounds = { minX: 0, minY: 0, maxX: layout.width, maxY: layout.height };

  let edgeSvg = "";
  let backIdx = 0;
  edges.forEach((e, idx) => {
    const fp = layout.positions.get(e.from);
    const tp = layout.positions.get(e.to);
    if (!fp || !tp) return;
    const isBack = layout.backEdges.has(idx);
    if (isBack) e.parallelIdx = backIdx++;
    edgeSvg += drawLayeredEdge(e, fp, tp, isBack, layout.horizontal, pal, {
      layout,
      bounds,
      arrowSize: 10,
      outShift: ports.outOffset.get(idx) || 0,
      inShift: ports.inOffset.get(idx) || 0,
    });
  });

  let nodeSvg = "";
  for (const [id, c] of classes) {
    const pos = layout.positions.get(id);
    if (!pos) continue;
    nodeSvg += `<rect x="${fmtNum(pos.x)}" y="${fmtNum(pos.y + 2)}" width="${fmtNum(pos.w)}" height="${fmtNum(pos.h)}" rx="8" fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"/>`;
    nodeSvg += `<rect x="${fmtNum(pos.x)}" y="${fmtNum(pos.y)}" width="${fmtNum(pos.w)}" height="${fmtNum(pos.h)}" rx="8" fill="${escapeXml(pal.surface)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>`;
    nodeSvg += `<path d="${topRoundedRectPath(pos.x, pos.y, pos.w, c.headerH, 8)}" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>`;
    if (c.stereotype) {
      nodeSvg += `<text x="${fmtNum(pos.cx)}" y="${fmtNum(pos.y + 18)}" text-anchor="middle" fill="${escapeXml(pal.muted)}" font-family="${FONT_SANS}" font-size="11" font-style="italic">${escapeXml(c.stereotype)}</text>`;
      nodeSvg += `<text x="${fmtNum(pos.cx)}" y="${fmtNum(pos.y + 37)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="13.5" font-weight="700">${escapeXml(c.name)}</text>`;
    } else {
      nodeSvg += `<text x="${fmtNum(pos.cx)}" y="${fmtNum(pos.y + 22)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="13.5" font-weight="700">${escapeXml(c.name)}</text>`;
    }
    let cy = pos.y + c.headerH;
    if (c.fields.length) {
      c.fields.forEach((f, idx) => {
        nodeSvg += `<text x="${fmtNum(pos.x + 14)}" y="${fmtNum(cy + 19 + idx * 21)}" fill="${escapeXml(pal.fg)}" font-family="${FONT_MONO}" font-size="12">${escapeXml(f)}</text>`;
      });
      cy += c.fieldsH;
    }
    if (c.methods.length) {
      if (c.fields.length) {
        nodeSvg += `<line x1="${fmtNum(pos.x)}" y1="${fmtNum(cy)}" x2="${fmtNum(pos.x + pos.w)}" y2="${fmtNum(cy)}" stroke="${escapeXml(pal.border)}" stroke-width="1"/>`;
      }
      c.methods.forEach((m, idx) => {
        nodeSvg += `<text x="${fmtNum(pos.x + 14)}" y="${fmtNum(cy + 19 + idx * 21)}" fill="${escapeXml(pal.fg)}" font-family="${FONT_MONO}" font-size="12">${escapeXml(m)}</text>`;
      });
    }
  }

  const W = Math.max(140, Math.ceil(bounds.maxX - bounds.minX));
  const H = Math.max(80, Math.ceil(bounds.maxY - bounds.minY));
  const tx = bounds.minX < 0 ? -bounds.minX : 0;
  const ty = bounds.minY < 0 ? -bounds.minY : 0;
  const body = tx || ty ? `<g transform="translate(${fmtNum(tx)},${fmtNum(ty)})">${edgeSvg}${nodeSvg}</g>` : edgeSvg + nodeSvg;
  return { width: W, height: H, svg: wrapSvg(W, H, body) };
}

// ============================================================================
// 5. ER Diagram
// ============================================================================

function renderErDiagram(lines, pal) {
  const entities = new Map();
  const edges = [];
  let activeEntity = null;

  const ensureEntity = (name) => {
    const id = unquote(name).trim();
    if (!entities.has(id)) entities.set(id, { id, attrs: [] });
    return entities.get(id);
  };

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (activeEntity) {
      if (line === "}") { activeEntity = null; continue; }
      const m = line.match(/^(\S+)\s+(\S+)(?:\s+(PK|FK|UK(?:,\s*(?:PK|FK|UK))*))?(?:\s+"([^"]*)")?/i);
      if (m) {
        activeEntity.attrs.push({ type: m[1], name: m[2], key: m[3] || "", comment: m[4] || "" });
      }
      continue;
    }
    const blkM = line.match(/^("[^"]+"|[A-Za-z0-9_\-\u4e00-\u9fff]+)\s*\{$/);
    if (blkM) { activeEntity = ensureEntity(blkM[1]); continue; }

    const relM = line.match(/^("[^"]+"|[A-Za-z0-9_\-\u4e00-\u9fff]+)\s+([|o}][|o{])(--|\.\.)([|o{][|o}])\s+("[^"]+"|[A-Za-z0-9_\-\u4e00-\u9fff]+)\s*:\s*(.+)$/);
    if (relM) {
      const left = ensureEntity(relM[1]);
      const right = ensureEntity(relM[5]);
      const card = `${relM[2]}..${relM[4]}`;
      const lbl = unquote(relM[6]);
      edges.push({
        from: left.id,
        to: right.id,
        label: lbl ? `${lbl} (${card})` : card,
        style: relM[3] === ".." ? "dotted" : "solid",
        startMarker: "none",
        endMarker: "none",
      });
    }
  }

  if (entities.size === 0) throw new Error("No entities found in ER diagram");

  const headerH = 34;
  const rowH = 23;
  for (const e of entities.values()) {
    const widths = [
      measureTextWidth(e.id, 13.5, { bold: true }),
      ...e.attrs.map((a) => measureTextWidth(`${a.type}   ${a.name}   ${a.key}`, 12, { mono: true })),
    ];
    e.w = Math.max(156, Math.max(...widths) + 40);
    e.h = headerH + (e.attrs.length ? e.attrs.length * rowH + 10 : 8);
  }

  const layout = layoutLayeredGraph(entities, edges, { direction: "LR", rankGap: 112, nodeGap: 48, pad: 36 });
  const ports = computeEdgePorts(edges, layout);
  const bounds = { minX: 0, minY: 0, maxX: layout.width, maxY: layout.height };

  let edgeSvg = "";
  let backIdx = 0;
  edges.forEach((e, idx) => {
    const fp = layout.positions.get(e.from);
    const tp = layout.positions.get(e.to);
    if (!fp || !tp) return;
    const isBack = layout.backEdges.has(idx);
    if (isBack) e.parallelIdx = backIdx++;
    edgeSvg += drawLayeredEdge(e, fp, tp, isBack, layout.horizontal, pal, {
      layout,
      bounds,
      outShift: ports.outOffset.get(idx) || 0,
      inShift: ports.inOffset.get(idx) || 0,
    });
  });

  let nodeSvg = "";
  for (const [id, e] of entities) {
    const pos = layout.positions.get(id);
    if (!pos) continue;
    nodeSvg += `<rect x="${fmtNum(pos.x)}" y="${fmtNum(pos.y + 2)}" width="${fmtNum(pos.w)}" height="${fmtNum(pos.h)}" rx="8" fill="${escapeXml(pal.shadow)}" fill-opacity="${pal.shadowOpacity}"/>`;
    nodeSvg += `<rect x="${fmtNum(pos.x)}" y="${fmtNum(pos.y)}" width="${fmtNum(pos.w)}" height="${fmtNum(pos.h)}" rx="8" fill="${escapeXml(pal.surface)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>`;
    nodeSvg += `<path d="${topRoundedRectPath(pos.x, pos.y, pos.w, headerH, 8)}" fill="${escapeXml(pal.nodeFill)}" stroke="${escapeXml(pal.nodeStroke)}" stroke-width="1.6"/>`;
    nodeSvg += `<text x="${fmtNum(pos.cx)}" y="${fmtNum(pos.y + 22)}" text-anchor="middle" fill="${escapeXml(pal.fg)}" font-family="${FONT_SANS}" font-size="13.5" font-weight="700">${escapeXml(e.id)}</text>`;
    e.attrs.forEach((a, idx) => {
      const ry = pos.y + headerH + idx * rowH;
      if (idx % 2 === 1) {
        nodeSvg += `<rect x="${fmtNum(pos.x + 1)}" y="${fmtNum(ry)}" width="${fmtNum(pos.w - 2)}" height="${fmtNum(rowH)}" fill="${escapeXml(pal.subFill)}"/>`;
      }
      nodeSvg += `<text x="${fmtNum(pos.x + 14)}" y="${fmtNum(ry + 16)}" fill="${escapeXml(pal.muted)}" font-family="${FONT_MONO}" font-size="11.5">${escapeXml(a.type)}</text>`;
      const typeW = measureTextWidth(a.type, 11.5, { mono: true });
      nodeSvg += `<text x="${fmtNum(pos.x + 24 + typeW)}" y="${fmtNum(ry + 16)}" fill="${escapeXml(pal.fg)}" font-family="${FONT_MONO}" font-size="12">${escapeXml(a.name)}</text>`;
      if (a.key) {
        nodeSvg += `<text x="${fmtNum(pos.x + pos.w - 14)}" y="${fmtNum(ry + 16)}" text-anchor="end" fill="${escapeXml(pal.accent)}" font-family="${FONT_MONO}" font-size="11" font-weight="700">${escapeXml(a.key)}</text>`;
      }
    });
  }

  const W = Math.max(140, Math.ceil(bounds.maxX - bounds.minX));
  const H = Math.max(80, Math.ceil(bounds.maxY - bounds.minY));
  const tx = bounds.minX < 0 ? -bounds.minX : 0;
  const ty = bounds.minY < 0 ? -bounds.minY : 0;
  const body = tx || ty ? `<g transform="translate(${fmtNum(tx)},${fmtNum(ty)})">${edgeSvg}${nodeSvg}</g>` : edgeSvg + nodeSvg;
  return { width: W, height: H, svg: wrapSvg(W, H, body) };
}

// ============================================================================
// Main Dispatcher
// ============================================================================

export function detectMermaidKind(source) {
  const lines = stripDirectivesAndComments(source);
  if (!lines.length) return null;
  const first = lines[0];
  if (/^(?:flowchart|graph)\b/i.test(first)) return "flowchart";
  if (/^sequenceDiagram\b/i.test(first)) return "sequence";
  if (/^stateDiagram(?:-v2)?\b/i.test(first)) return "state";
  if (/^classDiagram(?:-v2)?\b/i.test(first)) return "class";
  if (/^erDiagram\b/i.test(first)) return "er";
  if (/^pie\b/i.test(first)) return "pie";
  if (/^gantt\b/i.test(first)) return "gantt";
  if (/^mindmap\b/i.test(first)) return "mindmap";
  if (/^gitGraph\b/i.test(first)) return "gitgraph";
  if (/^timeline\b/i.test(first)) return "timeline";
  if (/^xychart-beta\b/i.test(first)) return "xychart";
  return null;
}

export function renderMermaidSvg(source, options = {}) {
  const raw = String(source ?? "");
  const lines = stripDirectivesAndComments(raw);
  if (lines.length === 0) {
    return { ok: false, kind: null, label: "Mermaid", error: "Empty Mermaid diagram", width: 0, height: 0, svg: "", dataUrl: "" };
  }

  const kind = detectMermaidKind(raw);
  if (!kind) {
    return {
      ok: false,
      kind: null,
      label: "Mermaid",
      error: `Unsupported Mermaid diagram header: ${lines[0].slice(0, 48)}`,
      width: 0,
      height: 0,
      svg: "",
      dataUrl: "",
    };
  }

  const pal = buildPalette(options.theme);
  const scale = Math.max(0.5, Math.min(2.5, Number(options.scale) || 1));

  try {
    let result;
    switch (kind) {
      case "flowchart": result = renderFlowchart(lines, pal); break;
      case "sequence": result = renderSequenceDiagram(lines, pal); break;
      case "state": result = renderStateDiagram(lines, pal); break;
      case "class": result = renderClassDiagram(lines, pal); break;
      case "er": result = renderErDiagram(lines, pal); break;
      case "pie": result = renderPieChart(lines, pal); break;
      case "gantt": result = renderGanttChart(lines, pal); break;
      case "mindmap": result = renderMindmap(raw.replace(/%%\{[\s\S]*?\}%%/g, "").split(/\r?\n/), pal); break;
      case "gitgraph": result = renderGitGraph(lines, pal); break;
      case "timeline": result = renderTimeline(lines, pal); break;
      case "xychart": result = renderXyChart(lines, pal); break;
      default:
        throw new Error(`Unsupported diagram type: ${kind}`);
    }

    const scaledW = Math.max(16, Math.round(result.width * scale));
    const scaledH = Math.max(16, Math.round(result.height * scale));
    const svg =
      scale === 1
        ? result.svg
        : result.svg.replace(
            /^<svg xmlns="http:\/\/www\.w3\.org\/2000\/svg" width="\d+" height="\d+"/,
            `<svg xmlns="http://www.w3.org/2000/svg" width="${scaledW}" height="${scaledH}"`
          );
    return {
      ok: true,
      kind,
      label: DIAGRAM_LABELS[kind] || "Mermaid",
      width: scaledW,
      height: scaledH,
      baseWidth: result.width,
      baseHeight: result.height,
      svg,
      dataUrl: svgToDataUrl(svg),
    };
  } catch (e) {
    return {
      ok: false,
      kind,
      label: DIAGRAM_LABELS[kind] || "Mermaid",
      error: String(e?.message || e),
      width: 0,
      height: 0,
      svg: "",
      dataUrl: "",
    };
  }
}
