import { div, svg, image } from "gpui-kit";
import { v_flex, h_flex, Input, Popup } from "gpui-base";
import { run, theme, themes, fonts, settings, layouts, layout, shared, setShared, window } from "herdr";
import { I, LOOKS, PANELS, resolveEnabledPanels, APPEARANCES, LANGUAGES, DEFAULT_FONT, DEFAULT_UI_FONT } from "../catalog.js";

export const lookMethods = {
  heading(t, text) {
    return div().pt(6).pb(8).text_size(12).font_semibold().text_color(t.dim).child(text.toUpperCase());
  },

  // One setting: what it is on the left, the control on the right.
  row(t, title, about, control) {
    return h_flex()
      .w_full()
      .gap(16)
      .py(12)
      .items_center()
      .border_b(1)
      .border_color(t.border)
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(3)
          .child(div().text_size(14).text_color(t.foreground).child(title))
          .when(Boolean(about), (el) => el.child(div().text_size(12.5).line_height("18px").text_color(t.dim).child(about))),
      )
      .child(div().flex_none().child(control));
  },

  button(t, id, label, onClick) {
    return div()
      .id(id)
      .px(12)
      .py(5)
      .rounded(7)
      .border_1()
      .border_color(t.border)
      .bg(t.raised)
      .cursor_pointer()
      .text_size(13)
      .text_color(t.foreground)
      .hover((s) => s.bg(t.hover))
      .on_click(onClick)
      .child(label);
  },

  // − value +
  stepper(t, id, value, onMinus, onPlus) {
    const b = (k, label, f) =>
      div()
        .id(`${id}-${k}`)
        .w(28)
        .h(28)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(15)
        .text_color(t.muted)
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click(f)
        .child(label);
    return h_flex()
      .items_center()
      .rounded(7)
      .border_1()
      .border_color(t.border)
      .bg(t.raised)
      .overflow_hidden()
      .child(b("minus", "\u2212", onMinus))
      .child(div().w(54).text_size(13).text_color(t.foreground).flex().justify_center().child(value))
      .child(b("plus", "+", onPlus));
  },

  toggle(t, id, on, onClick) {
    return div()
      .id(id)
      .w(36)
      .h(20)
      .rounded(10)
      .p(2)
      .cursor_pointer()
      .bg(on ? t.accent : t.hover)
      .flex()
      .when(on, (el) => el.justify_end())
      .on_click(onClick)
      .child(div().w(16).h(16).rounded(8).bg(on ? t.accent_foreground : t.muted));
  },

  // Look -----------------------------------------------------------------

  // A small drawing of each layout, in the theme's colors (as the welcome draws them).
  preview(t, name) {
    const row = () => div().flex().flex_row();
    const col = () => div().flex().flex_col();
    const term = (bg = t.background, edge = t.border) => div().flex_1().rounded(2).bg(bg).border_1().border_color(edge);
    const line = (w, c = t.dim) => div().h(3).w(w).flex_none().rounded(2).bg(c);
    const lines = (n, c) => col().gap(4).p(5).children([...Array(n)].map((_, i) => line(i % 2 ? 22 : 32, c)));
    const frame = (el) => el.size_full().rounded(6).overflow_hidden().border_1().border_color(t.border).bg(t.surface);
    if (name === "main")
      return frame(row())
        .child(col().w(42).border_r(1).border_color(t.border).child(lines(4)))
        .child(
          col()
            .flex_1()
            .child(row().h(11).gap(2).p(2).border_b(1).border_color(t.border).child(div().w(20).rounded(2).bg(t.accent)).child(div().w(16).rounded(2).bg(t.raised)).child(div().w(16).rounded(2).bg(t.raised)))
            .child(row().flex_1().p(4).gap(3).child(term()).child(term())),
        );
    if (name === "terminals") {
      const card = () => col().flex_1().rounded(4).border_1().border_color("#2c2f34").bg("#17191c").child(row().h(7).px(3).items_center().border_b(1).border_color("#25282c").child(line(14, "#5d6168")));
      return frame(col())
        .bg("#131619")
        .p(4)
        .gap(4)
        .child(row().h(10).gap(3).p(1).rounded(4).bg("#1d1f22").child(div().w(30).rounded(3).bg("#34373c").border_1().border_color("#4a4d53")).child(div().w(30)))
        .child(row().flex_1().gap(4).child(card()).child(card()));
    }
    // A layout of the person's own: a plain frame.
    return frame(col()).child(row().h(11).border_b(1).border_color(t.border)).child(row().flex_1().p(4).child(term()));
  },

  layoutPicker(t, cx) {
    const current = shared("layout") ?? "main";
    // Shipped looks in the welcome's order, then the person's own; new files show up by themselves.
    const shipped = Object.keys(LOOKS);
    const rank = (n) => (shipped.includes(n) ? shipped.indexOf(n) : shipped.length);
    const names = [...layouts()].sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
    if (names.join("\n") !== this.previewsOf) this.loadPreviews(names, cx);
    return h_flex()
      .w_full()
      .flex_wrap()
      .gap(8)
      .children(
        names.map((name) => {
          const on = name === current;
          return v_flex()
            .id(`st-l-${name}`)
            .w(124)
            .gap(6)
            .p(6)
            .rounded(10)
            .border_2()
            .border_color(on ? t.accent : "#00000000")
            .bg(on ? t.raised : "#00000000")
            .cursor_pointer()
            .hover((s) => s.bg(t.raised))
            .on_click((_e, cx) => {
              run("layout.switch", { name });
              cx.notify();
            })
            .child(
              div()
                .h(62)
                .w_full()
                .overflow_hidden()
                .child(
                  this.previews[name]
                    ? image(this.previews[name]).w_full().h(62).rounded(6).border_1().border_color(t.border)
                    : this.preview(t, name),
                ),
            )
            .child(
              h_flex()
                .gap(5)
                .items_center()
                .child(div().text_size(12.5).text_color(on ? t.foreground : t.muted).child(LOOKS[name] ?? name))
                .when(on, (el) => el.child(svg(I("check")).size(12).text_color(t.accent))),
            );
        }),
      );
  },

  languagePicker(t, cx) {
    const now = this.lang();
    return h_flex()
      .p(2)
      .gap(2)
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children(
        LANGUAGES.map(([value, label]) =>
          div()
            .id(`st-lang-${value}`)
            .px(12)
            .py(4)
            .rounded(6)
            .text_size(13)
            .cursor_pointer()
            .when(now === value, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
            .when(now !== value, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground)))
            .on_click((_e, cx) => {
              this.person = { ...this.person };
              if (value === "en") delete this.person.language;
              else this.person.language = value;
              run("app.language", { language: value });
              cx.notify();
            })
            .child(label),
        ),
      );
  },

  appearancePicker(t, cx) {
    const now = this.person.appearance ?? null;
    return h_flex()
      .p(2)
      .gap(2)
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children(
        APPEARANCES.map(([value, label, zh]) =>
          div()
            .id(`st-ap-${label}`)
            .px(12)
            .py(4)
            .rounded(6)
            .text_size(13)
            .cursor_pointer()
            .when(now === value, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
            .when(now !== value, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground)))
            .on_click((_e, cx) =>
              this.change((p) => {
                if (value === null) delete p.appearance;
                else p.appearance = value;
              }, cx),
            )
            .child(this.tr(label, zh)),
        ),
      );
  },

  themePicker(t, light) {
    const s = settings();
    const current = light ? s.theme_light : s.theme_dark;
    return h_flex()
      .w_full()
      .flex_wrap()
      .gap(8)
      .children(
        // A theme named like a layout (themes/win98.json) is that layout's own.
        themes()
          .filter((x) => Boolean(x.light) === light && (x.name === shared("layout") || !layouts().includes(x.name)))
          .map(({ name, colors: c }) => {
          const on = name === current;
          const label = name.replace(/-/g, " ");
          const dot = (color) => div().w(8).h(8).rounded(4).bg(color);
          return v_flex()
            .id(`st-t-${name}`)
            .w(124)
            .gap(6)
            .p(6)
            .rounded(10)
            .border_2()
            .border_color(on ? t.accent : "#00000000")
            .cursor_pointer()
            .hover((s) => s.bg(t.raised))
            .on_click((_e, cx) => {
              run("app.theme", { name });
              cx.notify();
            })
            .child(
              v_flex()
                .h(46)
                .w_full()
                .p(7)
                .gap(6)
                .rounded(6)
                .border_1()
                .border_color(t.border)
                .bg(c.background)
                .child(div().h(4).w(44).rounded(2).bg(c.terminal_foreground))
                .child(h_flex().gap(4).child(dot(c.accent)).child(dot(c.ansi1)).child(dot(c.ansi2)).child(dot(c.ansi3)).child(dot(c.ansi5))),
            )
            .child(
              h_flex()
                .w_full()
                .min_w(0)
                .gap(5)
                .items_center()
                .child(div().min_w(0).truncate().tooltip(label).text_size(12.5).text_color(on ? t.foreground : t.muted).child(label))
                .when(on, (el) => el.child(svg(I("check")).size(12).flex_none().text_color(t.accent))),
            );
        }),
      );
  },

  // The font in use, written in itself; a click opens the list.
  fontButton(t, which, family, def) {
    const open = this.picking === which;
    const trigger = div()
      .id(`st-f-${which}`)
      .w(220)
      .px(12)
      .py(6)
      .rounded(7)
      .border_1()
      .border_color(open ? t.accent : t.border)
      .bg(t.raised)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => {
        this.picking = open ? null : which;
        this.filter = "";
        this.fontInput.set_value("");
        if (this.picking) this.fontInput.focus();
        else this.handle.focus();
        cx.notify();
      })
      .child(div().font_family(family).text_size(13.5).text_color(t.foreground).child(family));
    return Popup.new(`st-fp-${which}`, trigger)
      .when(open, (el) => el.content(this.fontList(t, which, def)));
  },

  fontList(t, which, def) {
    const q = this.filter.toLowerCase();
    const matches = fonts().filter((f) => f.toLowerCase().includes(q)).slice(0, 200);
    const choose = (name, cx) => {
      this.change((p) => {
        if (name === null) delete p[which];
        else p[which] = name;
      }, cx);
      this.picking = null;
      this.handle.focus();
      cx.notify();
    };
    const item = (id, label, family, onClick) =>
      div()
        .id(id)
        .px(10)
        .py(5)
        .rounded(6)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover))
        .on_click(onClick)
        .child(div().font_family(family).text_size(13.5).text_color(t.foreground).child(label));
    return v_flex()
      .id(`st-font-list-${which}`)
      .w(360)
      .on_mouse_down_out((_e, cx) => {
        this.picking = null;
        this.handle.focus();
        cx.notify();
      })
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      // Let the child's native scroll run before stopping the page's wheel event.
      .on_scroll_wheel((_e, cx) => cx.stop_propagation())
      .child(
        div()
          .px(12)
          .py(8)
          .border_b(1)
          .border_color(t.border)
          .text_size(13)
          .child(Input.new(this.fontInput).h(28).text_color(t.foreground)),
      )
      .child(
        div()
          .id(`st-fl-${which}`)
          .h(200)
          .p(4)
          .overflow_y_scrollbar()
          .when(!q, (el) => el.child(item(`st-fd-${which}`, this.tr(`Default (${def})`, `默认 (${def})`), def, (_e, cx) => choose(null, cx))))
          .children(matches.map((f, i) => item(`st-fi-${which}-${i}`, f, f, (_e, cx) => choose(f, cx)))),
      );
  },

  panels() {
    return resolveEnabledPanels(PANELS.map(([id]) => id));
  },

  togglePanel(id, cx) {
    const cur = this.panels();
    const on = cur.includes(id);
    const next = on ? cur.filter((x) => x !== id) : [...cur, id];
    setShared("workspace.panels_has_checkpoints", true);
    setShared("workspace.panels_has_cron", true);
    setShared("workspace.panels", next);
    const find = (node, target) => {
      if (!node) return null;
      if (node.id === target) return node;
      for (const c of node.children ?? []) {
        const f = find(c, target);
        if (f) return f;
      }
      return null;
    };
    const L = layout();
    if (on && find(L, "panel") && (find(L, "panel-body")?.active === id || next.length === 0)) {
      run("layout.hide", { id: "panel" });
    }
    cx.notify();
  },

  look(t, cx) {
    const s = settings();
    const p = this.person;
    // Numbers come back from the host as 32-bit floats: 1.1 reads as 1.100000023841858.
    const same = (a, b) => (typeof a === "number" && typeof b === "number" ? Math.abs(a - b) < 1e-4 : a === b);
    const own = (key, composed, def) => !same(p[key] ?? def, composed);
    const size = (key, value, d, cx) => this.change((q) => (q[key] = Math.max(8, Math.min(32, (q[key] ?? value) + d))), cx);
    const step = (key, value, d, lo, hi, cx) => this.change((q) => (q[key] = Math.round(Math.max(lo, Math.min(hi, (q[key] ?? value) + d)) * 100) / 100), cx);
    const ownNote = this.tr("This layout sets its own; yours shows in the others.", "当前布局单独覆盖了该项；其他布局将使用你的设置。");
    const fontRow = (which, sizeKey, title, family, def, sizeNow) =>
      v_flex()
        .w_full()
        .child(
          this.row(
            t,
            title,
            own(which, family, def) ? ownNote : null,
            h_flex()
              .gap(8)
              .items_center()
              .child(this.fontButton(t, which, family, def))
              // The panels' text follows zoom: they size their rows to it.
              .when(Boolean(sizeKey), (el) => el.child(this.stepper(t, `st-${sizeKey}`, `${Math.round(sizeNow)}`, (_e, cx) => size(sizeKey, sizeNow, -1, cx), (_e, cx) => size(sizeKey, sizeNow, 1, cx)))),
          ),
        );
    const winInfo = typeof window === "function" ? window() : null;
    const isWin = winInfo?.platform === "windows";
    const installedWinShells = isWin && Array.isArray(winInfo?.shells)
      ? new Set(winInfo.shells.map((sh) => String(sh).trim().toLowerCase()).filter(Boolean))
      : null;
    const allWinShellChoices = [
      { value: "auto", label: this.tr("Auto (pwsh / PowerShell)", "自动（pwsh / PowerShell）"), meta: "default" },
      { value: "powershell", label: "Windows PowerShell", meta: "powershell.exe" },
      { value: "pwsh", label: "PowerShell 7 (pwsh)", meta: "pwsh.exe" },
      { value: "git-bash", label: "Git Bash", meta: "bash.exe" },
      { value: "cmd", label: this.tr("Command Prompt (cmd)", "命令提示符 (cmd)"), meta: "cmd.exe" },
    ];
    const shellChoices = isWin
      ? allWinShellChoices.filter(
          (opt) => opt.value === "auto" || !installedWinShells || installedWinShells.size === 0 || installedWinShells.has(opt.value),
        )
      : [
          { value: "auto", label: this.tr("Auto ($SHELL)", "自动（系统 $SHELL）"), meta: "default" },
          { value: "zsh", label: "zsh", meta: "zsh" },
          { value: "bash", label: "bash", meta: "bash" },
          { value: "fish", label: "fish", meta: "fish" },
          { value: "sh", label: "sh", meta: "sh" },
        ];
    const rawShell = String(p.shell ?? s.shell ?? "auto").trim() || "auto";
    const currentShell = isWin && rawShell.toLowerCase() === "wsl" ? "auto" : rawShell;
    const canonicalWinShell = isWin
      ? (currentShell.toLowerCase() === "powershell7" ? "pwsh" : currentShell.toLowerCase() === "gitbash" || currentShell.toLowerCase() === "bash" ? "git-bash" : currentShell.toLowerCase())
      : currentShell;
    const missingWinShell = Boolean(
      isWin &&
      installedWinShells &&
      installedWinShells.size > 0 &&
      canonicalWinShell !== "auto" &&
      ["powershell", "pwsh", "git-bash", "cmd"].includes(canonicalWinShell) &&
      !installedWinShells.has(canonicalWinShell),
    );
    const shellItems = shellChoices.map((opt) => ({ ...opt, active: opt.value === (missingWinShell ? "auto" : canonicalWinShell) }));
    const matchedShellLabel = allWinShellChoices.find((opt) => opt.value === canonicalWinShell)?.label
      ?? shellChoices.find((opt) => opt.value === currentShell)?.label
      ?? currentShell;
    const currentShellLabel = missingWinShell
      ? `${matchedShellLabel} · ${this.tr("missing (auto)", "未安装 · 自动回退")}`
      : matchedShellLabel;
    return v_flex()
      .w_full()
      .child(this.heading(t, this.tr("Language", "语言")))
      .child(this.row(t, this.tr("Interface language", "界面语言"), this.tr("Applies immediately across the app.", "在界面各面板、菜单与设置页即时生效。"), this.languagePicker(t, cx)))
      .child(div().h(18))
      .child(this.heading(t, this.tr("Layout", "布局")))
      .child(this.layoutPicker(t, cx))
      .child(div().h(18))
      .child(this.heading(t, this.tr("Panels", "右侧面板")))
      .children(
        PANELS.map(([id, title, zhTitle, about, zhAbout]) =>
          this.row(
            t,
            this.tr(title, zhTitle),
            this.tr(about, zhAbout),
            this.toggle(t, `st-panel-${id}`, this.panels().includes(id), (_e, cx) => this.togglePanel(id, cx)),
          ),
        ),
      )
      .child(div().h(18))
      .child(this.heading(t, this.tr("Theme", "主题")))
      .child(this.row(t, this.tr("Appearance", "外观模式"), this.tr("Light or dark, or as your system is now.", "浅色、深色或自动跟随系统设置。"), this.appearancePicker(t, cx)))
      .child(div().pt(12).pb(8).text_size(12.5).text_color(t.dim).child(this.tr("For the layout you're in: each layout keeps its own light and dark theme.", "仅作用于当前布局：每个布局可分别保留深色与浅色主题。")))
      .child(div().pb(6).text_size(12.5).font_medium().text_color(t.muted).child(this.tr("Dark", "深色")))
      .child(this.themePicker(t, false))
      .child(div().pt(10).pb(6).text_size(12.5).font_medium().text_color(t.muted).child(this.tr("Light", "浅色")))
      .child(this.themePicker(t, true))
      .child(div().h(18))
      .child(this.heading(t, this.tr("Size and fonts", "缩放与字体")))
      .child(
        this.row(
          t,
          this.tr("Zoom", "界面缩放"),
          this.tr("Everything: terminals, panels, text.", "等比缩放终端、侧栏、面板与文字。"),
          h_flex()
            .gap(8)
            .items_center()
            .child(this.stepper(t, "st-zoom", `${Math.round(s.zoom * 100)}%`, () => run("app.zoom_out"), () => run("app.zoom_in")))
            .child(this.button(t, "st-zoom-reset", this.tr("Reset", "重置"), () => run("app.zoom_reset"))),
        ),
      )
      .child(
        this.row(
          t,
          this.tr("Default terminal shell", "默认终端类型"),
          this.tr("Fixed shell used for local terminals, splits, and CLI agents.", "本地新建终端、分栏以及启动 CLI 智能体时固定使用的终端类型。"),
          this.sectionPicker(
            t,
            "term-shell",
            currentShellLabel,
            shellItems,
            (val, cx) => {
              this.change((q) => {
                if (!val || val === "auto") delete q.shell;
                else q.shell = val;
              }, cx);
            },
            { width: 220, popupWidth: 280, anchor: "bottom_right" },
            cx,
          ),
        ),
      )
      .child((() => {
        const editorChoices = [
          { value: "code", label: "VS Code", meta: "code" },
          { value: "code-insiders", label: "VS Code Insiders", meta: "code-insiders" },
          { value: "cursor", label: "Cursor", meta: "cursor" },
          { value: "windsurf", label: "Windsurf", meta: "windsurf" },
          { value: "trae", label: "Trae", meta: "trae" },
          { value: "codium", label: "VSCodium", meta: "codium" },
        ];
        const curEditor = String(p.editor ?? s.editor ?? "code").trim() || "code";
        const editorItems = editorChoices.map((opt) => ({ ...opt, active: opt.value === curEditor }));
        const curEditorLabel = editorChoices.find((opt) => opt.value === curEditor)?.label ?? curEditor;
        return this.row(
          t,
          this.tr("External code editor", "外部代码编辑器"),
          this.tr("Editor launched when jumping from a workspace or file (supports Local, WSL, and Remote-SSH).", "从工作区或文件跳转时启动的外部编辑器（自动适配本机、WSL 与 Remote-SSH）。"),
          this.sectionPicker(
            t,
            "ext-editor",
            curEditorLabel,
            editorItems,
            (val, cx) => {
              this.change((q) => {
                if (!val || val === "code") delete q.editor;
                else q.editor = val;
              }, cx);
            },
            { width: 220, popupWidth: 280, anchor: "bottom_right" },
            cx,
          ),
        );
      })())
      .child(fontRow("font", "font_size", this.tr("Terminal font", "终端字体"), s.font_family, DEFAULT_FONT, s.font_size))
      .child(
        this.row(
          t,
          this.tr("Terminal font weight", "终端字重"),
          own("font_weight", s.font_weight, 500) ? ownNote : this.tr("Bold text stays at 700.", "粗体文本保持 700 字重。"),
          this.stepper(t, "st-font_weight", `${s.font_weight}`, (_e, cx) => step("font_weight", s.font_weight, -100, 100, 900, cx), (_e, cx) => step("font_weight", s.font_weight, 100, 100, 900, cx)),
        ),
      )
      .children([
        ["terminal_line_height", this.tr("Terminal line height", "终端行高"), 0.8, 2, 0.1],
        ["terminal_cell_width", this.tr("Terminal cell width", "终端字符宽度"), 0.8, 2, 0.05],
        ["terminal_scroll_speed", this.tr("Terminal scroll speed", "终端滚动速度"), 0.1, 5, 0.1],
      ].map(([key, title, min, max, step]) => {
        const by = (d) => (_e, cx) => this.change((q) => (q[key] = Math.max(min, Math.min(max, Math.round(Math.round(((q[key] ?? s[key]) + d) / step) * step * 100) / 100))), cx);
        return this.row(
          t, title,
          own(key, s[key], 1) ? ownNote : null,
          this.stepper(t, `st-${key}`, `${Math.round(s[key] * 100)}%`, by(-step), by(step)),
        );
      }))
      .child(fontRow("ui_font", null, this.tr("Interface font", "界面字体"), s.ui_font_family, DEFAULT_UI_FONT));
  },
};
