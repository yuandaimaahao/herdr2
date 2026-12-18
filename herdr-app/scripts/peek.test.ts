import { describe, test, expect } from "bun:test";
import {
  isSyntheticCaller,
  parseUserEnvelope,
  splitMarkdownBlocks,
  cleanTerminalSnapshot,
  buildConversationItems,
  summarizeActivityGroup,
  summarizeToolTitle,
  normalizeThoughtText,
  thoughtPreview,
  parsePlanItems,
  parseTerminalShellBlocks,
  buildPtySessionBadges,
  toolIconPath,
  shortenPath,
  normalizeConfigOptions,
  filterConfigChoices,
  parseToolDetail,
  extractTurnChangedFiles,
  extractTurnFilePatch,
  resolveChangedFilePath,
  isAbsoluteFilePath,
  resolveEffortVisual,
  normalizeInboxItems,
  resolvePeerAddress,
  extractTranscriptPromptHistory,
  mergePromptHistory,
  historyCursorOffset,
  stepPromptHistory,
  resolveAcpAuthErrorAction,
  isCodexAgentRecord,
  normalizeAvailableCommands,
  detectComposerTrigger,
  buildCompletionItems,
  applyComposerCompletion,
  parseTaskSlashCommand,
  parsePairSlashCommand,
  supportsPairMain,
  isQuestionTool,
  formatAskingTitle,
  normalizePendingQuestion,
  createQuestionDraft,
  buildQuestionSubmission,
  linkifyFilePaths,
  parseClickableFileLink,
  looksLikeFilePath,
  resolveLinkPaths,
} from "../defaults/mods/peek/acp_model.js";
import {
  renderMermaidSvg,
  detectMermaidKind,
} from "@herdr/shared/mermaid_svg.js";
import {
  renderMathSvg,
  rewriteInlineMathInMarkdown,
} from "@herdr/shared/math_svg.js";

describe("parseUserEnvelope", () => {
  test("strips <h2 from=...> wrapper and preserves multi-line UTF-8 body", () => {
    const raw = `<h2 from="t8" reach="h2 send t8 when done or stuck">请联网检索 GLM-5.5\n重点包含：\n1) 发布时间\n2) 模型规格</h2>`;
    const parsed = parseUserEnvelope(raw, "t8");
    expect(parsed.from).toBe("t8");
    expect(parsed.reach).toBe("h2 send t8 when done or stuck");
    expect(parsed.body).toBe("请联网检索 GLM-5.5\n重点包含：\n1) 发布时间\n2) 模型规格");
  });

  test("extracts from attribute when entry.from is absent and unwraps nested envelopes", () => {
    const raw = `<h2 from="t3"><h2 from="t3">Check auth middleware</h2></h2>`;
    const parsed = parseUserEnvelope(raw, null);
    expect(parsed.from).toBe("t3");
    expect(parsed.body).toBe("Check auth middleware");
  });

  test("returns plain user text untouched", () => {
    const parsed = parseUserEnvelope("hello agent\nfix the build", null);
    expect(parsed.from).toBeNull();
    expect(parsed.body).toBe("hello agent\nfix the build");
  });

  test("ignores synthetic ppid caller ids so human messages are never marked delegated", () => {
    expect(isSyntheticCaller("ppid:42736")).toBe(true);
    expect(isSyntheticCaller("d9152abb89f9af269de4f9e537b55cc0/ppid:42736")).toBe(true);
    expect(isSyntheticCaller("t8")).toBe(false);
    expect(isSyntheticCaller("wsl/a2")).toBe(false);

    const parsed = parseUserEnvelope("你现在使用的是什么大模型？", "d9152abb89f9af269de4f9e537b55cc0/ppid:42736");
    expect(parsed.from).toBeNull();
    expect(parsed.body).toBe("你现在使用的是什么大模型？");

    const items = buildConversationItems([
      { kind: "user", turn: 1, from: "d9152abb89f9af269de4f9e537b55cc0/ppid:42736", text: "你现在使用的是什么大模型？", ts_ms: 10 },
      { kind: "assistant", turn: 1, text: "GLM-5.3-Flash", ts_ms: 20 },
    ]);
    expect(items[0]).toMatchObject({
      kind: "user",
      from: null,
      isDelegated: false,
      body: "你现在使用的是什么大模型？",
    });

    const queued = normalizeInboxItems([
      { id: 1, text: "follow up", from: "d9152abb89f9af269de4f9e537b55cc0/ppid:42736", queued_ms: 1700000000000 },
    ]);
    expect(queued[0]).toMatchObject({
      from: null,
      fromLabel: null,
      body: "follow up",
    });
  });
});

describe("splitMarkdownBlocks", () => {
  test("splits mixed prose and fenced code blocks while preserving languages", () => {
    const md = [
      "# Summary",
      "",
      "Here is the patch:",
      "",
      "```rust",
      "fn main() {",
      "    println!(\"ok\");",
      "}",
      "```",
      "",
      "Run verification:",
      "",
      "```bash",
      "cargo test",
      "```",
    ].join("\n");

    const blocks = splitMarkdownBlocks(md);
    expect(blocks).toEqual([
      { type: "prose", text: "# Summary\n\nHere is the patch:" },
      { type: "code", lang: "rust", code: "fn main() {\n    println!(\"ok\");\n}", closed: true },
      { type: "prose", text: "Run verification:" },
      { type: "code", lang: "bash", code: "cargo test", closed: true },
    ]);
  });

  test("handles unclosed streaming code fences", () => {
    const blocks = splitMarkdownBlocks("Streaming:\n```ts\nconst x = 1;");
    expect(blocks).toEqual([
      { type: "prose", text: "Streaming:" },
      { type: "code", lang: "ts", code: "const x = 1;", closed: false },
    ]);
  });
});

describe("buildConversationItems", () => {
  test("groups real multi-turn ACP entries into T3 Code items", () => {
    const entries = [
      {
        kind: "user",
        turn: 1,
        from: "t8",
        text: '<h2 from="t8" reach="h2 send t8">Inspect server routes</h2>',
        ts_ms: 1794884405000,
      },
      { kind: "thought", turn: 1, text: "Need to read router setup.", ts_ms: 1794884406000 },
      { kind: "tool_call", turn: 1, id: "tc-1", title: "Read src/router.rs", tool_kind: "read", status: "completed", ts_ms: 1794884407000 },
      { kind: "tool_call", turn: 1, id: "tc-2", title: "cargo check", tool_kind: "execute", status: "completed", ts_ms: 1794884408000 },
      { kind: "plan", turn: 1, items: ["Read router", "Check middleware"], ts_ms: 1794884409000 },
      {
        kind: "assistant",
        turn: 1,
        text: "All routes look good.\n\n```rust\nroute(\"/health\")\n```",
        ts_ms: 1794884410000,
      },
      { kind: "stderr", text: "warning: unused var", ts_ms: 1794884411000 },
      { kind: "stderr", text: "warning: dead code", ts_ms: 1794884412000 },
      { kind: "user", turn: 2, text: "Now add tests", ts_ms: 1794884420000 },
      { kind: "tool_call", turn: 2, id: "tc-3", title: "Edit tests/router.rs", tool_kind: "edit", status: "in_progress", ts_ms: 1794884421000 },
    ];

    const items = buildConversationItems(entries, "", true);
    expect(items.map((x) => x.kind)).toEqual([
      "user",
      "activity_group",
      "assistant",
      "stderr_group",
      "user",
      "activity_group",
    ]);

    const firstUser = items[0] as any;
    expect(firstUser.from).toBe("t8");
    expect(firstUser.body).toBe("Inspect server routes");

    const doneGroup = items[1] as any;
    expect(doneGroup.showSpeakerHeader).toBe(true);
    expect(doneGroup.defaultExpanded).toBe(false);
    expect(summarizeActivityGroup(doneGroup)).toBe("2 tool calls · 1 thought · 1 plan");

    const reply = items[2] as any;
    expect(reply.showSpeakerHeader).toBe(false);
    expect(reply.blocks).toHaveLength(2);
    expect(reply.blocks[1]).toMatchObject({ type: "code", lang: "rust" });

    const stderr = items[3] as any;
    expect(stderr.lineCount).toBe(2);

    const activeGroup = items[5] as any;
    expect(activeGroup.runningCount).toBe(1);
    expect(activeGroup.defaultExpanded).toBe(true);
    expect(summarizeActivityGroup(activeGroup)).toBe("Running: Edit tests/router.rs");
  });

  test("falls back to plain text when entries array is empty", () => {
    const items = buildConversationItems([], "Legacy plain output");
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({
      kind: "assistant",
      text: "Legacy plain output",
      showSpeakerHeader: true,
    });
  });
});

describe("helpers", () => {
  test("maps tool kinds and shortens cwd paths", () => {
    expect(toolIconPath("execute", "bash")).toBe("mods/workspace-chrome/terminal.svg");
    expect(toolIconPath("read", "Read file")).toBe("mods/workspace-chrome/file-text.svg");
    expect(toolIconPath("search", "web search")).toBe("mods/workspace-chrome/search.svg");
    expect(shortenPath("/home/user/repo", "/home/user")).toBe("~/repo");
    expect(shortenPath("/tmp/work", "/home/user")).toBe("/tmp/work");
  });
});

