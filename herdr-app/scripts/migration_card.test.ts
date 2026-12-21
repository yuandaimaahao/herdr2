import { describe, expect, test } from "bun:test";
import { element, findById, loadStrippedMod, textOf } from "./test_harness.ts";

function makeMigrationHarness() {
  const calls: string[][] = [];
  const notices: any[] = [];
  let hcImpl: (args: string[]) => Promise<any> = async () => ({ code: 0, stdout: "{}", stderr: "" });
  const hc = async (args: string[]) => {
    calls.push(args);
    return hcImpl(args);
  };
  return {
    calls,
    notices,
    setHc(fn: (args: string[]) => Promise<any>) {
      hcImpl = fn;
    },
    async load() {
      const mod = await loadStrippedMod(
        "../defaults/frame/settings/sections/migration_card.js",
        ["div", "svg", "v_flex", "h_flex", "hc", "checking", "notify"],
        [element, element, element, element, hc, () => false, (n: any) => notices.push(n)],
        ["migrationCardMethods"],
      );
      const tasks: Promise<unknown>[] = [];
      const cx = {
        notify() {},
        spawn(fn: (c: any) => Promise<unknown>) {
          const p = fn(cx);
          tasks.push(p);
          return p;
        },
      };
      const view: any = {
        ...mod.migrationCardMethods,
        tr: (en: string) => en,
        migrationStatus: null,
        migrationLoading: false,
        migrationBusy: null,
        migrationError: null,
        migrationCleanResult: null,
        migrationDismissResult: null,
        migrationExportResult: null,
      };
      return {
        view,
        cx,
        async flush() {
          while (tasks.length > 0) await Promise.all(tasks.splice(0));
        },
      };
    },
  };
}

const t = {
  foreground: "#fff",
  background: "#000",
  surface: "#111",
  raised: "#1a1a1a",
  border: "#333",
  muted: "#aaa",
  dim: "#777",
  hover: "#222",
  accent: "#3b82f6",
  accent_foreground: "#fff",
  blocked: "#ef4444",
  working: "#f59e0b",
};

const statusPayload = {
  acp_sessions: [
    {
      session_id: "sess_abc",
      address: "a1",
      agent: "claude",
      cwd: "/repo",
      state: "archived",
      created_ms: 1000,
      transcript_entries: 4,
      summary: "old ACP session",
      read_only: true,
      archived: true,
    },
  ],
  session_summary: { total: 1, archived: 1, read_only: 1, transcript_entries: 4 },
  legacy_config_keys: ["inject_mcp"],
  inject_mcp_configured: true,
  mcp_candidates: [
    { file: "/home/me/.claude.json", server_name: "herdr2_pair", format: "json", reason: "name match" },
  ],
  third_party_mcp_count: 2,
  dismissed: false,
  notice: {
    id: "herdr2-2.1.0-acp-mcp",
    message: "Herdr2 2.1.0 removed ACP and MCP. 1 ACP session archived; inject_mcp configured.",
    actions: ["h2 migration status --compact"],
  },
  state_path: "/tmp/migration.json",
};

