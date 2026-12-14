import { expect, test } from "bun:test";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const source = await readFile(new URL("../defaults/mods/machine-add/main.js", import.meta.url), "utf8");

function setup(result: any, installResult?: any) {
  const calls: { args: string[]; opts?: any }[] = [];
  const writtenFiles: Record<string, string> = {};
  const overlays: unknown[] = [];
  const machines: any[] = [];
  const probes: unknown[] = [];
  const timers: ((cx: any) => void)[] = [];
  let task: Promise<void>;
  const values = {
    View: class {}, div() {}, svg() {}, TextView: {}, v_flex() {}, h_flex() {},
    InputState: { new: () => ({ on() {}, focus() {}, set_value() {}, set_masked() {}, value: () => "" }) }, Input: {},
    home: () => "/home/test", appHome: () => "/home/test/.config/herdr2-app",
    readTextFile: async () => null,
    writeTextFile: async (path: string, text: string) => { writtenFiles[path] = text; },
    settings: () => ({ language: "en" }),
    theme() {}, props: () => ({}), closeOverlay() {},
    openOverlay: (...args: unknown[]) => overlays.push(args),
    exec: async (_cmd: string, _args: string[], options: any) => {
      probes.push(options.on);
      return { stdout: "Darwin\n/remote/h2\n" };
    },
    hc: async (args: string[], opts?: any) => {
      calls.push({ args, opts });
      if (args[1] === "add") {
        const res = args.includes("--install") && installResult !== undefined ? installResult : result;
        if (res.code === 0) {
          const viaIdx = args.indexOf("--via");
          const nameIdx = args.indexOf("--name");
          const target = viaIdx >= 0 ? args[viaIdx + 1] : args[2];
          const name = nameIdx >= 0 ? args[nameIdx + 1] : target;
          machines.push({ target, name });
        }
        return res;
      }
      return { code: 0, stdout: JSON.stringify({ machines }) };
    },
  };
  const MachineAdd = new Function(...Object.keys(values), source.replace(/^import .*;\n/gm, "").replace("export default class MachineAdd", "return class MachineAdd"))(...Object.values(values));
  const view = new MachineAdd();
  const cx = {
    notify() {}, focus_handle() {}, spawn(fn: any) { task = fn(cx); },
    timer: { after() {}, every(_ms: number, fn: any) { timers.push(fn); } },
  };
  view.init({}, cx);
  return {
    view,
    get calls() { return calls.map((c) => c.args); },
    rawCalls: calls,
    writtenFiles,
    overlays, machines, probes,
    async add(target = "my-host") {
      await task;
      view.typed = target;
      view.add(` ${target} `, cx);
      await task;
    },
    async submitForm(fields: Partial<{ host: string; port: string; user: string; alias: string; authMode: string; identity: string; password: string }>) {
      await task;
      if (fields.host !== undefined) view.typed = fields.host;
      if (fields.port !== undefined) view.port = fields.port;
      if (fields.user !== undefined) view.user = fields.user;
      if (fields.alias !== undefined) view.alias = fields.alias;
      if (fields.authMode !== undefined) view.authMode = fields.authMode;
      if (fields.identity !== undefined) view.identity = fields.identity;
      if (fields.password !== undefined) view.password = fields.password;
      view.submitForm(cx);
      await task;
    },
    async poll() { timers.forEach((fn) => fn(cx)); await task; },
  };
}

for (const kind of ["h2_missing", "hc_missing", "incompatible"]) {
  test(`${kind} automatically retries with --install and succeeds without terminal guidance`, async () => {
    const s = setup(
      { code: 1, stdout: JSON.stringify({ error: { kind, message: "missing h2" } }) },
      { code: 0, stdout: "{}" },
    );
    await s.add();
    expect(s.calls.some((args) => args[0] === "machine" && args[1] === "add" && args.includes("--install"))).toBe(true);
    expect(s.view.isAdded("my-host")).toBe(true);
    expect(s.view.state["my-host"]).toBeUndefined();
    expect(s.view.pending.size).toBe(0);
  });
}

for (const kind of ["needs_login", "login_needed", "auth_failed", "host_key"]) {
  test(`${kind} does not auto-retry with --install`, async () => {
    const s = setup(
      { code: 1, stdout: JSON.stringify({ error: { kind, message: "auth needed" } }) },
      { code: 0, stdout: "{}" },
    );
    await s.add();
    expect(s.calls.some((args) => args.includes("--install"))).toBe(false);
    expect(s.view.pending.has("my-host")).toBe(true);
  });
}

test("add() ignores duplicate triggers while a host is installing", async () => {
  const s = setup({ code: 0, stdout: "{}" });
  s.view.state["my-host"] = "installing";
  const before = s.calls.length;
  s.view.add("my-host", { notify() {}, spawn() { throw new Error("should not spawn while installing"); } });
  expect(s.calls.length).toBe(before);
});

