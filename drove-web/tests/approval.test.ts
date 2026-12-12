import { expect, test } from "bun:test";
import { deriveTaskStatusBadge } from "../src/workbench";
import type { Task } from "../src/types";

test("the dashboard keeps an approved worker result distinct from a landed task", () => {
  const task = { id: "t1", status: "awaiting_approval" } as Task;
  const badge = deriveTaskStatusBadge(task, [], [task], key => key);
  expect(badge.label).toBe("status.awaiting_approval");
  expect(badge.token).not.toBe("done");
  expect(badge.pulse).toBe(false);
});
