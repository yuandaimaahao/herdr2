// App-owned settings mod. Writes changes immediately; no Save step.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, ScrollHandle, InputState, TextareaState } from "gpui-base";
import { theme, fonts, updates, settings, layouts, layout, spaces, keys, shared, setShared, appHome, readTextFile, writeTextFile, props, closeOverlay, notify, checking } from "herdr";
import { UI_FEATURES } from "@herdr/shared/ui_features.js";
import { parseKeysDoc, formatChord, findActionLabel } from "./shortcuts_model.js";
import { I, ALL_SECTIONS, SECTIONS } from "./catalog.js";
import { lookMethods } from "./sections/look.js";
import { keyboardMachinesMethods } from "./sections/keyboard_machines.js";
import { imActionsMethods } from "./sections/im_actions.js";
import { imViewMethods } from "./sections/im_view.js";
import { droveActionsMethods } from "./sections/drove_actions.js";
import { droveFixAiMethods } from "./sections/drove_fix_ai.js";
import { droveModelsMethods } from "./sections/drove_models.js";
import { droveStrengthsMethods } from "./sections/drove_strengths.js";
import { droveRoleCardMethods } from "./sections/drove_role_card.js";
import { aiViewMethods } from "./sections/ai_view.js";
import { agentsCardsMethods } from "./sections/agents_cards.js";
import { agentsViewMethods } from "./sections/agents_view.js";
import { droveViewMethods } from "./sections/drove_view.js";
import { skillsAlertsMethods } from "./sections/skills_alerts.js";
import { updatesActionsMethods } from "./sections/updates_actions.js";
import { updatesViewMethods } from "./sections/updates_view.js";

export default class Settings extends View {
  lang() {
    const raw = (typeof settings === "function" ? settings()?.language : undefined) ?? this.person?.language ?? "en";
    return String(raw).toLowerCase().startsWith("zh") ? "zh-CN" : "en";
  }

  tr(en, zh) {
    return this.lang() === "zh-CN" ? zh : en;
  }

  isSectionVisible(id) {
    return SECTIONS().some((s) => s.id === id) || (id === "drove" && Boolean(this.droveSectionEnabled));
  }

