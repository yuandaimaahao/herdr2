// Multi-device resolution, filtering, and UI controls for the Tasks (cron) panel.
// Pure JS with zero host-module imports so both GPUI runtime and Bun tests can
// import directly; UI element builders are passed in by callers.

export const ALL_DEVICES_KEY = "__all__";
export const LOCAL_DEVICE_KEY = "__local__";

export function normalizeMachineName(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.toLowerCase() === "local") return null;
  return trimmed;
}

export function jobMachineOf(jobOrRun) {
  return normalizeMachineName(jobOrRun?.machine);
}

export function deviceKeyOf(machine) {
  return normalizeMachineName(machine) ?? LOCAL_DEVICE_KEY;
}

export function deviceFromKey(key) {
  if (!key || key === LOCAL_DEVICE_KEY || key === ALL_DEVICES_KEY) return null;
  return normalizeMachineName(key);
}

export function deviceLabel(machine, isZh = false) {
  return normalizeMachineName(machine) ?? (isZh ? "本机" : "Local");
}

export function deviceSlug(machine) {
  const m = normalizeMachineName(machine);
  if (!m) return "local";
  return m.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 32) || "remote";
}

export function jobIdentityKey(job) {
  const id = typeof job?.id === "string" ? job.id.trim() : "";
  return `${deviceKeyOf(job?.machine)}::${id}`;
}

export function formatCopyTaskCode(job) {
  const seq = Number(job?.seq ?? 0);
  if (!Number.isInteger(seq) || seq <= 0) return "";
  const m = jobMachineOf(job);
  return m ? `${m}/#${seq}` : `#${seq}`;
}

export function collectCronDevices({
  machinesList = [],
  spacesList = [],
  jobs = [],
  machineStatuses = [],
  isZh = false,
} = {}) {
  const map = new Map();
  const ensure = (rawMachine) => {
    const m = normalizeMachineName(rawMachine);
    const key = deviceKeyOf(m);
    let entry = map.get(key);
    if (!entry) {
      entry = {
        key,
        machine: m,
        label: deviceLabel(m, isZh),
        slug: deviceSlug(m),
        isLocal: m === null,
        online: true,
        loading: false,
        schedulerRunning: true,
        jobCount: 0,
        runningCount: 0,
        error: null,
      };
      map.set(key, entry);
    }
    return entry;
  };

  // Local device is always present first.
  ensure(null);

  for (const item of Array.isArray(machinesList) ? machinesList : []) {
    const entry = ensure(item?.name);
    if (item?.layout === "unavailable") {
      entry.online = false;
      entry.loading = false;
    } else if (item?.layout === "loading") {
      entry.loading = true;
    } else if (item?.layout === "ready") {
      entry.online = true;
      entry.loading = false;
    }
  }

  for (const s of Array.isArray(spacesList) ? spacesList : []) {
    if (s?.machine) ensure(s.machine);
  }

  for (const st of Array.isArray(machineStatuses) ? machineStatuses : []) {
    const entry = ensure(st?.name);
    if (typeof st?.online === "boolean") {
      entry.online = st.online;
      entry.loading = false;
    }
    if (typeof st?.scheduler_running === "boolean") {
      entry.schedulerRunning = st.scheduler_running;
    }
    if (typeof st?.error === "string" && st.error.trim()) {
      entry.error = st.error.trim();
    }
  }

  for (const job of Array.isArray(jobs) ? jobs : []) {
    const entry = ensure(job?.machine);
    entry.jobCount += 1;
    if (job?.running) entry.runningCount += 1;
  }

  const all = [...map.values()];
  all.sort((a, b) => {
    if (a.isLocal && !b.isLocal) return -1;
    if (!a.isLocal && b.isLocal) return 1;
    return a.label.localeCompare(b.label);
  });
  return all;
}

export function filterJobsByDevice(jobs, deviceFilter) {
  const list = Array.isArray(jobs) ? jobs : [];
  if (!deviceFilter || deviceFilter === ALL_DEVICES_KEY) return list;
  return list.filter((j) => deviceKeyOf(j?.machine) === deviceFilter);
}

export function defaultFolderForDevice(machine, spacesList, focusedInfo = null) {
  const target = normalizeMachineName(machine);
  const list = Array.isArray(spacesList) ? spacesList : [];
  const matches = list.filter((s) => normalizeMachineName(s?.machine) === target);
  if (matches.length === 0) return "";
  const focMatch = focusedInfo?.space ? matches.find((s) => s?.id === focusedInfo.space) : null;
  const picked = focMatch ?? matches.find((s) => s?.active) ?? matches.find((s) => typeof s?.folder === "string" && s.folder.trim()) ?? matches[0];
  return typeof picked?.folder === "string" ? picked.folder.trim() : "";
}

