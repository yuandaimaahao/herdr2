import { describe, test, expect } from "bun:test";
import {
  DEFAULT_ACP_ALIAS,
  isNoiseModelId,
  filterCatalogModels,
  normalizeCatalogMap,
  extractLiveAcpCatalog,
  mergeAgentCatalogs,
  needsCatalogFullProbe,
} from "@herdr/shared/agent_catalog.js";

describe("isNoiseModelId", () => {
  test("rejects CLI prose leakage and accepts real model IDs including dsh tuples", () => {
    for (const noise of ["", "   ", "default", "DEFAULT", "Tip:", "tip", "you", "default:", "Model", "Models", "Models:", "[PRO]", "─", "*", "grok-4.7."]) {
      expect(isNoiseModelId(noise)).toBe(true);
    }
    for (const real of [
      "grok-4.7",
      "claude-4.6-sonnet-thinking",
      "anthropic/claude-opus-5-5",
      "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017",
      "qwen2.5-coder:7b",
      "auto",
      '["deepseek-official","deepseek-v4-flash"]',
    ]) {
      expect(isNoiseModelId(real)).toBe(false);
    }
  });
});

describe("filterCatalogModels", () => {
  test("filters case-insensitively by multiple whitespace tokens while keeping order", () => {
    const models = [
      "ergou-grok-4.6",
      "magpie/cursor/grok-4.7@500k",
      "magpie/ergou/claude-sonnet-5-5",
      "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017",
    ];
    expect(filterCatalogModels(models, "")).toEqual(models);
    expect(filterCatalogModels(models, "grok 4.7")).toEqual(["magpie/cursor/grok-4.7@500k"]);
    expect(filterCatalogModels(models, "MAGPIE deepseek")).toEqual([
      "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017",
    ]);
  });
});

describe("normalizeCatalogMap", () => {
  test("normalizes probe agents, filters noise models, and lowercases modelEfforts keys", () => {
    const map = normalizeCatalogMap(
      [
        {
          id: "grok",
          installed: true,
          models: ["ergou-grok-4.6", "grok-4.7", "default", "Tip:", "grok-4.7-fast"],
          defaultModel: "default",
          efforts: ["Low", "high", "default"],
          defaultEffort: "High",
          modelEfforts: { "Grok-4.7": ["Low", "High"] },
        },
        { id: "cursor-agent", installed: true, models: ["grok-4.7", "auto"], error: "boom" },
        { id: "codebuddy-code", installed: true, models: ["glm-5", "claude-sonnet-4-6"] },
        { id: "cbc", installed: true, models: ["deepseek-v3.2"] },
      ],
      DEFAULT_ACP_ALIAS,
    );
    expect(Object.keys(map).sort()).toEqual(["codebuddy", "cursor", "grok"]);
    expect(map.codebuddy.rawModels).toEqual(["deepseek-v3.2"]);
    expect(map.grok.rawModels).toEqual(["ergou-grok-4.6", "grok-4.7", "grok-4.7-fast"]);
    expect(map.grok.models).toEqual(map.grok.rawModels);
    expect(map.grok.defaultModel).toBe("");
    expect(map.grok.efforts).toEqual(["low", "high"]);
    expect(map.grok.defaultEffort).toBe("high");
    expect(map.grok.modelEfforts["grok-4.7"]).toEqual(["low", "high"]);
    expect(map.cursor.rawModels).toEqual(["grok-4.7", "auto"]);
    expect(map.cursor.error).toBe("boom");
    expect(map.cursor.installed).toBe(true);
  });
});

describe("extractLiveAcpCatalog", () => {
  const grokSession = {
    address: "a3",
    acp: true,
    agent: "grok-build",
    model: "ergou-grok-4.6",
    config_options: [
      {
        id: "model",
        category: "model",
        currentValue: "grok-4.7",
        options: [{ value: "grok-4.7" }, { value: "ergou-grok-4.6" }, { value: "default" }, { value: "grok-4.7-fast" }],
      },
      { id: "reasoning_effort", currentValue: "high", options: [{ value: "low" }, { value: "high" }] },
    ],
  };
  const cursorSession = {
    address: "a7",
    acp: true,
    program: { key: "cursor-agent" },
    config_options: [
      { id: "model", options: [{ value: "auto" }, { value: "grok-4.7-high" }] },
    ],
  };
  const terminalRec = { address: "t1", acp: false, agent: "grok", model: "grok-4.7" };

  test("harvests grok/cursor models from local ACP sessions with aliasing and noise filtering", () => {
    const cat = extractLiveAcpCatalog([grokSession, cursorSession, terminalRec, null], "", DEFAULT_ACP_ALIAS);
    expect(Object.keys(cat).sort()).toEqual(["cursor", "grok"]);
    expect(cat.grok.rawModels).toEqual(["grok-4.7", "ergou-grok-4.6", "grok-4.7-fast"]);
    expect(cat.grok.defaultModel).toBe("grok-4.7");
    expect(cat.grok.efforts).toEqual(["low", "high"]);
    expect(cat.grok.defaultEffort).toBe("high");
    expect(cat.cursor.rawModels).toEqual(["auto", "grok-4.7-high"]);
  });

  test("falls back to rec.model when config_options lack a model entry", () => {
    const cat = extractLiveAcpCatalog([{ address: "a9", acp: true, agent: "grok", model: "grok-4.7" }], "", DEFAULT_ACP_ALIAS);
    expect(cat.grok.rawModels).toEqual(["grok-4.7"]);
    expect(cat.grok.defaultModel).toBe("grok-4.7");
  });

  test("scopes by machine: local extraction skips remote addresses and vice versa", () => {
    const wslGrok = { ...grokSession, address: "wsl/a3" };
    expect(extractLiveAcpCatalog([grokSession, wslGrok, cursorSession], "", DEFAULT_ACP_ALIAS).grok.rawModels).toEqual([
      "grok-4.7",
      "ergou-grok-4.6",
      "grok-4.7-fast",
    ]);
    const remote = extractLiveAcpCatalog([grokSession, wslGrok, cursorSession], "wsl", DEFAULT_ACP_ALIAS);
    expect(Object.keys(remote)).toEqual(["grok"]);
    expect(remote.grok.rawModels).toEqual(["grok-4.7", "ergou-grok-4.6", "grok-4.7-fast"]);
    expect(extractLiveAcpCatalog([grokSession, wslGrok], "vps", DEFAULT_ACP_ALIAS)).toEqual({});
  });
});