  init(_props, cx) {
    this.droveSectionEnabled = Boolean(UI_FEATURES?.drove);
    const asked = props()?.section;
    this.section = this.isSectionVisible(asked) ? asked : "look";
    this.sectionScrollHandles = Object.fromEntries(
      ALL_SECTIONS.map((s) => [s.id, typeof ScrollHandle?.new === "function" ? ScrollHandle.new() : null]),
    );
    this.picking = null; // "font" | "ui_font" while its list is open
    this.filter = "";
    this.fontInput = InputState.new({ placeholder: this.tr("Type to search fonts", "输入字体名称搜索") });
    this.fontInput.on("change", (_e, cx) => { this.filter = this.fontInput.value(); cx.notify(); });
    this.renameInput = InputState.new();
    this.renameInput.on("focus", (_e, cx) => { this.renameFocused = true; cx.notify(); });
    this.renameInput.on("blur", (_e, cx) => { this.renameFocused = false; cx.notify(); });
    this.renameInput.on("change", (_e, cx) => { if (this.machineEdit?.action === "rename") this.machineEdit.name = this.renameInput.value(); cx.notify(); });
    this.renameInput.on("submit", (_e, cx) => {
      const edit = this.machineEdit;
      if (edit?.action === "rename") this.machineAction(edit.machine, "rename", cx, edit.name);
    });
    this.person = {};
    this.raw = null;
    this.previews = {}; // layout name -> its "preview" picture
    this.previewsOf = "";
    this.machineList = null;
    this.machineLoading = false;
    this.machineError = null;
    this.machineBusy = {};
    this.machineResults = {};
    this.machineEdit = null;
    this.machineNotice = null;
    const activeSpaceMachine = typeof spaces === "function" ? (spaces()?.find((s) => s.active)?.machine ?? null) : null;
    this.droveMachine = activeSpaceMachine || null;
    this.aiStatus = null;
    this.aiLoading = false;
    this.aiSaving = false;
    this.aiTesting = false;
    this.aiModelsLoading = false;
    this.aiError = null;
    this.aiTestResult = null;
    this.aiModelsResult = null;
    this.aiProbingPromptMode = false;
    this.aiPromptProbeResult = null;
    this.droveData = null;
    this.droveLoading = false;
    this.droveSaving = false;
    this.drovePendingPatch = null;
    this.drovePendingSyncInputs = false;
    this.droveProbing = false;
    this.droveProbePromise = null;
    this.adapterStatus = null;
    this.adapterBusy = false;
    this.adapterConfigSaving = false;
    this.adapterError = null;
    this.adapterActionFeedback = {};
    this.agentFilter = "installed"; // "installed" | "issues"
    this.adapterRegistryUrlInput = InputState.new({
      placeholder: "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json",
    });
    this.droveAutoProbed = {};
    this.droveProbeAgentLaunching = false;
    this.droveProbeFixOpen = false;
    this.droveProbeFixFocusId = null;
    this.droveProbeFixAgent = null;
    this.droveProbeFixModel = null;
    this.droveProbeFixEffort = null;
    this.agentAiInstallTargetId = null;
    this.agentAiInstallAgent = null;
    this.agentAiInstallModel = null;
    this.agentAiInstallEffort = null;
    this.droveFixKnownAgents = {};
    this.droveFixKnownLoading = false;
    this.droveAiTesting = false;
    this.droveMagpieTesting = false;
    this.droveError = null;
    this.droveTestResult = null;
    this.droveMagpieResult = null;
    this.droveKeyDirty = false;
    this.droveShowAddRole = false;
    this.droveAiConfigMode = null; // null | "all" | "models" | "strengths" | "notes"
    this.droveAiConfiguring = false;
    this.droveAiRunningMode = null; // null | "all" | "models" | "strengths" | "notes"
    this.droveAiStage = null; // null | "probing" | "generating"
    this.droveNoteAiTarget = null; // null | "candidate:<roleId>:<idx>"
    this.droveStrengthAiTarget = null; // null | "candidate:<roleId>:<idx>"
    this.droveAiConfigResult = null;
    this.droveRolesBackup = null;
    this.droveAiPromptFocused = false;
    this.droveModelFilter = "";
    this.droveModelSubmit = null;
    this.droveModelInput = InputState.new({ placeholder: this.tr("Search or enter custom value…", "搜索或输入自定义值…") });
    this.droveModelInput.on("change", (_e, cx) => {
      this.droveModelFilter = this.droveModelInput.value();
      cx.notify();
    });
    this.droveModelInput.on("submit", (_e, cx) => {
      const custom = this.droveModelInput.value().trim();
      if (custom && this.droveModelSubmit) {
        const cb = this.droveModelSubmit;
        this.picking = null;
        this.droveModelSubmit = null;
        this.handle.focus();
        cb(custom, cx);
      }
    });
    this.droveStrengthFilter = "";
    this.droveStrengthSubmit = null;
    this.droveStrengthInput = InputState.new({ placeholder: this.tr("Add work type (comma-separated)…", "输入任务类型，回车或点击添加（支持逗号分隔）…") });
    this.droveStrengthInput.on("change", (_e, cx) => {
      this.droveStrengthFilter = this.droveStrengthInput.value();
      cx.notify();
    });
    this.droveStrengthInput.on("submit", (_e, cx) => {
      const raw = this.droveStrengthInput.value().trim();
      if (raw && this.droveStrengthSubmit) {
        this.droveStrengthSubmit(raw, cx);
        this.droveStrengthFilter = "";
        this.droveStrengthInput.set_value("");
        cx.notify();
      }
    });
    this.droveAiRolePromptInput = TextareaState.new({
      value: "",
      placeholder: "",
    });
    this.droveAiRolePromptInput.set_auto_grow(3, 8);
    this.droveAiRolePromptInput.on("focus", (_e, cx) => { this.droveAiPromptFocused = true; cx.notify(); });
    this.droveAiRolePromptInput.on("blur", (_e, cx) => { this.droveAiPromptFocused = false; cx.notify(); });
    this.droveAiRolePromptInput.on("change", (_e, cx) => { cx.notify(); });
    this.droveAiRolePromptInput.on("submit", (e, cx) => {
      if ((e?.ctrl || e?.meta) && !this.droveAiConfiguring && this.droveAiConfigMode) {
        this.aiConfigureDroveRoles(this.droveAiConfigMode, cx);
      }
    });
    this.droveCandNoteSubmit = null;
    this.droveCandNoteInput = TextareaState.new({
      value: "",
      placeholder: "",
    });
    this.droveCandNoteInput.set_auto_grow(2, 4);
    this.droveCandNoteInput.on("change", (_e, cx) => { cx.notify(); });
    this.droveCandNoteInput.on("submit", (e, cx) => {
      if ((e?.ctrl || e?.meta) && this.droveCandNoteSubmit) {
        const cb = this.droveCandNoteSubmit;
        const val = this.droveCandNoteInput.value().trim();
        this.picking = null;
        this.droveCandNoteSubmit = null;
        this.handle.focus();
        cb(val || null, cx);
      }
    });
    this.droveUrlInput = InputState.new({ placeholder: "https://api.example.com/v1" });
    this.droveKeyInput = InputState.new({ placeholder: this.tr("API key (stored in 0600 ai.key)", "API Key（保存在 0600 ai.key）") });
    this.droveKeyInput.set_masked?.(true);
    this.droveKeyInput.on("change", () => { this.droveKeyDirty = true; });
    this.droveMagpieUrlInput = InputState.new({ placeholder: "http://127.0.0.1:3425" });
    this.droveNewRoleInput = InputState.new({ placeholder: this.tr("New role id (e.g. architect)", "新角色 ID（如 architect）") });
    this.keysDoc = null;
    this.keysRaw = null;
    this.keysLoaded = false;
    this.keysFilter = "";
    this.keysFilterInput = InputState.new({ placeholder: this.tr("Search shortcuts or actions…", "搜索快捷键或操作…") });
    this.keysFilterInput.on("change", (_e, cx) => { this.keysFilter = this.keysFilterInput.value(); cx.notify(); });
    this.releasesUrlInput = InputState.new({ placeholder: "https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest" });
    this.releasesUrlSynced = false;
    this.releasesUrlInput.on("blur", (_e, cx) => {
      this.saveReleasesUrl(cx);
    });
    this.releasesUrlInput.on("submit", (_e, cx) => {
      this.triggerUpdateCheck(cx);
    });
    this.waitingUpdateCheck = false;
    this.pendingUpdateCheckSeq = 0;
    this.updateModal = null;
    this.aiUpdateLaunching = false;
    this.aiUpdateOpen = false;
    this.aiUpdateAgent = null;
    this.aiUpdateModel = null;
    this.aiUpdateEffort = null;
    this.aiUpdateExtraError = null;
    this.aiUpdateLocalProbed = null;
    this.aiUpdateCatalogLoading = false;
    this.skillData = null;
    this.skillMachine = null; // null = local, else SSH machine name
    this.skillLoading = false;
    this.skillInstalling = null; // null | "all" | "ai" | "custom" | agentId
    this.skillError = null;
    this.skillResult = null;
    this.skillAgentFilter = "detected"; // "detected" only: uninstalled agents are never listed
    this.skillCustomDirInput = InputState.new({ placeholder: this.tr("~/.claude/skills or /custom/skills/dir", "~/.claude/skills 或自定义技能目录") });
    this.skillAiHintInput = InputState.new({ placeholder: this.tr("Optional: specify an agent or custom directory (leave blank to auto-detect all)…", "可选：输入想适配的 Agent 名称或特殊路径（留空则自动全面识别）…") });
    this.imStatus = null;
    this.imLoading = false;
    this.imSaving = false;
    this.imError = null;
    this.imPlatform = "feishu";
    this.imSelectedId = null;
    this.imLoginPollGen = 0;
    this.imShowLogs = false;
    this.imShowHelp = false;
    this.imLogs = null;
    this.imSecretDirty = false;
    this.imAgentCatalogs = {};
    this.imCatalogLoading = {};
    this.imNameInput = InputState.new({ placeholder: this.tr("Bot display name", "机器人备注名（如 飞书主力助手）") });
    this.imAppIdInput = InputState.new({ placeholder: this.tr("App ID (cli_...)", "飞书 App ID（cli_...）") });
    this.imSecretInput = InputState.new({ placeholder: this.tr("App Secret (stored in 0600 secrets)", "飞书 App Secret（加密存于 0600 密钥文件）") });
    this.imSecretInput.set_masked?.(true);
    this.imSecretInput.on("change", () => { this.imSecretDirty = true; });
    this.imProxyInput = InputState.new({ placeholder: "http://127.0.0.1:7890" });
    this.imCwdInput = InputState.new({ placeholder: this.tr("Absolute path on target machine (leave empty for default)", "目标主机上的默认工作区绝对路径（留空则使用默认目录）") });
    this.imAllowInput = InputState.new({ placeholder: this.tr("Sender ID (open_id / user_id / chat_id)", "输入发件人 ID（open_id / user_id）") });
    this.recordingTarget = null;
    this.lastRecordedSeq = Number(shared("settings.recorded_shortcut")?.seq ?? 0);
    this.lastKeysReassignedSeq = Number(shared("keys.reassigned")?.seq ?? 0);
    this.keysNotice = null;
    this.keysError = null;
    this.handle = cx.focus_handle();
    this.handle.focus();
    cx.spawn(async (cx) => {
      await this.load();
      if (!(typeof checking === "function" && checking())) {
        if (this.section === "keyboard") await this.loadKeys();
        if (this.section === "machines" || this.section === "updates") await this.loadMachines();
        if (this.section === "ai") {
          await Promise.all([this.loadMachines(), this.loadAi()]);
        }
        if (this.section === "agents") {
          await Promise.all([this.loadMachines(), this.loadDrove()]);
          this.loadDroveFixKnownAgents(cx);
          this.maybeAutoProbeDrove(cx);
        }
        if (this.section === "drove") {
          await Promise.all([this.loadMachines(), this.loadAi(), this.loadDrove()]);
          this.maybeAutoProbeDrove(cx);
        }
        if (this.section === "im") {
          await Promise.all([this.loadMachines(), this.loadIm()]);
          const m = this.imSelectedAccount()?.config?.defaultMachine ?? null;
          await this.loadImAgentCatalog(m);
        }
        if (this.section === "skills") {
          await Promise.all([this.loadMachines(), this.loadSkills(), this.loadAi(), this.droveData ? Promise.resolve() : this.loadDrove()]);
        }
      }
      cx.notify();
    });
    cx.timer.every(3000, (cx) => {
      if (this.section === "im") {
        cx.spawn(async (cx) => {
          await this.loadIm(true);
          cx.notify();
        });
        return;
      }
      if (this.section !== "machines" && this.section !== "updates") return;
      cx.spawn(async (cx) => {
        await this.loadMachines();
        cx.notify();
      });
    });
  }