export function renderDeviceBadge(ui, opts) {
  const { div, svg, h_flex } = ui;
  const { machine, isZh = false, theme: t = {}, withAlpha, compact = false } = opts;
  const m = normalizeMachineName(machine);
  const label = deviceLabel(m, isZh);
  const icon = m ? "mods/workspace-chrome/server.svg" : "mods/workspace-chrome/monitor.svg";
  const tone = m ? (t.accent ?? "#5b8def") : (t.dim ?? t.muted);
  return h_flex()
    .flex_none()
    .px(compact ? 4 : 5)
    .py(compact ? 0.5 : 1)
    .gap(3)
    .items_center()
    .rounded(4)
    .bg(m ? (withAlpha?.(tone, "14") ?? t.raised) : (t.raised ?? t.background))
    .border_1()
    .border_color(m ? (withAlpha?.(tone, "40") ?? t.border) : t.border)
    .text_size(compact ? 9.5 : 10)
    .text_color(m ? tone : (t.muted ?? t.dim))
    .child(svg(icon).size(compact ? 9 : 10).flex_none().text_color(tone))
    .child(div().max_w(110).truncate().child(label));
}

export function renderDeviceFilterBar(ui, opts) {
  const { div, svg, h_flex } = ui;
  const { devices, activeKey, totalCount, theme: t = {}, accent = "#5b8def", isZh = false, tr, withAlpha, onSelect } = opts;
  const T = typeof tr === "function" ? tr : (en, zh) => (isZh ? zh : en);
  const pill = (id, active, optsPill, children) =>
    h_flex()
      .id(id)
      .flex_none()
      .h(22)
      .px(7)
      .gap(4)
      .items_center()
      .rounded(5)
      .border_1()
      .border_color(active ? accent : t.border)
      .bg(active ? (withAlpha?.(accent, "1c") ?? t.selection ?? t.hover) : t.background)
      .text_size(10.5)
      .font_medium()
      .text_color(active ? t.foreground : t.muted)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover).text_color(t.foreground))
      .when(Boolean(optsPill?.tooltip), (el) => el.tooltip(optsPill.tooltip))
      .on_click((_e, cx) => onSelect?.(optsPill.key, cx))
      .children(children);

  return h_flex()
    .id("cron-device-filter-bar")
    .flex_none()
    .w_full()
    .px(10)
    .py(5)
    .gap(5)
    .flex_wrap()
    .items_center()
    .bg(t.raised ?? t.background)
    .border_b(1)
    .border_color(t.border)
    .child(
      pill(
        "cron-dev-filter-all",
        !activeKey || activeKey === ALL_DEVICES_KEY,
        { key: ALL_DEVICES_KEY, tooltip: T("Show tasks from all connected devices", "显示全部已连接设备的任务") },
        [
          div().child(T("All", "全部")),
          div().text_size(10).text_color(t.dim ?? t.muted).child(String(totalCount ?? 0)),
        ],
      ),
    )
    .children(
      (Array.isArray(devices) ? devices : []).map((dev) => {
        const icon = dev.isLocal ? "mods/workspace-chrome/monitor.svg" : "mods/workspace-chrome/server.svg";
        const dotColor = dev.loading
          ? (t.warning ?? "#e5a93c")
          : dev.online
            ? (t.success ?? "#4ec95f")
            : (t.danger ?? "#e5534b");
        const tip = dev.online
          ? T(`${dev.label} · ${dev.jobCount} task(s)`, `${dev.label} · ${dev.jobCount} 个任务`)
          : T(
              `${dev.label} is offline${dev.error ? `: ${dev.error}` : ""}`,
              `${dev.label} 当前离线${dev.error ? `：${dev.error}` : ""}`,
            );
        return pill(
          `cron-dev-filter-${dev.slug}`,
          activeKey === dev.key,
          { key: dev.key, tooltip: tip },
          [
            div().size(6).rounded_full().flex_none().bg(dotColor),
            svg(icon).size(10).flex_none().text_color(activeKey === dev.key ? accent : (t.dim ?? t.muted)),
            div().max_w(120).truncate().child(dev.label),
            div()
              .text_size(10)
              .text_color(dev.online ? (t.dim ?? t.muted) : (t.danger ?? "#e5534b"))
              .child(dev.online ? String(dev.jobCount) : T("offline", "离线")),
          ],
        );
      }),
    );
}

