// Add a machine: pick hosts from ~/.ssh/config or connect with Host, Port,
// Username, SSH key, or one-time Password (which automatically installs your
// SSH public key for future passwordless reconnects). Opened as a dialog
// (`mod.open machine-add`); the sidebars' Add machine, Settings, and Welcome
// open it.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextView } from "gpui-base";
import { hc, exec, home, appHome, readTextFile, writeTextFile, theme, props, settings, closeOverlay } from "herdr";

const I = (name) => `mods/workspace-chrome/${name}.svg`;
const shellArg = (target) => /^[a-z0-9_@%+=:,./-]+$/i.test(target) ? target : "'" + target.replace(/'/g, "'\\''") + "'";
const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);
const INSTALL_TIMEOUT_MS = 300_000;

function normalizeTarget(target) {
  const s = String(target ?? "").trim();
  if (!s || s.startsWith("ssh://")) return s;
  const at = s.lastIndexOf("@");
  const host = at >= 0 ? s.slice(at + 1) : s;
  const v6 = host.match(/^\[[^\]]+\]:(\d+)$/);
  if (v6) return `ssh://${s}`;
  const colon = host.indexOf(":");
  if (colon > 0 && !host.startsWith("[") && /^\d+$/.test(host.slice(colon + 1))) {
    return `ssh://${s}`;
  }
  return s;
}

// Tokenize a pasted `ssh ...` command while respecting simple quotes.
function splitShellWords(line) {
  const tokens = [];
  const re = /'([^']*)'|"([^"]*)"|(\S+)/g;
  let m;
  while ((m = re.exec(line)) !== null) {
    tokens.push(m[1] ?? m[2] ?? m[3]);
  }
  return tokens;
}

// Parse a pasted `ssh -p 6000 zzh@1.2.3.4` command, `ssh://user@host:port`,
// or `user@host:port` into structured fields. Returns null for plain host names.
function parseSshInput(raw) {
  const text = String(raw ?? "").trim();
  if (!text) return null;

  if (/^ssh(\.exe)?\s+/i.test(text)) {
    const words = splitShellWords(text).slice(1);
    let port = "";
    let user = "";
    let identity = "";
    let destination = "";
    const takesValue = new Set(["-p", "-l", "-i", "-F", "-J", "-o", "-b", "-c", "-D", "-E", "-I", "-L", "-m", "-O", "-Q", "-R", "-S", "-W", "-w"]);
    for (let i = 0; i < words.length; i++) {
      const w = words[i];
      if (w === "--") {
        destination = words[i + 1] ?? "";
        break;
      }
      if (w === "-p" && i + 1 < words.length) { port = words[++i]; continue; }
      if (w.startsWith("-p") && w.length > 2) { port = w.slice(2); continue; }
      if (w === "-l" && i + 1 < words.length) { user = words[++i]; continue; }
      if (w.startsWith("-l") && w.length > 2) { user = w.slice(2); continue; }
      if (w === "-i" && i + 1 < words.length) { identity = words[++i]; continue; }
      if (w.startsWith("-i") && w.length > 2) { identity = w.slice(2); continue; }
      if (takesValue.has(w)) { i++; continue; }
      if (w.startsWith("-")) continue;
      destination = w;
      break;
    }
    if (!destination) return null;
    const inner = parseDestination(destination);
    return {
      host: inner.host,
      port: port || inner.port,
      user: user || inner.user,
      identity,
    };
  }

  if (text.startsWith("ssh://") || text.includes("@") || /^\[[^\]]+\]:\d+$/.test(text) || /^[^:\s]+:\d+$/.test(text)) {
    const inner = parseDestination(text);
    if (!inner.host) return null;
    return { host: inner.host, port: inner.port, user: inner.user, identity: "" };
  }

  return null;
}

function parseDestination(dest) {
  let s = String(dest ?? "").trim();
  if (s.startsWith("ssh://")) s = s.slice(6);
  let user = "";
  const at = s.lastIndexOf("@");
  if (at >= 0) {
    user = s.slice(0, at);
    s = s.slice(at + 1);
  }
  let host = s;
  let port = "";
  const v6 = s.match(/^(\[[^\]]+\]):(\d+)$/);
  if (v6) {
    host = v6[1];
    port = v6[2];
  } else {
    const colon = s.indexOf(":");
    if (colon > 0 && !s.startsWith("[") && /^\d+$/.test(s.slice(colon + 1))) {
      host = s.slice(0, colon);
      port = s.slice(colon + 1);
    }
  }
  return { host, port, user };
}