  file() {
    return `${appHome()}/settings.json`;
  }

  // Each layout file may name a picture of itself (`"preview"` on its root).
  loadPreviews(names, cx) {
    this.previewsOf = names.join("\n");
    cx.spawn(async (cx) => {
      const found = {};
      for (const name of names) {
        try {
          const preview = JSON.parse((await readTextFile(`${appHome()}/layouts/${name}.json`)) ?? "{}").preview;
          if (typeof preview === "string" && preview) found[name] = preview;
        } catch {}
      }
      this.previews = found;
      cx.notify();
    });
  }

  // `broken`: settings.json doesn't parse (mid-edit), or isn't an object, so
  // nothing may be written over it.
  async load() {
    this.raw = await readTextFile(this.file());
    try {
      const person = this.raw ? JSON.parse(this.raw) : {};
      this.broken = !person || typeof person !== "object" || Array.isArray(person);
      this.person = this.broken ? {} : person;
    } catch {
      this.person = {};
      this.broken = true;
    }
    if (!this.releasesUrlSynced) {
      this.releasesUrlInput?.set_value?.(this.person.releases_url ?? "");
      this.releasesUrlSynced = true;
    }
  }

  // Changes settings.json the way an agent would: read, change, write back
  // only if nobody changed it meanwhile (else read again and redo). Says so
  // when it couldn't.
  change(edit, cx) {
    cx.spawn(async (cx) => {
      const failed = await this.save(edit);
      if (failed) notify({ ...failed, level: "error" });
      cx.notify();
    });
  }

