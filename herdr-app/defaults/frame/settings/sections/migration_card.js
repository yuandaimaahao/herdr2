// Settings card for the 2.1.0 ACP/MCP migration: one-time notice for legacy
// inject_mcp/Herdr2-generated MCP entries, read-only archived ACP sessions,
// Markdown/JSON export, and explicit cleanup confirmation.

import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { hc, checking, notify } from "herdr";

function parseCliResult(result) {
  if (!result || typeof result !== "object") {
    return { ok: false, data: null, error: "Empty command result" };
  }
  const code = Number.isFinite(Number(result.code)) ? Number(result.code) : 0;
  let parsed = null;
  const raw = String(result.stdout ?? "").trim();
  if (raw) {
    try {
      parsed = JSON.parse(raw);
    } catch {}
  }
  if (code !== 0) {
    let msg = parsed?.error?.message || parsed?.error?.hint || "";
    if (!msg) {
      try {
        const errParsed = JSON.parse(String(result.stderr ?? "").trim());
        msg = errParsed?.error?.message || errParsed?.error?.hint || "";
      } catch {}
    }
    if (!msg) msg = String(result.stderr || result.stdout || `Command failed (exit ${code})`).trim();
    return { ok: false, data: parsed, error: msg || "Command failed" };
  }
  if (parsed == null) {
    return { ok: false, data: null, error: "Invalid JSON response" };
  }
  return { ok: true, data: parsed, error: null };
}

function safeId(value) {
  return String(value ?? "session").replace(/[^a-zA-Z0-9_-]/g, "_");
}

