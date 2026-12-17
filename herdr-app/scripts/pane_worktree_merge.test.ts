import { test, expect } from "bun:test";
import { loadStrippedMod } from "./test_harness.ts";

const trFor = (lang: string) => (en: string, zh: string) => (lang === "zh-CN" ? zh : en);

async function load() {
  return loadStrippedMod(
    "../defaults/mods/pane/worktree_merge.js",
    [],
    [],
    ["isSessionWorktree", "mergeSessionWorktree"],
  );
}

async function callWith(lang: string, reply: { code: number; stdout?: string; stderr?: string } | Error) {
  const api = await load();
  const calls: string[][] = [];
  const h2 = async (args: string[]) => {
    calls.push(args);
    if (reply instanceof Error) throw reply;
    return { code: reply.code, stdout: reply.stdout ?? "", stderr: reply.stderr ?? "" };
  };
  const run = () => null;
  return { api, calls, h2, run, tr: trFor(lang) };
}

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";

  test(`${lang} detects session worktrees only with a worktree path`, async () => {
    const { isSessionWorktree } = await load();
    expect(isSessionWorktree({ lineage: { kind: "session", worktree_path: "/state/wt/a1" } })).toBe(true);
    expect(isSessionWorktree({ lineage: { kind: "session", worktree_path: "" } })).toBe(false);
    expect(isSessionWorktree({ lineage: { kind: "fork", worktree_path: "/state/wt/a1" } })).toBe(false);
    expect(isSessionWorktree({ lineage: { kind: "session" } })).toBe(false);
    expect(isSessionWorktree(null)).toBe(false);
  });

  test(`${lang} invokes worktree merge with machine forwarding and parses JSON`, async () => {
    const mod = await load();
    const calls: string[][] = [];
    const h2 = async (args: string[]) => {
      calls.push(args);
      return { code: 0, stdout: JSON.stringify({ status: "up_to_date", targetBranch: "main" }), stderr: "" };
    };
    const res = await mod.mergeSessionWorktree({ address: "t3", machine: "builder", h2, run: () => null, tr: trFor(lang) });
    expect(calls).toEqual([["worktree", "merge", "t3", "--on", "builder"]]);
    expect(res.ok).toBe(true);
    expect(res.status).toBe("up_to_date");
    expect(res.detail.status).toBe("up_to_date");
    expect(res.message.toLowerCase()).toContain(zh ? "无需合并" : "nothing to merge");

    const inferred = await load();
    const inferredCalls: string[][] = [];
    await inferred.mergeSessionWorktree({
      address: "builder/t7",
      h2: async (args: string[]) => {
        inferredCalls.push(args);
        return { code: 0, stdout: JSON.stringify({ status: "up_to_date", targetBranch: "main" }), stderr: "" };
      },
      run: () => null,
      tr: trFor(lang),
    });
    expect(inferredCalls).toEqual([["worktree", "merge", "t7", "--on", "builder"]]);
  });

  test(`${lang} formats merged with rebase and deferred cleanup details`, async () => {
    const { api, h2, run, tr } = await callWith(lang, {
      code: 0,
      stdout: JSON.stringify({
        status: "merged",
        targetBranch: "main",
        landedCommit: "abcdef1234567890",
        rebased: true,
        cleanupDeferred: true,
        worktreeCleaned: false,
      }),
    });
    const res = await api.mergeSessionWorktree({ address: "a1", h2, run, tr });
    expect(res.ok).toBe(true);
    expect(res.status).toBe("merged");
    expect(res.detail.landedCommit).toBe("abcdef1234567890");
    if (zh) {
      expect(res.message).toContain("已将会话 worktree 合回 main");
      expect(res.message).toContain("已自动变基");
      expect(res.message).toContain("关闭会话时自动清理");
      expect(res.message).toContain("abcdef123456");
    } else {
      expect(res.message).toContain("Merged session worktree into main");
      expect(res.message).toContain("auto-rebased");
      expect(res.message).toContain("cleans up when the session closes");
      expect(res.message).toContain("abcdef123456");
    }
  });

  test(`${lang} formats up_to_date`, async () => {
    const { api, h2, run, tr } = await callWith(lang, {
      code: 0,
      stdout: JSON.stringify({ status: "up_to_date", targetBranch: "main" }),
    });
    const res = await api.mergeSessionWorktree({ address: "a1", h2, run, tr });
    expect(res.ok).toBe(true);
    expect(res.status).toBe("up_to_date");
    expect(res.message).toContain(zh ? "已在主分支中" : "already contained");
  });

  test(`${lang} formats dirty_worktree with files`, async () => {
    const { api, h2, run, tr } = await callWith(lang, {
      code: 0,
      stdout: JSON.stringify({ status: "dirty_worktree", files: ["src/a.rs", "README.md"], targetBranch: "main" }),
    });
    const res = await api.mergeSessionWorktree({ address: "a1", h2, run, tr });
    expect(res.ok).toBe(false);
    expect(res.status).toBe("dirty_worktree");
    expect(res.message).toContain("src/a.rs, README.md");
    expect(res.message).toContain(zh ? "未提交改动" : "uncommitted changes");
  });

  test(`${lang} formats manual_required with reason and files`, async () => {
    const { api, h2, run, tr } = await callWith(lang, {
      code: 0,
      stdout: JSON.stringify({ status: "manual_required", reason: "origin checkout is dirty", files: ["src/b.rs"] }),
    });
    const res = await api.mergeSessionWorktree({ address: "a1", h2, run, tr });
    expect(res.ok).toBe(false);
    expect(res.status).toBe("manual_required");
    expect(res.message).toContain("origin checkout is dirty");
    expect(res.message).toContain("src/b.rs");
    expect(res.message).toContain(zh ? "需手动处理" : "Manual integration required");
  });

  test(`${lang} formats conflict_delegated and conflict`, async () => {
    const delegated = await callWith(lang, {
      code: 0,
      stdout: JSON.stringify({
        status: "conflict_delegated",
        files: ["src/c.rs"],
        promptSent: true,
        recoveryRef: "refs/herdr2/recovery/x",
        targetBranch: "main",
      }),
    });
    const r1 = await delegated.api.mergeSessionWorktree({ address: "a1", h2: delegated.h2, run: delegated.run, tr: delegated.tr });
    expect(r1.ok).toBe(false);
    expect(r1.status).toBe("conflict_delegated");
    expect(r1.message).toContain("src/c.rs");
    expect(r1.message).toContain(zh ? "冲突已交给当前会话" : "handed to the live session");
    expect(r1.message).toContain("refs/herdr2/recovery/x");

    const conflict = await callWith(lang, {
      code: 0,
      stdout: JSON.stringify({
        status: "conflict",
        files: ["src/d.rs", "src/e.rs"],
        recoveryRef: "refs/herdr2/recovery/y",
        targetBranch: "main",
      }),
    });
    const r2 = await conflict.api.mergeSessionWorktree({ address: "a1", h2: conflict.h2, run: conflict.run, tr: conflict.tr });
    expect(r2.ok).toBe(false);
    expect(r2.status).toBe("conflict");
    expect(r2.message).toContain("src/d.rs, src/e.rs");
    expect(r2.message).toContain(zh ? "合并冲突" : "Merge conflicts");
    expect(r2.message).toContain("refs/herdr2/recovery/y");
  });

  test(`${lang} reports CLI errors and thrown failures`, async () => {
    const cliErr = await callWith(lang, {
      code: 1,
      stdout: "",
      stderr: JSON.stringify({ error: { message: "target has no session lineage" } }),
    });
    const r1 = await cliErr.api.mergeSessionWorktree({ address: "a1", h2: cliErr.h2, run: cliErr.run, tr: cliErr.tr });
    expect(r1.ok).toBe(false);
    expect(r1.status).toBe("error");
    expect(r1.message).toContain("target has no session lineage");
    expect(r1.message).toContain(zh ? "无法合回" : "Could not merge");

    const thrown = await callWith(lang, new Error("h2 not found"));
    const r2 = await thrown.api.mergeSessionWorktree({ address: "a1", h2: thrown.h2, run: thrown.run, tr: thrown.tr });
    expect(r2.ok).toBe(false);
    expect(r2.status).toBe("error");
    expect(r2.message).toContain("h2 not found");
  });
}
