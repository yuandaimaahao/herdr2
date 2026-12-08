import { describe, test, expect } from "bun:test";
import {
  isQuestionTool,
  extractStructuredBlockQuestion,
  extractChatFallbackQuestion,
  normalizePendingQuestion,
  createQuestionDraft,
  buildQuestionSubmission,
} from "../defaults/mods/peek/acp_model.js";
import {
  normalizePendingQuestion as normalizePendingQuestionFromModule,
  isQuestionTool as isQuestionToolFromModule,
} from "../defaults/mods/peek/question_model.js";

function turn(text: string, turnNo = 1) {
  return [
    { kind: "user", turn: turnNo, text: "go", ts_ms: 1 },
    { kind: "assistant", turn: turnNo, text, ts_ms: 2 },
  ];
}

describe("question model re-exports from acp_model.js", () => {
  test("acp_model.js re-exports the question_model.js API unchanged", () => {
    expect(isQuestionTool).toBe(isQuestionToolFromModule);
    expect(normalizePendingQuestion).toBe(normalizePendingQuestionFromModule);
    expect(isQuestionTool("ask_question", "")).toBe(true);
  });
});

describe("herdr-question structured blocks (Tier 2)", () => {
  test("single-question block with recommended option renders a chat_fallback card on an idle turn", () => {
    const entries = turn(
      [
        "部署方案分析完成，请通过下方卡片选择：",
        "",
        "```herdr-question",
        JSON.stringify({
          question: "选择哪种免费域名部署方案？",
          header: "部署",
          options: [
            { value: "cf", label: "Cloudflare Pages", description: "免服务器，全球 CDN", recommended: true },
            { value: "frp", label: "FRP 内网穿透", description: "需要一台公网服务器" },
          ],
        }),
        "```",
      ].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, "idle")!;
    expect(q.mode).toBe("chat_fallback");
    expect(q.request_id).toBe("chat-turn-1");
    expect(q.title).toBe("选择哪种免费域名部署方案？");
    expect(q.questions).toHaveLength(1);
    const q1 = q.questions[0];
    expect(q1.options.map((o: any) => o.value)).toEqual(["cf", "frp"]);
    expect(q1.options[0].recommended).toBe(true);
    expect(q1.options[0].description).toBe("免服务器，全球 CDN");

    const draft = createQuestionDraft(q);
    expect(draft.answers[q1.id].selected).toEqual(["cf"]);
    const sub = buildQuestionSubmission(q, draft)!;
    expect(sub.mode).toBe("chat_fallback");
    expect(sub.text).toBe("cf");
  });

  test("multi-question block with snake_case keys, string options, and default_value", () => {
    const entries = turn(
      [
        "```herdr-question",
        JSON.stringify({
          title: "上线前确认",
          questions: [
            { id: "q1", question: "启用哪些检查？", multi_select: true, options: ["lint", "tests"] },
            {
              id: "q2",
              question: "发布渠道",
              default_value: "canary",
              allow_custom: false,
              options: [
                { value: "canary", label: "灰度发布" },
                { value: "all", label: "全量发布" },
              ],
            },
          ],
        }),
        "```",
      ].join("\n"),
      3,
    );
    const q = normalizePendingQuestion(null, entries, "done")!;
    expect(q.title).toBe("上线前确认");
    expect(q.questions).toHaveLength(2);
    expect(q.questions[0].multi_select).toBe(true);
    expect(q.questions[0].options.map((o: any) => o.value)).toEqual(["lint", "tests"]);
    expect(q.questions[1].default_value).toBe("canary");

    const draft = createQuestionDraft(q);
    draft.answers[q.questions[0].id].selected = ["lint", "tests"];
    const sub = buildQuestionSubmission(q, draft)!;
    expect(sub.mode).toBe("chat_fallback");
    expect(sub.text).toContain("启用哪些检查？");
    expect(sub.text).toContain("lint; tests");
    expect(sub.text).toContain("canary");
  });

  test("herdr-choices and HERDR_QUESTION fence aliases parse identically", () => {
    for (const info of ["herdr-choices", "HERDR_QUESTION", "herdr-question"]) {
      const entries = turn("```" + info + '\n{"question":"继续吗？","options":["继续","停止"]}\n```');
      const q = extractStructuredBlockQuestion(entries, "idle");
      expect(q?.mode).toBe("chat_fallback");
      expect(q?.questions[0].options).toHaveLength(2);
    }
  });

  test("malformed JSON falls through to plain-text Tier 3 extraction", () => {
    const entries = turn(
      ["```herdr-question", "{broken json,,,", "```", "", "请选择部署方式：", "1. Docker 部署", "2. 裸机部署"].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, "done")!;
    expect(q.mode).toBe("chat_fallback");
    expect(q.questions).toHaveLength(1);
    expect(q.questions[0].question).toBe("请选择部署方式：");
    expect(q.questions[0].options.map((o: any) => o.value)).toEqual(["Docker 部署", "裸机部署"]);
  });

  test("malformed JSON with no plain-text fallback and empty-option blocks return null", () => {
    expect(extractStructuredBlockQuestion(turn("```herdr-question\n{oops\n```"), "idle")).toBeNull();
    expect(
      extractStructuredBlockQuestion(turn('```herdr-question\n{"question":"空选项","options":[]}\n```'), "idle"),
    ).toBeNull();
    expect(extractStructuredBlockQuestion(turn('```herdr-question\n{"questions":[]}\n```'), "idle")).toBeNull();
  });

  test("structured block is ignored while working, after a user reply, or on ended turns", () => {
    const entries = turn('```herdr-question\n{"question":"选哪个？","options":["A","B"]}\n```');
    expect(extractStructuredBlockQuestion(entries, "working")).toBeNull();
    expect(extractStructuredBlockQuestion(entries, "starting")).toBeNull();
    expect(extractStructuredBlockQuestion(entries, "ended")).toBeNull();
    const answered = [...entries, { kind: "user", turn: 1, text: "选 A", ts_ms: 3 }];
    expect(extractStructuredBlockQuestion(answered, "idle")).toBeNull();
  });
});