  // The toast saying why `edit` wasn't written, or null once it is.
  async save(edit) {
    let error;
    for (let attempt = 0; attempt < 3; attempt++) {
      let next;
      try {
        await this.load();
        if (this.broken) return { title: "settings.json has errors: fix it first" };
        next = JSON.parse(JSON.stringify(this.person));
        edit(next);
      } catch (e) {
        return { title: "Cannot read settings.json", body: String(e?.message ?? e) };
      }
      try {
        await writeTextFile(this.file(), JSON.stringify(next, null, 2) + "\n", this.raw);
        this.person = next;
        return null;
      } catch (e) {
        error = e;
      }
    }
    return { title: "Not saved to settings.json", body: String(error?.message ?? error) };
  }

  close() {
    if (this.recordingTarget) {
      this.recordingTarget = null;
      setShared("settings.recording_shortcut", false);
    }
    closeOverlay(props().overlay);
  }

  // Pieces ---------------------------------------------------------------


  syncRecordedShortcut(cx) {
    if (!this.recordingTarget) return;
    const rec = shared("settings.recorded_shortcut");
    const seq = Number(rec?.seq ?? 0);
    if (seq > this.lastRecordedSeq && rec?.chord) {
      this.lastRecordedSeq = seq;
      this.applyRecordedShortcut(String(rec.chord), cx, { fromRender: true });
      return;
    }
    if (shared("settings.recording_shortcut") === false) {
      this.recordingTarget = null;
    }
  }