for (const kind of ["h2_missing", "hc_missing", "incompatible", "login_needed", "auth_failed", "host_key"]) {
  test(`${kind} gives terminal instructions when automatic add/install cannot complete`, async () => {
    const s = setup({ code: 1, stdout: JSON.stringify({ error: { kind, message: "needs attention" } }) });
    await s.add();
    expect(s.view.state["my-host"]).toContain("Couldn't add my-host here");
    expect(s.view.state["my-host"]).toContain("`h2 machine add --install my-host`");
    expect(s.view.state["my-host"]).toContain("`h2 machine --help`");
    expect(s.view.isAdded("my-host")).toBe(false);
    expect(s.calls.every((args) => args[0] === "machine")).toBe(true);
    expect(s.overlays).toEqual([]);
  });
}

for (const message of ["Enter password", "Enter passphrase", "new host key", "Permission denied", "needs a login"]) {
  test(`${message} also gives instructions`, async () => {
    const s = setup({ code: 1, stderr: JSON.stringify({ error: { kind: "other", message } }) });
    await s.add();
    expect(s.view.state["my-host"]).toContain("`h2 machine add --install my-host`");
  });
}

for (const [target, quoted] of [
  ["ssh://user@[::1]:2222", "'ssh://user@[::1]:2222'"],
  ["host';echo $HOME", "'host'\\'';echo $HOME'"],
]) {
  test(`instructions quote ${target} as one shell argument`, async () => {
    const s = setup({ code: 1, stdout: JSON.stringify({ error: { kind: "host_key" } }) });
    await s.add(target);
    expect(s.view.state[target]).toContain(`\`h2 machine add --install ${quoted}\``);
    expect(s.calls.find((args) => args[1] === "add")?.[2]).toBe(target);
    const shell = Bun.spawnSync(["sh", "-c", `printf '%s' ${quoted}`]);
    expect(shell.exitCode).toBe(0);
    expect(shell.stdout.toString()).toBe(target);
  });
}

test("pending guidance clears when another terminal adds the host and checks Mac permissions", async () => {
  const s = setup({ code: 1, stdout: JSON.stringify({ error: { kind: "host_key" } }) });
  await s.add();
  await s.poll();
  expect(s.view.pending.has("my-host")).toBe(true);
  expect(s.view.state["my-host"]).toContain("h2 machine add --install my-host");
  expect(s.probes).toEqual([]);
  s.machines.push({ target: "my-host", name: "remote" });
  await s.poll();
  expect(s.view.isAdded("my-host")).toBe(true);
  expect(s.view.state["my-host"]).toBeUndefined();
  expect(s.view.pending.size).toBe(0);
  expect(s.view.typed).toBe("");
  expect(s.view.macs["my-host"]).toEqual({ name: "remote", core: "/remote/h2" });
  expect(s.probes).toEqual(["remote"]);
  const count = s.calls.length;
  await s.poll();
  expect(s.calls.length).toBeGreaterThan(count);
});

test("other failures keep their message and do not poll", async () => {
  const s = setup({ code: 1, stdout: JSON.stringify({ error: { kind: "offline", message: "connection refused" } }) });
  await s.add();
  expect(s.view.state["my-host"]).toBe("connection refused");
  const count = s.calls.length;
  await s.poll();
  expect(s.calls.length).toBe(count);
});

test("success refreshes the list and clears the typed target without opening anything", async () => {
  const s = setup({ code: 0, stdout: "{}" });
  await s.add();
  expect(s.view.isAdded("my-host")).toBe(true);
  expect(s.view.state["my-host"]).toBeUndefined();
  expect(s.view.typed).toBe("");
  expect(s.probes).toEqual(["my-host"]);
  expect(s.calls.every((args) => args[0] === "machine")).toBe(true);
  expect(s.overlays).toEqual([]);
});

// The ssh config reading with real files and a real sh, started the way Herdr
// starts programs, so a Windows home (C:\Users\...) behaves as it does there.
async function hostsUnder(prefix: string) {
  const home = await mkdtemp(join(tmpdir(), prefix));
  try {
    await mkdir(join(home, ".ssh", "config.d"), { recursive: true });
    const config = "Include config.d/*\nHost direct\n";
    await writeFile(join(home, ".ssh", "config"), config);
    await writeFile(join(home, ".ssh", "config.d", "a-work"), "Host work\n  HostName 10.0.0.1\n");
    await writeFile(join(home, ".ssh", "config.d", "b-lab"), "Host lab\n");
    const values = {
      View: class {}, div() {}, svg() {}, TextView: {}, v_flex() {}, h_flex() {}, InputState: {}, Input: {},
      hc() {}, theme() {}, props: () => ({}), closeOverlay() {}, openOverlay() {},
      home: () => home,
      appHome: () => `${home}/.config/herdr2-app`,
      settings: () => ({ language: "en" }),
      readTextFile: (file: string) => readFile(file, "utf8"),
      writeTextFile: async () => {},
      exec: async (program: string, args: string[]) => {
        const p = Bun.spawnSync([program, ...args]);
        return { code: p.exitCode, stdout: p.stdout.toString(), stderr: p.stderr.toString() };
      },
    };
    const body = source.replace(/^import .*;\r?\n/gm, "").replace("export default class MachineAdd", "class MachineAdd");
    const parseConfig = new Function(...Object.keys(values), `${body}; return parseConfig;`)(...Object.values(values));
    return (await parseConfig(config)).map((h: any) => [h.alias, h.hostname]);
  } finally {
    await rm(home, { recursive: true, force: true });
  }
}

