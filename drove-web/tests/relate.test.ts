import { expect, test } from "bun:test";
import { coordinatorHostLabel } from "../src/relate";

test("coordinatorHostLabel extracts built-in host prefixes including codebuddy aliases", () => {
  expect(coordinatorHostLabel({ coordinator: { host: "unknown", hostSession: "codebuddy-sess-1" } })).toBe("codebuddy");
  expect(coordinatorHostLabel({ coordinator: { host: "unknown", hostSession: "codebuddy-code_abc" } })).toBe("codebuddy-code");
  expect(coordinatorHostLabel({ coordinator: { host: "unknown", hostSession: "cbc-xyz" } })).toBe("cbc");
});
