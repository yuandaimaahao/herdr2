import { div } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { h2, pickFolder, checking } from "herdr";

// Workspace provider allowlist (`workspace-providers.json`) management via
// `h2 worktree providers list|add|remove [--on <machine>] --json`.

function wpTryJson(text) {
  const raw = String(text ?? "").trim();
  if (!raw) return null;
  try { return JSON.parse(raw); } catch {}
  return null;
}

// Core writes JSON to stdout on success and `{error:{message}}` on failure;
// keep the structured message and never mistake malformed output for data.
function wpParseCoreJson(r, fallback) {
  const stdout = String(r?.stdout ?? "").trim();
  const stderr = String(r?.stderr ?? "").trim();
  const parsed = (stdout ? wpTryJson(stdout) : null) ?? (stderr ? wpTryJson(stderr) : null);
  if (r?.code !== 0) {
    const msg = parsed?.error?.message || parsed?.message || stdout || stderr || fallback;
    throw new Error(String(msg));
  }
  if (parsed?.error?.message) throw new Error(String(parsed.error.message));
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    const shown = (stdout || stderr).slice(0, 200);
    throw new Error(shown ? `Malformed JSON from Core: ${shown}` : "Malformed JSON from Core: empty response.");
  }
  return parsed;
}

function wpNormalizeProviderData(parsed) {
  const rawEntries = Array.isArray(parsed?.entries) ? parsed.entries : [];
  const entries = rawEntries
    .filter((e) => e && typeof e === "object" && typeof e.path === "string")
    .map((e) => ({
      path: e.path,
      exists: e.exists === true,
      hasHook: e.hasHook === true,
      canonicalPath: typeof e.canonicalPath === "string" ? e.canonicalPath : "",
      isCanonical: e.isCanonical !== false,
    }));
  const providers = Array.isArray(parsed?.providers)
    ? parsed.providers.filter((p) => typeof p === "string")
    : entries.map((e) => e.path);
  return {
    configPath: typeof parsed?.configPath === "string" ? parsed.configPath : "",
    providers,
    entries,
  };
}

function wpApplyMutationData(parsed, prev) {
  const next = wpNormalizeProviderData(parsed);
  if (!next.configPath && prev?.configPath) next.configPath = prev.configPath;
  return next;
}

function wpEntryBadges(entry) {
  const badges = [];
  badges.push(entry.exists
    ? { key: "exists", en: "Exists", zh: "目录存在", tone: "ok" }
    : { key: "missing", en: "Missing", zh: "目录不存在", tone: "warn" });
  badges.push(entry.hasHook
    ? { key: "hook", en: "Hook found", zh: "已含 Hook", tone: "ok" }
    : { key: "no-hook", en: "No hook", zh: "缺少 Hook", tone: "warn" });
  if (!entry.isCanonical) {
    badges.push({ key: "non-canonical", en: "Non-canonical", zh: "非规范路径", tone: "danger" });
  }
  return badges;
}