describe("normalizeConfigOptions & filterConfigChoices", () => {
  test("orders capability pills cleanly and resolves current labels", () => {
    const opts = normalizeConfigOptions(
      [
        {
          id: "mode",
          name: "Mode",
          category: "mode",
          kind: "select",
          current_value: "code",
          options: [
            { value: "architect", name: "Architect" },
            { value: "code", name: "Code" },
          ],
        },
        {
          id: "fast-mode",
          name: "Fast Mode",
          category: "model_config",
          kind: "boolean",
          current_value: true,
        },
        {
          id: "reasoning_effort",
          name: "Reasoning Effort",
          category: "thought_level",
          kind: "select",
          current_value: "high",
          options: [
            { value: "low", name: "Low" },
            { value: "high", name: "High", group: "Deep" },
          ],
        },
        {
          id: "model",
          name: "Model",
          category: "model",
          kind: "select",
          current_value: "gpt-5.4",
          options: [
            { value: "gpt-5.4", name: "GPT-5.4", description: "Flagship", group: "OpenAI" },
            { value: "gpt-5.3-codex", name: "GPT-5.3 Codex", group: "OpenAI" },
          ],
        },
      ],
      {},
    );

    expect(opts.map((o) => `${o.id}:${o.iconKind}:${o.pillLabel}`)).toEqual([
      "model:model:GPT-5.4",
      "reasoning_effort:thinking:High",
      "fast-mode:fast:Fast",
      "mode:mode:Code",
    ]);
    expect(opts[2].isNonDefault).toBe(true);

    expect(filterConfigChoices(opts[0].choices, "codex").map((c) => c.value)).toEqual(["gpt-5.3-codex"]);
    expect(filterConfigChoices(opts[0].choices, "flagship").map((c) => c.value)).toEqual(["gpt-5.4"]);
  });

  test("falls back to synthetic custom model option when adapter omits model options", () => {
    const opts = normalizeConfigOptions([], { model: "claude-sonnet-4" });
    expect(opts).toHaveLength(1);
    expect(opts[0]).toMatchObject({
      id: "model",
      shortLabel: "Model",
      iconKind: "model",
      pillLabel: "claude-sonnet-4",
      kind: "custom_text",
      currentValue: "claude-sonnet-4",
      currentLabel: "claude-sonnet-4",
    });
  });

  test("maps Claude bypassPermissions mode to dangerously-skip-permissions and synthesizes fallback modes", () => {
    const opts = normalizeConfigOptions(
      [
        {
          id: "mode",
          name: "Mode",
          category: "mode",
          kind: "select",
          current_value: "bypassPermissions",
          options: [
            { value: "default", name: "Manual" },
            { value: "bypassPermissions", name: "Bypass permissions" },
          ],
        },
      ],
      { agent: "claude" },
    );
    const modeOpt = opts.find((o) => o.id === "mode")!;
    expect(modeOpt.pillLabel).toBe("dangerously-skip-permissions");
    expect(filterConfigChoices(modeOpt.choices, "dangerously").map((c) => c.value)).toEqual(["bypassPermissions"]);
    expect(filterConfigChoices(modeOpt.choices, "skip").map((c) => c.value)).toEqual(["bypassPermissions"]);

    const synthesized = normalizeConfigOptions([], { agent: "claude", model: "sonnet", mode: "default" });
    const synthMode = synthesized.find((o) => o.id === "mode")!;
    expect(synthMode.choices.some((c) => c.value === "bypassPermissions" && c.name === "dangerously-skip-permissions")).toBe(true);
  });

  test("summarizes multi-line Codex tool titles, splits glued thought headings, and drops session/load replays", () => {
    const info = summarizeToolTitle("python3 - <<'PY'\nprint('hello')\nprint('world')\nPY");
    expect(info.summary).toBe("python3 - <<'PY'");
    expect(info.extraLines).toBe(3);
    expect(info.multiline).toBe(true);

    expect(normalizeThoughtText("**Preparing report****Adding final link**")).toBe(
      "**Preparing report**\n\n**Adding final link**",
    );

    const items = buildConversationItems([
      { kind: "user", turn: 1, from: "t8", text: "First prompt", ts_ms: 1 },
      { kind: "assistant", turn: 1, text: "First answer", ts_ms: 2 },
      // Historical replay artifacts emitted at start of resumed turn 2 with from=null
      { kind: "user", turn: 2, from: null, text: "First prompt", ts_ms: 3 },
      { kind: "assistant", turn: 2, text: "First answer", ts_ms: 4 },
      // Authoritative prompt for turn 2
      { kind: "user", turn: 2, from: "t8", text: "Follow-up prompt", ts_ms: 5 },
      { kind: "thought", turn: 2, text: "**Checking dates****Summarizing findings**", ts_ms: 6 },
      { kind: "tool_call", turn: 2, id: "tc-ml", title: "cat > out.txt <<'EOF'\nline 1\nline 2\nEOF", tool_kind: "execute", status: "completed", ts_ms: 7 },
      { kind: "assistant", turn: 2, text: "Follow-up answer", ts_ms: 8 },
    ]);

    expect(items.filter((x) => x.kind === "user").map((x: any) => x.body)).toEqual([
      "First prompt",
      "Follow-up prompt",
    ]);
    const grp = items.find((x) => x.kind === "activity_group") as any;
    expect(grp.steps[0]).toMatchObject({ kind: "thought", text: "**Checking dates**\n\n**Summarizing findings**" });
    expect(grp.steps[1]).toMatchObject({
      kind: "tool_call",
      summaryTitle: "cat > out.txt <<'EOF'",
      extraLines: 3,
      multiline: true,
    });
    expect(summarizeActivityGroup(grp)).not.toContain("\n");

    const singleToolGroup = {
      runningCount: 0,
      steps: [{ kind: "tool_call", title: "cat <<'EOF'\na\nb\nEOF", summaryTitle: "cat <<'EOF'", extraLines: 3 }],
    };
    expect(summarizeActivityGroup(singleToolGroup)).toBe("cat <<'EOF' (+3 lines)");

    // Program metadata alone identifies Claude Code ACP and exposes dangerously-skip-permissions.
    const claudeByProgram = normalizeConfigOptions([], { program: { name: "Claude Code" } });
    const claudeMode = claudeByProgram.find((o) => o.id === "mode")!;
    expect(claudeMode.choices.some((c) => c.value === "bypassPermissions" && c.name === "dangerously-skip-permissions")).toBe(true);
    expect(claudeMode.currentValue).toBe("bypassPermissions");
    expect(claudeMode.pillLabel).toBe("dangerously-skip-permissions");

    // Adapters with permission_mode but no native ACP mode expose Herdr2's permissions selector.
    const codexPerms = normalizeConfigOptions([], { agent: "codex", permission_mode: "approve-reads" });
    const permOpt = codexPerms.find((o) => o.id === "permissions")!;
    expect(permOpt.currentLabel).toBe("Approve reads");
    expect(permOpt.choices.some((c) => c.value === "dangerously-skip-permissions")).toBe(true);

    // Full 5-choice Claude mode list preserves all choices and maps bypassPermissions -> dangerously-skip-permissions.
    const fullClaude = normalizeConfigOptions(
      [
        {
          id: "mode",
          name: "Mode",
          category: "mode",
          kind: "select",
          current_value: "default",
          options: [
            { value: "default", name: "Manual", description: "Always ask before making changes" },
            { value: "acceptEdits", name: "Accept edits", description: "Automatically accept all file edits" },
            { value: "plan", name: "Plan", description: "Create a plan before making changes" },
            { value: "auto", name: "Auto", description: "Claude handles permission decisions" },
            { value: "bypassPermissions", name: "Bypass permissions", description: "Accepts all permissions" },
          ],
        },
      ],
      { agent: "claude" },
    );
    const fullMode = fullClaude.find((o) => o.id === "mode")!;
    expect(fullMode.choices.map((c) => c.value)).toEqual(["default", "acceptEdits", "plan", "auto", "bypassPermissions"]);
    expect(fullMode.choices[4]).toMatchObject({
      value: "bypassPermissions",
      name: "dangerously-skip-permissions",
      description: "Accepts all permissions",
    });

    // Alternate mode option ids (`permission_mode`, `approval_policy`) also normalize under `mode`.
    for (const altId of ["permission_mode", "approval_policy"]) {
      const altOpts = normalizeConfigOptions(
        [
          {
            id: altId,
            name: "Permissions",
            kind: "select",
            current_value: "default",
            options: [{ value: "default", name: "Manual" }],
          },
        ],
        { agent: "claude" },
      );
      const altMode = altOpts.find((o) => o.id === altId)!;
      expect(altMode.iconKind).toBe("mode");
      expect(altMode.choices.some((c) => c.value === "bypassPermissions" && c.name === "dangerously-skip-permissions")).toBe(true);
    }
  });

  test("hides unsupported or unavailable fast mode options while keeping supported ones", () => {
    const unavailableForModel = normalizeConfigOptions(
      [
        { id: "model", name: "Model", category: "model", kind: "select", current_value: "claude-sonnet-4-6", options: [{ value: "claude-sonnet-4-6", name: "Sonnet 4.6" }] },
        { id: "thought_level", name: "Effort", category: "thought_level", kind: "select", current_value: "high", options: [{ value: "high", name: "High" }] },
        {
          id: "fast",
          name: "Fast mode",
          category: "speed",
          kind: "boolean",
          current_value: false,
          description: "Faster responses on supported models — not available for the selected model",
        },
        { id: "mode", name: "Mode", category: "mode", kind: "select", current_value: "bypassPermissions", options: [{ value: "bypassPermissions", name: "Bypass" }] },
      ],
      { agent: "claude" },
    );
    expect(unavailableForModel.map((o) => o.id)).toEqual(["model", "thought_level", "mode"]);

    const unavailableForProvider = normalizeConfigOptions(
      [
        {
          id: "fast",
          name: "Fast mode",
          category: "speed",
          kind: "boolean",
          current_value: false,
          description: "Faster responses on supported models — not available on this API provider",
        },
      ],
      { agent: "claude" },
    );
    expect(unavailableForProvider.some((o) => o.id === "fast")).toBe(false);

    const disabledFlag = normalizeConfigOptions(
      [{ id: "fast-mode", name: "Fast Mode", kind: "boolean", current_value: false, supported: false }],
      { agent: "claude" },
    );
    expect(disabledFlag.some((o) => o.id === "fast-mode")).toBe(false);

    const supportedFast = normalizeConfigOptions(
      [
        {
          id: "fast",
          name: "Fast mode",
          category: "speed",
          kind: "boolean",
          current_value: false,
          description: "Faster responses on supported models",
        },
      ],
      { agent: "claude" },
    );
    expect(supportedFast.some((o) => o.id === "fast" && o.iconKind === "fast")).toBe(true);
  });
});