function defaultAliasFromHost(host) {
  const clean = String(host ?? "").trim().replace(/^\[|\]$/g, "").toLowerCase();
  if (!clean) return "";
  if (/^\d+(?:\.\d+){3}$/.test(clean)) return clean;
  return clean.split(".")[0].replace(/[^a-z0-9._-]/g, "").slice(0, 32) || "remote";
}

function buildFormSpec({ host, port, user, alias, authMode, identity, password }) {
  let rawHost = String(host ?? "").trim();
  let rawPort = String(port ?? "").trim();
  let rawUser = String(user ?? "").trim();
  let rawIdentity = String(identity ?? "").trim();
  const rawAlias = String(alias ?? "").trim();
  const mode = authMode === "password" ? "password" : "key";
  const rawPassword = String(password ?? "");

  const parsed = parseSshInput(rawHost);
  if (parsed) {
    rawHost = parsed.host;
    if (!rawPort && parsed.port) rawPort = parsed.port;
    if (!rawUser && parsed.user) rawUser = parsed.user;
    if (!rawIdentity && parsed.identity) rawIdentity = parsed.identity;
  }

  if (!rawHost) return { error: tr("Enter a host, IP address, or ssh command.", "请输入主机地址、IP 或 ssh 命令。") };
  if (/[\s\x00-\x1f]/.test(rawHost) || rawHost.startsWith("-")) {
    return { error: tr(`Invalid host: ${rawHost}`, `主机地址格式无效：${rawHost}`) };
  }
  if (rawPort) {
    if (!/^\d+$/.test(rawPort) || Number(rawPort) < 1 || Number(rawPort) > 65535) {
      return { error: tr("Port must be a number between 1 and 65535.", "端口必须是 1 到 65535 之间的数字。") };
    }
  }
  if (rawUser && (/[\s@:\x00-\x1f]/.test(rawUser) || rawUser.startsWith("-"))) {
    return { error: tr(`Invalid username: ${rawUser}`, `账号格式无效：${rawUser}`) };
  }
  if (mode === "password" && !rawPassword) {
    return { error: tr("Enter the SSH password.", "请输入 SSH 登录密码。") };
  }

  const hostForTarget = rawHost.includes(":") && !rawHost.startsWith("[") ? `[${rawHost}]` : rawHost;
  const userPrefix = rawUser ? `${rawUser}@` : "";
  const portSuffix = rawPort ? `:${rawPort}` : "";
  const target = normalizeTarget(`${userPrefix}${hostForTarget}${portSuffix}`);

  if (mode === "key" && rawIdentity) {
    const resolvedIdentity = rawIdentity.startsWith("~/") || rawIdentity.startsWith("~\\")
      ? `${home()}/${rawIdentity.slice(2)}`
      : rawIdentity;
    const sshParts = [
      "ssh",
      "-T",
      "-o", "BatchMode=yes",
      "-o", "StrictHostKeyChecking=accept-new",
      "-o", "ConnectTimeout=10",
      "-o", "ServerAliveInterval=15",
      "-o", "ServerAliveCountMax=4",
      "-o", "IdentitiesOnly=yes",
      "-i", shellArg(resolvedIdentity),
    ];
    if (rawPort) sshParts.push("-p", rawPort);
    sshParts.push(shellArg(`${userPrefix}${rawHost}`));
    const viaCmd = sshParts.join(" ");
    const name = rawAlias || defaultAliasFromHost(rawHost);
    return {
      key: target,
      target: viaCmd,
      display: target,
      via: true,
      name,
      baseArgs: ["machine", "add", "--via", viaCmd, "--name", name],
      password: "",
    };
  }

  const baseArgs = ["machine", "add", target];
  if (rawAlias) baseArgs.push("--name", rawAlias);
  return {
    key: target,
    target,
    display: target,
    via: false,
    name: rawAlias,
    baseArgs,
    password: mode === "password" ? rawPassword : "",
  };
}