export const worktreeProvidersMethods = {
  providerArgs(base) {
    return this.providerMachine ? [...base, "--on", this.providerMachine] : base;
  },

  async loadWorktreeProviders() {
    if (this.providerLoading || (typeof checking === "function" && checking())) return;
    this.providerLoading = true;
    this.providerError = null;
    try {
      const r = await h2([...this.providerArgs(["worktree", "providers", "list"]), "--json"], { timeout: 30000 });
      const parsed = wpParseCoreJson(r, "Failed to read workspace provider allowlist.");
      this.providerData = wpNormalizeProviderData(parsed);
    } catch (e) {
      this.providerError = String(e?.message ?? e);
    } finally {
      this.providerLoading = false;
    }
  },

  selectProviderMachine(machine, cx) {
    if ((this.providerMachine ?? null) === (machine ?? null)) return;
    this.providerMachine = machine ?? null;
    this.providerData = null;
    this.providerError = null;
    this.providerNotice = null;
    cx?.notify?.();
    cx?.spawn?.(async (cx) => {
      await this.loadWorktreeProviders();
      cx.notify();
    });
  },

  addWorktreeProvider(cx) {
    if (this.providerBusy) return;
    const path = String(this.providerPathInput?.value?.() ?? "").trim();
    if (!path) {
      this.providerError = this.tr("Please enter a workspace provider owner directory path.", "请先输入 Workspace Provider Owner 目录路径。");
      this.providerNotice = null;
      cx?.notify?.();
      return;
    }
    this.providerBusy = "add";
    this.providerError = null;
    this.providerNotice = null;
    cx?.notify?.();
    cx?.spawn?.(async (cx) => {
      try {
        const r = await h2([...this.providerArgs(["worktree", "providers", "add", path]), "--json"], { timeout: 30000 });
        const parsed = wpParseCoreJson(r, "Failed to add workspace provider.");
        this.providerData = wpApplyMutationData(parsed, this.providerData);
        const added = typeof parsed.addedPath === "string" && parsed.addedPath ? parsed.addedPath : path;
        const already = parsed.alreadyPresent === true;
        const hasHook = parsed.hasHook === true;
        const host = this.providerMachine ? ` (${this.providerMachine})` : "";
        const hookNote = hasHook
          ? this.tr("· `.herdr2/workspace-provider` found", "· 已发现 `.herdr2/workspace-provider`")
          : this.tr("· no `.herdr2/workspace-provider` hook", "· 未发现 `.herdr2/workspace-provider`");
        this.providerNotice = already
          ? this.tr(`Already in allowlist${host}: ${added} ${hookNote}`, `该路径已在白名单中${host}：${added} ${hookNote}`)
          : this.tr(`Added to allowlist${host}: ${added} ${hookNote}`, `已加入白名单${host}：${added} ${hookNote}`);
        this.providerPathInput?.set_value?.("");
      } catch (e) {
        this.providerError = String(e?.message ?? e);
      } finally {
        this.providerBusy = null;
        cx.notify();
      }
    });
  },

  removeWorktreeProvider(path, cx) {
    if (this.providerBusy) return;
    const target = String(path ?? "").trim();
    if (!target) return;
    this.providerBusy = `remove:${target}`;
    this.providerError = null;
    this.providerNotice = null;
    cx?.notify?.();
    cx?.spawn?.(async (cx) => {
      try {
        const r = await h2([...this.providerArgs(["worktree", "providers", "remove", target]), "--json"], { timeout: 30000 });
        const parsed = wpParseCoreJson(r, "Failed to remove workspace provider.");
        this.providerData = wpApplyMutationData(parsed, this.providerData);
        const removedPath = typeof parsed.removedPath === "string" && parsed.removedPath ? parsed.removedPath : target;
        const removed = parsed.removed !== false;
        this.providerNotice = removed
          ? this.tr(`Removed from allowlist: ${removedPath}`, `已从白名单移除：${removedPath}`)
          : this.tr(`Not in allowlist: ${removedPath}`, `该路径不在白名单中：${removedPath}`);
      } catch (e) {
        this.providerError = String(e?.message ?? e);
      } finally {
        this.providerBusy = null;
        cx.notify();
      }
    });
  },

  browseWorktreeProvider(cx) {
    if (this.providerMachine) {
      this.providerError = this.tr(
        `The folder picker only browses this computer. Enter the path on ${this.providerMachine} manually.`,
        `文件夹选择器仅能浏览本机目录，请手动输入远程主机 ${this.providerMachine} 上的路径。`,
      );
      this.providerNotice = null;
      cx?.notify?.();
      return;
    }
    if (this.providerBrowsing) return;
    this.providerBrowsing = true;
    this.providerError = null;
    cx?.spawn?.(async (cx) => {
      try {
        const folder = await pickFolder({ prompt: this.tr("Choose workspace provider owner folder", "选择 Workspace Provider Owner 目录") });
        if (folder) {
          this.providerPathInput?.set_value?.(folder);
          this.providerNotice = null;
        }
      } catch (e) {
        this.providerError = String(e?.message ?? e);
      } finally {
        this.providerBrowsing = false;
        cx.notify();
      }
    });
  },

  worktreeProviders(t, cx) {
    const accentBg = t.accent ?? t.solid ?? "#2563eb";
    const accentFg = t.accent_foreground ?? t.solid_foreground ?? "#ffffff";
    const data = this.providerData;
    const entries = Array.isArray(data?.entries) ? data.entries : [];
    const busy = Boolean(this.providerBusy);
    const machines = (this.machineList ?? []).filter((m) => !m.temporary);

    const primaryBtn = (id, label, onClick, disabled = false) =>
      div()
        .id(id)
        .px(12)
        .py(6)
        .rounded(7)
        .text_size(12.5)
        .font_semibold()
        .bg(accentBg)
        .text_color(accentFg)
        .when(disabled, (el) => el.opacity(0.55))
        .when(!disabled, (el) => el.cursor_pointer().hover((s) => s.opacity(0.9)).on_click(onClick))
        .child(label);

    const machineChip = (id, label, value) => {
      const on = (this.providerMachine ?? null) === value;
      return div()
        .id(`st-wp-m-${id}`)
        .px(10)
        .py(4)
        .rounded(6)
        .border_1()
        .border_color(on ? accentBg : t.border)
        .bg(on ? accentBg : t.raised)
        .cursor_pointer()
        .text_size(12.5)
        .text_color(on ? accentFg : t.foreground)
        .on_click((_e, cx) => this.selectProviderMachine(value, cx))
        .child(label);
    };

    return v_flex()
      .w_full()
      .gap(16)
      // 0. Target machine selector (Local / configured remote machines)
      .child(
        h_flex()
          .w_full()
          .px(14)
          .py(10)
          .rounded(10)
          .border_1()
          .border_color(t.border)
          .bg(t.surface)
          .items_center()
          .justify_between()
          .gap(10)
          .flex_wrap()
          .child(
            h_flex()
              .gap(6)
              .items_center()
              .flex_wrap()
              .child(div().text_size(12).text_color(t.dim).child(this.tr("Target Machine:", "目标主机：")))
              .child(machineChip("local", this.tr("This computer", "本机"), null))
              .children(machines.map((m) => machineChip(m.name, m.name, m.name))),
          )
          .child(
            div()
              .text_size(11.5)
              .text_color(t.dim)
              .child(
                this.providerMachine
                  ? this.tr(`Managing workspace providers on ${this.providerMachine}`, `正在管理远程主机 ${this.providerMachine} 的 Workspace Providers`)
                  : this.tr("Managing workspace providers on this computer", "正在管理本机的 Workspace Providers"),
              ),
          ),
      )
      // 1. Allowlist config path & explanation
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .p(14)
          .rounded(10)
          .border_1()
          .border_color(t.border)
          .bg(t.surface)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(10)
              .child(div().text_size(14).font_semibold().text_color(t.foreground).child(this.tr("Workspace Provider Allowlist", "Workspace Provider 白名单")))
              .child(
                this.button(
                  t,
                  "st-wp-refresh",
                  this.providerLoading ? this.tr("Loading…", "加载中…") : this.tr("Refresh", "刷新"),
                  (_e, cx) => { cx.spawn(async (cx) => { await this.loadWorktreeProviders(); cx.notify(); }); },
                ),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .gap(6)
              .items_center()
              .flex_wrap()
              .child(div().text_size(11.5).text_color(t.dim).child(this.tr("Config file:", "配置文件：")))
              .child(
                div()
                  .id("st-wp-config-path")
                  .min_w(0)
                  .whitespace_normal()
                  .text_size(11.8)
                  .text_color(t.foreground)
                  .child(data?.configPath || this.tr("Unknown", "未知")),
              ),
          )
          .child(
            div()
              .w_full()
              .min_w(0)
              .whitespace_normal()
              .text_size(11.8)
              .line_height("17px")
              .text_color(t.muted)
              .child(
                this.tr(
                  "Repositories with `.herdr2/workspace-provider` must have their canonical owner path authorized here before Herdr2 creates worktrees in them. Paths are canonicalized before comparison, and the file is written atomically with 0600 permissions.",
                  "包含 `.herdr2/workspace-provider` 的外部仓库需先将 Owner 的规范路径（canonical path）加入此白名单，Herdr2 才会在其中创建 Worktree。路径比较前会做 realpath 规范化，配置文件以 0600 权限原子写入。",
                ),
              ),
          ),
      )
      // 2. Add provider (manual input + local Browse)
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Add Workspace Provider", "添加 Workspace Provider")))
          .child(
            h_flex()
              .w_full()
              .min_w(0)
              .gap(8)
              .items_center()
              .flex_wrap()
              .child(
                div()
                  .flex_1()
                  .min_w(180)
                  .px(8)
                  .py(3)
                  .rounded(6)
                  .border_1()
                  .border_color(t.border)
                  .bg(t.background)
                  .child(Input.new(this.providerPathInput).h(26).text_size(12.5).text_color(t.foreground)),
              )
              .when(!this.providerMachine, (el) =>
                el.child(
                  this.button(
                    t,
                    "st-wp-browse",
                    this.providerBrowsing ? this.tr("Browsing…", "浏览中…") : this.tr("Browse…", "浏览…"),
                    (_e, cx) => this.browseWorktreeProvider(cx),
                  ),
                ),
              )
              .when(Boolean(this.providerMachine), (el) =>
                el.child(
                  div()
                    .id("st-wp-browse-hint")
                    .text_size(11.5)
                    .text_color(t.dim)
                    .child(this.tr("Browse is local-only", "仅本机支持浏览目录")),
                ),
              )
              .child(
                primaryBtn(
                  "st-wp-add",
                  this.providerBusy === "add" ? this.tr("Adding…", "添加中…") : this.tr("Add", "添加"),
                  (_e, cx) => this.addWorktreeProvider(cx),
                  busy || this.providerBrowsing,
                ),
              ),
          )
          .child(
            div()
              .text_size(11.5)
              .text_color(t.dim)
              .child(this.tr(
                "Enter an existing directory path; it is canonicalized before being saved.",
                "请输入已存在的目录路径，保存前会自动规范化为 canonical path。",
              )),
          ),
      )
      // 3. Inline feedback
      .when(Boolean(this.providerError), (el) =>
        el.child(
          div()
            .id("st-wp-error")
            .px(12)
            .py(8)
            .rounded(8)
            .border_1()
            .border_color(t.blocked)
            .bg(t.surface)
            .whitespace_normal()
            .text_size(12.5)
            .text_color(t.blocked)
            .child(this.providerError),
        ),
      )
      .when(Boolean(this.providerNotice), (el) =>
        el.child(
          div()
            .id("st-wp-notice")
            .px(12)
            .py(8)
            .rounded(8)
            .border_1()
            .border_color(t.ansi2)
            .bg(t.surface)
            .whitespace_normal()
            .text_size(12.5)
            .text_color(t.ansi2)
            .child(this.providerNotice),
        ),
      )
      // 4. Current allowlist entries
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr(`Authorized Providers (${entries.length})`, `已授权 Provider（${entries.length}）`)))
          .when(this.providerLoading && !data, (el) =>
            el.child(
              div()
                .id("st-wp-loading")
                .px(14)
                .py(12)
                .rounded(10)
                .border_1()
                .border_color(t.border)
                .bg(t.surface)
                .text_size(12)
                .text_color(t.dim)
                .child(this.tr("Loading workspace providers…", "正在读取 Workspace Provider 列表…")),
            ),
          )
          .when(Boolean(data), (el) =>
            el.child(
              v_flex()
                .w_full()
                .rounded(10)
                .border_1()
                .border_color(t.border)
                .bg(t.surface)
                .overflow_hidden()
                .when(entries.length === 0, (box) =>
                  box.child(
                    div()
                      .id("st-wp-empty")
                      .px(14)
                      .py(14)
                      .text_size(12)
                      .text_color(t.dim)
                      .child(this.tr(
                        "No workspace providers authorized yet. Add a directory path above.",
                        "尚未授权任何 Workspace Provider，可在上方添加目录路径。",
                      )),
                  ),
                )
                .children(
                  entries.map((e, idx) => {
                    const badges = wpEntryBadges(e);
                    const removing = this.providerBusy === `remove:${e.path}`;
                    return h_flex()
                      .id(`st-wp-row-${idx}`)
                      .w_full()
                      .min_w(0)
                      .px(14)
                      .py(10)
                      .gap(12)
                      .items_center()
                      .when(idx > 0, (row) => row.border_t(1).border_color(t.border))
                      .child(
                        v_flex()
                          .flex_1()
                          .min_w(0)
                          .gap(3)
                          .child(div().w_full().min_w(0).whitespace_normal().text_size(12.8).text_color(t.foreground).child(e.path))
                          .when(Boolean(e.canonicalPath && e.canonicalPath !== e.path), (v) =>
                            v.child(
                              div()
                                .w_full()
                                .min_w(0)
                                .whitespace_normal()
                                .text_size(11.3)
                                .text_color(t.dim)
                                .child(`→ ${e.canonicalPath}`),
                            ),
                          )
                          .child(
                            h_flex()
                              .gap(5)
                              .items_center()
                              .flex_wrap()
                              .children(
                                badges.map((b) =>
                                  div()
                                    .px(6)
                                    .py(1)
                                    .rounded(4)
                                    .bg(t.background)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(10.5)
                                    .text_color(b.tone === "ok" ? t.ansi2 : b.tone === "danger" ? t.blocked : t.working)
                                    .child(this.tr(b.en, b.zh)),
                                ),
                              ),
                          ),
                      )
                      .child(
                        this.button(
                          t,
                          `st-wp-remove-${idx}`,
                          removing ? this.tr("Removing…", "移除中…") : this.tr("Remove", "移除"),
                          (_e, cx) => this.removeWorktreeProvider(e.path, cx),
                        ),
                      );
                  }),
                ),
            ),
          ),
      );
  },
};