describe("PTY structured formatting & snapshot fallback", () => {
  test("cleanTerminalSnapshot strips wide dividers, NBSP, and blank runs", () => {
    const rule = "─".repeat(200);
    const blanks = "\n".repeat(100);
    const raw = `\n ▐▛███▛█   Claude Code\n${blanks}${rule}\n❯\u00a0Try "fix lint errors"\n${rule}\n  Model:\u00a0GLM-5.3\n\n\n`;
    const cleaned = cleanTerminalSnapshot(raw);
    expect(cleaned).not.toContain(rule);
    expect(cleaned).not.toContain("\u00a0");
    expect(cleaned).not.toContain("\n\n\n");
    expect(cleaned.split("\n")).toEqual([
      " ▐▛███▛█   Claude Code",
      "",
      '❯ Try "fix lint errors"',
      "  Model: GLM-5.3",
    ]);
  });

  test("returns empty state for idle turn-0 PTY agent and snapshot card for non-zero screen fallback", () => {
    const rawScreen = `${"─".repeat(60)}\n❯\u00a0Welcome to Claude Code\n${"─".repeat(60)}`;
    expect(
      buildConversationItems([], rawScreen, false, {
        isPty: true,
        how: "screen",
        turn: 0,
        isAgent: true,
      }),
    ).toEqual([]);

    const snap = buildConversationItems([], rawScreen, false, {
      isPty: true,
      how: "screen",
      turn: 1,
      isAgent: true,
    });
    expect(snap).toHaveLength(1);
    expect(snap[0]).toMatchObject({
      kind: "terminal_snapshot",
      turn: 1,
      text: "❯ Welcome to Claude Code",
      lineCount: 1,
    });
  });

  test("keeps indented fenced code inside numbered lists while splitting top-level fences", () => {
    const md = [
      "1. First step:",
      "",
      "   ```sh",
      "   cargo check",
      "   ```",
      "",
      "2. Second step.",
      "",
      "```rust",
      "fn top_level() {}",
      "```",
    ].join("\n");

    const blocks = splitMarkdownBlocks(md);
    expect(blocks).toEqual([
      {
        type: "prose",
        text: "1. First step:\n\n   ```sh\n   cargo check\n   ```\n\n2. Second step.",
      },
      {
        type: "code",
        lang: "rust",
        code: "fn top_level() {}",
        closed: true,
      },
    ]);
  });

  test("coalesces adjacent assistant entries per turn and marks only final turn reply", () => {
    const items = buildConversationItems([
      { kind: "user", turn: 1, text: "Check status", ts_ms: 100 },
      { kind: "assistant", turn: 1, text: "Working on part A.", ts_ms: 110 },
      { kind: "assistant", turn: 1, text: "Also checking part B.", ts_ms: 120 },
      { kind: "tool_call", turn: 1, id: "t1", title: "h2 ls", tool_kind: "execute", status: "completed", ts_ms: 130 },
      { kind: "assistant", turn: 1, text: "All done.", ts_ms: 140 },
    ]);

    expect(items.map((x) => x.kind)).toEqual(["user", "assistant", "activity_group", "assistant"]);
    const firstReply = items[1] as any;
    expect(firstReply.text).toBe("Working on part A.\n\nAlso checking part B.");
    expect(firstReply.isFinalTurnReply).toBe(false);
    const finalReply = items[3] as any;
    expect(finalReply.text).toBe("All done.");
    expect(finalReply.isFinalTurnReply).toBe(true);
  });

  test("extracts thought preview, parsed plans, tool detail, PTY badges, and interactive shell CommandBlocks", () => {
    expect(thoughtPreview("**Inspecting routes**\n\nMore details")).toBe("Inspecting routes");
    expect(parsePlanItems(["[x] Done step", "[~] Active step", "[ ] Next step"])).toEqual([
      { status: "completed", text: "Done step" },
      { status: "in_progress", text: "Active step" },
      { status: "pending", text: "Next step" },
    ]);

    const items = buildConversationItems([
      { kind: "thought", turn: 1, text: "**Plan verification**\nChecking build output", ts_ms: 1 },
      {
        kind: "tool_call",
        turn: 1,
        id: "t1",
        title: "cargo check",
        tool_kind: "execute",
        status: "completed",
        detail: "Finished `dev` profile in 1.2s",
        ts_ms: 2,
      },
      { kind: "plan", turn: 1, items: ["[x] Compile", "[ ] Test"], ts_ms: 3 },
    ]);
    const grp = items[0] as any;
    expect(grp.steps[0].preview).toBe("Plan verification");
    expect(grp.steps[1]).toMatchObject({
      detail: "Finished `dev` profile in 1.2s",
      expandable: true,
    });
    expect(grp.latestPlan.parsedItems).toHaveLength(2);

    const shellSnap = buildConversationItems([], "zzh@wsl:~/herdr2$ cargo test\nok: 10 passed\n$ git status\nclean", false, {
      isPty: true,
      how: "screen",
      turn: 1,
      isAgent: false,
    });
    expect(shellSnap[0]).toMatchObject({
      kind: "terminal_snapshot",
      shellBlocks: [
        { type: "command", command: "cargo test", output: "ok: 10 passed" },
        { type: "command", command: "git status", output: "clean" },
      ],
    });

    expect(
      buildPtySessionBadges(
        { model: "gpt-5.4", reasoning_effort: "high", mode: "never" },
        {},
      ).map((b) => `${b.iconKind}:${b.label}`),
    ).toEqual(["model:gpt-5.4", "thinking:High", "mode:never"]);
  });

  test("normalizes Cursor context option pill and strips zero-width fast label", () => {
    const cursorOpts = normalizeConfigOptions(
      [
        {
          id: "model",
          name: "Model",
          category: "model",
          kind: "select",
          current_value: "grok-4.7",
          options: [{ value: "grok-4.7", name: "Grok 4.7" }],
        },
        {
          id: "context",
          name: "Context",
          category: "model_config",
          kind: "select",
          current_value: "500k",
          options: [
            { value: "256k", name: "256K" },
            { value: "500k", name: "500K" },
          ],
        },
        {
          id: "reasoning_effort",
          name: "Effort",
          category: "thought_level",
          kind: "select",
          current_value: "high",
          options: [{ value: "high", name: "High" }],
        },
        {
          id: "fast",
          name: "Fast",
          category: "model_config",
          kind: "select",
          current_value: "false",
          options: [
            { value: "false", name: "Off" },
            { value: "true", name: "Fast\u200b\u200b" },
          ],
        },
      ],
      { agent: "cursor" },
    );

    expect(cursorOpts.map((o) => `${o.id}:${o.pillLabel}`)).toEqual([
      "model:Grok 4.7",
      "context:Ctx 500K",
      "reasoning_effort:High",
      "fast:Fast · Off",
    ]);
    const fastOpt = cursorOpts.find((o) => o.id === "fast")!;
    expect(fastOpt.isNonDefault).toBe(false);
    expect(fastOpt.choices[1].name).toBe("Fast");
  });

  test("resolves T3 Code effort bars, diff/command tool details, changed files, user fold summary, and TUI frame cleaning", () => {
    expect(resolveEffortVisual("low")).toEqual({ bars: 4, active: 1 });
    expect(resolveEffortVisual("medium")).toEqual({ bars: 4, active: 2 });
    expect(resolveEffortVisual("high")).toEqual({ bars: 4, active: 3 });
    expect(resolveEffortVisual("max")).toEqual({ bars: 4, active: 4 });
    expect(resolveEffortVisual("disabled")).toEqual({ bars: 4, active: 0 });
    expect(resolveEffortVisual("enabled")).toEqual({ bars: 4, active: 3 });
    expect(resolveEffortVisual("ultra")).toEqual({ bars: 4, active: 4 });
    expect(resolveEffortVisual("unknown")).toBeNull();

    const zcodeOpts = normalizeConfigOptions(
      [
        {
          id: "thought",
          name: "Thought Level",
          category: "thought_level",
          kind: "select",
          current_value: "max",
          options: [
            { value: "low", name: "low" },
            { value: "high", name: "high" },
            { value: "max", name: "max" },
          ],
        },
      ],
      { agent: "zcode" },
    );
    const zcodeThought = zcodeOpts.find((o) => o.id === "thought")!;
    expect(zcodeThought.name).toBe("Reasoning Effort");
    expect(zcodeThought.iconKind).toBe("thinking");
    expect(zcodeThought.pillLabel).toBe("Max");
    expect(zcodeThought.choices.map((c) => c.name)).toEqual(["Low", "High", "Max"]);
    expect(zcodeThought.effortVisual).toEqual({ bars: 4, active: 4 });

    const badges = buildPtySessionBadges({ model: "gpt-5.4", reasoning_effort: "high" }, {});
    expect((badges.find((b) => b.id === "reasoning") as any)?.effortVisual).toEqual({ bars: 4, active: 3 });

    const diffDetail = parseToolDetail({
      tool_kind: "edit",
      title: "Edit /repo/src/app.rs",
      detail: "--- /repo/src/app.rs\n+++ /repo/src/app.rs\n@@ -1,2 +1,2 @@\n- let x = 1;\n+ let x = 2;\n+ let y = 3;",
    });
    expect(diffDetail.mode).toBe("diff");
    expect(diffDetail.additions).toBe(2);
    expect(diffDetail.deletions).toBe(1);

    const cmdDetail = parseToolDetail({
      tool_kind: "execute",
      title: "cargo test -p app",
      detail: "cargo test -p app\n\ntest result: ok. 5 passed",
    });
    expect(cmdDetail.mode).toBe("command");
    expect(cmdDetail.command).toBe("cargo test -p app");
    expect(cmdDetail.output).toBe("test result: ok. 5 passed");

    const items = buildConversationItems(
      [
        {
          kind: "user",
          turn: 1,
          from: "t1",
          text: '<h2 from="t1"># Review PR\n\nPlease inspect `src/app.rs` carefully.</h2>',
          ts_ms: 100,
        },
        {
          kind: "tool_call",
          turn: 1,
          id: "e1",
          title: "Edit /repo/src/app.rs",
          tool_kind: "edit",
          status: "completed",
          detail: "--- /repo/src/app.rs\n+++ /repo/src/app.rs\n- old\n+ new\n+ extra",
          ts_ms: 110,
        },
        {
          kind: "assistant",
          turn: 1,
          text: "Updated `src/app.rs`.",
          ts_ms: 120,
        },
      ],
      "",
      false,
      { cwd: "/repo" },
    );

    const userItem = items[0] as any;
    expect(userItem.isDelegated).toBe(true);
    expect(userItem.foldSummary).toBe("Review PR");

    const finalReply = items[2] as any;
    expect(finalReply.changedFiles).toEqual({
      files: [{ path: "src/app.rs", additions: 2, deletions: 1 }],
      totalAdditions: 2,
      totalDeletions: 1,
    });

    const tui = [
      "╭────────────────────────╮",
      "│ ❯ Write tests          │",
      "│                        │",
      "╰────────────────────────╯",
      "│ standalone bar │",
    ].join("\n");
    const cleaned = cleanTerminalSnapshot(tui);
    expect(cleaned).toBe("❯ Write tests\n│ standalone bar │");
  });

  test("attaches checkpoint stats and rewind dividers across ACP and PTY turns", () => {
    const items = buildConversationItems(
      [
        { kind: "user", turn: 1, text: "Add helper", ts_ms: 10 },
        { kind: "assistant", turn: 1, text: "Added helper.", ts_ms: 20 },
        {
          kind: "checkpoint",
          turn: 1,
          ref_name: "refs/herdr2/checkpoints/default/a1/1",
          commit_oid: "abc",
          files: [{ path: "src/helper.rs", added: 14, deleted: 2, binary: false }],
          ts_ms: 25,
        },
        { kind: "rewind", to_turn: 1, restore_files: true, ts_ms: 30 },
      ],
      "",
      false,
      { cwd: "/repo" },
    );

    expect(items.length).toBe(3);
    const reply = items[1] as any;
    expect(reply.changedFiles).toEqual({
      checkpointTurn: 1,
      fromCheckpoint: true,
      totalAdditions: 14,
      totalDeletions: 2,
      files: [{ path: "src/helper.rs", additions: 14, deletions: 2 }],
    });
    expect(items[2]).toMatchObject({ kind: "rewind", to_turn: 1, restore_files: true });

    const ptyItems = buildConversationItems(
      [
        { kind: "user", turn: 1, text: "Fix bug", ts_ms: 10 },
        { kind: "assistant", turn: 1, text: "Fixed.", ts_ms: 20 },
      ],
      "",
      false,
      {
        isPty: true,
        checkpointsByTurn: [{ turn: 1, files: [{ path: "main.ts", added: 5, deleted: 1 }] }],
      },
    );
    expect((ptyItems[1] as any).changedFiles.checkpointTurn).toBe(1);
    expect((ptyItems[1] as any).changedFiles.totalAdditions).toBe(5);

    // Restoring at Turn A keeps Turn A & earlier turns and displays the rewind divider after Turn A.
    const rewoundA = buildConversationItems([
      { kind: "user", turn: 1, text: "Prompt A", ts_ms: 10 },
      { kind: "assistant", turn: 1, text: "Answer A", ts_ms: 20 },
      { kind: "rewind", to_turn: 1, restore_files: true, ts_ms: 30 },
    ]);
    expect(rewoundA.map((it: any) => it.kind)).toEqual(["user", "assistant", "rewind"]);
    expect((rewoundA[0] as any).turn).toBe(1);
    expect((rewoundA[1] as any).turn).toBe(1);
    expect((rewoundA[2] as any).to_turn).toBe(1);
  });

  test("renders handoff transcript banner and strips <herdr2-handoff> envelope", () => {
    const items = buildConversationItems([
      {
        kind: "handoff",
        turn: 0,
        handoff_kind: "side-chat",
        from_address: "a1",
        from_provider: "claude",
        from_turns: "1-3",
        ts_ms: 5,
      },
      {
        kind: "user",
        turn: 1,
        text: '<herdr2-handoff kind="side-chat" from="a1">\n# Context Handoff\nDetails\n</herdr2-handoff>\n\nCheck race condition in auth.rs',
        ts_ms: 10,
      },
      { kind: "assistant", turn: 1, text: "Found mutex ordering issue.", ts_ms: 20 },
    ]);

    expect(items.map((it: any) => it.kind)).toEqual(["handoff", "user", "assistant"]);
    expect(items[0]).toMatchObject({
      kind: "handoff",
      handoff_kind: "side-chat",
      from_address: "a1",
      from_provider: "claude",
      from_turns: "1-3",
    });
    expect((items[1] as any).body).toBe("Check race condition in auth.rs");
    expect((items[1] as any).handoff).toEqual({ kind: "side-chat", from: "a1" });
  });
});