describe("plain-text choice prompts on finished turns (Tier 3)", () => {
  test("TRAE/grill-me Chinese A./B./C. list on st=done with closing 请选择 A/B/C", () => {
    const entries = turn(
      ["我整理了三个后续方向：", "A. 重构渲染管线 — 提升滚动性能", "B. 接入端到端测试 — 稳定回归", "C. 补充崩溃埋点 — 快速定位", "", "请选择 A/B/C"].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, "done")!;
    expect(q.mode).toBe("chat_fallback");
    expect(q.request_id).toBe("chat-turn-1");
    expect(q.questions).toHaveLength(1);
    const q1 = q.questions[0];
    expect(q1.options).toHaveLength(3);
    expect(q1.options[0].value).toBe("重构渲染管线");
    expect(q1.options[0].description).toBe("提升滚动性能");
    expect(q1.multi_select).toBe(false);

    const draft = createQuestionDraft(q);
    draft.answers[q1.id].selected = [q1.options[1].value];
    const sub = buildQuestionSubmission(q, draft)!;
    expect(sub.mode).toBe("chat_fallback");
    expect(sub.text).toContain("接入端到端测试");
  });

  test("English 1./2. list on st=idle with a which-question prompt", () => {
    const entries = turn(
      ["Which cache layer should we use for the workspace index?", "1. Redis - fast but needs ops", "2. SQLite - zero ops, embedded", "", "Reply with 1 or 2."].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, "idle")!;
    expect(q.questions).toHaveLength(1);
    expect(q.questions[0].options.map((o: any) => o.value)).toEqual(["Redis", "SQLite"]);
    expect(q.questions[0].options[0].description).toBe("fast but needs ops");
  });

  test("bold - **A.** 方案一：说明 style with closing cue only (st=idle)", () => {
    const entries = turn(
      ["考虑到时间成本：", "- **A.** 方案一：直接热更新，风险低", "- **B.** 方案二：完整重构，周期长", "", "请选择 A/B/C"].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, "idle")!;
    expect(q.questions).toHaveLength(1);
    const opts = q.questions[0].options;
    expect(opts[0].value).toBe("方案一");
    expect(opts[0].description).toBe("直接热更新，风险低");
    expect(opts[1].value).toBe("方案二");
    expect(opts[1].description).toBe("完整重构，周期长");
  });

  test("A) Label - Description, 选项 A：, and 方案 1： markers parse on st=done", () => {
    const entries = turn(
      ["请选择回滚策略：", "A) Rollback migration - reverts schema", "B) Forward fix - patches in place", "", "请回复字母"].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, "done")!;
    expect(q.questions[0].options.map((o: any) => o.value)).toEqual(["Rollback migration", "Forward fix"]);

    const zh = normalizePendingQuestion(
      null,
      turn(["想怎么处理这个告警？", "选项 A：立即扩容", "选项 B：降级限流", "", "请确认"].join("\n"), 2),
      "done",
    )!;
    expect(zh.questions[0].options.map((o: any) => o.value)).toEqual(["立即扩容", "降级限流"]);

    const plan = normalizePendingQuestion(null, turn(["方案 1：分批发布", "方案 2：一次性切换", "", "你倾向哪种方案？"], 1), "idle");
    expect(plan).toBeNull(); // options start at line 1: no cue precedes and trailing ask belongs to the tail
  });

  test("[1] (Recommended) prefix becomes the recommended flag and pre-selects in the draft", () => {
    const entries = turn(["部署到哪个环境？", "[1] (Recommended) 生产环境 — 蓝绿发布", "[2] 预发环境 — 先观察一天", "", "请选择"].join("\n"));
    const q = normalizePendingQuestion(null, entries, "idle")!;
    const q1 = q.questions[0];
    expect(q1.options[0].recommended).toBe(true);
    expect(q1.options[0].value).toBe("生产环境");
    expect(q1.options[0].description).toBe("蓝绿发布");
    const draft = createQuestionDraft(q);
    expect(draft.answers[q1.id].selected).toEqual(["生产环境"]);
  });

  test("multi-select is detected from a 可多选 closing line and joined with ; in the submission", () => {
    const entries = turn(["需要开启哪些模块？", "1. lint", "2. tests", "3. docs", "", "可多选，回复编号"].join("\n"));
    const q = normalizePendingQuestion(null, entries, "idle")!;
    expect(q.questions[0].multi_select).toBe(true);
    const draft = createQuestionDraft(q);
    draft.answers[q.questions[0].id].selected = ["lint", "docs"];
    const sub = buildQuestionSubmission(q, draft)!;
    expect(sub.text).toBe("lint; docs");
  });

  test("st=null finished turn still extracts, and an informational list above a real question is dropped", () => {
    const entries = turn(
      ["改动如下：", "1. 修复登录超时", "2. 增加重试", "", "请选择接下来做什么：", "A. 继续重构", "B. 先跑测试"].join("\n"),
    );
    const q = normalizePendingQuestion(null, entries, null)!;
    expect(q.questions).toHaveLength(1);
    expect(q.questions[0].question).toBe("请选择接下来做什么：");
    expect(q.questions[0].options.map((o: any) => o.value)).toEqual(["继续重构", "先跑测试"]);
  });

  test("chat fallback still extracts in strict mode (question tool + blocked) preserving legacy behavior", () => {
    const entries = [
      { kind: "user", turn: 1, text: "/plan 免费域名部署方案", ts_ms: 1 },
      { kind: "tool_call", turn: 1, id: "tc-1", title: "Run ask_question", status: "completed", ts_ms: 2 },
      {
        kind: "assistant",
        turn: 1,
        text: [
          "你想用这个域名主要实现哪些“免费白嫖”用途？",
          "- [1] (Recommended) 远程穿透内网与控制",
          "- [2] 自建订阅转换或代理辅助服务",
          "",
          "你的域名目前方便托管 DNS 到 Cloudflare 吗？",
          "- [1] (Recommended) 可以把域名的 DNS/NS 托管到 Cloudflare",
          "- [2] 暂时不想改 NS 到 Cloudflare",
        ].join("\n"),
        ts_ms: 3,
      },
    ];
    const q = normalizePendingQuestion(null, entries, "blocked")!;
    expect(q.mode).toBe("chat_fallback");
    expect(q.questions).toHaveLength(2);
    const sub = buildQuestionSubmission(q, createQuestionDraft(q))!;
    expect(sub.text).toContain("远程穿透内网与控制");
    expect(sub.text).toContain("Cloudflare");
    expect(extractChatFallbackQuestion(entries, "blocked")).toEqual(q);
  });
});

