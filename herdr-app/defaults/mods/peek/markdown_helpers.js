// Pure markdown/text helpers shared by Peek's conversation renderer.

import { linkifyFilePaths } from "./acp_model.js";
import { rewriteInlineMathInMarkdown } from "@herdr/shared/math_svg.js";

// HERDR: raised from 128 — long conversations routinely hold more than 128
// markdown blocks, and the old fixed-size FIFO thrashed linkifyFilePaths +
// rewriteInlineMathInMarkdown on every render once past the cap. Insertion
// order + delete/set on hit gives true LRU recency.
const PREPARED_MD_CACHE_MAX = 512;
const PREPARED_MD_CACHE = new Map();
const MATH_LANGS = new Set(["math", "latex", "tex"]);

export function fastTextDigest(str) {
  const s = String(str ?? "");
  const len = s.length;
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  const step = len > 16384 ? Math.max(1, Math.floor(len / 8192)) : 1;
  for (let i = 0; i < len; i += step) {
    const c = s.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0;
  }
  if (step > 1 && len > 0) {
    const tailStart = Math.max(0, len - 2048);
    for (let i = tailStart; i < len; i++) {
      const c = s.charCodeAt(i);
      h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    }
  }
  return `${len}:${h1.toString(36)}:${h2.toString(36)}`;
}

export const isMermaidLang = (lang) => String(lang ?? "").trim().toLowerCase() === "mermaid";
export const isMathLang = (lang) => MATH_LANGS.has(String(lang ?? "").trim().toLowerCase());

export function prepareMarkdownWithMath(text, color, fontSize = 14) {
  const src = String(text ?? "");
  if (!src) return "";
  const fg = String(color || "#e4e4e7");
  const key = `${fg}|${fontSize}|${fastTextDigest(src)}`;
  const cached = PREPARED_MD_CACHE.get(key);
  if (cached !== undefined) {
    // LRU: refresh recency on hit so a recently viewed block is not evicted
    // just because many other blocks were prepared after it.
    PREPARED_MD_CACHE.delete(key);
    PREPARED_MD_CACHE.set(key, cached);
    return cached;
  }
  const linked = linkifyFilePaths(src);
  const out = rewriteInlineMathInMarkdown(linked, {
    color: fg,
    fontSize,
    displayFontSize: Math.max(fontSize + 1.5, 15.5),
  });
  if (PREPARED_MD_CACHE.size >= PREPARED_MD_CACHE_MAX) {
    const oldest = PREPARED_MD_CACHE.keys().next().value;
    if (oldest !== undefined) {
      PREPARED_MD_CACHE.delete(oldest);
    }
  }
  PREPARED_MD_CACHE.set(key, out);
  return out;
}

// Test hook: the cache is module-private, so LRU behavior is asserted through
// this introspection instead of reaching into the map.
export function _preparedMarkdownCacheInfo() {
  return {
    capacity: PREPARED_MD_CACHE_MAX,
    size: PREPARED_MD_CACHE.size,
    keys: Array.from(PREPARED_MD_CACHE.keys()),
  };
}

export function withAlpha(color, alphaHex) {
  if (typeof color !== "string") return color;
  if (/^#[0-9a-fA-F]{6}$/.test(color)) return `${color}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(color)) return `${color.slice(0, 7)}${alphaHex}`;
  return color;
}

export function preserveIndentForWrap(line) {
  if (!line) return " ";
  return String(line).replace(/\t/g, "  ").replace(/^( +)/, (m) => "\u00a0".repeat(m.length));
}

export function fenceFor(code) {
  let max = 2;
  const re = /`+/g;
  const src = String(code ?? "");
  let m;
  while ((m = re.exec(src)) !== null) {
    if (m[0].length > max) max = m[0].length;
  }
  return "`".repeat(max + 1);
}