describe("normalizeInboxItems", () => {
  test("strips <h2 from=...> envelope, resolves friendly sender labels, and formats previews", () => {
    const items = normalizeInboxItems(
      [
        { id: 101, text: "Check logs\nthen retry", queued_ms: 1700000000000 },
        { id: 102, text: '<h2 from="a2">\nRun integration tests\n</h2>', from: "a2", queued_ms: 1700000060000 },
      ],
      [{ address: "wsl/a2", name: "Tester" }],
      "wsl/a1",
    );
    expect(items).toHaveLength(2);
    expect(items[0]).toMatchObject({
      id: 101,
      index: 1,
      body: "Check logs\nthen retry",
      preview: "Check logs ↵ then retry",
      from: null,
      fromLabel: null,
    });
    expect(items[1]).toMatchObject({
      id: 102,
      index: 2,
      body: "Run integration tests",
      preview: "Run integration tests",
      from: "a2",
      fromLabel: "Tester (a2)",
    });
  });

  test("returns empty array when inbox is empty or missing", () => {
    expect(normalizeInboxItems(null)).toEqual([]);
    expect(normalizeInboxItems([])).toEqual([]);
  });
});

describe("resolvePeerAddress", () => {
  test("prefixes bare handoff source address with current remote machine", () => {
    expect(resolvePeerAddress("t22", "wsl/a4")).toBe("wsl/t22");
    expect(resolvePeerAddress("wsl/t22", "wsl/a4")).toBe("wsl/t22");
    expect(resolvePeerAddress("t22", "a4")).toBe("t22");
    expect(resolvePeerAddress("", "wsl/a4")).toBe("");
  });
});

describe("external changed file helpers", () => {
  test("resolveChangedFilePath resolves relative, external absolute, and tilde paths cleanly", () => {
    expect(isAbsoluteFilePath("/tmp/audit/a.py")).toBe(true);
    expect(isAbsoluteFilePath("src/main.rs")).toBe(false);
    expect(resolveChangedFilePath("src/agent.py", "/home/u/buildlink")).toBe("/home/u/buildlink/src/agent.py");
    expect(resolveChangedFilePath("/tmp/buildlink-audit-claude/harness.py", "/home/u/buildlink")).toBe(
      "/tmp/buildlink-audit-claude/harness.py",
    );
    expect(resolveChangedFilePath("~/notes/audit.md", "/home/u/buildlink", "/home/u", null)).toBe(
      "/home/u/notes/audit.md",
    );
    expect(resolveChangedFilePath("~/notes/audit.md", "/home/u/buildlink", "/home/u", "remote-box")).toBe(
      "~/notes/audit.md",
    );
    expect(resolveChangedFilePath("../other/foo.py", "/home/u/buildlink")).toBe("/home/u/other/foo.py");
  });

  test("extractTurnFilePatch collects multi-block proto.rs diffs and distinguishes create-only vs edited files", () => {
    const entries = [
      {
        kind: "tool_call",
        turn: 1,
        id: "c1",
        tool_kind: "edit",
        status: "completed",
        title: "Write /tmp/buildlink-audit-claude/x0_smoke.py",
        detail: "--- /tmp/buildlink-audit-claude/x0_smoke.py\n+++ /tmp/buildlink-audit-claude/x0_smoke.py\n+ print('hi')\n+ print('bye')",
      },
      {
        kind: "tool_call",
        turn: 1,
        id: "c2",
        tool_kind: "edit",
        status: "completed",
        title: "Edit /tmp/buildlink-audit-claude/harness.py",
        detail: [
          "/tmp/buildlink-audit-claude/harness.py",
          "",
          "--- /tmp/buildlink-audit-claude/harness.py",
          "+++ /tmp/buildlink-audit-claude/harness.py",
          "- old_a()",
          "+ new_a()",
          "",
          "--- /tmp/buildlink-audit-claude/harness.py",
          "+++ /tmp/buildlink-audit-claude/harness.py",
          "- old_b()",
          "+ new_b()",
        ].join("\n"),
      },
    ];

    const smoke = extractTurnFilePatch(entries, 1, "/tmp/buildlink-audit-claude/x0_smoke.py", "/home/u/buildlink");
    expect(smoke.isCreateOnly).toBe(true);
    expect(smoke.hasEdits).toBe(false);
    expect(smoke.patch).toContain("+ print('hi')");

    const harness = extractTurnFilePatch(entries, 1, "/tmp/buildlink-audit-claude/harness.py", "/home/u/buildlink");
    expect(harness.isCreateOnly).toBe(false);
    expect(harness.hasEdits).toBe(true);
    expect(harness.patch).toContain("- old_a()");
    expect(harness.patch).toContain("+ new_b()");
  });

  test("buildConversationItems preserves external edited files alongside git checkpoint files in the same turn", () => {
    const items = buildConversationItems(
      [
        { kind: "user", turn: 1, text: "Edit repo and tmp script", ts_ms: 10 },
        {
          kind: "tool_call",
          turn: 1,
          id: "e1",
          tool_kind: "edit",
          status: "completed",
          title: "Write /tmp/audit/repro.py",
          detail: "--- /tmp/audit/repro.py\n+++ /tmp/audit/repro.py\n+ x = 1\n+ y = 2",
          ts_ms: 15,
        },
        { kind: "assistant", turn: 1, text: "Done.", ts_ms: 20 },
        {
          kind: "checkpoint",
          turn: 1,
          files: [{ path: "src/lib.rs", added: 5, deleted: 1 }],
          ts_ms: 25,
        },
      ],
      "",
      false,
      { cwd: "/repo" },
    );
    const reply = items.find((i: any) => i.kind === "assistant") as any;
    expect(reply.changedFiles.files).toEqual([
      { path: "src/lib.rs", additions: 5, deletions: 1 },
      { path: "/tmp/audit/repro.py", additions: 2, deletions: 0 },
    ]);
    expect(reply.changedFiles.totalAdditions).toBe(7);
    expect(reply.changedFiles.totalDeletions).toBe(1);
  });

  test("buildConversationItems does not misclassify Windows or subdir-cwd in-repo files as external", () => {
    // 1) Windows mixed-slash / drive-case tool path matches cwd and becomes relative (not duplicated as external).
    const winItems = buildConversationItems(
      [
        { kind: "user", turn: 1, text: "Edit file", ts_ms: 10 },
        {
          kind: "tool_call",
          turn: 1,
          id: "e1",
          tool_kind: "edit",
          status: "completed",
          title: "Edit c:/Work/Proj/src/main.rs",
          detail: "--- c:/Work/Proj/src/main.rs\n+++ c:/Work/Proj/src/main.rs\n- old\n+ new",
          ts_ms: 15,
        },
        { kind: "assistant", turn: 1, text: "Done.", ts_ms: 20 },
        {
          kind: "checkpoint",
          turn: 1,
          files: [{ path: "src/main.rs", added: 1, deleted: 1 }],
          ts_ms: 25,
        },
      ],
      "",
      false,
      { cwd: "C:\\Work\\Proj" },
    );
    const winReply = winItems.find((i: any) => i.kind === "assistant") as any;
    expect(winReply.changedFiles.files).toEqual([{ path: "src/main.rs", additions: 1, deletions: 1 }]);

    // 2) Subdirectory cwd editing a sibling folder inside the same repo does not duplicate checkpoint path as external.
    const subItems = buildConversationItems(
      [
        { kind: "user", turn: 1, text: "Edit core", ts_ms: 10 },
        {
          kind: "tool_call",
          turn: 1,
          id: "e2",
          tool_kind: "edit",
          status: "completed",
          title: "Edit /work/herdr2/herdr-core/src/lib.rs",
          detail: "--- /work/herdr2/herdr-core/src/lib.rs\n+++ /work/herdr2/herdr-core/src/lib.rs\n- a\n+ b",
          ts_ms: 15,
        },
        { kind: "assistant", turn: 1, text: "Done.", ts_ms: 20 },
        {
          kind: "checkpoint",
          turn: 1,
          files: [{ path: "herdr-core/src/lib.rs", added: 1, deleted: 1 }],
          ts_ms: 25,
        },
      ],
      "",
      false,
      { cwd: "/work/herdr2/herdr-app" },
    );
    const subReply = subItems.find((i: any) => i.kind === "assistant") as any;
    expect(subReply.changedFiles.files).toEqual([{ path: "herdr-core/src/lib.rs", additions: 1, deletions: 1 }]);
  });
});