describe("migration card status loading and rendering", () => {
  test("loadMigrationStatus calls h2 migration status --json and surfaces errors", async () => {
    const h = await makeMigrationHarness();
    h.setHc(async (args) => {
      if (args.join(" ") === "migration status --json") {
        return { code: 0, stdout: JSON.stringify(statusPayload), stderr: "" };
      }
      return { code: 1, stdout: "", stderr: JSON.stringify({ error: { message: "core down" } }) };
    });
    const { view } = await h.load();
    await view.loadMigrationStatus();
    expect(h.calls[0]).toEqual(["migration", "status", "--json"]);
    expect(view.migrationStatus.session_summary.total).toBe(1);

    h.setHc(async () => ({ code: 1, stdout: "", stderr: JSON.stringify({ error: { message: "core down" } }) }));
    await view.loadMigrationStatus();
    expect(view.migrationError).toBe("core down");
  });

  test("renders one-time notice, legacy keys, MCP candidates, third-party notice, and archived sessions", async () => {
    const h = await makeMigrationHarness();
    const { view, cx } = await h.load();
    view.migrationStatus = statusPayload;
    const card = view.migrationCard(t, cx).node;
    const text = textOf(card);
    expect(text).toContain("Herdr2 2.1.0 removed ACP and MCP");
    expect(text).toContain("inject_mcp=true");
    expect(text).toContain("legacy_keys=inject_mcp");
    expect(text).toContain("/home/me/.claude.json:herdr2_pair");
    expect(text).toContain("third-party MCP configuration");
    expect(text).toContain("2 entries");
    expect(text).toContain("sess_abc");
    expect(text).toContain("old ACP session");
    expect(text).toContain("Read-only");
    expect(text).toContain("Archived");
    expect(findById(card, "st-migration-card")).toBeTruthy();
    expect(findById(card, "st-migration-notice")).toBeTruthy();
    expect(findById(card, "st-migration-preview")).toBeTruthy();
    expect(findById(card, "st-migration-clean-confirm")).toBeTruthy();
    expect(findById(card, "st-migration-dismiss")).toBeTruthy();
    expect(findById(card, "st-migration-mcp-0")).toBeTruthy();
    expect(findById(card, "st-migration-session-sess_abc")).toBeTruthy();
    expect(findById(card, "st-migration-export-md-sess_abc")).toBeTruthy();
    expect(findById(card, "st-migration-export-json-sess_abc")).toBeTruthy();
    expect(findById(card, "st-migration-third-party")).toBeTruthy();
  });

  test("renders legacy cleanup controls after the one-time notice was dismissed", async () => {
    const h = await makeMigrationHarness();
    const { view, cx } = await h.load();
    view.migrationStatus = { ...statusPayload, dismissed: true, notice: null };
    const card = view.migrationCard(t, cx).node;
    const text = textOf(card);
    expect(text).toContain("Legacy ACP/MCP configuration");
    expect(text).toContain("Notice dismissed");
    expect(findById(card, "st-migration-preview")).toBeTruthy();
    expect(findById(card, "st-migration-clean-confirm")).toBeTruthy();
    expect(findById(card, "st-migration-dismiss")).toBeNull();
  });
});