describe("informational lists must not become question cards", () => {
  test("已完成以下修改 numbered summary (st=done) returns null", () => {
    expect(
      normalizePendingQuestion(null, turn("已完成以下修改：\n1. 修复了登录超时\n2. 增加了重试逻辑\n3. 补充了日志"), "done"),
    ).toBeNull();
  });

  test("Changes made summary (st=idle) returns null", () => {
    expect(
      normalizePendingQuestion(null, turn("Changes made:\n1. Fixed the parser bug\n2. Added regression tests\n3. Updated docs"), "idle"),
    ).toBeNull();
  });

  test("long post-list prose after the options returns null", () => {
    const text = ["有两个方案：", "1. 方案一：xxx", "2. 方案二：yyy", "", "详细对比分析。".repeat(40)].join("\n");
    expect(normalizePendingQuestion(null, turn(text), "done")).toBeNull();
  });

  test("a user reply after the last assistant message returns null even with a clear question", () => {
    const entries = [
      ...turn("接下来怎么做？\nA. 先重构渲染层\nB. 先补齐单测\n\n请选择 A/B", 2),
      { kind: "user", turn: 2, text: "选 A", ts_ms: 3 },
    ];
    expect(normalizePendingQuestion(null, entries, "done")).toBeNull();
  });

  test("working/starting/ended states never produce a chat fallback card", () => {
    const entries = turn("请选择：\n1. Alpha\n2. Beta");
    expect(normalizePendingQuestion(null, entries, "working")).toBeNull();
    expect(normalizePendingQuestion(null, entries, "starting")).toBeNull();
    expect(normalizePendingQuestion(null, entries, "ended")).toBeNull();
  });

  test("inconsistent option markers and single-option groups return null", () => {
    expect(normalizePendingQuestion(null, turn("请选择：\n1. Alpha\nB. Beta"), "done")).toBeNull();
    expect(normalizePendingQuestion(null, turn("请选择：\n1. 仅此一项"), "done")).toBeNull();
  });

  test("elicitation (Tier 1) still wins over chat fallback", () => {
    const raw = {
      request_id: "q-1",
      session_id: "s-1",
      questions: [
        {
          id: "q1",
          question: "需要包含 MCP 支持吗？",
          options: [
            { value: "mcp", label: "安装 droid-agent[mcp] (推荐)" },
            { value: "base", label: "仅基础版" },
          ],
        },
      ],
    };
    const q = normalizePendingQuestion(raw, turn("```herdr-question\n{\"question\":\"覆盖我\",\"options\":[\"A\",\"B\"]}\n```"), "blocked")!;
    expect(q.mode).toBe("elicitation");
    expect(q.questions[0].question).toBe("需要包含 MCP 支持吗？");
    expect(buildQuestionSubmission(q, createQuestionDraft(q))).toEqual({
      mode: "elicitation",
      content: { q1: "mcp" },
    });
  });
});