// An Include's files, as ssh finds them: ~ is home, a relative path is
// under ~/.ssh, and a pattern matches files (through sh; none where there's no sh).
async function includeFiles(value) {
  const paths = (value.match(/"[^"]*"|\S+/g) ?? [])
    .map((p) => p.replace(/^"|"$/g, ""))
    .map((p) => (p.startsWith("~/") ? `${home()}/${p.slice(2)}` : p.startsWith("/") || /^[a-z]:[\\/]/i.test(p) ? p : `${home()}/.ssh/${p}`));
  const files = [];
  for (const p of paths) {
    if (!/[*?[]/.test(p)) {
      files.push(p);
      continue;
    }
    // From a Windows program, Git's sh gets the pattern already expanded, one
    // argument per file, unless a space made it quoted: then sh expands it, and
    // takes a backslash as an escape. So read every argument, never split one
    // at its spaces, and give sh slashes.
    const glob = /^[a-z]:/i.test(p) ? p.replace(/\\/g, "/") : p;
    const r = await exec("sh", ["-c", 'IFS=; for p in "$@"; do for f in $p; do [ -f "$f" ] && printf "%s\\n" "$f"; done; done', "sh", glob]).catch(() => null);
    files.push(...(r?.stdout ?? "").split("\n").filter(Boolean));
  }
  return files;
}

// Host entries people can pick: named ones, not patterns, from the file
// and the files it includes (ssh stops 16 deep).
async function parseConfig(text, hosts = [], depth = 0) {
  let cur = null;
  for (const raw of (text ?? "").split("\n")) {
    const m = raw.trim().match(/^([^\s#=]+)\s*=?\s*(.*)$/);
    if (!m) continue;
    const [key, value] = [m[1].toLowerCase(), m[2].trim()];
    if (key === "host" || key === "match") {
      const names = key === "host" ? value.split(/\s+/).filter((h) => h && !/[*?!]/.test(h) && !hosts.some((x) => x.alias === h || x.aliases.includes(h))) : [];
      cur = names.length ? { alias: names[0], aliases: names.slice(1), hostname: null, user: null, port: null } : null;
      if (cur) hosts.push(cur);
    } else if (key === "include" && depth < 16) {
      for (const f of await includeFiles(value)) await parseConfig(await readTextFile(f).catch(() => null), hosts, depth + 1);
    } else if (cur && key === "hostname") cur.hostname = value;
    else if (cur && key === "user") cur.user = value;
    else if (cur && key === "port") cur.port = value;
  }
  return hosts;
}

function sshConfigSubtitle(h) {
  const endpoint = [h.user, h.hostname].filter(Boolean).join("@");
  if (endpoint) return h.port && h.port !== "22" ? `${endpoint}:${h.port}` : endpoint;
  return h.aliases.length ? `also ${h.aliases.join(", ")}` : "";
}

export default class MachineAdd extends View {
  init(_props, cx) {
    this.hosts = null;
    this.added = [];
    this.state = {}; // key -> "adding" | "installing" | error text
    this.pending = new Set();
    this.pendingCommands = {}; // key -> cli command to copy
    this.refreshing = false;
    this.typed = "";
    this.port = "";
    this.user = "";
    this.alias = "";
    this.authMode = "key"; // "key" | "password"
    this.identity = "";
    this.password = "";
    this.formError = null;
    this.formKey = null;
    this.focusedField = "host";

    const bindInput = (field, input, { onValue, onSubmit } = {}) => {
      input.on("change", (_e, cx) => {
        onValue(input.value());
        this.formError = null;
        cx.notify();
      });
      input.on("submit", (_e, cx) => (onSubmit ? onSubmit(cx) : this.submitForm(cx)));
      input.on("focus", (_e, cx) => { this.focusedField = field; this.inputFocused = field === "host"; cx.notify(); });
      input.on("blur", (_e, cx) => { if (this.focusedField === field) this.focusedField = null; if (field === "host") this.inputFocused = false; cx.notify(); });
    };

    this.input = InputState.new({ placeholder: tr("Host / IP, or paste `ssh -p 6000 user@host`", "主机 IP / 域名，或粘贴 ssh -p 6000 user@host") });
    this.portInput = InputState.new({ placeholder: "22" });
    this.userInput = InputState.new({ placeholder: tr("Username (optional)", "账号（可选）") });
    this.aliasInput = InputState.new({ placeholder: tr("Alias (optional)", "主机别名（可选）") });
    this.identityInput = InputState.new({ placeholder: tr("~/.ssh/id_ed25519 (optional)", "私钥路径（可选，默认使用免密密钥）") });
    this.passwordInput = InputState.new({ placeholder: tr("SSH password (sets up key auth automatically)", "SSH 密码（自动配置免密公钥，不保存明文）") });
    this.passwordInput.set_masked?.(true);

    bindInput("host", this.input, {
      onValue: (val) => {
        this.typed = val;
        // Auto-split when user pastes a full `ssh ...` command.
        if (/^ssh(\.exe)?\s+/i.test(val.trim())) {
          const parsed = parseSshInput(val);
          if (parsed && parsed.host) {
            this.typed = parsed.host;
            this.input.set_value(parsed.host);
            if (parsed.port) { this.port = parsed.port; this.portInput.set_value(parsed.port); }
            if (parsed.user) { this.user = parsed.user; this.userInput.set_value(parsed.user); }
            if (parsed.identity) {
              this.authMode = "key";
              this.identity = parsed.identity;
              this.identityInput.set_value(parsed.identity);
            }
          }
        }
      },
    });
    bindInput("port", this.portInput, { onValue: (val) => { this.port = val; } });
    bindInput("user", this.userInput, { onValue: (val) => { this.user = val; } });
    bindInput("alias", this.aliasInput, { onValue: (val) => { this.alias = val; } });
    bindInput("identity", this.identityInput, { onValue: (val) => { this.identity = val; } });
    bindInput("password", this.passwordInput, { onValue: (val) => { this.password = val; } });

    this.inputFocused = true;
    this.input.focus();
    cx.timer.after(600, () => this.input.focus());
    this.macs = {}; // target -> { name, core } for an added Mac
    this.opened = {};
    this.handle = cx.focus_handle();
    cx.spawn(async (cx) => {
      this.hosts = await parseConfig(await readTextFile(`${home()}/.ssh/config`).catch(() => null));
      await this.refresh();
      cx.notify();
    });
    cx.timer.every(3000, (cx) => {
      if ((!this.pending.size && !this.added.length) || this.refreshing) return;
      this.refreshing = true;
      cx.spawn(async (cx) => {
        try {
          await this.refresh();
          cx.notify();
        } finally {
          this.refreshing = false;
        }
      });
    });
  }

  async refresh() {
    const r = await hc(["machine", "ls", "--json"]).catch(() => null);
    try {
      this.added = r?.code === 0 ? (JSON.parse(r.stdout).machines ?? []).filter((m) => !m.temporary) : [];
    } catch {
      this.added = [];
    }
    for (const target of this.pending) {
      if (!this.isAdded(target)) continue;
      this.pending.delete(target);
      delete this.pendingCommands[target];
      delete this.state[target];
      if (this.typed.trim() === target || this.formKey === target) {
        this.clearForm();
      }
      await this.checkMac(target);
    }
  }

  clearForm() {
    this.input.set_value("");
    this.portInput.set_value("");
    this.userInput.set_value("");
    this.aliasInput.set_value("");
    this.identityInput.set_value("");
    this.passwordInput.set_value("");
    this.typed = "";
    this.port = "";
    this.user = "";
    this.alias = "";
    this.identity = "";
    this.password = "";
    this.formError = null;
    this.formKey = null;
  }

  isAdded(target) {
    const norm = normalizeTarget(target);
    return this.added.some((m) =>
      m.target === target
      || m.target === norm
      || normalizeTarget(m.target) === norm
      || m.name === target
      || m.host === target,
    );
  }

  submitForm(cx) {
    this.formError = null;
    const spec = buildFormSpec({
      host: this.typed,
      port: this.port,
      user: this.user,
      alias: this.alias,
      authMode: this.authMode,
      identity: this.identity,
      password: this.password,
    });
    if (spec.error) {
      this.formError = spec.error;
      cx.notify();
      return;
    }
    this.formKey = spec.key;
    this.runAdd(spec, cx);
  }

  add(target, cx) {
    target = String(target ?? "").trim();
    if (!target) return;
    // Support pasting `ssh -p ...` even when add() is invoked directly.
    if (/^ssh(\.exe)?\s+/i.test(target)) {
      const spec = buildFormSpec({ host: target, port: "", user: "", alias: "", authMode: "key", identity: "", password: "" });
      if (spec.error) {
        this.state[target] = spec.error;
        cx.notify();
        return;
      }
      this.formKey = spec.key;
      this.runAdd(spec, cx);
      return;
    }
    this.runAdd({
      key: target,
      target,
      display: target,
      via: false,
      name: "",
      baseArgs: ["machine", "add", target],
      password: "",
    }, cx);
  }

  runAdd(spec, cx) {
    const key = spec.key;
    if (!key || this.state[key] === "adding" || this.state[key] === "installing") return;
    this.pending.delete(key);
    delete this.pendingCommands[key];
    this.state[key] = "adding";
    cx.notify();
    const parseErr = (r) => {
      if (r.code === 0) return null;
      try {
        return JSON.parse(r.stdout || r.stderr).error ?? { message: (r.stderr || r.stdout).trim() };
      } catch {
        return { message: (r.stderr || r.stdout || "it didn't answer").trim() };
      }
    };
    const cliInstallCmd = spec.via
      ? `h2 machine add --via ${shellArg(spec.target)} --name ${shellArg(spec.name)} --install`
      : `h2 machine add --install ${shellArg(spec.target)}${spec.name ? ` --name ${shellArg(spec.name)}` : ""}`;

    cx.spawn(async (cx) => {
      let addArgs = [...spec.baseArgs, "--json"];
      if (spec.password) {
        try {
          const baseDir = typeof appHome === "function" ? appHome() : `${home()}/.config/herdr2-app`;
          const pwPath = `${baseDir}/.ssh-pw-${Date.now()}-${Math.random().toString(36).slice(2, 7)}.tmp`;
          await writeTextFile(pwPath, spec.password, null);
          addArgs = [...spec.baseArgs, "--password-file", pwPath, "--consume", "--json"];
        } catch (e) {
          this.state[key] = tr(`Failed to prepare password authentication: ${e}`, `准备密码认证失败：${e}`);
          cx.notify();
          return;
        }
      }

      let r = await hc(addArgs).catch((e) => ({ code: 1, stderr: String(e), stdout: "" }));
      let why = parseErr(r);
      // If the remote host is reachable via SSH but lacks h2 (or has an outdated h2),
      // automatically install h2 core + companion skills on the remote host.
      if (why && ["h2_missing", "hc_missing", "incompatible"].includes(why.kind)) {
        this.state[key] = "installing";
        cx.notify();
        r = await hc([...spec.baseArgs, "--install", "--json"], { timeout: INSTALL_TIMEOUT_MS }).catch((e) => ({ code: 1, stderr: String(e), stdout: "" }));
        why = parseErr(r);
      }
      if (!why) {
        delete this.state[key];
        if (this.formKey === key || this.typed.trim() === key) {
          this.clearForm();
        }
        await this.refresh();
        await this.checkMac(spec.target);
      } else if (spec.password && why.kind === "auth_failed") {
        this.state[key] = why.message || tr("SSH password authentication failed. Check username and password.", "SSH 密码认证失败，请检查账号和密码是否正确。");
      } else if (["h2_missing", "hc_missing", "incompatible", "needs_login", "login_needed", "auth_failed", "host_key"].includes(why.kind) || /password|passphrase|host key|permission denied|login/i.test(why.message ?? "")) {
        this.pending.add(key);
        this.pendingCommands[key] = cliInstallCmd;
        this.state[key] = `Couldn't add ${spec.display} here: it needs you to answer something (a password, a new host key, or installing h2 there). Run \`${cliInstallCmd}\` in a terminal. \`h2 machine --help\` shows the options.`;
      } else {
        this.state[key] = why.message || "it didn't work";
      }
      await this.refresh();
      cx.notify();
    });
  }

  // macOS asks on its own screen before anything reads Desktop, Documents
  // or Downloads, and the asking program waits: say so once, with the way
  // to allow it for good.
  async checkMac(target) {
    const norm = normalizeTarget(target);
    const m = this.added.find((x) => x.target === target || x.target === norm || x.name === target);
    if (!m) return;
    const r = await exec("sh", ["-c", 'uname; command -v h2 || command -v herdr2-core || command -v herdr2 || echo "$HOME/.local/bin/h2"'], { on: m.name }).catch(() => null);
    const [os, core] = (r?.stdout ?? "").trim().split("\n");
    if (os === "Darwin") this.macs[target] = { name: m.name, core: core ?? "~/.local/bin/h2" };
  }

  logoutCard(t, m) {
    const command = `sudo loginctl enable-linger -- ${shellArg(m.logout_linger_user ?? "<user>")}`;
    return v_flex().id(`ma-logout-${m.name}`).mx(10).mb(8).p(12).gap(8).rounded(10)
      .bg(t.blocked + "14").border_1().border_color(t.blocked + "40")
      .child(div().text_size(12.8).font_semibold().text_color(t.foreground).child(`Agents on ${m.name} stop when you disconnect`))
      .child(div().text_size(12.5).line_height("18px").text_color(t.muted)
        .child("The server ends your programs when your last login closes, for example when your laptop sleeps."))
      .child(div().text_size(12.5).text_color(t.muted).child(`Run this on ${m.name} once:`))
      .child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(12).text_color(t.foreground).child(command))
        .child(div().id(`ma-logout-copy-${m.name}`).px(10).py(4).rounded(6).bg(t.raised).text_color(t.foreground)
          .text_size(12).cursor_pointer().hover(s => s.bg(t.hover))
          .on_click((_e, cx) => { cx.write_to_clipboard(command); this.copiedCommand = command; cx.notify(); })
          .child(this.copiedCommand === command ? "Copied" : "Copy")));
  }

  macCard(t, target) {
    const mac = this.macs[target];
    return v_flex()
      .mx(10)
      .mb(8)
      .p(12)
      .gap(8)
      .rounded(10)
      .bg(t.blocked + "14")
      .border_1()
      .border_color(t.blocked + "40")
      .child(div().text_size(12.8).font_semibold().text_color(t.foreground).child(`${mac.name} is a Mac: allow its folders once`))
      .child(
        div()
          .text_size(12.5)
          .line_height("18px")
          .text_color(t.muted)
          .child("macOS asks on the Mac's own screen before an agent reads Desktop, Documents or Downloads, and waits until someone answers. Give herdr-core Full Disk Access there and it never asks again: in the list, press + and pick this file:"),
      )
      .child(div().px(8).py(4).rounded(6).bg(t.background).border_1().border_color(t.border).text_size(12).text_color(t.foreground).child(mac.core))
      .child(
        h_flex()
          .gap(8)
          .items_center()
          .child(
            div()
              .id(`ma-mac-${target}`)
              .h(28)
              .px(12)
              .flex()
              .items_center()
              .rounded(7)
              .bg(t.solid)
              .text_color(t.solid_foreground)
              .text_size(12)
              .font_medium()
              .cursor_pointer()
              .hover((s) => s.opacity(0.88))
              .on_click((_e, cx) => {
                exec("open", ["x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"], { on: mac.name }).catch(() => null);
                this.opened[target] = true;
                cx.notify();
              })
              .child(`Open the setting on ${mac.name}`),
          )
          .when(Boolean(this.opened[target]), (el) => el.child(div().text_size(12).text_color(t.dim).child("It's open on the Mac's screen."))),
      );
  }

  close() {
    closeOverlay(props().overlay);
  }

  key(e, cx) {
    if (e.key === "escape") { this.close(); cx.stop_propagation(); }
  }

  message(t, target) {
    const text = String(this.state[target]).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    const command = this.pendingCommands[target] ?? `h2 machine add --install ${shellArg(target)}`;
    return v_flex().gap(5)
      .child(div().text_size(12).text_color(t.blocked).child(TextView.html(`ma-message-${target}`, `<span>${text}</span>`).selectable(true)))
      .when(this.pending.has(target), (el) => el.child(h_flex().child(div()
        .id(`ma-copy-${target}`).px(10).py(4).rounded(6).bg(t.raised).text_color(t.foreground)
        .text_size(12).cursor_pointer().hover(s => s.bg(t.hover))
        .on_click((_e, cx) => { cx.write_to_clipboard(command); this.copiedCommand = command; cx.notify(); })
        .child(this.copiedCommand === command ? tr("Copied", "已复制") : tr("Copy", "复制")))));
  }

  row(t, target, label, sub) {
    const st = this.state[target];
    const done = this.isAdded(target);
    const norm = normalizeTarget(target);
    const machine = this.added.find(m => m.target === target || m.target === norm || m.name === target || m.host === target);
    const right = done
      ? h_flex().gap(5).items_center().text_size(12).text_color(t.ansi2).child(svg(I("circle-check")).size(13)).child(tr("Added", "已添加"))
      : st === "adding" || st === "installing"
        ? h_flex().gap(6).items_center().text_size(12).text_color(t.muted).child(svg(I("spinner")).size(12).text_color(t.working).spin(900)).child(st === "installing" ? tr("Installing h2…", "正在安装 h2…") : tr("Connecting", "连接中"))
        : div()
              .id(`ma-add-${target}`)
              .px(10)
              .h(26)
              .flex()
              .items_center()
              .rounded(7)
              .border_1()
              .border_color(t.input)
              .bg(t.raised)
              .text_size(12)
              .font_medium()
              .cursor_pointer()
              .hover((s) => s.bg(t.hover))
              .on_click((_e, cx) => this.add(target, cx))
              .child(tr("Add", "添加"));
    const idle = !done && !st;
    return v_flex()
      .flex_none()
      .child(
        h_flex()
          .id(`ma-row-${target}`)
          .h(40)
          .px(10)
          .gap(10)
          .items_center()
          .rounded(8)
          .hover((s) => s.bg(t.hover))
          .when(idle, (el) => el.cursor_pointer().on_click((_e, cx) => this.add(target, cx)))
          .child(svg(I("server")).size(15).text_color(t.muted))
          .child(div().flex_none().text_size(13).text_color(t.foreground).child(label))
          .child(div().flex_1().min_w(0).truncate().text_size(12).text_color(t.dim).child(sub ?? ""))
          .child(right),
      )
      .when(typeof st === "string" && st !== "adding" && st !== "installing", (el) => el.child(div().px(35).pb(6).child(this.message(t, target))))
      .when(Boolean(this.macs[target]), (el) => el.child(this.macCard(t, target)))
      .when(machine?.keeps_running_after_logout === false, el => el.child(this.logoutCard(t, machine)));
  }

  inputBox(t, state, field) {
    return Input.new(state)
      .w_full()
      .h(32)
      .px(10)
      .gap(6)
      .items_center()
      .rounded(8)
      .border_1()
      .border_color(this.focusedField === field ? t.accent : t.input)
      .bg(t.background)
      .text_size(12.5)
      .text_color(t.foreground);
  }

  activeFormMessageKey() {
    if (this.formKey && this.state[this.formKey]) return this.formKey;
    const trimmed = this.typed.trim();
    if (trimmed && this.state[trimmed]) return trimmed;
    const norm = normalizeTarget(trimmed);
    if (norm && this.state[norm]) return norm;
    return null;
  }

  render() {
    const t = theme();
    const hosts = this.hosts ?? [];
    const msgKey = this.activeFormMessageKey();
    const formState = msgKey ? this.state[msgKey] : null;
    const formBusy = formState === "adding" || formState === "installing";
    const canSubmit = Boolean(this.typed.trim()) && !formBusy && (this.authMode !== "password" || Boolean(this.password));

    return v_flex()
      .id("machine-add")
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.key(e, cx))
      .w_full()
      .min_h(0)
      .p(18)
      .bg(t.popover)
      .text_color(t.foreground)
      .child(
        h_flex()
          .items_center()
          .child(div().flex_1().text_size(15).font_semibold().child(tr("Add a machine", "添加远程主机")))
          .child(
            div()
              .id("ma-esc")
              .px(6)
              .py(2)
              .rounded(5)
              .text_size(11)
              .text_color(t.dim)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click(() => this.close())
              .child("Esc"),
          ),
      )
      .child(
        div()
          .pt(6)
          .text_size(12.5)
          .line_height("18px")
          .text_color(t.muted)
          .child(tr(
            "A VPS, a Mac mini, a box at home: Herdr reaches it over ssh, and agents there keep running while your laptop sleeps.",
            "通过 SSH 连接开发机、服务器或另一台电脑；断开连接或合盖休眠后，远端智能体与终端仍会持续运行。",
          )),
      )
      .child(
        div()
          .pt(14)
          .pb(6)
          .text_size(11.5)
          .font_medium()
          .text_color(t.dim)
          .child(hosts.length ? tr("From your ssh config", "来自 ~/.ssh/config") : tr("Your ssh config lists no hosts", "~/.ssh/config 中暂无主机配置")),
      )
      .child(
        v_flex()
          .id("ma-hosts")
          .max_h(190)
          .min_h(0)
          .flex_shrink(1)
          .overflow_y_scroll()
          .children(
            this.hosts === null
              ? [div().px(10).py(8).text_size(12.5).text_color(t.dim).child(tr("Reading ~/.ssh/config…", "正在读取 ~/.ssh/config…"))]
              : hosts.filter(h => !this.isAdded(h.alias)).map((h) => this.row(t, h.alias, h.alias, sshConfigSubtitle(h))),
          ),
      )
      .when(this.added.length > 0, el => el.child(v_flex().id("ma-added").max_h(160).min_h(0).overflow_y_scroll()
        .children(this.added.map(m => this.row(t, m.target, m.name, m.target)))))
      .child(div().pt(14).pb(6).text_size(11.5).font_medium().text_color(t.dim).child(tr("Connect via SSH", "手动配置 SSH 连接")))
      .child(
        v_flex()
          .id("ma-ssh-form")
          .gap(8)
          // Row 1: Host + Port
          .child(
            h_flex()
              .gap(8)
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(4)
                  .child(div().text_size(11).text_color(t.dim).child(tr("Host / SSH Command", "主机地址 / ssh 命令")))
                  .child(this.inputBox(t, this.input, "host")),
              )
              .child(
                v_flex()
                  .w(82)
                  .gap(4)
                  .child(div().text_size(11).text_color(t.dim).child(tr("Port", "端口")))
                  .child(this.inputBox(t, this.portInput, "port")),
              ),
          )
          // Row 2: Username + Alias
          .child(
            h_flex()
              .gap(8)
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(4)
                  .child(div().text_size(11).text_color(t.dim).child(tr("Username", "账号")))
                  .child(this.inputBox(t, this.userInput, "user")),
              )
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(4)
                  .child(div().text_size(11).text_color(t.dim).child(tr("Machine Name", "主机别名")))
                  .child(this.inputBox(t, this.aliasInput, "alias")),
              ),
          )
          // Row 3: Auth mode switcher
          .child(
            h_flex()
              .gap(6)
              .items_center()
              .child(div().text_size(11).text_color(t.dim).child(tr("Auth:", "认证：")))
              .children(
                [
                  ["key", tr("SSH Key / Passwordless", "免密 / 私钥")],
                  ["password", tr("Password", "密码登录")],
                ].map(([mode, label]) => {
                  const active = this.authMode === mode;
                  return div()
                    .id(`ma-auth-${mode}`)
                    .px(10)
                    .h(26)
                    .flex()
                    .items_center()
                    .rounded(6)
                    .border_1()
                    .border_color(active ? t.accent : t.border)
                    .bg(active ? t.raised : t.background)
                    .text_size(11.5)
                    .font_medium()
                    .text_color(active ? t.foreground : t.muted)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover).text_color(t.foreground))
                    .on_click((_e, cx) => {
                      this.authMode = mode;
                      this.formError = null;
                      cx.notify();
                    })
                    .child(label);
                }),
              ),
          )
          // Row 4: Key path OR Password + Submit button
          .child(
            h_flex()
              .gap(8)
              .items_end()
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(4)
                  .child(
                    div()
                      .text_size(11)
                      .text_color(t.dim)
                      .child(this.authMode === "password" ? tr("Password", "登录密码") : tr("Identity Key (optional)", "私钥路径（可选）")),
                  )
                  .child(
                    this.authMode === "password"
                      ? this.inputBox(t, this.passwordInput, "password")
                      : this.inputBox(t, this.identityInput, "identity"),
                  ),
              )
              .child(
                div()
                  .id("ma-add-typed")
                  .h(32)
                  .px(14)
                  .flex()
                  .items_center()
                  .gap(6)
                  .rounded(8)
                  .bg(t.solid)
                  .text_color(t.solid_foreground)
                  .text_size(12.5)
                  .font_medium()
                  .when(!canSubmit, (el) => el.opacity(0.4))
                  .cursor_pointer()
                  .on_click((_e, cx) => this.submitForm(cx))
                  .when(formBusy, (el) => el.child(svg(I("spinner")).size(12).text_color(t.solid_foreground).spin(900)))
                  .child(
                    formState === "installing"
                      ? tr("Installing h2…", "安装 h2 中…")
                      : formState === "adding"
                        ? tr("Connecting…", "连接中…")
                        : tr("Add", "添加"),
                  ),
              ),
          )
          .when(this.authMode === "password", (el) =>
            el.child(
              div()
                .text_size(11)
                .text_color(t.dim)
                .child(tr(
                  "Password is used once to authenticate and install your SSH public key — it is never saved to disk.",
                  "密码仅用于本次认证并自动部署 SSH 公钥实现永久免密，不会保存在本地磁盘。",
                )),
            ),
          ),
      )
      .when(Boolean(this.formError), (el) =>
        el.child(div().id("ma-form-error").pt(6).text_size(12).text_color(t.blocked).child(this.formError)),
      )
      .when(Boolean(msgKey && typeof formState === "string" && !formBusy), (el) =>
        el.child(div().pt(6).child(this.message(t, msgKey))),
      );
  }
}