test("every file a wildcard Include matches is listed", async () => {
  expect(await hostsUnder("herdr-ssh-")).toEqual([["work", "10.0.0.1"], ["lab", null], ["direct", null]]);
});

test("a wildcard Include is listed under a home with a space", async () => {
  expect(await hostsUnder("herdr ssh ")).toEqual([["work", "10.0.0.1"], ["lab", null], ["direct", null]]);
});

test("structured form supports host, port, username, alias and normalizes ssh:// target", async () => {
  const s = setup({ code: 0, stdout: "{}" });
  await s.submitForm({ host: "139.196.19.176", port: "6000", user: "zzh0838", alias: "devbox" });
  const addCall = s.calls.find((args) => args[1] === "add");
  expect(addCall).toEqual(["machine", "add", "ssh://zzh0838@139.196.19.176:6000", "--name", "devbox", "--json"]);
  expect(s.view.isAdded("zzh0838@139.196.19.176:6000")).toBe(true);
  expect(s.view.isAdded("ssh://zzh0838@139.196.19.176:6000")).toBe(true);
  expect(s.view.typed).toBe("");
  expect(s.view.port).toBe("");
  expect(s.view.user).toBe("");
});

test("pasting `ssh -p 6000 zzh0838@139.196.19.176` parses port and user cleanly", async () => {
  const s = setup({ code: 0, stdout: "{}" });
  await s.submitForm({ host: "ssh -p 6000 zzh0838@139.196.19.176" });
  const addCall = s.calls.find((args) => args[1] === "add");
  expect(addCall).toEqual(["machine", "add", "ssh://zzh0838@139.196.19.176:6000", "--json"]);
});

test("identity key uses --via with IdentitiesOnly and port", async () => {
  const s = setup({ code: 0, stdout: "{}" });
  await s.submitForm({ host: "139.196.19.176", port: "6000", user: "zzh0838", identity: "~/.ssh/work_key" });
  const addCall = s.calls.find((args) => args[1] === "add")!;
  expect(addCall[0]).toBe("machine");
  expect(addCall[1]).toBe("add");
  expect(addCall[2]).toBe("--via");
  expect(addCall[3]).toContain("-i /home/test/.ssh/work_key");
  expect(addCall[3]).toContain("-p 6000");
  expect(addCall[3]).toContain("zzh0838@139.196.19.176");
  expect(addCall).toContain("--name");
  expect(addCall).toContain("139.196.19.176");
});

test("password mode writes temp file with --password-file --consume and uses long install timeout", async () => {
  const s = setup(
    { code: 1, stdout: JSON.stringify({ error: { kind: "h2_missing", message: "missing h2" } }) },
    { code: 0, stdout: "{}" },
  );
  await s.submitForm({
    host: "139.196.19.176",
    port: "6000",
    user: "zzh0838",
    authMode: "password",
    password: "my-secret-password",
  });
  const addCalls = s.rawCalls.filter((c) => c.args[1] === "add");
  expect(addCalls.length).toBe(2);
  // First call passes --password-file <path> --consume and never puts password in argv.
  expect(addCalls[0].args.join(" ")).not.toContain("my-secret-password");
  const pwIdx = addCalls[0].args.indexOf("--password-file");
  expect(pwIdx).toBeGreaterThan(0);
  const pwPath = addCalls[0].args[pwIdx + 1];
  expect(s.writtenFiles[pwPath]).toBe("my-secret-password");
  expect(addCalls[0].args).toContain("--consume");
  // Second call (--install) does not resend password and passes extended timeout.
  expect(addCalls[1].args).toContain("--install");
  expect(addCalls[1].args).not.toContain("--password-file");
  expect(addCalls[1].opts?.timeout).toBe(300_000);
  expect(s.view.password).toBe("");
});

test("password auth failure surfaces the direct auth error instead of terminal fallback", async () => {
  const s = setup({
    code: 1,
    stdout: JSON.stringify({ error: { kind: "auth_failed", message: "SSH authentication to ssh://zzh0838@139.196.19.176:6000 failed: Permission denied" } }),
  });
  await s.submitForm({
    host: "139.196.19.176",
    port: "6000",
    user: "zzh0838",
    authMode: "password",
    password: "wrong",
  });
  expect(s.view.state["ssh://zzh0838@139.196.19.176:6000"]).toContain("Permission denied");
  expect(s.view.pending.size).toBe(0);
});
