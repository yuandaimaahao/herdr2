import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { cleanTitle, isAutoName, isAutoTabName, isTellingTitle, sanitizeDisplayTitle } from "../defaults/shared/agent_naming.js";

const source = await readFile(new URL("../defaults/mods/tabs/main.js", import.meta.url), "utf8");
const naming = { cleanTitle, isAutoName, isAutoTabName, isTellingTitle, sanitizeDisplayTitle };
const label = new Function("View", ...Object.keys(naming), `${source.replace(/^import .*;\n/gm, "").replace("export default class Tabs", "class Tabs")}; return label;`)(class {}, ...Object.values(naming));

test("tabs follow OSC 7501 report.title and skip startup boilerplate titles", () => {
  const agent = { program: { name: "Claude Code", key: "claude", agent: true } };
  expect(label({ name: "Claude Code", named: true }, { ...agent, title: "", report: { title: "Antigravity CLI · 图形渲染专题" } })).toBe("图形渲染专题");
  expect(label({ name: "1", named: false }, { ...agent, title: "", report: { title: "优化 Pair 成本模型" } })).toBe("优化 Pair 成本模型");
  expect(label({ name: "Claude Code", named: true }, { ...agent, semantic_title: "Claude Code 会话启动", title: "" })).toBe("Claude Code");
  const reported = { program: { name: "bwrap", key: "bwrap" }, reported: true, title: "排查内存泄漏" };
  expect(label({ name: "1", named: false }, reported)).toBe("排查内存泄漏");
  expect(label({ name: "fix login", named: true }, { ...agent, title: "Antigravity CLI · 图形渲染专题" })).toBe("fix login");
});
