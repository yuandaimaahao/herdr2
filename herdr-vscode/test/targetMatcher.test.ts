import { describe, expect, test } from "bun:test";
import { setUiLanguage } from "../src/i18n";
import {
  computePreRepoGapNotice,
  formatCheckpointDisplay,
  isCurrentCheckpoint,
  normalizeVisibleCheckpoints,
  rankWorkspaceTargets,
} from "../src/targetMatcher";

describe("Target session matching and checkpoint timeline formatting", () => {
  test("ranks live main sessions in the current workspace above pair-sub and other-folder sessions", () => {
    setUiLanguage("zh-CN");
    const agents = [
      {
        address: "a2",
        name: "pair-helper",
        cwd: "/tmp/ws-alpha",
        turn: 5,
        status: { state: "idle" },
        labels: { "pair.role": "sub" },
      },
      {
        address: "a9",
        name: "unrelated-repo",
        cwd: "/tmp/other-project",
        turn: 10,
        status: { state: "working" },
      },
    ];
    const terminals = [
      {
        address: "t1",
        name: "plain-shell",
        cwd: "/tmp/ws-alpha",
        turn: 0,
        status: { state: "idle" },
      },
      {
        address: "t3",
        name: "claude-main",
        cwd: "/tmp/ws-alpha/packages/core",
        turn: 4,
        status: { state: "done" },
      },
    ];

    const ranked = rankWorkspaceTargets(agents, terminals, "/tmp/ws-alpha", {
      toplevel: "/tmp/ws-alpha",
      commonDir: "/tmp/ws-alpha/.git",
      isWorktree: false,
    });

    expect(ranked.map((r) => r.address)).toEqual(["t3", "t1", "a2", "a9"]);
    expect(ranked[0].matchScope).toBe("workspace");
    expect(ranked[3].matchScope).toBe("other");
  });

  test("normalizes T0, strips wrapper tags, distinguishes AI vs manual bookmarks, and detects pre-repo gap", () => {
    setUiLanguage("zh-CN");
    const list = normalizeVisibleCheckpoints(
      [
        {
          turn: 3,
          session_turn: 4,
          ref_name: "refs/herdr2/checkpoints/s/t1/3",
          commit_oid: "ccc",
          label: "修复鉴权前",
          label_source: "manual",
          prompt: "<USER_REQUEST>\n重构 auth\n</USER_REQUEST>",
          ts_ms: 300,
        },
        {
          turn: 2,
          session_turn: 3,
          ref_name: "refs/herdr2/checkpoints/s/t1/2",
          commit_oid: "bbb",
          prompt: "<USER_REQUEST>补充单元测试</USER_REQUEST><ADDITIONAL_METADATA>now</ADDITIONAL_METADATA>",
          label: "新增鉴权边界单测",
          label_source: "ai",
          ts_ms: 200,
        },
      ],
      true,
    );

    expect(list.map((c) => c.turn)).toEqual([0, 2, 3]);
    expect(list[0].synthetic).toBe(true);

    const d2 = formatCheckpointDisplay(list[1], 2);
    expect(d2.primary).toBe("补充单元测试");
    expect(d2.secondary).toBe("新增鉴权边界单测");
    expect(d2.isAiLabel).toBe(true);
    expect(d2.sessionTurn).toBe(3);

    const d3 = formatCheckpointDisplay(list[2], 3);
    expect(d3.primary).toBe("修复鉴权前");
    expect(d3.isAiLabel).toBe(false);
    // Manual bookmark at maxTurn stays restorable (not treated as non-restorable Current)
    expect(isCurrentCheckpoint(list[2], 3, 3)).toBe(false);
    expect(isCurrentCheckpoint(list[1], 2, 2)).toBe(true);

    const gap = computePreRepoGapNotice(list);
    expect(gap).toContain("T1");
    expect(gap).toContain("未生成文件快照");
  });
});
