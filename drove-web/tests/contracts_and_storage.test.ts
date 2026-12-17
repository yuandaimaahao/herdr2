import { describe, expect, test } from "bun:test";
import { readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";
import {
  LAYOUT_KEY,
  RUN_KEY,
  SHOW_EXEC_KEY,
  SHOW_REVIEW_EDGES_KEY,
  SHOW_REVIEWERS_KEY,
  SHOW_WORKERS_KEY,
  SIDEBAR_KEY,
  STORAGE_KEYS,
  THEME_KEY,
  applyTheme,
  readFlag,
  readLayout,
  readStorageItem,
  readStoredRun,
  readTheme,
  resolveStorageKeys,
  writeFlag,
  writeLayout,
  writeStorageItem,
  writeStoredRun,
  writeTheme,
  type StorageLike,
  type ThemeRootLike,
} from "../src/storage";
import { EFFORTS } from "../src/types";
import { isCoHist, readSel, writeLocation, writeRun, writeSel } from "../src/workbench";

class MemoryStorage implements StorageLike {
  readonly data = new Map<string, string>();
  getItem(key: string): string | null {
    return this.data.has(key) ? this.data.get(key)! : null;
  }
  setItem(key: string, value: string): void {
    this.data.set(key, value);
  }
}

function parseRustStringEnums(rustSrc: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  const enumRe = /((?:#\[[^\]]+\]\s*)+)pub enum (\w+)\s*\{([\s\S]*?)\n\}/g;
  let match: RegExpExecArray | null;
  while ((match = enumRe.exec(rustSrc)) !== null) {
    const attrs = match[1];
    const name = match[2];
    const body = match[3];
    const renameAllMatch = /#\[serde\([^)]*rename_all\s*=\s*"([^"]+)"/.exec(attrs);
    if (!renameAllMatch) continue;
    const renameAll = renameAllMatch[1];

    const variants: string[] = [];
    let pendingRename: string | null = null;
    for (const rawLine of body.split("\n")) {
      const line = rawLine.replace(/\/\/.*$/, "").trim();
      if (!line) continue;
      if (line.startsWith("#[")) {
        const renameAttr = /#\[serde\([^)]*\brename\s*=\s*"([^"]+)"/.exec(line);
        if (renameAttr) pendingRename = renameAttr[1];
        continue;
      }
      const variantMatch = /^([A-Z][A-Za-z0-9]*)\s*,?$/.exec(line);
      if (!variantMatch) continue;
      const ident = variantMatch[1];
      if (pendingRename !== null) {
        variants.push(pendingRename);
        pendingRename = null;
      } else if (renameAll === "lowercase") {
        variants.push(ident.toLowerCase());
      } else if (renameAll === "snake_case") {
        variants.push(ident.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase());
      } else {
        throw new Error(`Unsupported serde(rename_all = "${renameAll}") on Rust enum ${name}`);
      }
    }
    out.set(name, [...new Set(variants)].sort());
  }
  return out;
}

function parseTsStringUnions(tsSrc: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  const typeRe = /export type (\w+)\s*=\s*([\s\S]*?);/g;
  let match: RegExpExecArray | null;
  while ((match = typeRe.exec(tsSrc)) !== null) {
    const name = match[1];
    const rhs = match[2];
    // Only collect pure string-literal unions (no identifier references like `MessageType | "dispatch"`).
    const withoutLiterals = rhs.replace(/"[^"]*"/g, "").replace(/\|/g, "").trim();
    if (withoutLiterals.length > 0) continue;
    const literals: string[] = [];
    const litRe = /"([^"]+)"/g;
    let litMatch: RegExpExecArray | null;
    while ((litMatch = litRe.exec(rhs)) !== null) {
      literals.push(litMatch[1]);
    }
    if (literals.length > 0) {
      out.set(name, [...new Set(literals)].sort());
    }
  }
  return out;
}

describe("storage.ts UI persistence & co-web:* -> drove-web:* migration", () => {
  test("resolves primary drove-web:* and legacy co-web:* keys symmetrically", () => {
    expect(resolveStorageKeys("drove-web:theme")).toEqual({
      primary: "drove-web:theme",
      legacy: "co-web:theme",
    });
    expect(resolveStorageKeys("co-web:theme")).toEqual({
      primary: "drove-web:theme",
      legacy: "co-web:theme",
    });
    expect(resolveStorageKeys("theme")).toEqual({
      primary: "drove-web:theme",
      legacy: "co-web:theme",
    });
  });

  test("falls back seamlessly from legacy co-web:* across all 8 workbench keys and writes drove-web:*", () => {
    const store = new MemoryStorage();

    // Seed legacy `co-web:*` keys only
    store.setItem("co-web:show-workers", "0");
    store.setItem("co-web:show-reviewers", "0");
    store.setItem("co-web:show-exec", "0");
    store.setItem("co-web:show-review-edges", "1");
    store.setItem("co-web:sidebar-collapsed", "1");
    store.setItem("co-web:layout", "layered-tb");
    store.setItem("co-web:run", "run_legacy_42");
    store.setItem("co-web:theme", "dark");
    store.setItem("co-web:lang", "en");

    expect(readFlag(SHOW_WORKERS_KEY, true, store)).toBe(false);
    expect(readFlag(SHOW_REVIEWERS_KEY, true, store)).toBe(false);
    expect(readFlag(SHOW_EXEC_KEY, true, store)).toBe(false);
    expect(readFlag(SHOW_REVIEW_EDGES_KEY, false, store)).toBe(true);
    expect(readFlag(SIDEBAR_KEY, false, store)).toBe(true);
    expect(readLayout(store)).toBe("layered-tb");
    expect(readStoredRun(store)).toBe("run_legacy_42");
    expect(readTheme(store)).toBe("dark");
    expect(readStorageItem(STORAGE_KEYS.lang, store)).toBe("en");

    // Writing updates canonical `drove-web:*` keys and takes precedence over stale `co-web:*` values
    writeFlag(SHOW_WORKERS_KEY, true, store);
    writeFlag(SHOW_REVIEW_EDGES_KEY, false, store);
    writeFlag(SIDEBAR_KEY, false, store);
    writeLayout("layered-lr", store);
    writeStoredRun("run_new_99", store);
    writeTheme("light", store);
    writeStorageItem(STORAGE_KEYS.lang, "zh", store);

    expect(store.getItem(SHOW_WORKERS_KEY)).toBe("1");
    expect(store.getItem(SHOW_REVIEW_EDGES_KEY)).toBe("0");
    expect(store.getItem(SIDEBAR_KEY)).toBe("0");
    expect(store.getItem(LAYOUT_KEY)).toBe("layered-lr");
    expect(store.getItem(RUN_KEY)).toBe("run_new_99");
    expect(store.getItem(THEME_KEY)).toBe("light");
    expect(store.getItem("drove-web:lang")).toBe("zh");

    expect(readFlag(SHOW_WORKERS_KEY, false, store)).toBe(true);
    expect(readFlag(SHOW_REVIEW_EDGES_KEY, true, store)).toBe(false);
    expect(readFlag(SIDEBAR_KEY, true, store)).toBe(false);
    expect(readLayout(store)).toBe("layered-lr");
    expect(readStoredRun(store)).toBe("run_new_99");
    expect(readTheme(store)).toBe("light");
    expect(readStorageItem(STORAGE_KEYS.lang, store)).toBe("zh");
  });

  test("returns safe defaults when storage is absent, corrupt, or throws", () => {
    const empty = new MemoryStorage();
    expect(readFlag(SHOW_WORKERS_KEY, true, empty)).toBe(true);
    expect(readFlag(SIDEBAR_KEY, false, empty)).toBe(false);
    expect(readLayout(empty)).toBe("layered-lr");
    expect(readTheme(empty)).toBe("system");
    expect(readStoredRun(empty)).toBe("");

    empty.setItem(LAYOUT_KEY, "bogus");
    empty.setItem(THEME_KEY, "neon");
    expect(readLayout(empty)).toBe("layered-lr");
    expect(readTheme(empty)).toBe("system");

    const broken: StorageLike = {
      getItem() {
        throw new Error("SecurityError");
      },
      setItem() {
        throw new Error("QuotaExceededError");
      },
    };
    expect(readFlag(SHOW_EXEC_KEY, true, broken)).toBe(true);
    expect(readLayout(broken)).toBe("layered-lr");
    expect(readTheme(broken)).toBe("system");
    expect(readStoredRun(broken)).toBe("");
    expect(() => writeTheme("dark", broken)).not.toThrow();
  });

  test("applyTheme updates data-theme attribute and clears it for system mode", () => {
    const root: ThemeRootLike = {
      dataset: {},
      removeAttribute(name: string) {
        if (name === "data-theme") delete this.dataset.theme;
      },
    };
    applyTheme("dark", root);
    expect(root.dataset.theme).toBe("dark");
    applyTheme("light", root);
    expect(root.dataset.theme).toBe("light");
    applyTheme("system", root);
    expect(root.dataset.theme).toBeUndefined();
  });
});

describe("workbench.ts URL & history state helpers", () => {
  test("isCoHist and readSel work in headless environment and with mocked window", () => {
    expect(isCoHist({ coSel: true, coSeq: 0 })).toBe(true);
    expect(isCoHist({ coSel: true, coSeq: "0" })).toBe(false);
    expect(isCoHist(null)).toBe(false);

    expect(readSel("?run=r1&sel=worker%3Aw1")).toBe("worker:w1");
    expect(readSel("?run=r1")).toBeNull();

    const prevWindow = (globalThis as Record<string, unknown>).window;
    try {
      let href = "http://127.0.0.1:7799/?run=r1";
      let state: unknown = { coSel: true, coSeq: 1 };
      const applyUrl = (nextState: unknown, nextPath: string) => {
        state = nextState;
        href = new URL(nextPath, "http://127.0.0.1:7799").toString();
      };
      (globalThis as Record<string, unknown>).window = {
        get location() {
          return new URL(href);
        },
        history: {
          get state() {
            return state;
          },
          pushState(s: unknown, _t: string, url: string) {
            applyUrl(s, url);
          },
          replaceState(s: unknown, _t: string, url: string) {
            applyUrl(s, url);
          },
        },
      };

      expect(writeSel("tsk_1", "push", { coSel: true, coSeq: 2 })).toBe(true);
      expect(readSel()).toBe("tsk_1");
      expect(writeSel("tsk_1", "push")).toBe(false);

      writeLocation({ page: "reviews", reviewTaskId: "tsk_2" }, "push");
      expect(href).toContain("page=reviews");
      expect(href).toContain("task=tsk_2");
      expect(state).toBeNull();

      writeRun("r2", true);
      expect(href).toBe("http://127.0.0.1:7799/?run=r2&page=reviews");
    } finally {
      if (prevWindow === undefined) delete (globalThis as Record<string, unknown>).window;
      else (globalThis as Record<string, unknown>).window = prevWindow;
    }
  });
});

describe("Rust <-> TypeScript Drove wire contract anti-drift guard", () => {
  test("every serialized enum in herdr-core/crates/herdr2/src/drove/types*.rs matches drove-web/src/types.ts 1:1", () => {
    const rustPath = resolve(import.meta.dir, "../../herdr-core/crates/herdr2/src/drove/types.rs");
    const rustTypesDir = resolve(import.meta.dir, "../../herdr-core/crates/herdr2/src/drove/types");
    const tsPath = resolve(import.meta.dir, "../src/types.ts");
    const rustSrc = [
      rustPath,
      ...readdirSync(rustTypesDir).filter((f) => f.endsWith(".rs")).sort().map((f) => resolve(rustTypesDir, f)),
    ]
      .map((path) => readFileSync(path, "utf-8"))
      .join("\n");
    const tsSrc = readFileSync(tsPath, "utf-8");

    const rustEnums = parseRustStringEnums(rustSrc);
    const tsUnions = parseTsStringUnions(tsSrc);

    const requiredEnums = [
      "Effort",
      "TaskStatus",
      "WorkerState",
      "Outcome",
      "FailureKind",
      "MessageType",
      "TriggerRule",
      "TaskPhase",
      "RunStatus",
      "Isolation",
      "RoleAccessMode",
      "ReviewMode",
      "ReviewCircuitStage",
      "VerifyMode",
      "WorkerCheckStatus",
      "SpecRevisionKind",
    ] as const;

    // Catch any brand-new `#[serde(rename_all = ...)] pub enum` added in Rust `drove/types*.rs`
    expect([...rustEnums.keys()].sort()).toEqual([...requiredEnums].sort());

    for (const enumName of requiredEnums) {
      const rustValues = rustEnums.get(enumName);
      const tsValues = tsUnions.get(enumName);
      expect(rustValues).toBeDefined();
      expect(tsValues).toBeDefined();
      expect({ enumName, values: tsValues }).toEqual({ enumName, values: rustValues });
    }

    expect([...EFFORTS].sort()).toEqual(rustEnums.get("Effort")!);
  });
});
