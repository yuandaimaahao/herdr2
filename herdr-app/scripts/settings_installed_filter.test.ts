import { expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";

// Issue #5 Part 2: every Settings agent picker lists installed agents only.
// Loads the bundled Settings source the same way settings.test.ts does.
async function loadBundledSettingsSource(): Promise<string> {
  const settingsRoot = new URL("../defaults/frame/settings/", import.meta.url);
  const catalogSrc = await readFile(new URL("catalog.js", settingsRoot), "utf8");
  const sectionNames = (await readdir(new URL("sections/", settingsRoot)))
    .filter((f) => f.endsWith(".js"))
    .sort();
  const sectionSrcs = await Promise.all(
    sectionNames.map((f) => readFile(new URL(`sections/${f}`, settingsRoot), "utf8")),
  );
  const mainSrc = await readFile(new URL("main.js", settingsRoot), "utf8");
  const cleanPart = (txt: string) =>
    txt
      .replace(/^import\s+[^;]*?from\s+["'](?:\.\.?\/catalog\.js|\.\/sections\/[^"']+)["'];?\s*\n?/gm, "")
      .replace(/from\s+["']\.\.\/shortcuts_model\.js["']/g, 'from "./shortcuts_model.js"')
      .replace(/^export\s+(const|function)\s+/gm, "$1 ");
  return [cleanPart(catalogSrc), ...sectionSrcs.map(cleanPart), cleanPart(mainSrc)].join("\n\n");
}
const source = await loadBundledSettingsSource();
const disk: { hcHandler?: (args: string[]) => Promise<any> } = {};
const values: Record<string, any> = {
  View: class {},
  home: () => "/home/tester",
  appHome: () => "/home",
  hc: async (args: string[]) => {
    if (disk.hcHandler) return await disk.hcHandler(args);
    return { code: 0, stdout: "{}", stderr: "" };
  },
  notify: () => {},
  readTextFile: async () => null,
  writeTextFile: async () => {},
};
const names = [...new Set(
  [...source.matchAll(/^import\s*\{([\s\S]*?)\}\s*from\s*["'][^"']+["'];?/gm)]
    .flatMap(m => m[1].split(",").map(n => n.trim()).filter(Boolean)),
)];
const args = names.map(name => values[name] ?? (() => undefined));
const Settings = new Function(
  ...names,
  source
    .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
    .replace("export default class Settings", "class Settings") + "\nreturn Settings;",
)(...args);

test("droveFixAgentOptions and aiUpdateAgentOptions never list uninstalled agents", () => {
  const view = new Settings();
  view.droveMachine = "gpu-box";
  view.droveFixKnownAgents = {
    "gpu-box": [
      { key: "claude", name: "Claude Code", installed: true, run: ["claude"] },
      { key: "qoder", name: "Qoder", installed: false, run: ["qodercli"] },
    ],
  };
  view.droveData = {
    agents: {
      fullProbe: true,
      agents: [
        { id: "codex", installed: true, models: ["gpt-5.4"] },
        { id: "grok", installed: false, models: [] },
      ],
    },
  };
  expect(view.droveFixAgentOptions().map((o: any) => o.id)).toEqual(["claude", "codex"]);

  // AI Update inspects the local machine only; uninstalled local probes stay hidden too.
  const local = new Settings();
  local.aiUpdateLocalProbed = [
    { id: "claude", installed: true, models: ["claude-opus-4-6"] },
    { id: "kimi", installed: false, models: [] },
  ];
  local.droveFixKnownAgents = {
    __local__: [
      { key: "claude", name: "Claude Code", installed: true, run: ["claude"] },
      { key: "kimi", name: "Kimi", installed: false, run: ["kimi"] },
    ],
  };
  expect(local.aiUpdateAgentOptions().map((o: any) => o.id)).toEqual(["claude"]);

  // With nothing installed anywhere, the fallback catalog (all uninstalled) yields no options.
  const bare = new Settings();
  bare.droveFixKnownAgents = {};
  expect(bare.aiUpdateAgentOptions()).toEqual([]);
});

test("installSkills with zero targets and installedCount reports a clean skipped summary", async () => {
  try {
    disk.hcHandler = async () => ({
      code: 0,
      stdout: JSON.stringify({
        ok: true,
        installedCount: 0,
        targets: [],
        status: { home: "/home/dev", agents: [], summary: { detectedAgents: 0, upToDateAgents: 0 } },
      }),
      stderr: "",
    });

    const view = new Settings();
    view.person = { language: "en" };
    let task: Promise<void> | null = null;
    const cx = { notify() {}, spawn(fn: (c: any) => Promise<void>) { task = fn(cx); } };
    view.installSkills({}, cx);
    await task;
    expect(view.skillResult?.ok).toBe(true);
    expect(view.skillResult?.summary).toBe("No installed agents detected; skipped skill installation.");

    // Remote machine note and Chinese variant.
    view.skillMachine = "devbox";
    view.person = { language: "zh-CN" };
    view.installSkills({}, cx);
    await task;
    expect(view.skillResult?.summary).toBe("远程主机 devbox 未检测到已安装的 Agent，已跳过 Skill 安装。");
  } finally {
    disk.hcHandler = undefined;
  }
});

test("nextCandidateAgent only ever picks installed agents", () => {
  const view = new Settings();
  view.droveData = {
    agents: {
      fullProbe: true,
      agents: [
        { id: "qoder", installed: false, models: [] },
        { id: "claude", installed: true, models: [] },
        { id: "codex", installed: true, models: [] },
      ],
    },
  };
  // The uninstalled qoder is first in the probe list but is never chosen.
  expect(view.nextCandidateAgent([])).toBe("claude");
  expect(view.nextCandidateAgent([{ agent: "claude" }])).toBe("codex");
  // All installed agents used: reuses an installed one instead of falling back to qoder.
  expect(view.nextCandidateAgent([{ agent: "claude" }, { agent: "codex" }])).toBe("claude");

  // Nothing installed at all: keeps the "codex" default rather than surfacing an uninstalled agent.
  const none = new Settings();
  none.droveData = { agents: { fullProbe: true, agents: [{ id: "qoder", installed: false, models: [] }] } };
  expect(none.nextCandidateAgent([])).toBe("codex");
});