describe("prompt history helpers", () => {
  test("extractTranscriptPromptHistory keeps human prompts, skips delegated/empty handoffs, and collapses consecutive duplicates", () => {
    const entries = [
      { kind: "user", turn: 1, text: "First prompt", ts_ms: 10 },
      { kind: "assistant", turn: 1, text: "Ok", ts_ms: 20 },
      // Resumed replay artifact before authoritative turn 2 entry should be skipped.
      { kind: "user", turn: 2, text: "Replay noise", ts_ms: 25 },
      { kind: "user", turn: 2, from: "d915/ppid:1234", text: "Second prompt", ts_ms: 30 },
      { kind: "user", turn: 3, from: "t8", text: `<h2 from="t8">Delegated task from peer</h2>`, ts_ms: 40 },
      { kind: "user", turn: 4, text: `<herdr2-handoff kind="handoff" from="t1">ctx</herdr2-handoff>`, ts_ms: 50 },
      { kind: "user", turn: 5, text: `<herdr2-handoff kind="handoff" from="t1">ctx</herdr2-handoff>\nContinue refactor`, ts_ms: 60 },
      { kind: "user", turn: 6, text: "Continue refactor", ts_ms: 70 },
      { kind: "user", turn: 7, text: "First prompt", ts_ms: 80 },
    ];
    expect(extractTranscriptPromptHistory(entries)).toEqual([
      "First prompt",
      "Second prompt",
      "Continue refactor",
      "First prompt",
    ]);
  });

  test("mergePromptHistory reconciles transcript and local prompts without duplicates", () => {
    expect(mergePromptHistory(["A", "B", "C"], ["B", "C", "D"])).toEqual(["A", "B", "C", "D"]);
    expect(mergePromptHistory(["A", "B", "C"], ["A", "B"])).toEqual(["A", "B", "C"]);
    expect(mergePromptHistory(["A", "B", "C"], ["A", "B", "D"])).toEqual(["A", "B", "C", "D"]);
    expect(mergePromptHistory(["A"], ["A", "B", "C"])).toEqual(["A", "B", "C"]);
    expect(mergePromptHistory([], ["X", "X", "Y"])).toEqual(["X", "Y"]);
    expect(mergePromptHistory(["1", "2", "3", "4"], ["5"], 3)).toEqual(["3", "4", "5"]);

    // With baseLen anchors, re-sending an earlier prompt before transcript reload preserves order and never drops pending items.
    expect(
      mergePromptHistory(
        ["A", "B", "C"],
        [
          { text: "D", baseLen: 3 },
          { text: "C", baseLen: 3 },
        ],
      ),
    ).toEqual(["A", "B", "C", "D", "C"]);
    expect(
      mergePromptHistory(
        ["A", "B", "C", "D", "C"],
        [
          { text: "D", baseLen: 3 },
          { text: "C", baseLen: 3 },
        ],
      ),
    ).toEqual(["A", "B", "C", "D", "C"]);
    expect(
      mergePromptHistory(["A", "B", "C"], [{ text: "A", baseLen: 3 }]),
    ).toEqual(["A", "B", "C", "A"]);
  });

  test("stepPromptHistory matches CLI Up/Down semantics including draft preservation and cursor placement", () => {
    const history = ["first", "line 1\nline 2", "最新提示词"];

    // Down when not browsing is a no-op.
    const idleDown = stepPromptHistory({ index: -1, draft: "" }, history, "unsent draft", 1);
    expect(idleDown.handled).toBe(false);

    // First Up saves draft and recalls newest single-line prompt with cursor at end.
    const u1 = stepPromptHistory({ index: -1, draft: "" }, history, "unsent draft", -1);
    expect(u1).toEqual({
      handled: true,
      changed: true,
      index: 2,
      draft: "unsent draft",
      text: "最新提示词",
      cursor: "最新提示词".length,
    });

    // Second Up recalls multi-line prompt with cursor at 0 so a third Up never gets trapped.
    const u2 = stepPromptHistory(u1, history, u1.text, -1);
    expect(u2).toEqual({
      handled: true,
      changed: true,
      index: 1,
      draft: "unsent draft",
      text: "line 1\nline 2",
      cursor: 0,
    });

    // Third Up recalls oldest prompt.
    const u3 = stepPromptHistory(u2, history, u2.text, -1);
    expect(u3).toEqual({
      handled: true,
      changed: true,
      index: 0,
      draft: "unsent draft",
      text: "first",
      cursor: 5,
    });

    // Fourth Up clamps at oldest without wrapping.
    const u4 = stepPromptHistory(u3, history, u3.text, -1);
    expect(u4).toEqual({
      handled: true,
      changed: false,
      index: 0,
      draft: "unsent draft",
      text: "first",
      cursor: null,
    });

    // Down into multi-line prompt places cursor at end so subsequent Down moves forward immediately.
    const d1 = stepPromptHistory(u4, history, u4.text, 1);
    expect(d1).toEqual({
      handled: true,
      changed: true,
      index: 1,
      draft: "unsent draft",
      text: "line 1\nline 2",
      cursor: "line 1\nline 2".length,
    });

    const d2 = stepPromptHistory(d1, history, d1.text, 1);
    expect(d2.index).toBe(2);
    expect(d2.text).toBe("最新提示词");

    // Down past newest restores saved draft and exits history mode.
    const d3 = stepPromptHistory(d2, history, d2.text, 1);
    expect(d3).toEqual({
      handled: true,
      changed: true,
      index: -1,
      draft: "",
      text: "unsent draft",
      cursor: "unsent draft".length,
    });

    expect(historyCursorOffset("hello", -1)).toBe(5);
    expect(historyCursorOffset("a\nb", -1)).toBe(0);
    expect(historyCursorOffset("a\nb", 1)).toBe(3);
  });
});

describe("resolveAcpAuthErrorAction", () => {
  test("returns interactive Claude CLI setup action for Claude login / onboarding errors", () => {
    const act = resolveAcpAuthErrorAction(
      { agent: "claude", cwd: "D:\\Users\\u" },
      "Not logged in · Please run /login",
      false,
    );
    expect(act?.titleZh).toBe("Claude 需要先在 CLI 中完成登录");
    expect(act?.argv).toEqual(["claude"]);
    expect(act?.tabName).toBe("Claude CLI");
  });

  test("omits local terminal launch button for remote agents and ignores non-auth errors", () => {
    const remote = resolveAcpAuthErrorAction(
      { agent: "claude" },
      "Authentication required: Claude CLI onboarding is incomplete",
      true,
    );
    expect(remote?.argv).toBeNull();
    expect(resolveAcpAuthErrorAction({ agent: "claude" }, "Network connection reset", false)).toBeNull();

    const piAct = resolveAcpAuthErrorAction(
      { agent: "pi", cwd: "D:\\Users\\zhihao.zou" },
      "ACP session/new failed: Authentication required: Configure an API key or log in with an OAuth provider. (code -32000)",
      false,
    );
    expect(piAct?.titleZh).toBe("Pi 需要先配置登录或 API Key");
    expect(piAct?.argv).toEqual(["pi"]);
    expect(piAct?.tabName).toBe("Pi CLI");

    const cursorAct = resolveAcpAuthErrorAction(
      { agent: "cursor", cwd: "D:\\Users\\zhihao.zou" },
      "ACP session/new failed: Authentication required. Please run 'agent login' first, then call authenticate() with methodId 'cursor_login'. (code -32000)",
      false,
    );
    expect(cursorAct?.titleZh).toBe("Cursor 需要先登录");
    expect(cursorAct?.argv).toEqual(["cursor-agent", "login"]);
    expect(cursorAct?.tabName).toBe("Cursor Login");

    const grokAct = resolveAcpAuthErrorAction(
      { agent: "grok", cwd: "D:\\Users\\zhihao.zou" },
      "ACP session/new failed: Authentication required. Please run 'grok login' first. (code -32000)",
      false,
    );
    expect(grokAct?.titleZh).toBe("Grok 需要先登录");
    expect(grokAct?.argv).toEqual(["grok", "login"]);
    expect(grokAct?.tabName).toBe("Grok Login");
  });
});

describe("composer command and mention completions", () => {
  test("detects /, $, and @ triggers accurately without false positives", () => {
    expect(detectComposerTrigger("/")).toEqual({ trigger: "/", query: "", start: 0, end: 1, atPromptStart: true });
    expect(detectComposerTrigger("/comp")).toEqual({ trigger: "/", query: "comp", start: 0, end: 5, atPromptStart: true });
    expect(detectComposerTrigger("  /dr")).toEqual({ trigger: "/", query: "dr", start: 2, end: 5, atPromptStart: true });
    // After space, slash command token ends so user can type arguments or send
    expect(detectComposerTrigger("/compact focus on api")).toBeNull();
    // Path in the middle of prose should not open slash popup
    expect(detectComposerTrigger("read /etc/hosts")).toBeNull();
    // Email address should not open @ popup
    expect(detectComposerTrigger("mail dev@example.com")).toBeNull();
    // @ and $ trigger at prompt start or after whitespace
    expect(detectComposerTrigger("@")).toEqual({ trigger: "@", query: "", start: 0, end: 1, atPromptStart: true });
    expect(detectComposerTrigger("inspect @src/ma")).toEqual({ trigger: "@", query: "src/ma", start: 8, end: 15, atPromptStart: false });
    expect(detectComposerTrigger("run $dro")).toEqual({ trigger: "$", query: "dro", start: 4, end: 8, atPromptStart: false });
    // Respects explicit cursor offset before trailing text
    expect(detectComposerTrigger("/co extra", 3)).toEqual({ trigger: "/", query: "co", start: 0, end: 3, atPromptStart: true });
  });

  test("identifies Codex records and builds ranked completions for /, $, and @", () => {
    expect(isCodexAgentRecord({ agent: "codex" })).toBe(true);
    expect(isCodexAgentRecord({ argv: ["codex-acp"] })).toBe(true);
    expect(isCodexAgentRecord({ program: { key: "claude", name: "Claude Code" } })).toBe(false);

    const commands = normalizeAvailableCommands([
      { name: "plan", description: "Turn plan mode on." },
      { name: "compact", description: "Summarize conversation", input_hint: "[instructions]" },
      { name: "$pair", description: "Paired sub-agent helper" },
      { name: "$drove", description: "Multi-agent DAG orchestration" },
      { name: "mcp:herdr2:ls", description: "List running agents" },
    ]);
    const files = ["README.md", "src/main.rs", "src/acp/proto.rs"];

    // Slash lists commands first, then skills (drove* filtered by default), then mcp
    const slashAll = buildCompletionItems(detectComposerTrigger("/"), { commands, files, isCodex: true });
    expect(slashAll.map((i) => i.label)).toEqual(["/plan", "/compact", "$pair", "/mcp:herdr2:ls"]);

    // Slash query matches $pair skill cleanly and inserts $pair (not /$pair)
    const slashPair = buildCompletionItems(detectComposerTrigger("/pa"), { commands, files, isCodex: true });
    expect(slashPair[0].label).toBe("$pair");
    expect(slashPair[0].insertText).toBe("$pair ");

    // $ lists non-drove skills only
    const dollarItems = buildCompletionItems(detectComposerTrigger("$"), { commands, files, isCodex: true });
    expect(dollarItems.map((i) => i.label)).toEqual(["$pair"]);

    // Codex @ at prompt start surfaces commands, non-drove skills, and workspace files
    const codexAtStart = buildCompletionItems(detectComposerTrigger("@"), { commands, files, isCodex: true });
    expect(codexAtStart.some((i) => i.label === "/plan")).toBe(true);
    expect(codexAtStart.some((i) => i.label === "$pair")).toBe(true);
    expect(codexAtStart.some((i) => i.label === "$drove")).toBe(false);
    expect(codexAtStart.some((i) => i.label === "@README.md")).toBe(true);

    // Non-Codex @ surfaces workspace files ranked by basename match
    const claudeAt = buildCompletionItems(detectComposerTrigger("check @proto"), { commands, files, isCodex: false });
    expect(claudeAt.map((i) => i.label)).toEqual(["@src/acp/proto.rs"]);
  });

  test("applies completion cleanly without duplicating trailing spaces", () => {
    const trig = detectComposerTrigger("/co");
    expect(applyComposerCompletion("/co", trig, { insertText: "/compact " })).toEqual({
      text: "/compact ",
      cursor: 9,
    });

    const midTrig = detectComposerTrigger("check @pro please", 10);
    expect(applyComposerCompletion("check @pro please", midTrig, { insertText: "@src/acp/proto.rs " })).toEqual({
      text: "check @src/acp/proto.rs please",
      cursor: 24,
    });
  });
});