  syncExternalKeysChange(cx) {
    const evt = shared("keys.reassigned");
    const seq = Number(evt?.seq ?? 0);
    if (seq <= this.lastKeysReassignedSeq) return;
    this.lastKeysReassignedSeq = seq;
    const isMac = this.isMacPlatform();
    const list = typeof keys === "function" ? keys() : [];
    this.keysDoc = parseKeysDoc(null, list, isMac);
    this.keysRaw = null;
    if (evt?.from && evt?.to) {
      const fromLabel = formatChord(String(evt.from), isMac);
      const toLabel = formatChord(String(evt.to), isMac);
      this.keysNotice = this.tr(
        `${fromLabel} is occupied by another app as a global hotkey — switched "${findActionLabel(String(evt.action ?? "prompt.polish"), false)}" to ${toLabel}.`,
        `检测到 ${fromLabel} 已被其他软件占用为全局热键，已自动将「${findActionLabel(String(evt.action ?? "prompt.polish"), true)}」切换为 ${toLabel}。`,
      );
      this.keysError = null;
    } else if (evt?.from) {
      const fromLabel = formatChord(String(evt.from), isMac);
      this.keysError = this.tr(
        `${fromLabel} is occupied by another app as a global hotkey. Click the shortcut badge below to assign a free key combination.`,
        `检测到 ${fromLabel} 已被其他软件占用为全局热键，请点击下方快捷键徽章重新绑定未占用的组合键。`,
      );
    }
    if (!(typeof checking === "function" && checking())) {
      cx.spawn(async (reloadCx) => {
        await this.loadKeys();
        reloadCx.notify();
      });
    }
  }