describe("mergeAgentCatalogs", () => {
  test("unions models deduplicated, prefers base defaults, and keeps errors", () => {
    const base = normalizeCatalogMap(
      [
        {
          id: "grok",
          installed: true,
          models: ["grok-4.7", "default"],
          defaultModel: "grok-4.7",
          efforts: ["low"],
          modelEfforts: { "grok-4.7": ["low"] },
          error: "stale",
        },
      ],
      DEFAULT_ACP_ALIAS,
    );
    const live = extractLiveAcpCatalog(
      [
        {
          address: "a1",
          acp: true,
          agent: "grok",
          model: "ergou-grok-4.6",
          config_options: [{ id: "model", options: [{ value: "ergou-grok-4.6" }, { value: "Tip:" }] }],
        },
      ],
      "",
      DEFAULT_ACP_ALIAS,
    );
    const merged = mergeAgentCatalogs(base, live);
    expect(merged.grok.rawModels).toEqual(["grok-4.7", "ergou-grok-4.6"]);
    expect(merged.grok.defaultModel).toBe("grok-4.7");
    expect(merged.grok.installed).toBe(true);
    expect(merged.grok.error).toBe("stale");
    expect(merged.grok.modelEfforts["grok-4.7"]).toEqual(["low"]);
  });

  test("creates entries from live-only agents", () => {
    const live = extractLiveAcpCatalog(
      [{ address: "a2", acp: true, agent: "cursor-agent", config_options: [{ id: "model", options: [{ value: "auto" }] }] }],
      "",
      DEFAULT_ACP_ALIAS,
    );
    const merged = mergeAgentCatalogs({}, live);
    expect(merged.cursor.rawModels).toEqual(["auto"]);
    expect(merged.cursor.installed).toBe(true);
  });
});

describe("needsCatalogFullProbe", () => {
  test("requires a full probe when snapshot is missing or not fullProbe", () => {
    expect(needsCatalogFullProbe(null, {})).toBe(true);
    expect(needsCatalogFullProbe({}, {})).toBe(true);
    expect(needsCatalogFullProbe({ fullProbe: false, agents: [] }, {})).toBe(true);
  });

  test("installed grok/cursor without error and 0 models triggers refresh", () => {
    const cat = normalizeCatalogMap(
      [
        { id: "grok", installed: true, models: [] },
        { id: "cursor", installed: true, models: ["auto"] },
      ],
      DEFAULT_ACP_ALIAS,
    );
    expect(needsCatalogFullProbe({ fullProbe: true, agents: [] }, cat)).toBe(true);
    const withModels = mergeAgentCatalogs(
      cat,
      extractLiveAcpCatalog(
        [{ address: "a1", acp: true, agent: "grok", model: "grok-4.7" }],
        "",
        DEFAULT_ACP_ALIAS,
      ),
    );
    expect(needsCatalogFullProbe({ fullProbe: true, agents: [] }, withModels)).toBe(false);
  });

  test("polluted cached grok/cursor entries trigger a full probe refresh", () => {
    const pollutedSnap = {
      fullProbe: true,
      agents: [
        { id: "cursor", installed: true, models: ["ergou-grok-4.6", "Model", "Default", "*", "grok-4.7"] },
        { id: "grok", installed: true, models: ["ergou-grok-4.6"] },
      ],
    };
    const cat = normalizeCatalogMap(pollutedSnap.agents, DEFAULT_ACP_ALIAS);
    expect(cat.cursor.models).toEqual(["ergou-grok-4.6", "grok-4.7"]);
    expect(needsCatalogFullProbe(pollutedSnap, cat)).toBe(true);
  });

  test("errored or missing grok/cursor entries do not trigger refresh", () => {
    const errored = normalizeCatalogMap([{ id: "grok", installed: true, models: [], error: "not authenticated" }], DEFAULT_ACP_ALIAS);
    expect(needsCatalogFullProbe({ fullProbe: true, agents: [] }, errored)).toBe(false);
    expect(needsCatalogFullProbe({ fullProbe: true, agents: [] }, { cursor: { installed: false, models: [] } })).toBe(false);
  });
});