describe("peek mermaid rendering", () => {
  test("splits closed and streaming mermaid fences in assistant messages", () => {
    const closed = splitMarkdownBlocks(
      "Architecture:\n\n```mermaid\nflowchart LR\n  CLI --> Core\n  Core --> UI\n```\n\nDone.",
    );
    expect(closed).toEqual([
      { type: "prose", text: "Architecture:" },
      { type: "code", lang: "mermaid", code: "flowchart LR\n  CLI --> Core\n  Core --> UI", closed: true },
      { type: "prose", text: "Done." },
    ]);

    const streaming = splitMarkdownBlocks(
      "Generating:\n\n```mermaid\nsequenceDiagram\n  User->>Agent: ask",
    );
    expect(streaming).toEqual([
      { type: "prose", text: "Generating:" },
      { type: "code", lang: "mermaid", code: "sequenceDiagram\n  User->>Agent: ask", closed: false },
    ]);
  });

  test("renders mermaid diagrams to SVG data URLs across themes and handles fallback", () => {
    const src = "flowchart TD\n  A[CLI Chat] --> B[Peek Mod]\n  C[ACP Agent] --> B";
    expect(detectMermaidKind(src)).toBe("flowchart");

    const dark = renderMermaidSvg(src, {
      theme: { dark: true, background: "#0f1115", surface: "#171a21", foreground: "#e6edf3", muted: "#8b949e", border: "#30363d", accent: "#58a6ff" },
      scale: 1,
    });
    expect(dark.ok).toBe(true);
    expect(dark.label).toBe("Flowchart");
    expect(dark.width).toBeGreaterThan(0);
    expect(dark.height).toBeGreaterThan(0);
    expect(dark.dataUrl.startsWith("data:image/svg+xml,")).toBe(true);

    const zoomed = renderMermaidSvg(src, { theme: { dark: false }, scale: 1.5 });
    expect(zoomed.ok).toBe(true);
    expect(zoomed.width).toBeGreaterThan(dark.width);

    const invalid = renderMermaidSvg("unknownDiagram\n  A --> B", { theme: { dark: true } });
    expect(invalid.ok).toBe(false);
  });
});

describe("ACP question card model and spinner suppression", () => {
  test("maps ask_question tools to circle-help.svg and stops spinners once question is posed or turn ends", () => {
    expect(isQuestionTool("other", "Run ask_question")).toBe(true);
    expect(isQuestionTool("ask_question", 'Asking "Need MCP?"')).toBe(true);
    expect(toolIconPath("other", "Run ask_question")).toBe("mods/peek/circle-help.svg");
    expect(toolIconPath("ask_question", 'Asking "Need MCP?"')).toBe("mods/peek/circle-help.svg");

    const entries = [
      { kind: "user", turn: 1, text: "/plan 免费域名部署方案", ts_ms: 10 },
      { kind: "thought", turn: 1, text: "Context involves routing proxy deployment.", ts_ms: 11 },
      { kind: "tool_call", turn: 1, id: "tc-q", title: "Run ask_question", tool_kind: "other", status: "in_progress", ts_ms: 12 },
    ];

    // Case 1: Blocked waiting on pending_question -> runningCount MUST be 0, standalone question group has Asking "..."
    const waitingItems = buildConversationItems(entries, "", false, {
      hasPendingQuestion: true,
      questionTitle: "你想用这个域名主要实现哪些“免费白嫖”用途？",
    });
    for (const item of waitingItems) {
      if ((item as any).kind === "activity_group") {
        expect((item as any).runningCount).toBe(0);
        expect(summarizeActivityGroup(item as any)).not.toContain("Running:");
      }
    }
    const qGroup = waitingItems[waitingItems.length - 1] as any;
    const qStep = qGroup.steps[0];
    expect(qStep.status).toBe("waiting");
    expect(qStep.title).toBe('Asking "你想用这个域名主要实现哪些“免费白嫖”用途？"');

    // Case 2: Turn already ended with dangling `in_progress` tool call -> settled to completed, runningCount === 0
    const settledItems = buildConversationItems(entries, "", false);
    for (const item of settledItems) {
      if ((item as any).kind === "activity_group") {
        expect((item as any).runningCount).toBe(0);
        expect(summarizeActivityGroup(item as any)).not.toContain("Running:");
      }
    }
    const settledGroup = settledItems[settledItems.length - 1] as any;
    const settledStep = settledGroup.steps[0];
    expect(settledStep.status).toBe("completed");
  });

  test("normalizes elicitation and chat-fallback questions and builds submissions", () => {
    const rawElicitation = {
      request_id: "q-1",
      session_id: "s-1",
      tool_call_id: "tc-1",
      title: "请问安装 droid-agent (0.2.0) 时是否需要包含 MCP 支持？",
      questions: [
        {
          id: "q1",
          question: "请问安装 droid-agent (0.2.0) 时是否需要包含 MCP 支持？",
          multi_select: false,
          required: false,
          allow_custom: true,
          custom_field_id: "q1_other",
          other_sentinel: null,
          field_type: "string",
          options: [
            { value: "mcp", label: "安装 droid-agent[mcp] (含 MCP Server 支持，推荐)" },
            { value: "base", label: "仅安装基础版 droid-agent (不含 MCP)" },
          ],
        },
      ],
    };
    const norm = normalizePendingQuestion(rawElicitation, [], "blocked")!;
    expect(norm.mode).toBe("elicitation");
    const draft = createQuestionDraft(norm);
    expect(draft.answers.q1.selected).toEqual(["mcp"]);
    expect(buildQuestionSubmission(norm, draft)).toEqual({
      mode: "elicitation",
      content: { q1: "mcp" },
    });

    // Custom write-in overrides single-select preset option cleanly
    draft.answers.q1.customText = "同时安装测试依赖";
    expect(buildQuestionSubmission(norm, draft)).toEqual({
      mode: "elicitation",
      content: { q1_other: "同时安装测试依赖" },
    });

    // Codex `other_sentinel` sets `None of the above` alongside `_note`
    norm.questions[0].other_sentinel = "None of the above";
    expect(buildQuestionSubmission(norm, draft)).toEqual({
      mode: "elicitation",
      content: { q1: "None of the above", q1_other: "同时安装测试依赖" },
    });

    // Chat fallback extraction for `[1] ...` multi-question chat blocks (Image 2)
    const fallbackEntries = [
      { kind: "user", turn: 1, text: "/plan 我有一个域名，免费白嫖的方案", ts_ms: 1 },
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
    const chatQ = normalizePendingQuestion(null, fallbackEntries, "blocked")!;
    expect(chatQ.mode).toBe("chat_fallback");
    expect(chatQ.questions).toHaveLength(2);
    const chatDraft = createQuestionDraft(chatQ);
    const chatSub = buildQuestionSubmission(chatQ, chatDraft)!;
    expect(chatSub.mode).toBe("chat_fallback");
    expect(chatSub.text).toContain("远程穿透内网与控制");
    expect(chatSub.text).toContain("Cloudflare");
    expect(formatAskingTitle("Short question?")).toBe('Asking "Short question?"');
  });
});

describe("peek Chinese/Unicode file path linkification and decoding", () => {
  test("preserves and normalizes Markdown file:// links with Chinese paths, spaces, and line ranges", () => {
    const raw =
      "结合项目文档（[02-核心机制.md](file:///home/u/docs/final/理论/02-核心机制.md)、[07-生命周期·形态模型.md](file:///home/u/docs/final/理论/07-生命周期·形态模型.md#L75-L137)、[易懂版](file:///home/u/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md)）";
    const linked = linkifyFilePaths(raw);
    expect(linked).toContain("[02-核心机制.md](file:///home/u/docs/final/%E7%90%86%E8%AE%BA/02-%E6%A0%B8%E5%BF%83%E6%9C%BA%E5%88%B6.md)");
    expect(linked).toContain("[07-生命周期·形态模型.md](file:///home/u/docs/final/%E7%90%86%E8%AE%BA/07-%E7%94%9F%E5%91%BD%E5%91%A8%E6%9C%9F%C2%B7%E5%BD%A2%E6%80%81%E6%A8%A1%E5%9E%8B.md#L75-L137)");
    expect(linked).toContain("[易懂版](file:///home/u/docs/%E8%8D%A3%E8%80%80%203D%20");

    const urls = [...linked.matchAll(/\]\(([^)]+)\)/g)].map((m) => m[1]);
    expect(urls).toHaveLength(3);
    expect(parseClickableFileLink(urls[0])).toEqual({
      path: "/home/u/docs/final/理论/02-核心机制.md",
      line: null,
      endLine: null,
    });
    expect(parseClickableFileLink(urls[1])).toEqual({
      path: "/home/u/docs/final/理论/07-生命周期·形态模型.md",
      line: 75,
      endLine: 137,
    });
    expect(parseClickableFileLink(urls[2])).toEqual({
      path: "/home/u/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md",
      line: null,
      endLine: null,
    });
  });

  test("linkifies bare and backticked Chinese paths (with or without spaces) without truncating at CJK characters", () => {
    const spaced =
      "/home/u/Project/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md 4.3 节中";
    const linkedSpaced = linkifyFilePaths(spaced);
    expect(linkedSpaced).toContain(
      "[/home/u/Project/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md](herdr-file://",
    );
    expect(linkedSpaced.endsWith(" 4.3 节中")).toBe(true);
    const spacedUrl = linkedSpaced.match(/\]\(([^)]+)\)/)![1];
    expect(parseClickableFileLink(spacedUrl)).toEqual({
      path: "/home/u/Project/docs/荣耀 3D 游戏晕动舒缓功能初探：输入 → 圆点显示的数学模型与实现参考（易懂版）.md",
      line: null,
      endLine: null,
    });

    const rel = "参考 docs/final/理论/07-生命周期·形态模型.md#L75-L137 和 docs/final/理论/09-形态参数·B约束落地.md:15-72。";
    const linkedRel = linkifyFilePaths(rel);
    expect(linkedRel).toContain("[docs/final/理论/07-生命周期·形态模型.md#L75-L137](herdr-file://");
    expect(linkedRel).toContain("[docs/final/理论/09-形态参数·B约束落地.md:15-72](herdr-file://");
    expect(linkedRel.endsWith("。")).toBe(true);

    const quoted = "查看 `02-核心机制.md:12` 或 `docs/测试 (v2)/说明 #1.md`";
    const linkedQuoted = linkifyFilePaths(quoted);
    const qUrls = [...linkedQuoted.matchAll(/\]\(([^)]+)\)/g)].map((m) => parseClickableFileLink(m[1]));
    expect(qUrls).toEqual([
      { path: "02-核心机制.md", line: 12, endLine: null },
      { path: "docs/测试 (v2)/说明 #1.md", line: null, endLine: null },
    ]);

    const bareFileUri = "file:///home/u/docs/final/理论/02-核心机制.md#L10-L20";
    const linkedFileUri = linkifyFilePaths(bareFileUri);
    expect(linkedFileUri.startsWith("[file:///home/u/docs/final/理论/02-核心机制.md#L10-L20](file:///")).toBe(true);

    // Non-path Chinese slash phrases and English prose after directory paths must not over-match.
    expect(linkifyFilePaths("雪花/雨滴/星空 和 出现/消失")).toBe("雪花/雨滴/星空 和 出现/消失");
    expect(linkifyFilePaths("in /home/u/repo/src we edited main.rs")).toBe(
      "in [/home/u/repo/src](herdr-file:///home/u/repo/src) we edited main.rs",
    );
    expect(looksLikeFilePath("docs/final/理论/02-核心机制.md")).toBe(true);
    expect(looksLikeFilePath("02-核心机制.md:12")).toBe(true);
  });

  test("handles Windows drive links in Markdown tables and bare paths without misclassifying drive letters as URL schemes", () => {
    const tableMd = [
      "| 文件 | 路径 | 状态 |",
      "|---|---|---|",
      "| 临时原始记录 | [原始工作记录.txt](D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\原始工作记录.txt) | 本次新建 |",
      "| 目录存档 | [diff-git提交记录.txt](D:/android/Documents/Doc/工作总结/anjiemo-20261130-20261130/diff-git提交记录.txt) | 新建 |",
      "| 工作总结 | [工作内容总结.md](file:///D:/android/Documents/Doc/工作总结/anjiemo-20261130-20261130/工作内容总结.md#L10-L20) | 新建 |",
    ].join("\n");

    const linked = linkifyFilePaths(tableMd);
    const urls = [...linked.matchAll(/\]\(([^)]+)\)/g)].map((m) => m[1]);
    expect(urls).toHaveLength(3);
    expect(urls[0].startsWith("herdr-file://D:%5Candroid%5CDocuments%5CDoc%5C")).toBe(true);
    expect(parseClickableFileLink(urls[0])).toEqual({
      path: "D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\原始工作记录.txt",
      line: null,
      endLine: null,
    });
    expect(parseClickableFileLink(urls[1])).toEqual({
      path: "D:/android/Documents/Doc/工作总结/anjiemo-20261130-20261130/diff-git提交记录.txt",
      line: null,
      endLine: null,
    });
    expect(parseClickableFileLink(urls[2])).toEqual({
      path: "D:/android/Documents/Doc/工作总结/anjiemo-20261130-20261130/工作内容总结.md",
      line: 10,
      endLine: 20,
    });

    // Direct un-normalized Windows drive URLs and file:///D:\... also parse cleanly
    expect(parseClickableFileLink("D:\\android\\Documents\\Doc\\工作总结\\工作内容总结.md")).toEqual({
      path: "D:\\android\\Documents\\Doc\\工作总结\\工作内容总结.md",
      line: null,
      endLine: null,
    });
    expect(parseClickableFileLink("file:///D:\\android\\Documents\\Doc\\工作总结\\工作内容总结.md")).toEqual({
      path: "D:\\android\\Documents\\Doc\\工作总结\\工作内容总结.md",
      line: null,
      endLine: null,
    });
    expect(
      resolveLinkPaths(
        "D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\工作内容总结.md",
        "C:\\Users\\demo",
      ),
    ).toEqual({
      absolutePath: "D:\\android\\Documents\\Doc\\工作总结\\anjiemo-20261130-20261130\\工作内容总结.md",
      relativePath: "",
    });

    // Leading-slash Windows drive destinations (/D:/...) and inline-code link labels
    const slashWinMd = "| 工作总结 | [`工作内容总结.md`](/D:/android/Documents/Doc/工作总结/anjiemo-20261130-20261130/工作内容总结.md) | 新建 |";
    const slashLinked = linkifyFilePaths(slashWinMd);
    const slashUrl = slashLinked.match(/\]\(([^)]+)\)/)![1];
    expect(slashUrl.startsWith("herdr-file://D:/android/")).toBe(true);
    expect(parseClickableFileLink(slashUrl)).toEqual({
      path: "D:/android/Documents/Doc/工作总结/anjiemo-20261130-20261130/工作内容总结.md",
      line: null,
      endLine: null,
    });
    expect(parseClickableFileLink("/D:/android/Documents/Doc/工作总结/工作内容总结.md")).toEqual({
      path: "D:/android/Documents/Doc/工作总结/工作内容总结.md",
      line: null,
      endLine: null,
    });
    expect(resolveLinkPaths("/D:/android/Doc/总结.md", "C:\\Users\\demo")).toEqual({
      absolutePath: "D:/android/Doc/总结.md",
      relativePath: "",
    });
  });
});

