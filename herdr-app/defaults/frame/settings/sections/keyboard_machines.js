import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { hc, run, updates, settings, keys, shared, setShared, appHome, readTextFile, writeTextFile, window, checking } from "herdr";
import { SHORTCUT_GROUPS, defaultChordFor, buildDefaultKeysDoc, parseKeysDoc, primaryChordFor, setActionBinding, clearActionBinding, formatChord, findActionLabel } from "../shortcuts_model.js";
import { DEFAULT_FONT, fmtVer, alpha } from "../catalog.js";

export const keyboardMachinesMethods = {
  keysFile() {
    return `${appHome()}/keys.json`;
  },

  isMacPlatform() {
    return window()?.platform === "macos";
  },

  effectiveKeysDoc() {
    if (this.keysDoc) return this.keysDoc;
    const list = typeof keys === "function" ? keys() : [];
    return parseKeysDoc(null, list, this.isMacPlatform());
  },

  async loadKeys() {
    const isMac = this.isMacPlatform();
    try {
      const text = await readTextFile(this.keysFile());
      this.keysRaw = text;
      this.keysDoc = parseKeysDoc(text, typeof keys === "function" ? keys() : [], isMac);
      this.keysError = null;
    } catch {
      this.keysRaw = null;
      this.keysDoc = parseKeysDoc(null, typeof keys === "function" ? keys() : [], isMac);
    } finally {
      this.keysLoaded = true;
    }
  },

  startRecordingShortcut(section, action, label, cx) {
    this.recordingTarget = { section, action, label };
    this.keysNotice = null;
    this.keysError = null;
    this.lastRecordedSeq = Number(shared("settings.recorded_shortcut")?.seq ?? this.lastRecordedSeq);
    setShared("settings.recording_shortcut", true);
    this.handle.focus();
    cx.notify();
  },

  cancelRecordingShortcut(cx) {
    this.recordingTarget = null;
    setShared("settings.recording_shortcut", false);
    cx?.notify?.();
  },

  saveKeysDoc(nextDoc, notice, cx, options = {}) {
    const fromRender = Boolean(options?.fromRender);
    const serialized = JSON.stringify(nextDoc, null, 2) + "\n";
    this.keysDoc = nextDoc;
    this.keysNotice = notice || null;
    this.keysError = null;
    if (!fromRender) cx?.notify?.();
    if (typeof checking === "function" && checking()) return;
    cx.spawn(async (saveCx) => {
      if (fromRender) await Promise.resolve();
      let err = null;
      for (let attempt = 0; attempt < 3; attempt++) {
        try {
          await writeTextFile(this.keysFile(), serialized, this.keysRaw);
          this.keysRaw = serialized;
          err = null;
          break;
        } catch (e) {
          err = e;
          try {
            this.keysRaw = await readTextFile(this.keysFile());
          } catch {
            this.keysRaw = null;
          }
        }
      }
      if (err) {
        this.keysError = this.tr(
          `Failed to save keys.json: ${err?.message ?? err}`,
          `保存 keys.json 失败：${err?.message ?? err}`,
        );
      }
      saveCx.notify();
    });
  },

  applyRecordedShortcut(chord, cx, options = {}) {
    const target = this.recordingTarget;
    const cleanChord = String(chord ?? "").trim().toLowerCase();
    if (!target || !cleanChord) return;
    this.recordingTarget = null;
    if (cleanChord === "ctrl-alt-shift-escape") {
      this.keysNotice = null;
      this.keysError = this.tr(
        "Ctrl+Alt+Shift+Esc is reserved for resetting Herdr2 and cannot be reassigned.",
        "Ctrl+Alt+Shift+Esc 为 Herdr2 保留的重置快捷键，无法重新绑定。",
      );
      if (!options?.fromRender) cx?.notify?.();
      return;
    }
    const isMac = this.isMacPlatform();
    const { doc: nextDoc, displacedAction } = setActionBinding(
      this.effectiveKeysDoc(),
      target.section,
      target.action,
      cleanChord,
    );
    const pretty = formatChord(cleanChord, isMac);
    const notice = displacedAction
      ? this.tr(
          `Bound ${pretty} to "${target.label}" (reassigned from "${findActionLabel(displacedAction, false)}").`,
          `已将 ${pretty} 绑定到「${target.label}」（已从「${findActionLabel(displacedAction, true)}」移出）。`,
        )
      : this.tr(
          `Bound ${pretty} to "${target.label}". Changes take effect immediately.`,
          `已将 ${pretty} 绑定到「${target.label}」，立即生效。`,
        );
    this.saveKeysDoc(nextDoc, notice, cx, options);
  },

  clearShortcut(section, action, label, cx) {
    if (this.recordingTarget) this.cancelRecordingShortcut(null);
    const { doc: nextDoc } = clearActionBinding(this.effectiveKeysDoc(), section, action);
    this.saveKeysDoc(
      nextDoc,
      this.tr(`Cleared shortcut for "${label}".`, `已清除「${label}」的快捷键。`),
      cx,
    );
  },

  resetSingleShortcut(item, cx) {
    if (this.recordingTarget) this.cancelRecordingShortcut(null);
    const isMac = this.isMacPlatform();
    const defChord = defaultChordFor(item, isMac);
    const label = this.tr(item.title, item.zh);
    const { doc: nextDoc } = setActionBinding(this.effectiveKeysDoc(), item.section, item.action, defChord);
    this.saveKeysDoc(
      nextDoc,
      this.tr(
        `Reset "${label}" to ${formatChord(defChord, isMac)}.`,
        `已将「${label}」恢复默认：${formatChord(defChord, isMac)}。`,
      ),
      cx,
    );
  },

  resetAllShortcuts(cx) {
    if (this.recordingTarget) this.cancelRecordingShortcut(null);
    const nextDoc = buildDefaultKeysDoc(this.isMacPlatform());
    this.saveKeysDoc(
      nextDoc,
      this.tr("All shortcuts restored to defaults.", "已将全部快捷键恢复为默认配置。"),
      cx,
    );
  },

  keyboard(t, cx) {
    const isMac = this.isMacPlatform();
    const doc = this.effectiveKeysDoc();
    const query = this.keysFilter.trim().toLowerCase();
    const purple = "#a855f7";
    const alpha = (hex, a) => (typeof hex === "string" && /^#[0-9a-fA-F]{6}$/.test(hex) ? hex + a : null);
    const optionChoices = [
      ["auto", this.tr("Automatic (Alt on US keyboards)", "自动识别（美式键盘作为 Alt）")],
      ["on", "Alt"],
      ["off", this.tr("Types characters", "输入特殊字符")],
      ["left", this.tr("Left Option is Alt", "左 Option 作为 Alt")],
      ["right", this.tr("Right Option is Alt", "右 Option 作为 Alt")],
    ];

    const filteredGroups = SHORTCUT_GROUPS.map((g) => {
      const items = g.items.filter((it) => {
        if (!query) return true;
        const cur = primaryChordFor(doc, it, isMac);
        const hay = `${it.title} ${it.zh} ${it.action} ${cur} ${formatChord(cur, isMac)}`.toLowerCase();
        return hay.includes(query);
      });
      return { ...g, items };
    }).filter((g) => g.items.length > 0);

    return v_flex()
      .id("st-shortcuts")
      .w_full()
      .gap(6)
      .child(
        h_flex()
          .w_full()
          .items_center()
          .justify_between()
          .gap(10)
          .child(this.heading(t, this.tr("Keyboard Shortcuts", "快捷键配置")))
          .child(
            div()
              .id("st-keys-reset-all")
              .px(10)
              .py(4)
              .rounded(6)
              .border_1()
              .border_color(t.border)
              .bg(t.raised)
              .text_size(11.5)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, clickCx) => this.resetAllShortcuts(clickCx))
              .child(this.tr("Reset all to defaults", "恢复全部默认")),
          ),
      )
      .child(
        div()
          .pb(6)
          .text_size(12.5)
          .text_color(t.dim)
          .child(
            this.tr(
              "Click any shortcut badge and press a new key combination. Saved live to keys.json.",
              "点击任意快捷键徽章后直接按下新的组合键即可修改，实时写入 keys.json 并立即生效。",
            ),
          ),
      )
      .child(
        div()
          .id("st-keys-filter")
          .w_full()
          .pb(6)
          .child(
            Input.new(this.keysFilterInput)
              .w_full()
              .h(34)
              .px(10)
              .rounded(8)
              .border_1()
              .border_color(t.border)
              .bg(t.background)
              .text_size(12.5)
              .text_color(t.foreground),
          ),
      )
      .when(Boolean(this.recordingTarget), (el) =>
        el.child(
          h_flex()
            .id("st-keys-recording-banner")
            .w_full()
            .px(12)
            .py(8)
            .mb(4)
            .gap(8)
            .items_center()
            .rounded(8)
            .bg(alpha(purple, "1c") ?? t.raised)
            .border_1()
            .border_color(alpha(purple, "77") ?? t.accent)
            .child(
              div()
                .flex_1()
                .text_size(12.5)
                .font_medium()
                .text_color(t.foreground)
                .child(
                  this.tr(
                    `Recording shortcut for "${this.recordingTarget.label}" — press new keys now, or Esc to cancel`,
                    `正在录制「${this.recordingTarget.label}」的快捷键 — 请直接按下组合键，按 Esc 取消`,
                  ),
                ),
            )
            .child(
              div()
                .id("st-keys-cancel-record")
                .px(8)
                .py(3)
                .rounded(5)
                .bg(t.background)
                .border_1()
                .border_color(t.border)
                .text_size(11)
                .text_color(t.muted)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .on_click((_e, clickCx) => this.cancelRecordingShortcut(clickCx))
                .child(this.tr("Cancel", "取消")),
            ),
        ),
      )
      .when(Boolean(this.keysNotice), (el) =>
        el.child(
          div()
            .id("st-keys-notice")
            .px(10)
            .py(6)
            .mb(4)
            .rounded(7)
            .bg(alpha(t.accent ?? "#3b82f6", "18") ?? t.raised)
            .border_1()
            .border_color(alpha(t.accent ?? "#3b82f6", "44") ?? t.border)
            .text_size(12)
            .text_color(t.foreground)
            .child(this.keysNotice),
        ),
      )
      .when(Boolean(this.keysError), (el) =>
        el.child(
          div()
            .id("st-keys-error")
            .px(10)
            .py(6)
            .mb(4)
            .rounded(7)
            .bg(alpha(t.blocked ?? "#ef4444", "1a") ?? t.raised)
            .border_1()
            .border_color(alpha(t.blocked ?? "#ef4444", "55") ?? t.border)
            .text_size(12)
            .text_color(t.blocked ?? "#ef4444")
            .child(this.keysError),
        ),
      )
      .children(
        filteredGroups.map((group) =>
          v_flex()
            .w_full()
            .pb(12)
            .gap(2)
            .child(
              div()
                .pt(8)
                .pb(4)
                .text_size(11.5)
                .font_semibold()
                .text_color(t.dim)
                .child(this.tr(group.title, group.zh)),
            )
            .children(
              group.items.map((item) => {
                const label = this.tr(item.title, item.zh);
                const curChord = primaryChordFor(doc, item, isMac);
                const defChord = defaultChordFor(item, isMac);
                const isModified = curChord !== defChord;
                const isRecording = Boolean(
                  this.recordingTarget
                    && this.recordingTarget.section === item.section
                    && this.recordingTarget.action === item.action,
                );
                const keyId = `st-key-${item.section}-${item.action}`;

                return h_flex()
                  .w_full()
                  .py(8)
                  .px(10)
                  .gap(10)
                  .items_center()
                  .rounded(8)
                  .border_b(1)
                  .border_color(alpha(t.border, "66") ?? t.border)
                  .when(isRecording, (r) => r.bg(alpha(purple, "12") ?? t.raised))
                  .child(
                    v_flex()
                      .flex_1()
                      .min_w(0)
                      .gap(1)
                      .child(div().text_size(13).text_color(t.foreground).truncate().child(label))
                      .child(
                        div()
                          .font_family(settings()?.font_family ?? DEFAULT_FONT)
                          .text_size(10.5)
                          .text_color(t.dim)
                          .truncate()
                          .child(item.section === "terminal" ? `${item.action}  (terminal)` : item.action),
                      ),
                  )
                  .child(
                    h_flex()
                      .flex_none()
                      .gap(6)
                      .items_center()
                      .child(
                        div()
                          .id(keyId)
                          .px(10)
                          .py(4)
                          .rounded(6)
                          .border_1()
                          .border_color(isRecording ? purple : curChord ? t.border : (alpha(t.border, "66") ?? t.border))
                          .bg(isRecording ? (alpha(purple, "24") ?? t.raised) : curChord ? t.raised : t.background)
                          .font_family(settings()?.font_family ?? DEFAULT_FONT)
                          .text_size(11.5)
                          .font_medium()
                          .text_color(isRecording ? purple : curChord ? t.foreground : t.dim)
                          .cursor_pointer()
                          .hover((s) => s.bg(isRecording ? (alpha(purple, "30") ?? t.hover) : t.hover))
                          .tooltip(
                            isRecording
                              ? this.tr("Press new key combination (Esc to cancel)", "请按下新组合键（Esc 取消）")
                              : this.tr("Click to record a new shortcut", "点击录制新的快捷键"),
                          )
                          .on_click((_e, clickCx) => {
                            if (isRecording) this.cancelRecordingShortcut(clickCx);
                            else this.startRecordingShortcut(item.section, item.action, label, clickCx);
                          })
                          .child(
                            isRecording
                              ? this.tr("Press keys…", "请按键…")
                              : curChord
                                ? formatChord(curChord, isMac)
                                : this.tr("Unbound", "未设置"),
                          ),
                      )
                      .when(Boolean(curChord) && !isRecording, (el) =>
                        el.child(
                          div()
                            .id(`st-key-clear-${item.section}-${item.action}`)
                            .px(6)
                            .py(4)
                            .rounded(5)
                            .text_size(11)
                            .text_color(t.dim)
                            .cursor_pointer()
                            .hover((s) => s.bg(t.hover).text_color(t.foreground))
                            .tooltip(this.tr("Unbind shortcut", "清除快捷键"))
                            .on_click((_e, clickCx) => this.clearShortcut(item.section, item.action, label, clickCx))
                            .child("×"),
                        ),
                      )
                      .when(isModified && !isRecording, (el) =>
                        el.child(
                          div()
                            .id(`st-key-reset-${item.section}-${item.action}`)
                            .px(6)
                            .py(4)
                            .rounded(5)
                            .text_size(10.5)
                            .text_color(t.muted)
                            .cursor_pointer()
                            .hover((s) => s.bg(t.hover).text_color(t.foreground))
                            .tooltip(this.tr(`Reset to default (${formatChord(defChord, isMac)})`, `恢复默认 (${formatChord(defChord, isMac)})`))
                            .on_click((_e, clickCx) => this.resetSingleShortcut(item, clickCx))
                            .child(this.tr("Reset", "恢复")),
                        ),
                      ),
                  );
              }),
            ),
        ),
      )
      .when(filteredGroups.length === 0, (el) =>
        el.child(div().py(16).text_size(12.5).text_color(t.dim).child(this.tr("No matching shortcuts.", "没有匹配的快捷键。"))),
      )
      .when(isMac, (el) =>
        el
          .child(div().pt(12).child(this.heading(t, this.tr("Option key", "Option 键行为"))))
          .child(div().pb(12).text_size(13).text_color(t.dim).child(this.tr("Use Option for terminal shortcuts or to type accents and special characters.", "选择将 Option 键用作终端快捷键，还是用于输入重音与特殊字符。")))
          .children(optionChoices.map(([value, label]) => {
            const on = (this.person.option_as_alt ?? "auto") === value;
            return h_flex()
              .id(`st-option-${value}`)
              .gap(10)
              .px(12)
              .py(10)
              .rounded(7)
              .items_center()
              .cursor_pointer()
              .hover((s) => s.bg(t.hover))
              .on_click((_e, clickCx) => this.change((p) => { p.option_as_alt = value; }, clickCx))
              .child(div().text_color(on ? t.accent : t.muted).child(on ? "◉" : "○"))
              .child(div().text_size(14).text_color(t.foreground).child(label));
          })),
      );
  },

  // Machines -------------------------------------------------------------

  async loadMachines() {
    if (this.machineLoading) return;
    this.machineLoading = true;
    try {
      const r = await hc(["machine", "ls", "--json"]);
      if (r.code !== 0) throw new Error(r.stderr || r.stdout || "Couldn't read machines.");
      const list = JSON.parse(r.stdout).machines;
      if (!Array.isArray(list)) throw new Error("Couldn't read machines.");
      this.machineList = list.filter((m) => !m.temporary);
      this.machineError = null;
    } catch (e) {
      this.machineError = String(e);
    } finally {
      this.machineLoading = false;
    }
  },

  machineAction(machine, action, cx, name) {
    if (this.machineBusy[machine]) return;
    if (action === "rename" && (!name?.trim() || name.trim() === machine)) return;
    this.machineBusy[machine] = action;
    delete this.machineResults[machine];
    this.machineEdit = null;
    this.handle.focus();
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const args = ["machine", action, machine];
        if (action === "rename") args.push(name.trim());
        const r = await hc(args);
        let payload = null;
        try { payload = JSON.parse(r.stdout || r.stderr); } catch {}
        if (r.code !== 0) throw new Error(payload?.error?.message || (r.stderr || r.stdout || "It didn't work.").trim());
        const message = action === "update"
          ? `Updated ${machine}${payload?.version ? ` to h2 ${fmtVer(payload.version)}` : ""}; its terminals kept running.`
          : action === "rename" ? `Renamed ${machine} to ${name.trim()}.` : `Removed ${machine}; its terminals keep running there.`;
        if (action === "update") this.machineResults[machine] = { message, ok: true };
        else this.machineNotice = message;
      } catch (e) {
        this.machineResults[machine] = { message: String(e), ok: false };
      } finally {
        delete this.machineBusy[machine];
      }
      await this.loadMachines();
      cx.notify();
    });
  },

  olderCore(remote, local) {
    const parse = (v) => /^(\d+)\.(\d+)\.(\d+)(?:-([^+]+))?(?:\+.*)?$/.exec(v ?? "");
    const a = parse(remote), b = parse(local);
    if (!a || !b) return false;
    for (let i = 1; i <= 3; i++) {
      if (+a[i] !== +b[i]) return +a[i] < +b[i];
    }
    if (!a[4] || !b[4]) return Boolean(a[4] && !b[4]);
    const x = a[4].split("."), y = b[4].split(".");
    for (let i = 0; i < Math.max(x.length, y.length); i++) {
      if (x[i] === y[i]) continue;
      if (x[i] === undefined || y[i] === undefined) return x[i] === undefined;
      const xn = /^\d+$/.test(x[i]), yn = /^\d+$/.test(y[i]);
      return xn && yn ? +x[i] < +y[i] : xn !== yn ? xn : x[i] < y[i];
    }
    return false;
  },

  machineRow(t, m, localVersion) {
    const busy = this.machineBusy[m.name];
    const edit = this.machineEdit?.machine === m.name ? this.machineEdit : null;
    const state = String(m.state ?? "unknown").replace(/[_-]/g, " ");
    const color = ["connected", "online"].includes(m.state) ? t.ansi2 : ["connecting", "reconnecting"].includes(m.state) ? t.working : t.blocked;
    const result = this.machineResults[m.name];
    const controls = h_flex().gap(6).items_center();
    if (busy) controls.child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.working).spin(900)).child(div().text_size(12).text_color(t.muted).child(busy === "update" ? this.tr("Updating…", "更新中…") : busy === "rename" ? this.tr("Renaming…", "重命名中…") : this.tr("Removing…", "移除中…")));
    else {
      for (const [action, label, zh] of [["rename", "Rename", "重命名"], ["rm", "Remove", "移除"]]) {
        controls.child(this.button(t, `st-m-${action}-${m.name}`, this.tr(label, zh), (_e, cx) => {
          this.machineEdit = { machine: m.name, action, name: m.name };
          if (action === "rename") {
            this.renameInput.set_value(m.name);
            this.renameInput.set_selected_range({ start: 0, end: encodeURIComponent(m.name).replace(/%[0-9A-F]{2}/g, "_").length });
            this.renameFocused = true;
            this.renameInput.focus();
          }
          cx.notify();
        }));
      }
    }
    const row = v_flex().w_full().py(12).gap(8).border_b(1).border_color(t.border)
      .child(h_flex().gap(10).items_center()
        .child(div().w(7).h(7).flex_none().rounded(4).bg(color))
        .child(v_flex().flex_1().min_w(0).gap(3)
          .child(div().text_size(14).text_color(t.foreground).child(m.name))
          .child(div().text_size(12.5).text_color(t.dim).child(`${m.target ?? ""} · ${state} · ${m.version ? `h2 ${fmtVer(m.version)}` : this.tr("h2 version unknown", "h2 版本未知")}`)))
        .when(m.keeps_running_after_logout === false, el => el.child(div().id(`st-m-logout-${m.name}`)
          .text_color(t.blocked).cursor_pointer().tooltip(this.tr("Agents stop when you disconnect. Click for the fix.", "断开连接后智能体将停止运行。点击查看修复方案。"))
          .on_click(() => run("mod.open", { name: "machine-add" })).child("⚠")))
        .child(controls.flex_none()));
    if (m.state === "needs_login") {
      const command = `hc machine login ${m.name}`;
      row.child(v_flex().gap(5)
        .child(div().text_size(12.5).text_color(t.blocked).child(this.tr("needs a login: run", "需要登录，请运行")))
        .child(h_flex().gap(8).items_center()
          .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.foreground).child(command))
          .child(this.button(t, `st-m-login-copy-${m.name}`, this.copiedLogin === command ? this.tr("Copied", "已复制") : this.tr("Copy", "复制"), (_e, cx) => {
            cx.write_to_clipboard(command);
            this.copiedLogin = command;
            cx.notify();
          }))));
    }
    if (busy === "update") row.child(div().text_size(12.5).text_color(t.dim).child(this.tr("Copying this computer's herdr-core. Its terminals keep running.", "正在同步本机 herdr-core，远程终端会继续保持运行。")));
    if (edit && !busy) {
      const cancel = this.button(t, `st-m-cancel-${m.name}`, this.tr("Cancel", "取消"), (_e, cx) => { this.machineEdit = null; this.handle.focus(); cx.notify(); });
      if (edit.action === "rm") row.child(v_flex().gap(8)
        .child(div().text_size(12.5).text_color(t.muted).child(this.tr(`Remove ${m.name}? Its terminals keep running there.`, `确定移除 ${m.name}？远程终端仍会继续运行。`)))
        .child(h_flex().gap(6).child(cancel).child(this.button(t, `st-m-confirm-${m.name}`, this.tr("Remove machine", "确认移除"), (_e, cx) => this.machineAction(m.name, "rm", cx)))));
      else row.child(v_flex().gap(6)
        .child(div().text_size(12).text_color(t.dim).child(this.tr("New name (addresses using the old name stop working)", "新名称（使用旧名称的地址将失效）")))
        .child(h_flex().gap(6).items_center()
          .child(Input.new(this.renameInput).flex_1().min_w(0).h(32).px(10).rounded(7).border_1().border_color(this.renameFocused ? t.accent : t.input).bg(t.background).text_size(13).text_color(t.foreground))
          .child(cancel).child(this.button(t, `st-m-save-${m.name}`, this.tr("Save", "保存"), (_e, cx) => this.machineAction(m.name, "rename", cx, edit.name)))));
    }
    if (result) row.child(div().text_size(12.5).text_color(result.ok ? t.ansi2 : t.blocked).child(result.message));
    return row;
  },

  machines(t) {
    const version = updates().core.version;
    return v_flex().w_full()
      .child(this.heading(t, this.tr("Machines", "主机")))
      .child(div().pb(8).text_size(12.5).line_height("18px").text_color(t.dim).child(this.tr("Your computers, reached over ssh. Their terminals keep running when you disconnect.", "通过 SSH 连接的远程主机。断开连接后上面的终端仍保持运行。")))
      .child(this.row(t, this.tr("This computer", "本机"), `${this.tr("Connected", "已连接")} · ${version ? `h2 ${fmtVer(version)}` : this.tr("h2 version unknown", "h2 版本未知")}`, div().w(7).h(7).rounded(4).bg(t.ansi2)))
      .children((this.machineList ?? []).map((m) => this.machineRow(t, m, version)))
      .when(this.machineList === null && !this.machineError, (el) => el.child(h_flex().py(14).gap(8).items_center().child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.working).spin(900)).child(div().text_size(12.5).text_color(t.dim).child(this.tr("Reading machines…", "正在读取主机列表…")))))
      .when(this.machineList?.length === 0, (el) => el.child(div().py(14).text_size(12.5).text_color(t.dim).child(this.tr("No other machines yet.", "暂未配置其他主机。"))))
      .when(Boolean(this.machineError), (el) => el.child(div().py(10).text_size(12.5).text_color(t.blocked).child(this.machineError)))
      .when(Boolean(this.machineNotice), (el) => el.child(div().py(10).text_size(12.5).text_color(t.ansi2).child(this.machineNotice)))
      .child(h_flex().pt(16).child(this.button(t, "st-m-add", this.tr("Add a machine", "添加主机"), () => run("mod.open", { name: "machine-add" }))));
  },

  // IM Bots --------------------------------------------------------------
};
