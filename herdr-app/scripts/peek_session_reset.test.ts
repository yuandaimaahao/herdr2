import { describe, test, expect } from "bun:test";
import { detectPtySessionReset } from "../defaults/mods/peek/acp_model.js";

// PTY conversation-view session resets: when a CLI terminal's foreground process is replaced,
// or its turn counter drops to 0 (in-process `/clear`), the warm `#peek` instance must drop
// stale entries immediately. Normal turn progress and initial baselines must never reset.
describe("detectPtySessionReset", () => {
  test("fires only on turn->0 and foreground pid changes", () => {
    // Turn dropped to 0 after being observed working: an in-process /clear reset.
    expect(detectPtySessionReset(3, 100, 0, 100, true)).toBe(true);
    // A fresh foreground process replaces a known one: a new CLI session.
    expect(detectPtySessionReset(3, 100, 4, 200, true)).toBe(true);
    // Normal progress never resets: turn increments with the same pid.
    expect(detectPtySessionReset(3, 100, 4, 100, true)).toBe(false);
    // Initial baseline capture: first observation, and 0 -> 0.
    expect(detectPtySessionReset(null, null, 0, 100, true)).toBe(false);
    expect(detectPtySessionReset(0, 100, 0, 100, true)).toBe(false);
    expect(detectPtySessionReset(null, null, 5, 100, true)).toBe(false);
    // Unknown pids on both sides are not a change.
    expect(detectPtySessionReset(3, null, 4, null, true)).toBe(false);
    // ACP sessions are never reset this way.
    expect(detectPtySessionReset(3, 100, 0, 100, false)).toBe(false);
  });
});