describe("peek LaTeX math block splitting and SVG rendering", () => {
  test("splitMarkdownBlocks extracts top-level display math while keeping indented list formulas in prose", () => {
    const md = [
      "3. **总覆盖率 `< 1%`**",
      "   - **覆盖率约束公式**：",
      "     $$f = \\frac{N^* \\cdot \\pi \\bar{r}^2}{W \\cdot H} < 1\\%$$",
      "     其中 $N^*$ 是目标圆点数。",
      "",
      "$$\\frac{d\\tau_i}{dt} = \\frac{1}{T_{\\text{life}}}$$",
      "",
      "$$s(\\tau) = \\begin{cases}",
      "s^{\\text{in}} + (1 - s^{\\text{in}})\\,\\dfrac{\\tau}{\\tau_{\\text{in}}} & \\tau \\in [0, \\tau_{\\text{in}}] \\quad\\text{（渐入段）} \\\\[0.8em]",
      "1 & \\tau \\in [\\tau_{\\text{in}}, \\tau_{\\text{out}}] \\quad\\text{（稳定段）}",
      "\\end{cases}$$",
    ].join("\n");

    const blocks = splitMarkdownBlocks(md);
    expect(blocks.map((b: any) => b.type)).toEqual(["prose", "math", "math"]);
    expect((blocks[0] as any).text).toContain("$$f = \\frac{N^*");
    expect((blocks[1] as any).code).toBe("\\frac{d\\tau_i}{dt} = \\frac{1}{T_{\\text{life}}}");
    expect((blocks[2] as any).code).toContain("\\begin{cases}");
    expect((blocks[2] as any).closed).toBe(true);

    // Top-level display math renders cleanly to SVG data URLs (including CJK \text{}).
    const r2 = renderMathSvg((blocks[2] as any).code, { display: true, color: "#e4e4e7", fontSize: 16 });
    expect(r2.ok).toBe(true);
    expect(r2.svg).toContain("（渐入段）");
    expect(r2.dataUrl.startsWith("data:image/svg+xml,")).toBe(true);

    // Prose block rewrites both indented $$...$$ (display mode) and inline $...$ while preserving links.
    const prepared = rewriteInlineMathInMarkdown(linkifyFilePaths((blocks[0] as any).text), {
      color: "#e4e4e7",
      fontSize: 14,
    });
    expect(prepared).toContain("<img src=\"data:image/svg+xml,");
    expect(prepared).not.toContain("$$f =");
    expect(prepared).not.toContain("$N^*$");
  });

  test("handles unclosed streaming display math and skips link destinations containing dollar signs", () => {
    const streaming = "推导中：\n$$\n\\alpha_i(t) = \\alpha_{\\max}";
    const blocks = splitMarkdownBlocks(streaming);
    expect(blocks.map((b: any) => b.type)).toEqual(["prose", "math"]);
    expect((blocks[1] as any).closed).toBe(false);

    const withDollarUrl = "见 [脚本](file:///tmp/$a$/$b$.sh) 和 $\\alpha = 0.80$ 与 $5 and $10。";
    const rewritten = rewriteInlineMathInMarkdown(withDollarUrl, { color: "#e4e4e7", fontSize: 14 });
    expect(rewritten).toContain("[脚本](file:///tmp/$a$/$b$.sh)");
    expect(rewritten).toContain("<img src=\"data:image/svg+xml,");
    expect(rewritten).not.toContain("$\\alpha = 0.80$");
    expect(rewritten).toContain("$5 and $10");
  });
});