  render(cx) {
    this.syncRecordedShortcut(cx);
    this.syncExternalKeysChange(cx);
    this.syncUpdateCheck(cx);
    const t = theme();
    const activeSection = this.isSectionVisible(this.section) ? this.section : "look";
    const bodyId = `st-body-${activeSection}`;
    const bodyScroll = this.sectionScrollHandles?.[activeSection] ?? null;
    const nav = v_flex()
      .flex_none()
      .w(190)
      .p(10)
      .gap(2)
      .border_r(1)
      .border_color(t.border)
      .child(div().px(10).pt(6).pb(12).text_size(16).font_semibold().text_color(t.foreground).child(this.tr("Settings", "设置")))
      .children(
        SECTIONS().map((s) => {
          const on = s.id === this.section;
          return h_flex()
            .id(`st-s-${s.id}`)
            .gap(10)
            .px(10)
            .py(7)
            .items_center()
            .rounded(7)
            .cursor_pointer()
            .bg(on ? t.raised : "#00000000")
            .hover((st) => st.bg(t.raised))
            .on_click((_e, cx) => {
              if (this.recordingTarget) this.cancelRecordingShortcut(null);
              this.section = s.id;
              this.picking = null;
              this.machineEdit = null;
              this.handle.focus();
              if (s.id === "keyboard") cx.spawn(async (cx) => { await this.loadKeys(); cx.notify(); });
              if (s.id === "machines" || s.id === "updates") cx.spawn(async (cx) => { await this.loadMachines(); cx.notify(); });
              if (s.id === "ai") cx.spawn(async (cx) => {
                if (this.machineList === null) await this.loadMachines();
                await this.loadAi();
                cx.notify();
              });
              if (s.id === "agents") cx.spawn(async (cx) => {
                if (this.machineList === null) await this.loadMachines();
                await this.loadDrove();
                this.loadDroveFixKnownAgents(cx);
                this.maybeAutoProbeDrove(cx);
                cx.notify();
              });
              if (s.id === "drove") cx.spawn(async (cx) => {
                if (this.machineList === null) await this.loadMachines();
                await Promise.all([this.loadDrove(), this.aiStatus ? Promise.resolve() : this.loadAi()]);
                this.maybeAutoProbeDrove(cx);
                cx.notify();
              });
              if (s.id === "im") cx.spawn(async (cx) => {
                if (this.machineList === null) await this.loadMachines();
                await this.loadIm();
                const m = this.imSelectedAccount()?.config?.defaultMachine ?? null;
                await this.loadImAgentCatalog(m);
                cx.notify();
              });
              if (s.id === "skills") cx.spawn(async (cx) => {
                if (this.machineList === null) await this.loadMachines();
                await Promise.all([this.loadSkills(), this.loadAi(), this.droveData ? Promise.resolve() : this.loadDrove()]);
                cx.notify();
              });
              cx.notify();
            })
            .child(svg(I(s.icon)).size(15).text_color(on ? t.accent : t.dim))
            .child(div().flex_1().text_size(13.5).text_color(on ? t.foreground : t.muted).child(this.tr(s.title, s.zh)));
        }),
      );
    return h_flex()
      .id("settings")
      .relative()
      .track_focus(this.handle)
      .when(Boolean(this.picking || this.updateModal), (el) => el.on_action("overlay.close", (_e, cx) => {
        if (this.updateModal) this.updateModal = null;
        else this.picking = null;
        this.handle.focus();
        cx.stop_propagation();
        cx.notify();
      }))
      .w_full()
      .h(620)
      .min_h(0)
      .items_start()
      .on_key_down((e, cx) => {
        const k = e.key;
        if (this.recordingTarget) {
          if (k === "escape") {
            this.cancelRecordingShortcut(cx);
            cx.stop_propagation();
          }
          return;
        }
        if (this.machineEdit) {
          if (k === "escape") this.machineEdit = null;
          else return;
          this.handle.focus();
          cx.stop_propagation();
          cx.notify();
          return;
        }
        if (k === "escape") {
          if (this.updateModal) this.updateModal = null;
          else if (this.picking) this.picking = null;
          else return this.close();
          this.handle.focus();
        } else return;
        cx.stop_propagation();
        cx.notify();
      })
      .child(nav.h_full())
      .child(
        // A bar that always shows: the pages are taller than the dialog and
        // people should see that they scroll.
        div()
          .relative()
          .flex_1()
          .min_w(0)
          .h_full()
          .child(
            div()
              .id(bodyId)
              .size_full()
              .overflow_y_scroll()
              .when(Boolean(bodyScroll), (el) => el.track_scroll(bodyScroll))
              // Padding inside, not on the scroll area: there it counts as
              // content and a page that fits still shows a bar.
              .child(
                div()
                  .w_full()
                  .min_w(0)
                  .px(28)
                  .py(22)
                  .child(
                    activeSection === "look"
                      ? this.look(t, cx)
                      : activeSection === "keyboard"
                        ? this.keyboard(t, cx)
                      : activeSection === "machines"
                        ? this.machines(t)
                      : activeSection === "ai"
                        ? this.ai(t, cx)
                      : activeSection === "agents"
                        ? this.agents(t, cx)
                      : activeSection === "drove"
                        ? this.drove(t, cx)
                      : activeSection === "im"
                        ? this.im(t, cx)
                      : activeSection === "skills"
                        ? this.skills(t, cx)
                      : activeSection === "alerts"
                        ? this.alerts(t)
                      : activeSection === "updates"
                        ? this.updates(t, cx)
                        : this.look(t, cx),
                  ),
              ),
          )
          .child(Scrollbar.vertical(bodyId).mode("always").absolute().inset_0()),
      )
      .when(Boolean(this.updateModal), (el) => el.child(this.renderUpdateModal(t, cx)));
  }
}

Object.assign(
  Settings.prototype,
  lookMethods,
  keyboardMachinesMethods,
  imActionsMethods,
  imViewMethods,
  droveActionsMethods,
  droveFixAiMethods,
  droveModelsMethods,
  droveStrengthsMethods,
  droveRoleCardMethods,
  aiViewMethods,
  agentsCardsMethods,
  agentsViewMethods,
  droveViewMethods,
  skillsAlertsMethods,
  updatesActionsMethods,
  updatesViewMethods,
);
