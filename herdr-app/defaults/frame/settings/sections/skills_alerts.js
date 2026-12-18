import { div } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { hc, settings, playSound, notify, checking } from "herdr";
import { UI_FEATURES, isDroveSkillId } from "@herdr/shared/ui_features.js";
import { SUPPORTED_AGENTS_CATALOG, alpha } from "../catalog.js";

export const skillsAlertsMethods = {
  skillArgs(base) {
    return this.skillMachine ? [...base, "--on", this.skillMachine] : base;
  },

  async loadSkills() {
    if (this.skillLoading || (typeof checking === "function" && checking())) return;
    this.skillLoading = true;
    this.skillError = null;
    try {
      const r = await hc([...this.skillArgs(["skill", "status"]), "--json"], { timeout: 60000 });
      let parsed = null;
      try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
      if (r.code !== 0) {
        throw new Error(parsed?.error?.message || (r.stderr || r.stdout || "Failed to inspect skills.").trim());
      }
      this.skillData = parsed;
    } catch (e) {
      this.skillError = String(e?.message ?? e);
    } finally {
      this.skillLoading = false;
    }
  },

  installSkills(opts, cx) {
    if (this.skillInstalling) return;
    const tag = opts?.target ? "custom" : opts?.agent ? opts.agent : "all";
    this.skillInstalling = tag;
    this.skillError = null;
    this.skillResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const args = this.skillArgs(["skill", "install"]);
        args.push("--json");
        if (opts?.target) args.push("--target", opts.target);
        else if (opts?.agent) args.push("--agent", opts.agent);
        else args.push("--all");
        const r = await hc(args, { timeout: 60000 });
        let parsed = null;
        try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
        if (r.code !== 0) {
          throw new Error(parsed?.error?.message || (r.stderr || r.stdout || "Skill installation failed.").trim());
        }
        if (parsed?.status) this.skillData = parsed.status;
        else await this.loadSkills();
        const hostNote = this.skillMachine ? ` (${this.skillMachine})` : "";
        const noneApplied = (parsed?.installedCount ?? 0) === 0 && (parsed?.targets ?? []).length === 0;
        this.skillResult = {
          ok: true,
          usedAi: false,
          summary: noneApplied
            ? this.tr(
                `No installed agents detected${hostNote}; skipped skill installation.`,
                `${this.skillMachine ? `远程主机 ${this.skillMachine} ` : "本机"}未检测到已安装的 Agent，已跳过 Skill 安装。`,
              )
            : this.tr(
                `Installed ${parsed?.installedCount ?? 0} skill file(s) across ${(parsed?.targets ?? []).length} target(s)${hostNote}.`,
                `已为${this.skillMachine ? `远程主机 ${this.skillMachine} 的 ` : ""}${(parsed?.targets ?? []).length} 个目标目录安装 ${parsed?.installedCount ?? 0} 个 Skill 文件。`,
              ),
          targets: parsed?.targets ?? [],
          tips: [],
        };
      } catch (e) {
        this.skillError = String(e?.message ?? e);
        notify({
          title: this.tr("Skill installation failed", "Skill 安装失败"),
          body: this.skillError,
          level: "error",
        });
      } finally {
        this.skillInstalling = false;
        cx.notify();
      }
    });
  },

  aiInstallSkills(cx) {
    if (this.skillInstalling) return;
    this.skillInstalling = "ai";
    this.skillError = null;
    this.skillResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const hint = String(this.skillAiHintInput?.value?.() ?? "").replace(/\r?\n/g, " ").trim();
        const args = this.skillArgs(["skill", "ai-install", "--lang", this.lang()]);
        args.push("--json");
        if (hint) args.push("--query", hint);
        const r = await hc(args, { timeout: 120000 });
        let parsed = null;
        try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
        if (r.code !== 0) {
          throw new Error(parsed?.error?.message || (r.stderr || r.stdout || "AI skill installation failed.").trim());
        }
        if (parsed?.status) this.skillData = parsed.status;
        else await this.loadSkills();
        this.skillResult = {
          ok: true,
          usedAi: Boolean(parsed?.usedAi),
          model: parsed?.model ?? null,
          aiError: parsed?.aiError ?? null,
          summary: parsed?.summary || this.tr("Companion skills installed.", "配套 Skill 已安装完成。"),
          targets: parsed?.targets ?? [],
          tips: Array.isArray(parsed?.tips) ? parsed.tips : [],
        };
        notify({
          title: parsed?.aiError
            ? this.tr("Skill installation completed with warnings", "Skill 安装已完成（含提示）")
            : this.tr("AI Skill installation completed", "AI Skill 安装完成"),
          body: this.skillResult.summary,
          level: parsed?.aiError ? "warning" : "success",
        });
      } catch (e) {
        this.skillError = String(e?.message ?? e);
        notify({
          title: this.tr("AI Skill installation failed", "AI Skill 安装失败"),
          body: this.skillError,
          level: "error",
        });
      } finally {
        this.skillInstalling = false;
        cx.notify();
      }
    });
  },

  skills(t, cx) {
    const data = this.skillData ?? {};
    const rawBundled = Array.isArray(data.bundledSkills) ? data.bundledSkills : [
      { id: "herdr2", summaryEn: "Core h2 CLI orchestration & ACP sub-agents", summaryZh: "核心 h2 CLI 编排与无头 ACP 子智能体" },
      { id: "pair", summaryEn: "1-to-1 Master/Sub-Agent Pair Mode coordination", summaryZh: "1 对 1 主从协同（Pair Mode）" },
      { id: "drove", summaryEn: "Multi-agent DAG orchestration", summaryZh: "Drove 多智能体 DAG 编排" },
      { id: "drove-add", summaryEn: "Append tasks to active Drove Runs", summaryZh: "向 Drove Run 追加新任务" },
      { id: "drove-setup", summaryEn: "Configure Drove roles & AI", summaryZh: "配置 Drove 角色与 AI" },
    ];
    const bundled = UI_FEATURES?.drove
      ? rawBundled
      : rawBundled.filter((sk) => !isDroveSkillId(sk?.id ?? sk?.name));
    const rawAgents = Array.isArray(data.agents) ? data.agents : [];
    // Cross-reference Agents & ACP detection when targeting the same machine so detected agents stay aligned.
    const sameMachine = (this.skillMachine ?? null) === (this.droveMachine ?? null);
    const acpRowsById = new Map();
    if (sameMachine) {
      for (const r of this.detectedAgentRows()) {
        acpRowsById.set(r.id, r);
      }
    }
    const catalogOrder = new Map(SUPPORTED_AGENTS_CATALOG.map((c, idx) => [c.id, idx]));
    const agents = rawAgents
      .map((a) => {
        const canonicalId = a.id === "antigravity" ? "agy" : a.id;
        const acpRow = acpRowsById.get(canonicalId);
        const cliDetected = Boolean(
          a.cliDetected ||
            (Array.isArray(a.detectedBy) && a.detectedBy.some((d) => String(d).startsWith("cli:"))) ||
            acpRow?.cliInstalled ||
            acpRow?.anyInstalled,
        );
        const detected = Boolean(a.detected || cliDetected);
        return {
          ...a,
          canonicalId,
          name: acpRow?.name || a.name,
          cliDetected,
          detected,
        };
      })
      .sort((a, b) => {
        const rank = (x) => (x.cliDetected ? 0 : x.detected ? 1 : 2);
        const d = rank(a) - rank(b);
        if (d !== 0) return d;
        const oa = catalogOrder.has(a.canonicalId) ? catalogOrder.get(a.canonicalId) : 999;
        const ob = catalogOrder.has(b.canonicalId) ? catalogOrder.get(b.canonicalId) : 999;
        if (oa !== ob) return oa - ob;
        return String(a.name).localeCompare(String(b.name));
      });
    const detectedAgents = agents.filter((a) => a.detected);
    // Only installed agents are ever listed: never fall back to uninstalled `agents`.
    const visibleAgents = detectedAgents;
    const noneDetected = this.skillData != null && detectedAgents.length === 0;
    const aiReady = Boolean(this.aiStatus?.configured);
    const busy = Boolean(this.skillInstalling);
    const primaryBtn = (id, label, onClick, disabled = false) =>
      div()
        .id(id)
        .px(12)
        .py(6)
        .rounded(7)
        .text_size(12.5)
        .font_semibold()
        .bg(t.accent)
        .text_color(t.accent_foreground)
        .when(disabled, (el) => el.opacity(0.55))
        .when(!disabled, (el) => el.cursor_pointer().hover((s) => s.opacity(0.9)).on_click(onClick))
        .child(label);

    const statusBadge = (st) => {
      if (st === "up_to_date") return [this.tr("Up to date", "已是最新"), t.ansi2];
      if (st === "outdated") return [this.tr("Update available", "有新版可更新"), t.working];
      if (st === "partial") return [this.tr("Partial", "部分已安装"), t.working];
      return [this.tr("Not installed", "未安装"), t.dim];
    };

    const machines = (this.machineList ?? []).filter((m) => !m.temporary);
    const machineChip = (id, label, value) => {
      const on = this.skillMachine === value;
      return div()
        .id(`st-skill-m-${id}`)
        .px(10)
        .py(4)
        .rounded(6)
        .border_1()
        .border_color(on ? t.accent : t.border)
        .bg(on ? t.accent : t.raised)
        .cursor_pointer()
        .text_size(12.5)
        .text_color(on ? t.accent_foreground : t.foreground)
        .on_click((_e, cx) => {
          this.skillMachine = value;
          this.skillData = null;
          this.skillError = null;
          this.skillResult = null;
          cx.spawn(async (cx) => {
            await this.loadSkills();
            cx.notify();
          });
        })
        .child(label);
    };

    return v_flex()
      .w_full()
      .gap(16)
      // 0. Target Machine Bar (Local / SSH Remotes)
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
                this.skillMachine
                  ? this.tr(`Managing skills on ${this.skillMachine}`, `正在管理远程主机 ${this.skillMachine} 的 Skills`)
                  : this.tr("Managing skills on this computer", "正在管理本机的 Skills"),
              ),
          ),
      )
      // 1. Companion Skills Overview & One-Click Install
      .child(
        v_flex()
          .w_full()
          .gap(10)
          .p(14)
          .rounded(10)
          .border_1()
          .border_color(t.border)
          .bg(t.surface)
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(10)
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(2)
                  .child(div().text_size(14).font_semibold().text_color(t.foreground).child(this.tr("Herdr2 Companion Skills", "Herdr2 配套 Skill 一键安装")))
                  .child(
                    div()
                      .text_size(12.2)
                      .text_color(t.dim)
                      .child(
                        UI_FEATURES?.drove
                          ? this.tr(
                              "Install `herdr2` + `drove` skills for `h2` & Drove DAGs.",
                              "安装 herdr2 与 drove 技能，让智能体协作编排。",
                            )
                          : this.tr(
                              "Install `herdr2` & `pair` skills so agents collaborate.",
                              "安装 herdr2 与 pair 技能，让智能体协同工作。",
                            ),
                      ),
                  ),
              )
              .child(
                h_flex()
                  .gap(8)
                  .flex_none()
                  .items_center()
                  .child(
                    this.button(
                      t,
                      "st-skill-refresh",
                      this.skillLoading ? this.tr("Scanning…", "扫描中…") : this.tr("Rescan", "重新扫描"),
                      (_e, cx) => { cx.spawn(async (cx) => { await this.loadSkills(); cx.notify(); }); },
                    ),
                  )
                  .child(
                    primaryBtn(
                      "st-skill-install-all",
                      this.skillInstalling === "all"
                        ? this.tr("Installing…", "安装中…")
                        : this.tr("Install to All Detected", "一键安装到已检测 Agent"),
                      (_e, cx) => this.installSkills({ all: true }, cx),
                      busy || noneDetected,
                    ),
                  ),
              ),
          )
          .child(
            h_flex()
              .gap(6)
              .flex_wrap()
              .children(
                bundled.map((sk) =>
                  div()
                    .px(8)
                    .py(3)
                    .rounded(6)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.background)
                    .text_size(11.5)
                    .text_color(t.foreground)
                    .tooltip(this.tr(sk.summaryEn || "", sk.summaryZh || ""))
                    .child(sk.id),
                ),
              ),
          ),
      )
      .when(Boolean(this.skillError), (el) =>
        el.child(div().px(12).py(8).rounded(8).border_1().border_color(t.blocked).bg(t.surface).text_size(12.5).text_color(t.blocked).child(this.skillError)),
      )
      .when(Boolean(this.skillResult), (el) =>
        el.child(
          v_flex()
            .gap(6)
            .p(12)
            .rounded(9)
            .border_1()
            .border_color(t.ansi2)
            .bg(t.ansi2 + "14")
            .child(
              h_flex()
                .items_center()
                .justify_between()
                .gap(8)
                .child(div().text_size(12.8).font_semibold().text_color(t.ansi2).child(this.skillResult.summary))
                .when(Boolean(this.skillResult.usedAi && this.skillResult.model), (b) =>
                  b.child(div().text_size(11).text_color(t.dim).child(`AI · ${this.skillResult.model}`)),
                ),
            )
            .when(Boolean(this.skillResult.aiError), (b) =>
              b.child(div().text_size(11.8).text_color(t.working).child(this.skillResult.aiError)),
            )
            .children(
              (this.skillResult.targets ?? []).map((item) =>
                div()
                  .text_size(11.8)
                  .text_color(t.foreground)
                  .child(`• ${item.agent}: ${item.target}${item.reason ? ` — ${item.reason}` : ""}`),
              ),
            )
            .children(
              (this.skillResult.tips ?? []).map((tip) =>
                div().text_size(11.5).text_color(t.muted).child(`→ ${tip}`),
              ),
            ),
        ),
      )
      // 2. AI-Assisted Skill Installer Card
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("AI Skill Installation Assistant", "✨ 自带 AI 智能安装助手")))
          .child(
            v_flex()
              .w_full()
              .gap(10)
              .p(14)
              .rounded(10)
              .border_1()
              .border_color(t.accent)
              .bg(t.surface)
              .child(
                div()
                  .text_size(12.5)
                  .line_height("18px")
                  .text_color(t.muted)
                  .child(
                    this.tr(
                      "Use Herdr2's built-in Core AI to inspect local CLIs, config directories, and non-standard agent tools, then automatically install and verify all Herdr2 skills.",
                      "调用 Herdr2 内置核心 AI 能力，自动扫描本机编程 CLI、配置目录及非标准工具，智能规划目标路径并完成全套 Skill 安装与校验。",
                    ),
                  ),
              )
              .child(
                h_flex()
                  .gap(8)
                  .items_center()
                  .child(
                    div()
                      .flex_1()
                      .px(8)
                      .py(3)
                      .rounded(6)
                      .border_1()
                      .border_color(t.border)
                      .bg(t.background)
                      .child(Input.new(this.skillAiHintInput).h(26).text_size(12.5).text_color(t.foreground)),
                  )
                  .child(
                    aiReady
                      ? primaryBtn(
                          "st-skill-ai-install",
                          this.skillInstalling === "ai"
                            ? this.tr("AI Installing…", "AI 分析安装中…")
                            : this.tr("✨ AI Auto-Install", "✨ AI 智能安装"),
                          (_e, cx) => this.aiInstallSkills(cx),
                          busy,
                        )
                      : this.button(
                          t,
                          "st-skill-goto-ai",
                          this.tr("Configure AI first…", "先配置 AI 助手…"),
                          (_e, cx) => {
                            this.section = "ai";
                            cx.spawn(async (cx) => { await this.loadAi(); cx.notify(); });
                            cx.notify();
                          },
                        ),
                  ),
              ),
          ),
      )
      // 3. Detected Local Agent Targets
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .flex_wrap()
              .child(this.heading(t, this.tr("Coding Agents & Skill Directories", "智能体 Skill 目录列表")))
              .child(
                h_flex()
                  .id("st-skill-filter-bar")
                  .gap(5)
                  .items_center()
                  .child(
                    div()
                      .id("st-skill-filter-detected")
                      .px(9)
                      .py(3)
                      .rounded(6)
                      .border_1()
                      .border_color(t.accent)
                      .bg(alpha(t.accent, "18") ?? t.raised)
                      .text_size(11.5)
                      .font_semibold()
                      .text_color(t.accent)
                      .child(this.tr(`Detected (${detectedAgents.length})`, `已检测到 (${detectedAgents.length})`)),
                  ),
              ),
          )
          .child(
            v_flex()
              .w_full()
              .rounded(10)
              .border_1()
              .border_color(t.border)
              .bg(t.surface)
              .overflow_hidden()
              .when(visibleAgents.length === 0, (el) =>
                el.child(
                  div()
                    .id("st-skill-empty")
                    .px(14)
                    .py(14)
                    .text_size(12)
                    .text_color(t.dim)
                    .child(
                      this.tr(
                        "No installed agents detected on this machine. Install an Agent CLI and click Rescan.",
                        "未检测到本机已安装的 Agent，请先安装 Agent CLI 后点击「重新扫描」。",
                      ),
                    ),
                ),
              )
              .children(
                visibleAgents.map((a, idx) => {
                  const [stLabel, stColor] = statusBadge(a.status);
                  const actLabel =
                    this.skillInstalling === a.id
                      ? this.tr("Installing…", "安装中…")
                      : a.status === "up_to_date"
                        ? this.tr("Reinstall", "重装")
                        : a.status === "outdated" || a.status === "partial"
                          ? this.tr("Update", "更新")
                          : this.tr("Install", "安装");
                  return h_flex()
                    .id(`st-skill-row-${a.id}`)
                    .w_full()
                    .px(14)
                    .py(10)
                    .gap(12)
                    .items_center()
                    .when(idx > 0, (el) => el.border_t(1).border_color(t.border))
                    .child(this.agentIconEl(t, a.canonicalId || a.id, 17))
                    .child(
                      v_flex()
                        .flex_1()
                        .min_w(0)
                        .gap(2)
                        .child(
                          h_flex()
                            .gap(7)
                            .items_center()
                            .flex_wrap()
                            .child(div().text_size(13).font_semibold().text_color(a.detected ? t.foreground : t.muted).child(a.name))
                            .when(a.cliDetected, (el) =>
                              el.child(
                                div()
                                  .px(6)
                                  .py(1)
                                  .rounded(4)
                                  .bg(t.ansi2 + "1c")
                                  .text_size(10.5)
                                  .text_color(t.ansi2)
                                  .child(this.tr("Detected", "已安装")),
                              ),
                            )
                            .when(!a.cliDetected && a.detected, (el) =>
                              el.child(
                                div()
                                  .px(6)
                                  .py(1)
                                  .rounded(4)
                                  .bg(t.background)
                                  .border_1()
                                  .border_color(t.border)
                                  .text_size(10.5)
                                  .text_color(t.muted)
                                  .child(this.tr("Config Dir", "仅配置目录")),
                              ),
                            )
                            .child(
                              div()
                                .px(6)
                                .py(1)
                                .rounded(4)
                                .bg(t.background)
                                .border_1()
                                .border_color(t.border)
                                .text_size(10.5)
                                .text_color(stColor)
                                .child(stLabel),
                            ),
                        )
                        .child(div().truncate().text_size(11.5).text_color(t.dim).child(a.skillsDir)),
                    )
                    .child(
                      this.button(t, `st-skill-inst-${a.id}`, actLabel, (_e, cx) => {
                        if (!busy) this.installSkills({ agent: a.id }, cx);
                      }),
                    );
                }),
              ),
          ),
      )
      // 4. Custom Directory Install
      .child(
        v_flex()
          .w_full()
          .gap(8)
          .child(this.heading(t, this.tr("Custom Skills Directory", "安装到自定义目录")))
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .child(
                div()
                  .flex_1()
                  .px(8)
                  .py(3)
                  .rounded(6)
                  .border_1()
                  .border_color(t.border)
                  .bg(t.background)
                  .child(Input.new(this.skillCustomDirInput).h(26).text_size(12.5).text_color(t.foreground)),
              )
              .child(
                this.button(
                  t,
                  "st-skill-install-custom",
                  this.skillInstalling === "custom" ? this.tr("Installing…", "安装中…") : this.tr("Install Here", "安装到此目录"),
                  (_e, cx) => {
                    const dir = String(this.skillCustomDirInput?.value?.() ?? "").trim();
                    if (!dir) {
                      this.skillError = this.tr("Please enter a target directory path.", "请先输入目标目录路径。");
                      cx.notify();
                      return;
                    }
                    this.installSkills({ target: dir }, cx);
                  },
                ),
              ),
          ),
      );
  },

  // Alerts ---------------------------------------------------------------

  alerts(t) {
    const sounds = this.person.sounds ?? {};
    const on = sounds.enabled !== false;
    const file = (f) => (f ? f.split(/[\\/]/).pop() : this.tr("Herdr's sound", "默认提示音"));
    return v_flex()
      .w_full()
      .child(this.heading(t, this.tr("Sounds", "提示音")))
      .child(
        this.row(
          t,
          this.tr("Play sounds", "播放提示音"),
          this.tr("When an agent needs you, and when one finishes while you're not looking. A note shows in the corner either way.", "当智能体需要你的确认，或在后台完成任务时播放提示音（右下角通知始终显示）。"),
          this.toggle(t, "st-sounds", on, (_e, cx) => this.change((p) => (p.sounds = { ...(p.sounds ?? {}), enabled: !on }), cx)),
        ),
      )
      .child(this.row(t, this.tr("An agent needs you", "智能体需要确认时"), file(sounds.blocked), this.button(t, "st-play-blocked", this.tr("Play", "试听"), () => playSound("blocked"))))
      .child(this.row(t, this.tr("An agent finished", "智能体完成任务时"), file(sounds.done), this.button(t, "st-play-done", this.tr("Play", "试听"), () => playSound("done"))))
      .child(div().pt(12).text_size(12.5).line_height("18px").text_color(t.dim).child(this.tr("Want your own sounds? Ask your agent to set sounds.done and sounds.blocked in settings.json to an MP3.", "如需自定义提示音，可在 settings.json 中配置 sounds.done 和 sounds.blocked 为 MP3 文件路径。")));
  },

  // Updates --------------------------------------------------------------
};