describe("peek composer task (#) completion and /task orchestration command", () => {
  test("detects # trigger, ranks tasks by number/name, and includes /task in slash completions", () => {
    const t1 = detectComposerTrigger("#", 1);
    expect(t1).toEqual({ trigger: "#", query: "", start: 0, end: 1, atPromptStart: true });

    const t2 = detectComposerTrigger("先执行 #12", 7);
    expect(t2).toEqual({ trigger: "#", query: "12", start: 4, end: 7, atPromptStart: false });

    const tasks = [
      { id: "c111", seq: 1, name: "每日巡检", kind: "acp", agent: "claude", schedule: { kind: "cron", display: "每天早上9点" }, prompt: "Check CI" },
      { id: "c222", seq: 2, name: "代码审查", kind: "acp", agent: "codex", schedule: { kind: "manual", display: "手动执行" }, prompt: "Review diff" },
      { id: "c333", seq: 12, name: "发布回归", kind: "cli", agent: "claude", schedule: { kind: "manual", display: "手动执行" }, prompt: "Run release smoke" },
    ];

    const allItems = buildCompletionItems(t1, { tasks, isZh: true });
    expect(allItems.map((i: any) => i.label)).toEqual(["#1", "#2", "#12"]);
    expect(allItems[1].description).toContain("手动");
    expect(allItems[1].hint).toBe("代码审查");

    const filtered = buildCompletionItems(t2, { tasks, isZh: true });
    expect(filtered[0].label).toBe("#12");

    const slashTrig = detectComposerTrigger("/ta", 3);
    const slashItems = buildCompletionItems(slashTrig, { commands: [], includeTaskCommand: true, isZh: true });
    expect(slashItems.some((i: any) => i.label === "/task" && i.insertText === "/task #")).toBe(true);
  });

  test("parses /task commands with default current-Agent mode and --new Agent mode", () => {
    expect(parseTaskSlashCommand("hello #1")).toBeNull();
    expect(parseTaskSlashCommand("/task")).toEqual({ jobRef: "", mode: "current", extraPrompt: "", invalid: true });
    expect(parseTaskSlashCommand("/task #1")).toEqual({ jobRef: "#1", mode: "current", extraPrompt: "", invalid: false });
    expect(parseTaskSlashCommand("/task 2")).toEqual({ jobRef: "#2", mode: "current", extraPrompt: "", invalid: false });
    expect(parseTaskSlashCommand("/task #3 --new")).toEqual({ jobRef: "#3", mode: "new", extraPrompt: "", invalid: false });
    expect(parseTaskSlashCommand("/task --new #4 重点检查性能")).toEqual({
      jobRef: "#4",
      mode: "new",
      extraPrompt: "重点检查性能",
      invalid: false,
    });
    expect(parseTaskSlashCommand("/task 5 new focus tests")).toEqual({
      jobRef: "#5",
      mode: "new",
      extraPrompt: "focus tests",
      invalid: false,
    });
    expect(parseTaskSlashCommand("/task #6 仅检查 src/cron")).toEqual({
      jobRef: "#6",
      mode: "current",
      extraPrompt: "仅检查 src/cron",
      invalid: false,
    });
  });

  test("parses /pair slash commands for dialog, bind, status, reset, rollback, and unbind", () => {
    expect(parsePairSlashCommand("hello world")).toBeNull();
    expect(parsePairSlashCommand("/pair")).toEqual({ action: "dialog" });
    expect(parsePairSlashCommand("/pair status")).toEqual({ action: "status" });
    expect(parsePairSlashCommand("/pair unbind")).toEqual({ action: "unbind" });
    expect(parsePairSlashCommand("/pair reset")).toEqual({ action: "reset" });
    expect(parsePairSlashCommand("/pair rollback")).toEqual({ action: "rollback" });
    expect(parsePairSlashCommand("/pair codex --model gpt-5.3-codex --effort high")).toEqual({
      action: "bind",
      agent: "codex",
      model: "gpt-5.3-codex",
      effort: "high",
    });
    expect(parsePairSlashCommand("/pair cursor --model grok-4.7 --effort high")).toEqual({
      action: "bind",
      agent: "cursor",
      model: "grok-4.7",
      effort: "high",
    });
    expect(parsePairSlashCommand("/pair grok --model ergou-grok-4.6 --effort high")).toEqual({
      action: "bind",
      agent: "grok",
      model: "ergou-grok-4.6",
      effort: "high",
    });
    expect(parsePairSlashCommand("/pair bind claude --model=sonnet -e medium")).toEqual({
      action: "bind",
      agent: "claude",
      model: "sonnet",
      effort: "medium",
    });
    expect(parsePairSlashCommand("/pair codex --fast")).toEqual({
      action: "bind",
      agent: "codex",
      model: "",
      effort: "",
      fast: true,
    });
    expect(parsePairSlashCommand("/pair codex --no-fast")).toEqual({
      action: "bind",
      agent: "codex",
      model: "",
      effort: "",
      fast: false,
    });
    expect(parsePairSlashCommand("/pair codex --lazy --permissions approve-reads --no-sandbox")).toEqual({
      action: "bind",
      agent: "codex",
      model: "",
      effort: "",
      lazy: true,
      permissions: "approve-reads",
      sandbox: false,
    });
    expect(parsePairSlashCommand("/pair claude --cli --model sonnet")).toEqual({
      action: "bind",
      agent: "claude",
      kind: "cli",
      model: "sonnet",
      effort: "",
    });
    expect(parsePairSlashCommand("/pair bind kiro --kind cli")).toEqual({
      action: "bind",
      agent: "kiro",
      kind: "cli",
      model: "",
      effort: "",
    });
    expect(parsePairSlashCommand("/pair codex --kind=acp")).toEqual({
      action: "bind",
      agent: "codex",
      kind: "acp",
      model: "",
      effort: "",
    });
    expect(parsePairSlashCommand("/pair diff dp_42 --path src/lib.rs")).toEqual({
      action: "diff",
      dispatchId: "dp_42",
      path: "src/lib.rs",
    });
    expect(parsePairSlashCommand("/pair rollback dp_42 --force")).toEqual({
      action: "rollback",
      dispatchId: "dp_42",
      force: true,
    });
    expect(parsePairSlashCommand("/pair unbind --keep-sub")).toEqual({
      action: "unbind",
      keepSub: true,
    });
    expect(parsePairSlashCommand("/pair ls")).toEqual({ action: "ls" });
    expect(parsePairSlashCommand("/pair config")).toEqual({ action: "config" });

    // Unknown subcommands or flags must return `action: "invalid"` instead of binding bogus presets!
    expect(parsePairSlashCommand("/pair statu")?.action).toBe("invalid");
    expect(parsePairSlashCommand("/pair codex --unknown-flag")?.action).toBe("invalid");
    expect(parsePairSlashCommand("/pair codex --kind bogus")?.action).toBe("invalid");
    expect(parsePairSlashCommand("/pair help")).toEqual({ action: "invalid", help: true });
  });

  test("buildCompletionItems surfaces /pair slash command on Pair-capable sessions", () => {
    const trigger = detectComposerTrigger("/pa", 3);
    expect(trigger).not.toBeNull();
    const withPair = buildCompletionItems(trigger!, { commands: [], includePairCommand: true, isZh: true });
    expect(withPair.some((it) => it.label === "/pair")).toBe(true);
    const withoutPair = buildCompletionItems(trigger!, { commands: [], includePairCommand: false, isZh: true });
    expect(withoutPair.some((it) => it.label === "/pair")).toBe(false);
  });

  test("supportsPairMain allows ACP mains and Hook-capable CLIs while hiding unsupported CLIs and shells", () => {
    // ACP main sessions are always supported (unless sub-agent / drove worker / side-chat).
    expect(supportsPairMain({ address: "a1", acp: true })).toBe(true);
    expect(supportsPairMain({ address: "remote/a7", acp: true, program: { key: "opencode" } })).toBe(true);
    expect(supportsPairMain({ address: "a2", acp: true, labels: { "pair.role": "sub" } })).toBe(false);
    expect(supportsPairMain({ address: "a3", acp: true, labels: { "drove.worker": "w1" } })).toBe(false);
    expect(supportsPairMain({ address: "a4", acp: true, lineage: { kind: "side-chat" } })).toBe(false);

    // Supported CLI agents in PTY terminals (t*).
    expect(supportsPairMain({ address: "t1", program: { key: "claude" } })).toBe(true);
    expect(supportsPairMain({ address: "t2", program: { key: "codex" } })).toBe(true);
    expect(supportsPairMain({ address: "t3", program: { key: "antigravity" } })).toBe(true);
    expect(supportsPairMain({ address: "t4", program: { key: "agy" } })).toBe(true);
    expect(supportsPairMain({ address: "t5", program: { key: "zcode" } })).toBe(true);
    expect(supportsPairMain({ address: "t10", program: { key: "codebuddy" } })).toBe(true);
    expect(supportsPairMain({ address: "t11", program: { key: "cbc" } })).toBe(true);
    expect(supportsPairMain({ address: "t6", program: { key: "dsh-tui" } })).toBe(true);
    expect(supportsPairMain({ address: "t7", program: { key: "dsh" } })).toBe(true);

    // Unsupported CLI agents and bare shells must hide Pair controls.
    for (const key of ["opencode", "cursor", "kimi", "pi", "copilot", "hermes", "trae", "qoder", "shell", "vim"]) {
      expect(supportsPairMain({ address: "t9", program: { key } })).toBe(false);
    }

    // `program.pairCapable` from `programs.json` acts as authoritative single source of truth when present.
    expect(supportsPairMain({ address: "t8", program: { key: "custom-cli", pairCapable: true } })).toBe(true);
    expect(supportsPairMain({ address: "t8", program: { key: "claude", pairCapable: false } })).toBe(false);

    // Already-bound terminal stays accessible so user can inspect or unbind even after exiting back to shell.
    expect(supportsPairMain({ address: "t9", program: { key: "shell" }, labels: { "pair.agent": "codex" } })).toBe(true);
  });
});

describe("default UI JS modules strict ESM syntax", () => {
  test("all shipped JS modules pass strict ECMA-262 ES module syntax check (QuickJS parity)", async () => {
    const nodeBin = Bun.which("node");
    if (!nodeBin) return;

    const fs = await import("node:fs");
    const path = await import("node:path");
    const defaultsDir = path.resolve(import.meta.dir, "../defaults");
    const jsFiles: string[] = [];
    const walk = (dir: string) => {
      if (!fs.existsSync(dir)) return;
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        if (entry.name.startsWith(".") || entry.name === "node_modules") continue;
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) walk(full);
        else if (entry.name.endsWith(".js") || entry.name.endsWith(".mjs")) jsFiles.push(full);
      }
    };
    walk(path.join(defaultsDir, "mods"));
    walk(path.join(defaultsDir, "frame"));
    jsFiles.sort();

    expect(jsFiles.length).toBeGreaterThan(0);

    const failures: string[] = [];
    await Promise.all(
      jsFiles.map(async (filePath) => {
        const proc = Bun.spawn([nodeBin, "--input-type=module", "--check"], {
          stdin: Bun.file(filePath),
          stdout: "ignore",
          stderr: "pipe",
        });
        const [exitCode, stderr] = await Promise.all([
          proc.exited,
          new Response(proc.stderr).text(),
        ]);
        if (exitCode !== 0) {
          const rel = path.relative(defaultsDir, filePath);
          const firstLines = stderr.trim().split("\n").slice(0, 5).join("\n");
          failures.push(`${rel}:\n${firstLines}`);
        }
      }),
    );

    expect(failures).toEqual([]);
  });
});