describe("migration card actions", () => {
  test("preview and confirm cleanup call h2 migration clean-mcp with and without --confirm", async () => {
    const h = await makeMigrationHarness();
    h.setHc(async (args) => {
      if (args.includes("--confirm")) {
        return {
          code: 0,
          stdout: JSON.stringify({
            dry_run: false,
            confirm_required: false,
            removed_entries: statusPayload.mcp_candidates,
            removed_count: 1,
            files_modified: ["/home/me/.claude.json"],
            backup_paths: ["/tmp/migration-backups/claude.json.bak"],
            third_party_preserved: 2,
            message: "removed 1 Herdr2-generated MCP entry from 1 file(s); 2 third-party entries preserved",
          }),
          stderr: "",
        };
      }
      if (args.join(" ") === "migration clean-mcp --json") {
        return {
          code: 0,
          stdout: JSON.stringify({
            dry_run: true,
            confirm_required: true,
            candidates: statusPayload.mcp_candidates,
            removed_count: 0,
            third_party_preserved: 2,
            message: "dry run: 1 Herdr2-generated MCP entry would be removed; re-run with --confirm to apply. 2 third-party entries will be preserved.",
          }),
          stderr: "",
        };
      }
      return { code: 0, stdout: JSON.stringify({ ...statusPayload, notice: null, dismissed: true }), stderr: "" };
    });
    const { view, cx, flush } = await h.load();
    view.migrationStatus = statusPayload;
    let card = view.migrationCard(t, cx).node;
    findById(card, "st-migration-preview").click({}, cx);
    await flush();
    expect(h.calls[0]).toEqual(["migration", "clean-mcp", "--json"]);
    expect(view.migrationCleanResult.dry_run).toBe(true);
    card = view.migrationCard(t, cx).node;
    expect(textOf(card)).toContain("dry run: 1 Herdr2-generated MCP entry");
    expect(findById(card, "st-migration-clean-result")).toBeTruthy();

    findById(card, "st-migration-clean-confirm").click({}, cx);
    await flush();
    expect(h.calls[1]).toEqual(["migration", "clean-mcp", "--confirm", "--json"]);
    expect(h.calls[2]).toEqual(["migration", "status", "--json"]);
    expect(view.migrationCleanResult.removed_count).toBe(1);
    expect(view.migrationCleanResult.backup_paths[0]).toContain("migration-backups");
  });

  test("dismiss calls h2 migration dismiss --json and hides the one-time notice", async () => {
    const h = await makeMigrationHarness();
    h.setHc(async (args) => {
      if (args.join(" ") === "migration dismiss --json") {
        return { code: 0, stdout: JSON.stringify({ dismissed: true, dismissed_at_ms: 123 }), stderr: "" };
      }
      return { code: 1, stdout: "", stderr: "unexpected" };
    });
    const { view, cx, flush } = await h.load();
    view.migrationStatus = statusPayload;
    const card = view.migrationCard(t, cx).node;
    findById(card, "st-migration-dismiss").click({}, cx);
    await flush();
    expect(h.calls[0]).toEqual(["migration", "dismiss", "--json"]);
    expect(view.migrationStatus.dismissed).toBe(true);
    expect(view.migrationStatus.notice).toBeNull();
    expect(h.notices.length).toBe(1);
    const after = view.migrationCard(t, cx).node;
    expect(findById(after, "st-migration-notice")).toBeNull();
    expect(findById(after, "st-migration-legacy")).toBeTruthy();
  });

  test("exports archived sessions as Markdown and JSON and renders/clears the result", async () => {
    const h = await makeMigrationHarness();
    h.setHc(async (args) => {
      if (args[0] === "migration" && args[1] === "export") {
        const format = args[args.indexOf("--format") + 1];
        const id = args[args.indexOf("--id") + 1];
        return {
          code: 0,
          stdout: JSON.stringify({
            session_id: id,
            address: "a1",
            format,
            content: format === "json" ? '{"session_id":"sess_abc"}' : "# Archived ACP Session sess_abc",
            out: null,
            read_only: true,
            archived: true,
            summary: "old ACP session",
          }),
          stderr: "",
        };
      }
      return { code: 1, stdout: "", stderr: "unexpected" };
    });
    const { view, cx, flush } = await h.load();
    view.migrationStatus = statusPayload;
    let card = view.migrationCard(t, cx).node;
    findById(card, "st-migration-export-md-sess_abc").click({}, cx);
    await flush();
    expect(h.calls[0]).toEqual(["migration", "export", "--id", "sess_abc", "--format", "md", "--json"]);
    expect(view.migrationExportResult.content).toContain("# Archived ACP Session sess_abc");
    card = view.migrationCard(t, cx).node;
    expect(textOf(findById(card, "st-migration-export-result"))).toContain("# Archived ACP Session sess_abc");

    findById(card, "st-migration-export-json-sess_abc").click({}, cx);
    await flush();
    expect(h.calls[1]).toEqual(["migration", "export", "--id", "sess_abc", "--format", "json", "--json"]);
    expect(view.migrationExportResult.format).toBe("json");
    card = view.migrationCard(t, cx).node;
    expect(textOf(findById(card, "st-migration-export-content"))).toContain('{"session_id":"sess_abc"}');

    findById(card, "st-migration-export-close").click({}, cx);
    expect(view.migrationExportResult).toBeNull();
    card = view.migrationCard(t, cx).node;
    expect(findById(card, "st-migration-export-result")).toBeNull();
  });
});