export function renderFormDevicePicker(ui, opts) {
  const { div, svg, h_flex, v_flex } = ui;
  const {
    devices,
    selectedMachine,
    initialMachine,
    editing = false,
    theme: t = {},
    accent = "#5b8def",
    isZh = false,
    tr,
    withAlpha,
    onSelect,
  } = opts;
  const T = typeof tr === "function" ? tr : (en, zh) => (isZh ? zh : en);
  const selectedKey = deviceKeyOf(selectedMachine);
  const initialKey = deviceKeyOf(initialMachine);
  const isMigrating = Boolean(editing && selectedKey !== initialKey);
  const selectedDev = (Array.isArray(devices) ? devices : []).find((d) => d.key === selectedKey) ?? null;

  return v_flex()
    .id("cron-form-device-section")
    .gap(4)
    .child(
      h_flex()
        .gap(6)
        .items_center()
        .flex_wrap()
        .child(div().text_size(11).font_medium().text_color(t.muted).child(T("Run on Device:", "运行设备:")))
        .children(
          (Array.isArray(devices) ? devices : []).map((dev) => {
            const active = dev.key === selectedKey;
            const icon = dev.isLocal ? "mods/workspace-chrome/monitor.svg" : "mods/workspace-chrome/server.svg";
            const dotColor = dev.loading
              ? (t.warning ?? "#e5a93c")
              : dev.online
                ? (t.success ?? "#4ec95f")
                : (t.danger ?? "#e5534b");
            return h_flex()
              .id(`cron-form-dev-${dev.slug}`)
              .px(7)
              .py(3)
              .gap(4)
              .items_center()
              .rounded(5)
              .border_1()
              .border_color(active ? accent : t.border)
              .bg(active ? (withAlpha?.(accent, "20") ?? t.selection ?? t.hover) : t.background)
              .text_size(11)
              .text_color(active ? t.foreground : t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .tooltip(
                dev.online
                  ? T(`Run and schedule this task on ${dev.label}`, `在 ${dev.label} 上托管并调度此任务`)
                  : T(`${dev.label} is currently offline`, `${dev.label} 当前离线`),
              )
              .on_click((_e, cx) => onSelect?.(dev.machine, cx))
              .child(div().size(6).rounded_full().flex_none().bg(dotColor))
              .child(svg(icon).size(10.5).flex_none().text_color(active ? accent : (t.dim ?? t.muted)))
              .child(div().child(dev.label))
              .when(!dev.online, (el) =>
                el.child(div().text_size(9.5).text_color(t.danger ?? "#e5534b").child(T("(offline)", "(离线)"))),
              );
          }),
        ),
    )
    .when(isMigrating, (el) =>
      el.child(
        div()
          .id("cron-form-migrate-notice")
          .px(8)
          .py(4)
          .rounded(5)
          .bg(withAlpha?.(t.warning ?? "#e5a93c", "16") ?? t.background)
          .border_1()
          .border_color(withAlpha?.(t.warning ?? "#e5a93c", "55") ?? t.border)
          .text_size(10.5)
          .text_color(t.warning ?? "#e5a93c")
          .whitespace_normal()
          .child(
            T(
              `Saving will migrate this task from ${deviceLabel(initialMachine, false)} to ${deviceLabel(selectedMachine, false)} (create on target device and remove from source).`,
              `保存时将把此任务从「${deviceLabel(initialMachine, true)}」迁移至「${deviceLabel(selectedMachine, true)}」（在目标设备重建并从原设备移除）。`,
            ),
          ),
      ),
    )
    .when(Boolean(selectedDev && !selectedDev.online), (el) =>
      el.child(
        div()
          .id("cron-form-offline-notice")
          .px(8)
          .py(4)
          .rounded(5)
          .bg(withAlpha?.(t.danger ?? "#e5534b", "14") ?? t.background)
          .border_1()
          .border_color(withAlpha?.(t.danger ?? "#e5534b", "55") ?? t.border)
          .text_size(10.5)
          .text_color(t.danger ?? "#e5534b")
          .whitespace_normal()
          .child(
            T(
              `${selectedDev.label} is currently offline — saving requires the device to be connected.`,
              `${selectedDev.label} 当前离线，保存任务前请先确保该设备已连接。`,
            ),
          ),
      ),
    );
}

export function buildCronCreateArgs({
  schedule,
  prompt = "",
  kind = "acp",
  agent = "",
  name = "",
  cwd = "",
  model = "",
  effort = "",
  sessionMode = "ephemeral",
  continuity = false,
  paused = false,
  pausedReason = "",
}) {
  const args = ["create", schedule];
  if (prompt) args.push(prompt);
  args.push("--kind", kind, "--agent", agent);
  if (name) args.push("--name", name);
  if (cwd) args.push("--cwd", cwd);
  if (model) args.push("--model", model);
  if (effort) args.push("--effort", effort);
  if (sessionMode === "keep") args.push("--keep-session");
  if (sessionMode === "reuse") args.push("--reuse-session");
  if (continuity) args.push("--continuity");
  if (paused) {
    args.push("--paused");
    if (pausedReason) args.push("--paused-reason", pausedReason);
  }
  return args;
}

export function buildCronEditArgs({
  jobId,
  schedule = "",
  scheduleChanged = false,
  prompt = "",
  kind = "acp",
  agent = "",
  name = "",
  cwd = "",
  model = "",
  effort = "",
  sessionMode = "ephemeral",
  continuity = false,
}) {
  const args = [
    "edit",
    jobId,
    "--prompt", prompt,
    "--kind", kind,
    "--agent", agent,
    "--model", model,
    "--effort", effort,
    "--keep-session", String(sessionMode === "keep"),
    "--reuse-session", String(sessionMode === "reuse"),
    "--continuity", String(Boolean(continuity)),
  ];
  if (scheduleChanged && schedule) args.push("--schedule", schedule);
  if (name) args.push("--name", name);
  if (cwd) args.push("--cwd", cwd);
  return args;
}

