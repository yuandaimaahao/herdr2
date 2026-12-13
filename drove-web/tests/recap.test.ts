import { expect, test } from "bun:test";
import { fetchRunRecap } from "../src/api";

test("coordinator recap uses a bounded, read-only snapshot and rejects stale or legacy responses", async () => {
  const globals = globalThis as Record<string, unknown>;
  const oldWindow = globals.window;
  const oldFetch = globalThis.fetch;
  const id = "worker-host/run_1";
  const action = { kind: "inspect_task", taskId: "worker-host/tsk_1", recommendation: "repair" };
  const snapshot = {
    metrics: { attempts: 4, retries: 1, cost: null, bottleneck: { taskId: action.taskId, waiting: 3 } },
    batches: [{ id: "batch_1", completed: 1, state: "stopped", items: [{ taskId: action.taskId }] }],
    notice: { id: "notice_1", acknowledgedAt: null },
    run: { id }, recap: true, nextActions: [action],
    tasks: [{ id: action.taskId, status: "failed", summary: null, key: "compile" }],
    omitted: { tasks: 1, actions: 0, messages: 0 },
  };
  const controller = new AbortController();
  try {
    globals.window = {};
    let reply: unknown = snapshot;
    globals.fetch = async (url: string, opts: RequestInit) => {
      expect(url).toBe("/api/runs/worker-host%2Frun_1/wait?now=1&recap=8");
      expect(opts.method ?? "GET").toBe("GET");
      expect(opts.signal).toBe(controller.signal);
      return Response.json(reply);
    };
    const result = await fetchRunRecap(id, controller.signal);
    expect(result.nextActions[0]).toEqual(action);
    expect(result.metrics?.bottleneck?.waiting).toBe(3);
    expect(result.metrics?.cost).toBeNull();
    expect(result.batches?.[0].completed).toBe(1);
    expect(result.notice?.id).toBe("notice_1");
    expect(result.omitted.tasks).toBe(1);
    for (reply of [{ run: { id }, tasks: [] }, { ...snapshot, run: { id: "run_2" } }]) {
      await expect(fetchRunRecap(id, controller.signal)).rejects.toThrow("Run recap unavailable");
    }
  } finally {
    globalThis.fetch = oldFetch;
    if (oldWindow === undefined) delete globals.window;
    else globals.window = oldWindow;
  }
});