export const migrationCardMethods = {
  async loadMigrationStatus() {
    if (this.migrationLoading || (typeof checking === "function" && checking())) return;
    this.migrationLoading = true;
    this.migrationError = null;
    try {
      const r = await hc(["migration", "status", "--json"], { timeout: 30000 });
      const parsed = parseCliResult(r);
      if (!parsed.ok) throw new Error(parsed.error || "Failed to inspect migration status.");
      this.migrationStatus = parsed.data;
    } catch (e) {
      this.migrationError = String(e?.message ?? e);
    } finally {
      this.migrationLoading = false;
    }
  },

  runMigrationClean(confirm, cx) {
    if (this.migrationBusy) return;
    this.migrationBusy = confirm ? "clean-confirm" : "clean-preview";
    this.migrationError = null;
    cx?.notify?.();
    const args = ["migration", "clean-mcp", ...(confirm ? ["--confirm"] : []), "--json"];
    const task = async (taskCx) => {
      try {
        const r = await hc(args, { timeout: 30000 });
        const parsed = parseCliResult(r);
        if (!parsed.ok) throw new Error(parsed.error || "MCP cleanup failed.");
        this.migrationCleanResult = parsed.data;
        if (confirm) await this.loadMigrationStatus();
      } catch (e) {
        this.migrationError = String(e?.message ?? e);
      } finally {
        this.migrationBusy = null;
        taskCx?.notify?.();
      }
    };
    if (typeof cx?.spawn === "function") cx.spawn(task);
    else task(cx);
  },

  migrationPreviewCleanup(cx) {
    return this.runMigrationClean(false, cx);
  },

  migrationConfirmCleanup(cx) {
    return this.runMigrationClean(true, cx);
  },

  migrationDismissNotice(cx) {
    if (this.migrationBusy) return;
    this.migrationBusy = "dismiss";
    this.migrationError = null;
    cx?.notify?.();
    const task = async (taskCx) => {
      try {
        const r = await hc(["migration", "dismiss", "--json"], { timeout: 15000 });
        const parsed = parseCliResult(r);
        if (!parsed.ok) throw new Error(parsed.error || "Failed to dismiss migration notice.");
        this.migrationDismissResult = parsed.data;
        if (this.migrationStatus && typeof this.migrationStatus === "object") {
          this.migrationStatus = { ...this.migrationStatus, dismissed: true, notice: null };
        }
        if (typeof notify === "function") {
          try {
            notify({ title: this.tr("Migration notice dismissed", "迁移提示已关闭"), body: "", level: "info" });
          } catch {}
        }
      } catch (e) {
        this.migrationError = String(e?.message ?? e);
      } finally {
        this.migrationBusy = null;
        taskCx?.notify?.();
      }
    };
    if (typeof cx?.spawn === "function") cx.spawn(task);
    else task(cx);
  },

  migrationExport(sessionId, format, cx) {
    if (this.migrationBusy || !sessionId) return;
    const fmt = String(format ?? "md").trim().toLowerCase() === "json" ? "json" : "md";
    this.migrationBusy = `export:${sessionId}:${fmt}`;
    this.migrationError = null;
    cx?.notify?.();
    const args = ["migration", "export", "--id", String(sessionId), "--format", fmt, "--json"];
    const task = async (taskCx) => {
      try {
        const r = await hc(args, { timeout: 30000 });
        const parsed = parseCliResult(r);
        if (!parsed.ok) throw new Error(parsed.error || "Migration export failed.");
        this.migrationExportResult = { sessionId: String(sessionId), format: fmt, ...(parsed.data || {}) };
      } catch (e) {
        this.migrationError = String(e?.message ?? e);
      } finally {
        this.migrationBusy = null;
        taskCx?.notify?.();
      }
    };
    if (typeof cx?.spawn === "function") cx.spawn(task);
    else task(cx);
  },

  closeMigrationExport(cx) {
    this.migrationExportResult = null;
    cx?.notify?.();
  },

  migrationCard(t, cx) {
    const tr = (en, zh) => this.tr(en, zh);
    const status = this.migrationStatus && typeof this.migrationStatus === "object" ? this.migrationStatus : null;
    const loading = Boolean(this.migrationLoading);
    const busy = this.migrationBusy ?? null;
    const error = this.migrationError ?? null;
    const heading = (text) => div().pt(6).pb(4).text_size(12).font_semibold().text_color(t.dim).child(String(text).toUpperCase());
    const btn = (id, label, onClick, primary = false, disabled = false) =>
      h_flex()
        .id(id)
        .px(9)
        .py(4)
        .gap(5)
        .items_center()
        .rounded(6)
        .border_1()
        .border_color(primary ? (t.accent ?? "#3b82f6") : t.border)
        .bg(primary ? (t.accent ?? "#3b82f6") : t.raised)
        .text_color(primary ? (t.accent_foreground ?? "#ffffff") : t.foreground)
        .text_size(11.5)
        .when(disabled, (el) => el.opacity(0.55))
        .when(!disabled, (el) =>
          el.cursor_pointer().hover((s) => s.opacity(0.9)).on_click((_e, clickCx) => {
            clickCx?.stop_propagation?.();
            onClick(clickCx ?? cx);
          }),
        )
        .child(label);

    const spawnLoad = (clickCx) => {
      if (typeof clickCx?.spawn === "function") {
        clickCx.spawn(async (taskCx) => {
          await this.loadMigrationStatus();
          taskCx?.notify?.();
        });
      } else {
        Promise.resolve(this.loadMigrationStatus()).then(() => clickCx?.notify?.());
      }
    };

    const legacyKeys = Array.isArray(status?.legacy_config_keys) ? status.legacy_config_keys : [];
    const candidates = Array.isArray(status?.mcp_candidates) ? status.mcp_candidates : [];
    const sessions = Array.isArray(status?.acp_sessions) ? status.acp_sessions : [];
    const summary = status?.session_summary ?? {};
    const thirdParty = Number(status?.third_party_mcp_count ?? 0) || 0;
    const hasLegacy = Boolean(status?.inject_mcp_configured || legacyKeys.length > 0 || candidates.length > 0);
    const notice = status?.notice && typeof status.notice === "object" ? status.notice : null;
    const cleanResult = this.migrationCleanResult && typeof this.migrationCleanResult === "object" ? this.migrationCleanResult : null;
    const exportResult = this.migrationExportResult && typeof this.migrationExportResult === "object" ? this.migrationExportResult : null;

    const cleanButtons = status
      ? h_flex()
          .gap(6)
          .flex_wrap()
          .items_center()
          .child(
            btn(
              "st-migration-preview",
              tr("Preview Herdr2 MCP cleanup", "预览清理 Herdr2 旧 MCP"),
              (clickCx) => this.migrationPreviewCleanup(clickCx),
              false,
              Boolean(busy),
            ),
          )
          .child(
            btn(
              "st-migration-clean-confirm",
              tr("Confirm cleanup", "确认清理"),
              (clickCx) => this.migrationConfirmCleanup(clickCx),
              true,
              Boolean(busy),
            ),
          )
      : null;

    const noticePanel = notice
      ? v_flex()
          .id("st-migration-notice")
          .w_full()
          .gap(8)
          .px(12)
          .py(10)
          .rounded(8)
          .border_1()
          .border_color(t.working ?? "#f59e0b")
          .bg(t.raised)
          .child(
            h_flex()
              .gap(7)
              .items_center()
              .child(svg("frame/settings/bell.svg").size(13).text_color(t.working ?? "#f59e0b"))
              .child(div().text_size(12).font_semibold().text_color(t.foreground).child(tr("One-time migration notice", "一次性迁移提示"))),
          )
          .child(
            div()
              .text_size(12)
              .line_height("18px")
              .text_color(t.foreground)
              .whitespace_normal()
              .child(String(notice.message ?? "")),
          )
          .when(Boolean(status.inject_mcp_configured || legacyKeys.length > 0), (el) =>
            el.child(
              div()
                .id("st-migration-legacy-keys")
                .font_family("monospace")
                .text_size(11)
                .text_color(t.muted)
                .whitespace_normal()
                .child(
                  [
                    status.inject_mcp_configured ? "inject_mcp=true" : null,
                    legacyKeys.length ? `legacy_keys=${legacyKeys.join(",")}` : null,
                  ]
                    .filter(Boolean)
                    .join(" · "),
                ),
            ),
          )
          .child(
            h_flex()
              .w_full()
              .gap(6)
              .flex_wrap()
              .items_center()
              .when(Boolean(cleanButtons), (row) => row.child(cleanButtons))
              .child(
                btn(
                  "st-migration-dismiss",
                  tr("Don't show again", "不再提示"),
                  (clickCx) => this.migrationDismissNotice(clickCx),
                  false,
                  Boolean(busy),
                ),
              ),
          )
      : null;

    const legacyPanel = !notice && hasLegacy
      ? v_flex()
          .id("st-migration-legacy")
          .w_full()
          .gap(8)
          .px(12)
          .py(10)
          .rounded(8)
          .border_1()
          .border_color(t.border)
          .bg(t.raised)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .child(div().text_size(12).font_semibold().text_color(t.foreground).child(tr("Legacy ACP/MCP configuration", "旧 ACP/MCP 配置")))
              .when(Boolean(status.dismissed), (el) =>
                el.child(div().text_size(11).text_color(t.dim).child(tr("Notice dismissed", "提示已关闭"))),
              ),
          )
          .when(Boolean(status.inject_mcp_configured || legacyKeys.length > 0), (el) =>
            el.child(
              div()
                .id("st-migration-legacy-keys")
                .font_family("monospace")
                .text_size(11)
                .text_color(t.muted)
                .whitespace_normal()
                .child(
                  [
                    status.inject_mcp_configured ? "inject_mcp=true" : null,
                    legacyKeys.length ? `legacy_keys=${legacyKeys.join(",")}` : null,
                  ]
                    .filter(Boolean)
                    .join(" · "),
                ),
            ),
          )
          .when(Boolean(cleanButtons), (el) => el.child(cleanButtons))
      : null;

    const mcpList = status
      ? v_flex()
          .id("st-migration-mcp-list")
          .w_full()
          .gap(4)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .child(div().text_size(12).font_semibold().text_color(t.foreground).child(tr("Herdr2-generated MCP entries", "Herdr2 自生成的 MCP 条目")))
              .child(div().text_size(11).text_color(t.dim).child(`${candidates.length}`)),
          )
          .when(candidates.length === 0, (el) =>
            el.child(
              div()
                .id("st-migration-mcp-empty")
                .text_size(11.5)
                .text_color(t.dim)
                .child(tr("No Herdr2-generated MCP entries found.", "未发现 Herdr2 自生成的 MCP 条目。")),
            ),
          )
          .when(candidates.length > 0, (el) =>
            el.child(
              v_flex()
                .gap(4)
                .children(
                  candidates.map((cand, idx) =>
                    h_flex()
                      .id(`st-migration-mcp-${idx}`)
                      .w_full()
                      .gap(6)
                      .items_center()
                      .rounded(6)
                      .bg(t.raised)
                      .px(8)
                      .py(5)
                      .child(
                        div()
                          .min_w(0)
                          .flex_1()
                          .font_family("monospace")
                          .text_size(11)
                          .text_color(t.foreground)
                          .truncate()
                          .child(`${cand.file ?? "?"}:${cand.server_name ?? "?"}`),
                      )
                      .child(div().flex_none().text_size(10.5).text_color(t.dim).child(`${cand.format ?? ""}${cand.reason ? ` · ${cand.reason}` : ""}`)),
                  ),
                ),
            ),
          )
      : null;

    const cleanResultPanel = cleanResult
      ? v_flex()
          .id("st-migration-clean-result")
          .w_full()
          .gap(4)
          .px(10)
          .py(8)
          .rounded(8)
          .border_1()
          .border_color(t.border)
          .bg(t.raised)
          .child(
            div()
              .text_size(11.5)
              .text_color(t.foreground)
              .whitespace_normal()
              .child(String(cleanResult.message ?? (cleanResult.dry_run ? tr("Dry run complete.", "预览完成。") : tr("Cleanup complete.", "清理完成。")))),
          )
          .when(Array.isArray(cleanResult.backup_paths) && cleanResult.backup_paths.length > 0, (el) =>
            el.child(
              div()
                .font_family("monospace")
                .text_size(10.5)
                .text_color(t.dim)
                .whitespace_normal()
                .child(`${tr("Backups", "备份")}: ${cleanResult.backup_paths.join(", ")}`),
            ),
          )
      : null;

    const sessionRows = sessions.map((session) => {
      const sid = String(session.session_id ?? session.address ?? "");
      const key = safeId(sid);
      return v_flex()
        .id(`st-migration-session-${key}`)
        .w_full()
        .gap(5)
        .px(10)
        .py(8)
        .rounded(8)
        .border_1()
        .border_color(t.border)
        .bg(t.raised)
        .child(
          h_flex()
            .w_full()
            .gap(6)
            .flex_wrap()
            .items_center()
            .child(div().min_w(0).truncate().font_family("monospace").text_size(11.5).text_color(t.foreground).child(sid))
            .when(Boolean(session.address), (row) =>
              row.child(div().flex_none().text_size(10.5).text_color(t.dim).child(String(session.address))),
            )
            .when(Boolean(session.agent), (row) =>
              row.child(div().flex_none().text_size(10.5).text_color(t.muted).child(String(session.agent))),
            )
            .when(Boolean(session.read_only), (row) =>
              row.child(
                div()
                  .flex_none()
                  .px(5)
                  .py(1)
                  .rounded(4)
                  .bg(t.raised)
                  .border_1()
                  .border_color(t.border)
                  .text_size(10)
                  .text_color(t.muted)
                  .child(tr("Read-only", "只读")),
              ),
            )
            .when(Boolean(session.archived), (row) =>
              row.child(
                div()
                  .flex_none()
                  .px(5)
                  .py(1)
                  .rounded(4)
                  .bg(t.raised)
                  .border_1()
                  .border_color(t.border)
                  .text_size(10)
                  .text_color(t.muted)
                  .child(tr("Archived", "已归档")),
              ),
            ),
        )
        .when(Boolean(session.summary || session.cwd || session.transcript_entries != null), (el) =>
          el.child(
            div()
              .text_size(11)
              .line_height("16px")
              .text_color(t.muted)
              .whitespace_normal()
              .child(
                [
                  session.cwd ? `cwd: ${session.cwd}` : null,
                  session.transcript_entries != null ? `${session.transcript_entries} ${tr("entries", "条记录")}` : null,
                  session.summary ? String(session.summary) : null,
                ]
                  .filter(Boolean)
                  .join(" · "),
              ),
          ),
        )
        .child(
          h_flex()
            .gap(6)
            .flex_wrap()
            .items_center()
            .child(
              btn(
                `st-migration-export-md-${key}`,
                tr("Export Markdown", "导出 Markdown"),
                (clickCx) => this.migrationExport(sid, "md", clickCx),
                false,
                Boolean(busy),
              ),
            )
            .child(
              btn(
                `st-migration-export-json-${key}`,
                tr("Export JSON", "导出 JSON"),
                (clickCx) => this.migrationExport(sid, "json", clickCx),
                false,
                Boolean(busy),
              ),
            ),
        );
    });

    const exportPanel = exportResult
      ? v_flex()
          .id("st-migration-export-result")
          .w_full()
          .gap(5)
          .px(10)
          .py(8)
          .rounded(8)
          .border_1()
          .border_color(t.accent ?? "#3b82f6")
          .bg(t.raised)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .child(
                div()
                  .min_w(0)
                  .truncate()
                  .font_family("monospace")
                  .text_size(11.5)
                  .text_color(t.foreground)
                  .child(`${exportResult.session_id ?? exportResult.sessionId ?? "session"} · ${exportResult.format ?? "md"}`),
              )
              .child(
                btn(
                  "st-migration-export-close",
                  tr("Close", "关闭"),
                  (clickCx) => this.closeMigrationExport(clickCx),
                ),
              ),
          )
          .child(
            div()
              .id("st-migration-export-content")
              .w_full()
              .min_w(0)
              .max_h(220)
              .overflow_y_scrollbar()
              .rounded(6)
              .bg(t.background)
              .border_1()
              .border_color(t.border)
              .p(8)
              .font_family("monospace")
              .text_size(11)
              .line_height("17px")
              .text_color(t.foreground)
              .whitespace_normal()
              .child(String(exportResult.content ?? "")),
          )
      : null;

    return v_flex()
      .id("st-migration-card")
      .w_full()
      .gap(10)
      .px(14)
      .py(12)
      .rounded(10)
      .border_1()
      .border_color(t.border)
      .bg(t.surface)
      .child(
        h_flex()
          .w_full()
          .items_center()
          .justify_between()
          .gap(8)
          .child(
            v_flex()
              .gap(3)
              .child(heading(tr("ACP / MCP Migration", "ACP / MCP 迁移")))
              .child(
                div()
                  .text_size(12)
                  .line_height("18px")
                  .text_color(t.dim)
                  .whitespace_normal()
                  .child(
                    tr(
                      "Legacy ACP sessions are archived read-only. Only Herdr2-generated MCP entries can be cleaned after confirmation; third-party MCP configuration is never modified.",
                      "旧 ACP 会话已归档为只读。仅可在确认后清理 Herdr2 自生成的 MCP 条目，绝不会修改第三方 MCP 配置。",
                    ),
                  ),
              ),
          )
          .child(
            btn(
              "st-migration-refresh",
              loading ? tr("Checking…", "检查中…") : tr("Refresh", "刷新"),
              (clickCx) => spawnLoad(clickCx),
              false,
              loading,
            ),
          ),
      )
      .when(Boolean(error), (el) =>
        el.child(
          div()
            .id("st-migration-error")
            .w_full()
            .px(10)
            .py(7)
            .rounded(8)
            .bg(t.raised)
            .border_1()
            .border_color(t.blocked ?? "#ef4444")
            .text_size(11.5)
            .text_color(t.blocked ?? "#ef4444")
            .whitespace_normal()
            .child(String(error)),
        ),
      )
      .when(!status && loading, (el) =>
        el.child(
          div()
            .id("st-migration-loading")
            .text_size(11.5)
            .text_color(t.dim)
            .child(tr("Checking archived ACP sessions and MCP configuration…", "正在检查旧 ACP 会话与 MCP 配置…")),
        ),
      )
      .when(!status && !loading, (el) =>
        el.child(
          h_flex()
            .gap(8)
            .items_center()
            .child(
              btn(
                "st-migration-load",
                tr("Check migration status", "检查迁移状态"),
                (clickCx) => spawnLoad(clickCx),
              ),
            ),
        ),
      )
      .when(Boolean(status), (el) =>
        el
          .when(Boolean(noticePanel), (card) => card.child(noticePanel))
          .when(Boolean(legacyPanel), (card) => card.child(legacyPanel))
          .child(mcpList)
          .child(
            div()
              .id("st-migration-third-party")
              .text_size(11.5)
              .text_color(t.dim)
              .whitespace_normal()
              .child(
                tr(
                  `Third-party MCP configuration (${thirdParty} entr${thirdParty === 1 ? "y" : "ies"}) is preserved and never modified.`,
                  `第三方 MCP 配置（${thirdParty} 条）将被保留，绝不会被修改。`,
                ),
              ),
          )
          .when(Boolean(cleanResultPanel), (card) => card.child(cleanResultPanel))
          .child(
            v_flex()
              .id("st-migration-sessions")
              .w_full()
              .gap(6)
              .child(
                h_flex()
                  .w_full()
                  .items_center()
                  .justify_between()
                  .gap(8)
                  .child(div().text_size(12).font_semibold().text_color(t.foreground).child(tr("Archived legacy ACP sessions", "已归档的旧 ACP 会话")))
                  .child(
                    div()
                      .id("st-migration-sessions-summary")
                      .text_size(11)
                      .text_color(t.dim)
                      .child(
                        tr(
                          `${summary.total ?? sessions.length} total · ${summary.archived ?? 0} archived · ${summary.read_only ?? 0} read-only · ${summary.transcript_entries ?? 0} entries`,
                          `共 ${summary.total ?? sessions.length} 个 · ${summary.archived ?? 0} 已归档 · ${summary.read_only ?? 0} 只读 · ${summary.transcript_entries ?? 0} 条记录`,
                        ),
                      ),
                  ),
              )
              .when(sessions.length === 0, (list) =>
                list.child(
                  div()
                    .id("st-migration-sessions-empty")
                    .text_size(11.5)
                    .text_color(t.dim)
                    .child(tr("No archived ACP sessions found.", "未发现已归档的旧 ACP 会话。")),
                ),
              )
              .when(sessions.length > 0, (list) => list.children(sessionRows)),
          )
          .when(Boolean(exportPanel), (card) => card.child(exportPanel))
          .when(!notice && !hasLegacy && sessions.length === 0 && !exportPanel, (card) =>
            card.child(
              div()
                .id("st-migration-empty")
                .text_size(11.5)
                .text_color(t.dim)
                .child(tr("No legacy ACP or MCP items remain.", "未发现需要迁移的旧 ACP/MCP 项目。")),
            ),
          ),
      );
  },
};
