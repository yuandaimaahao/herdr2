import type { LayoutKind } from "./types";

export type Theme = "system" | "light" | "dark";

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export interface ThemeRootLike {
  dataset: Record<string, string | undefined>;
  removeAttribute(name: string): void;
}

const PRIMARY_PREFIX = "drove-web:";
const LEGACY_PREFIX = "co-web:";

export const STORAGE_KEYS = {
  showWorkers: "drove-web:show-workers",
  showReviewers: "drove-web:show-reviewers",
  showExec: "drove-web:show-exec",
  showReviewEdges: "drove-web:show-review-edges",
  sidebarCollapsed: "drove-web:sidebar-collapsed",
  layout: "drove-web:layout",
  run: "drove-web:run",
  theme: "drove-web:theme",
  panelWidth: "drove-web:panel-width",
  streamFullDetails: "drove-web:stream-full-details",
  lang: "drove-web:lang",
} as const;

export const SHOW_WORKERS_KEY = STORAGE_KEYS.showWorkers;
export const SHOW_REVIEWERS_KEY = STORAGE_KEYS.showReviewers;
export const SHOW_EXEC_KEY = STORAGE_KEYS.showExec;
export const SHOW_REVIEW_EDGES_KEY = STORAGE_KEYS.showReviewEdges;
export const SIDEBAR_KEY = STORAGE_KEYS.sidebarCollapsed;
export const LAYOUT_KEY = STORAGE_KEYS.layout;
export const RUN_KEY = STORAGE_KEYS.run;
export const THEME_KEY = STORAGE_KEYS.theme;

export function resolveStorageKeys(key: string): { primary: string; legacy: string } {
  if (key.startsWith(PRIMARY_PREFIX)) {
    const suffix = key.slice(PRIMARY_PREFIX.length);
    return { primary: key, legacy: `${LEGACY_PREFIX}${suffix}` };
  }
  if (key.startsWith(LEGACY_PREFIX)) {
    const suffix = key.slice(LEGACY_PREFIX.length);
    return { primary: `${PRIMARY_PREFIX}${suffix}`, legacy: key };
  }
  return { primary: `${PRIMARY_PREFIX}${key}`, legacy: `${LEGACY_PREFIX}${key}` };
}

function resolveStorage(storage?: StorageLike | null): StorageLike | null {
  if (storage !== undefined) return storage;
  try {
    return typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null;
  } catch {
    return null;
  }
}

/**
 * Read a persisted UI setting from `"drove-web:*"`, falling back seamlessly to
 * legacy `"co-web:*"` when `"drove-web:*"` is not yet present.
 */
export function readStorageItem(key: string, storage?: StorageLike | null): string | null {
  const store = resolveStorage(storage);
  if (!store) return null;
  const { primary, legacy } = resolveStorageKeys(key);
  try {
    const current = store.getItem(primary);
    if (current !== null) return current;
    return store.getItem(legacy);
  } catch {
    return null;
  }
}

/** Always write to the canonical `"drove-web:*"` key. */
export function writeStorageItem(key: string, value: string, storage?: StorageLike | null): void {
  const store = resolveStorage(storage);
  if (!store) return;
  const { primary } = resolveStorageKeys(key);
  try {
    store.setItem(primary, value);
  } catch {
    /* per session */
  }
}

export function readFlag(key: string, fallback: boolean, storage?: StorageLike | null): boolean {
  const v = readStorageItem(key, storage);
  return v === null ? fallback : v === "1";
}

export function writeFlag(key: string, value: boolean, storage?: StorageLike | null): void {
  writeStorageItem(key, value ? "1" : "0", storage);
}

export function readLayout(storage?: StorageLike | null): LayoutKind {
  const v = readStorageItem(LAYOUT_KEY, storage);
  return v === "layered-tb" ? "layered-tb" : "layered-lr";
}

export function writeLayout(layout: LayoutKind, storage?: StorageLike | null): void {
  writeStorageItem(LAYOUT_KEY, layout, storage);
}

export function readTheme(storage?: StorageLike | null): Theme {
  const v = readStorageItem(THEME_KEY, storage);
  return v === "light" || v === "dark" ? v : "system";
}

export function writeTheme(theme: Theme, storage?: StorageLike | null): void {
  writeStorageItem(THEME_KEY, theme, storage);
}

export function applyTheme(theme: Theme, root?: ThemeRootLike | null): void {
  const el =
    root !== undefined
      ? root
      : typeof document !== "undefined"
        ? (document.documentElement as unknown as ThemeRootLike)
        : null;
  if (!el) return;
  if (theme === "system") el.removeAttribute("data-theme");
  else el.dataset.theme = theme;
}

export function readStoredRun(storage?: StorageLike | null): string {
  return readStorageItem(RUN_KEY, storage) ?? "";
}

export function writeStoredRun(runId: string, storage?: StorageLike | null): void {
  writeStorageItem(RUN_KEY, runId, storage);
}
