// Pure view-model helpers for the Tasks (任务) panel:
// agent model/effort catalog resolution, local natural-language schedule preview,
// and prompt-optimization context formatting.

export const AGENT_CATALOG_KEY = "handoff.agentCatalog";
export const CRON_DRAFT_KEY = "cron.draft";

export const CRON_AGENT_PRESETS = ["claude", "codex", "agy", "cursor", "grok", "zcode", "trae", "qodercn", "codebuddy", "hermes", "opencode", "kimi", "qwen"];

export const AGENT_KEY_ALIAS = {
  "dsh-tui": "dsh",
  "cursor-agent": "cursor",
  "grok-build": "grok",
  "kimi-code": "kimi",
  "qwen-code": "qwen",
  "zcode-cli": "zcode",
  traecli: "trae",
  traex: "trae",
  "trae-cli": "trae",
  "qoder-cn": "qodercn",
  qoderclicn: "qodercn",
  "qoder-cli-cn": "qodercn",
  "codebuddy-code": "codebuddy",
  cbc: "codebuddy",
  "codebuddy-cli": "codebuddy",
};

export const EFFORT_ORDER = [
  "off",
  "disabled",
  "minimal",
  "low",
  "medium",
  "enabled",
  "on",
  "high",
  "xhigh",
  "max",
  "ultra",
];

export function effortLabels(isZh) {
  return {
    "": isZh ? "默认" : "Default",
    off: isZh ? "关闭" : "Off",
    disabled: isZh ? "关闭" : "Off",
    minimal: isZh ? "极低" : "Min",
    low: isZh ? "低" : "Low",
    medium: isZh ? "中" : "Med",
    enabled: isZh ? "开启" : "On",
    on: isZh ? "开启" : "On",
    high: isZh ? "高" : "High",
    xhigh: isZh ? "超高" : "XHigh",
    max: isZh ? "最高" : "Max",
    ultra: isZh ? "极限" : "Ultra",
  };
}

export const CURATED_AGENT_CATALOG = {
  claude: {
    rawModels: ["opus", "sonnet", "haiku", "opusplan", "claude-opus-4-7", "claude-sonnet-4-6", "claude-haiku-4-5"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh", "max"],
    defaultEffort: "",
    modelEfforts: {},
  },
  codex: {
    rawModels: ["gpt-5.4", "gpt-5.3-codex", "gpt-5.2-codex", "o3"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "",
    modelEfforts: {},
  },
  cursor: {
    rawModels: ["auto", "claude-4.6-sonnet-thinking", "gpt-5.4", "gemini-2.5-pro"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "",
    modelEfforts: {},
  },
  grok: {
    rawModels: ["grok-4.6", "grok-4.7"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "",
    modelEfforts: {},
  },
  kimi: {
    rawModels: ["kimi-k2.5", "kimi-for-coding"],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  qwen: {
    rawModels: ["qwen3-coder-plus", "qwen-max"],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  dsh: {
    rawModels: ["deepseek-chat", "deepseek-reasoner"],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  glm: {
    rawModels: ["GLM-5.4", "GLM-5.3", "GLM-5.3-Flash", "GLM-5.2", "GLM-5-Turbo"],
    defaultModel: "GLM-5.3",
    efforts: ["low", "high", "max"],
    defaultEffort: "max",
    modelEfforts: {
      "GLM-5.4": ["low", "high", "max"],
      "GLM-5.3": ["low", "high", "max"],
      "GLM-5.3-Flash": ["low", "high", "max"],
      "GLM-5.2": ["disabled", "high", "max"],
      "GLM-5-Turbo": ["disabled", "enabled"],
    },
  },
  zcode: {
    rawModels: ["GLM-5.4", "GLM-5.3", "GLM-5.3-Flash", "GLM-5.2", "GLM-5-Turbo"],
    defaultModel: "GLM-5.3",
    efforts: ["low", "high", "max"],
    defaultEffort: "max",
    modelEfforts: {
      "GLM-5.4": ["low", "high", "max"],
      "GLM-5.3": ["low", "high", "max"],
      "GLM-5.3-Flash": ["low", "high", "max"],
      "GLM-5.2": ["disabled", "high", "max"],
      "GLM-5-Turbo": ["disabled", "enabled"],
    },
  },
  opencode: {
    rawModels: [],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  hermes: {
    rawModels: [],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  copilot: {
    rawModels: [],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
};

const KNOWN_AGENT_PRESETS = new Set([
  ...CRON_AGENT_PRESETS,
  ...Object.keys(AGENT_KEY_ALIAS),
  "claude-code",
  "antigravity",
  "antigravity-cli",
  "hermes-agent",
  "kimicodecli",
  "copilot",
  "github-copilot",
  "amp",
  "kiro",
  "kiro-cli",
  "crush",
  "qoder",
  "qodercli",
  "qodercn",
  "qoder-cn",
  "qoderclicn",
  "qoder-cli-cn",
  "dsh",
  "pi",
  "omp",
  "oh-my-pi",
  "goose",
  "glm",
]);

const MACHINE_PREFIX_RE = /^[A-Za-z0-9][A-Za-z0-9_.-]*$/;

/**
 * Strip an accidental `<machine>/` prefix from an agent preset string (e.g.
 * `"ubuntu-wsl/claude"` -> `"claude"`), while preserving filesystem paths
 * (`/usr/local/bin/claude`, `./claude`, `~/bin/claude`, multi-segment paths)
 * and multi-word custom commands.
 */
export function stripMachineAgentPreset(raw, machine = null) {
  const trimmed = String(raw ?? "").trim();
  if (!trimmed || /^[/.~]/.test(trimmed) || trimmed.includes("\\") || /\s/.test(trimmed)) {
    return trimmed;
  }
  const slash = trimmed.indexOf("/");
  if (slash <= 0 || trimmed.indexOf("/", slash + 1) !== -1) {
    return trimmed;
  }
  const prefix = trimmed.slice(0, slash);
  const tail = trimmed.slice(slash + 1);
  if (!tail || !MACHINE_PREFIX_RE.test(prefix)) {
    return trimmed;
  }
  const cleanMachine = typeof machine === "string" ? machine.trim() : "";
  if ((cleanMachine && prefix === cleanMachine) || KNOWN_AGENT_PRESETS.has(tail.toLowerCase())) {
    return tail;
  }
  return trimmed;
}

export function normalizeAgentKey(raw) {
  const first = String(raw ?? "").trim().split(/\s+/)[0] ?? "";
  const base = first.replace(/^.*[\\/]/, "").replace(/\.(exe|cmd|bat|ps1|sh)$/i, "").toLowerCase();
  return AGENT_KEY_ALIAS[base] ?? base;
}

export function normalizeAgentCatalog(rawAgents) {
  const map = {};
  for (const a of Array.isArray(rawAgents) ? rawAgents : []) {
    const id = normalizeAgentKey(a?.id);
    if (!id) continue;
    const rawModels = Array.isArray(a.models) ? a.models.map((m) => String(m).trim()).filter(Boolean) : [];
    const modelEfforts = a.modelEfforts && typeof a.modelEfforts === "object" ? a.modelEfforts : {};
    const efforts = (Array.isArray(a.efforts) ? a.efforts : [])
      .map((e) => String(e).trim().toLowerCase())
      .filter((e) => e && e !== "default");
    map[id] = {
      rawModels,
      defaultModel: typeof a.defaultModel === "string" ? a.defaultModel.trim() : "",
      efforts,
      defaultEffort: typeof a.defaultEffort === "string" ? a.defaultEffort.trim().toLowerCase() : "",
      modelEfforts,
    };
  }
  return map;
}

export function catalogForPreset(agentCatalog, presetKey, selectedModel = "") {
  const key = normalizeAgentKey(presetKey);
  const live = agentCatalog && typeof agentCatalog === "object" ? agentCatalog[key] : null;
  const fallback = CURATED_AGENT_CATALOG[key] ?? null;
  const rawModels = Array.isArray(live?.rawModels) && live.rawModels.length > 0
    ? live.rawModels
    : (fallback?.rawModels ?? []);
  const modelEfforts = {
    ...(fallback?.modelEfforts ?? {}),
    ...(live?.modelEfforts && typeof live.modelEfforts === "object" ? live.modelEfforts : {}),
  };

  const models = [];
  const seen = new Set();
  for (const raw of rawModels) {
    if (!raw || raw.toLowerCase() === "default") continue;
    if (!seen.has(raw)) {
      seen.add(raw);
      models.push(raw);
    }
  }

  const rawDefault = String(live?.defaultModel || fallback?.defaultModel || "").trim();
  const defaultModel = rawDefault && rawDefault.toLowerCase() !== "default" ? rawDefault : "";

  const cleanSelected = String(selectedModel ?? "").trim() || defaultModel;
  const lookupModelEfforts = (name) => {
    if (!name) return null;
    if (Array.isArray(modelEfforts[name])) return modelEfforts[name];
    const bare = name.includes("/") ? name.slice(name.lastIndexOf("/") + 1) : name;
    if (Array.isArray(modelEfforts[bare])) return modelEfforts[bare];
    const lowerBare = bare.toLowerCase();
    for (const [k, v] of Object.entries(modelEfforts)) {
      if (k.toLowerCase() === lowerBare && Array.isArray(v)) return v;
    }
    return null;
  };
  const matchedPerModel = lookupModelEfforts(cleanSelected);
  const perModelEffs = matchedPerModel
    ? matchedPerModel.map((e) => String(e).toLowerCase()).filter((e) => e && e !== "default")
    : [];
  const baseEffs = Array.isArray(live?.efforts) && live.efforts.length > 0
    ? live.efforts
    : (fallback?.efforts ?? ["low", "medium", "high"]);
  const rawEffs = perModelEffs.length > 0 ? perModelEffs : baseEffs;
  const efforts = [...new Set(rawEffs)].sort((a, b) => {
    const ia = EFFORT_ORDER.indexOf(a);
    const ib = EFFORT_ORDER.indexOf(b);
    return (ia === -1 ? 99 : ia) - (ib === -1 ? 99 : ib);
  });

  return {
    key,
    models,
    defaultModel,
    efforts,
    defaultEffort: live?.defaultEffort || fallback?.defaultEffort || "",
    modelEfforts,
  };
}

export const SCHEDULE_PRESETS = [
  { label: "Manual", zh: "手动执行", valueEn: "manual", valueZh: "手动执行" },
  { label: "Every 5m", zh: "每5分钟", valueEn: "every 5m", valueZh: "每5分钟" },
  { label: "Hourly", zh: "每小时", valueEn: "every 1h", valueZh: "每小时" },
  { label: "Daily 09:00", zh: "每天 09:00", valueEn: "every day at 09:00", valueZh: "每天早上9点" },
  { label: "Workdays 9am", zh: "工作日 9点", valueEn: "weekdays at 9am", valueZh: "每个工作日早上9点" },
  { label: "Mon 9am", zh: "每周一 9点", valueEn: "every monday 9am", valueZh: "每周一早上9点" },
  { label: "In 10m", zh: "10分钟后", valueEn: "in 10m", valueZh: "10分钟后" },
  { label: "Tomorrow 9am", zh: "明天 9点", valueEn: "tomorrow at 9am", valueZh: "明天早上9点" },
];

const MANUAL_EN_SET = new Set([
  "manual",
  "manually",
  "manual only",
  "manual-only",
  "manual_only",
  "on-demand",
  "on demand",
  "ondemand",
  "none",
]);

const MANUAL_ZH_SET = new Set([
  "手动",
  "手动执行",
  "仅手动",
  "仅手动执行",
  "手动触发",
  "仅手动触发",
  "按需",
  "按需执行",
  "不定时",
  "无定时",
]);

export function isManualScheduleInput(raw) {
  const s = String(raw ?? "").trim();
  if (!s) return false;
  const compactEn = s.toLowerCase().replace(/\s+/g, " ");
  if (MANUAL_EN_SET.has(compactEn)) return true;
  const compactZh = s.replace(/\s+/g, "");
  return MANUAL_ZH_SET.has(compactZh);
}

export function formatTaskCode(job) {
  const seq = Number(job?.seq ?? 0);
  if (Number.isInteger(seq) && seq > 0) return `#${seq}`;
  return "";
}

const FIVE_FIELD_CRON_RE = /^([*\dA-Za-z/, -]+)\s+([*\d/, -]+)\s+([*\d/, -]+)\s+([*\dA-Za-z/, -]+)\s+([*\dA-Za-z/, -]+)$/;
const ISO_TS_RE = /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?$/i;
const EN_MACRO_RE = /^@(hourly|daily|midnight|weekly|monthly|yearly|annually)$|^(hourly|daily|weekly|monthly|yearly|annually)$/i;
const EN_INTERVAL_RE = /^(?:every\s+)?(?:\d+\s*(?:s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days)|half\s+(?:an\s+)?hour|hour|day)$/i;
const EN_IN_DELAY_RE = /^(?:once\s+)?in\s+(?:\d+\s*(?:s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days)|half\s+(?:an\s+)?hour|an?\s+hour)$/i;
const EN_ONCE_AT_RE = /^once\s+at\s+\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}/i;
const EN_REL_DAY_RE = /^(?:today|tonight|tomorrow)\s+(?:at\s+)?(?:\d{1,2}(?::\d{2})?\s*(?:am|pm)?|noon|midday|midnight)$/i;
const EN_NATURAL_RE = /^(?:every\s+)?(?:day|daily|everyday|morning|afternoon|evening|night|weekday|weekdays|workday|workdays|weekend|weekends|month|monthly|(?:mon|monday|tue|tues|tuesday|wed|weds|wednesday|thu|thur|thurs|thursday|fri|friday|sat|saturday|sun|sunday)(?:\s*(?:[-,]|to|through|and)\s*(?:mon|monday|tue|tues|tuesday|wed|weds|wednesday|thu|thur|thurs|thursday|fri|friday|sat|saturday|sun|sunday))*)\b.*(?:\d{1,2}(?::\d{2})?\s*(?:am|pm)?|noon|midday|midnight)/i;

const ZH_INTERVAL_RE = /^每隔?\s*(?:[\d一二两三四五六七八九十]+|半个?)?\s*(?:秒钟?|分钟?|个?小时|时|天|日)$/;
const ZH_AFTER_RE = /^(?:[\d一二两三四五六七八九十]+|半个?)\s*(?:秒钟?|分钟?|个?小时|时|天|日)\s*(?:之后|以后|后)$/;
const ZH_REL_DAY_RE = /^(?:今天|今日|今晚|明天|明日|明早|明晚|后天)\s*(?:凌晨|清晨|早晨|早上|上午|中午|午后|下午|傍晚|晚上|夜间|夜里)?\s*(?:[\d一二两三四五六七八九十]+(?:[:：]\d{2}|[点时](?:半|一刻|三刻|整|[\d一二两三四五六七八九十]+分?)?)|午夜|正午)/;
const ZH_RECURRING_RE = /^(?:每(?:个?工作日|个?周末|天|日|早|晚|个?月\s*[\d一二三四五六七八九十]+[号日]|(?:周|星期|礼拜)[一二三四五六日天1-7])|(?:工作日|周末|周六日|(?:周|星期|礼拜)[一二三四五六日天1-7])).*(?:[\d一二两三四五六七八九十]+(?:[:：]\d{2}|[点时])|午夜|正午|每(?:隔)?[\d一二两三四五六七八九十半])/;

/**
 * Lightweight zero-latency schedule classifier for live UI feedback as the user types.
 * Returns `{ status: "empty" | "recognized" | "needs_ai", label: string }`.
 */
export function previewScheduleInput(raw, isZh) {
  const s = String(raw ?? "").trim();
  if (!s) {
    return { status: "empty", label: "" };
  }
  if (isManualScheduleInput(s)) {
    return {
      status: "recognized",
      kind: "manual",
      label: isZh ? "手动执行（不设定执行时间，仅手动触发）" : "Manual only (no automatic schedule)",
    };
  }
  const parts = s.split(/\s+/);
  if (parts.length === 5 && FIVE_FIELD_CRON_RE.test(s) && parts.every((p) => /^[*\dA-Za-z/,-]+$/.test(p))) {
    return {
      status: "recognized",
      kind: "cron",
      label: isZh ? `标准 Cron 表达式：${s}` : `5-field Cron: ${s}`,
    };
  }
  if (EN_MACRO_RE.test(s)) {
    return {
      status: "recognized",
      kind: "cron",
      label: isZh ? `内置周期别名：${s}` : `Cron alias: ${s}`,
    };
  }
  if (ISO_TS_RE.test(s) || EN_ONCE_AT_RE.test(s)) {
    return {
      status: "recognized",
      kind: "once",
      label: isZh ? "一次性定时（指定时间）" : "One-shot timestamp",
    };
  }
  if (EN_INTERVAL_RE.test(s) || ZH_INTERVAL_RE.test(s)) {
    return {
      status: "recognized",
      kind: "interval",
      label: isZh ? "周期间隔调度（可直接保存）" : "Recurring interval (ready)",
    };
  }
  if (EN_IN_DELAY_RE.test(s) || ZH_AFTER_RE.test(s) || EN_REL_DAY_RE.test(s) || ZH_REL_DAY_RE.test(s)) {
    return {
      status: "recognized",
      kind: "once",
      label: isZh ? "一次性自然语言定时（可直接保存）" : "One-shot natural language (ready)",
    };
  }
  if (EN_NATURAL_RE.test(s) || ZH_RECURRING_RE.test(s)) {
    return {
      status: "recognized",
      kind: "cron",
      label: isZh ? "自然语言周期调度（可直接保存）" : "Natural language schedule (ready)",
    };
  }
  return {
    status: "needs_ai",
    kind: null,
    label: isZh
      ? "自由自然语言描述：点击「AI 优化」预览解析结果，或提交时自动解析"
      : "Free-form description: click \"AI Optimize\" to preview, or submit to parse with AI",
  };
}

export function buildCronPromptContext({ kind, agent, model, effort, schedule, cwd, name }) {
  const parts = ["scheduled_task(cron)", "unattended"];
  if (kind) parts.push(`kind=${kind}`);
  if (agent) parts.push(`agent=${agent}`);
  if (model) parts.push(`model=${model}`);
  if (effort) parts.push(`effort=${effort}`);
  if (schedule) parts.push(`schedule=${schedule}`);
  if (name) parts.push(`name=${name}`);
  if (cwd) parts.push(`cwd=${cwd}`);
  return parts.join(" · ");
}

export function formatTrashAge(trashedAtMs, nowMs = Date.now(), isZh = false) {
  if (typeof trashedAtMs !== "number" || !Number.isFinite(trashedAtMs)) return "";
  const diffSec = Math.max(0, Math.floor((nowMs - trashedAtMs) / 1000));
  if (diffSec < 60) return isZh ? "刚刚" : "just now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return isZh ? `${mins} 分钟前` : `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return isZh ? `${hrs} 小时前` : `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  return isZh ? `${days} 天前` : `${days}d ago`;
}

function pad2(n) {
  return String(n).padStart(2, "0");
}

/**
 * Resolve an epoch millisecond value from either an explicit `epochMs` number or an ISO-8601 string.
 */
export function resolveEpochMs(iso, epochMs) {
  if (typeof epochMs === "number" && Number.isFinite(epochMs) && epochMs > 0) {
    return epochMs;
  }
  if (typeof iso === "string" && iso.trim()) {
    const parsed = Date.parse(iso.trim());
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

/**
 * Format an instant in local wall-clock time (`YYYY-MM-DD HH:mm` or `YYYY-MM-DD HH:mm:ss` when seconds != 0 or `alwaysSeconds`).
 * Properly converts UTC / foreign timezone offsets into the user's local timezone and preserves seconds.
 */
export function formatDateTime(iso, epochMs = null, opts = {}) {
  const ms = resolveEpochMs(iso, epochMs);
  if (ms != null) {
    const d = new Date(ms);
    if (!Number.isNaN(d.getTime())) {
      const y = d.getFullYear();
      const mo = pad2(d.getMonth() + 1);
      const day = pad2(d.getDate());
      const hh = pad2(d.getHours());
      const mm = pad2(d.getMinutes());
      const ss = d.getSeconds();
      const datePart = `${y}-${mo}-${day}`;
      if (opts.alwaysSeconds || ss !== 0) {
        return `${datePart} ${hh}:${mm}:${pad2(ss)}`;
      }
      return `${datePart} ${hh}:${mm}`;
    }
  }
  if (typeof iso === "string" && iso.trim()) {
    const clean = iso.trim().replace("T", " ");
    if (clean.length >= 19 && (opts.alwaysSeconds || clean.slice(17, 19) !== "00")) {
      return clean.slice(0, 19);
    }
    return clean.slice(0, 16);
  }
  return "-";
}

/**
 * Format a relative countdown from `nowMs` to `targetMs` (e.g. `5分钟后`, `2小时15分后`, `in 5m`).
 */
export function formatRelativeCountdown(targetMs, nowMs = Date.now(), isZh = false) {
  if (typeof targetMs !== "number" || !Number.isFinite(targetMs)) return "";
  const diffMs = targetMs - nowMs;
  if (diffMs <= 0) {
    const lateSec = Math.floor(Math.abs(diffMs) / 1000);
    if (lateSec <= 60) return isZh ? "即将执行" : "due now";
    return isZh ? "已过期" : "overdue";
  }
  const totalSec = Math.ceil(diffMs / 1000);
  if (totalSec < 60) return isZh ? `${totalSec}秒后` : `in ${totalSec}s`;
  const totalMin = Math.floor(totalSec / 60);
  const remSec = totalSec % 60;
  if (totalMin < 5 && remSec > 0) {
    return isZh ? `${totalMin}分${remSec}秒后` : `in ${totalMin}m${remSec}s`;
  }
  if (totalMin < 60) {
    const roundedMin = remSec >= 30 ? totalMin + 1 : totalMin;
    if (roundedMin >= 60) return isZh ? "1小时后" : "in 1h";
    return isZh ? `${roundedMin}分钟后` : `in ${roundedMin}m`;
  }
  const totalHr = Math.floor(totalMin / 60);
  const remMin = totalMin % 60;
  if (totalHr < 24) {
    if (remMin === 0) return isZh ? `${totalHr}小时后` : `in ${totalHr}h`;
    return isZh ? `${totalHr}小时${remMin}分后` : `in ${totalHr}h ${remMin}m`;
  }
  const days = Math.floor(totalHr / 24);
  const remHr = totalHr % 24;
  if (remHr === 0) return isZh ? `${days}天后` : `in ${days}d`;
  return isZh ? `${days}天${remHr}小时后` : `in ${days}d ${remHr}h`;
}

/**
 * Format a recurring interval (`every_secs`) into an accurate localized rule string.
 */
export function formatIntervalRule(everySecs, isZh = false) {
  if (typeof everySecs !== "number" || !Number.isFinite(everySecs) || everySecs <= 0) return "";
  const secs = Math.round(everySecs);
  if (secs % 86400 === 0) {
    const d = secs / 86400;
    return isZh ? (d === 1 ? "每 1 天" : `每 ${d} 天`) : `Every ${d}d`;
  }
  if (secs % 3600 === 0) {
    const h = secs / 3600;
    return isZh ? (h === 1 ? "每小时" : `每 ${h} 小时`) : `Every ${h}h`;
  }
  if (secs % 60 === 0) {
    const m = secs / 60;
    if (m > 60 && m % 60 !== 0) {
      const h = Math.floor(m / 60);
      const rm = m % 60;
      return isZh ? `每 ${h} 小时 ${rm} 分钟` : `Every ${h}h ${rm}m`;
    }
    return isZh ? `每 ${m} 分钟` : `Every ${m}m`;
  }
  return isZh ? `每 ${secs} 秒` : `Every ${secs}s`;
}

const DOW_ZH = ["日", "一", "二", "三", "四", "五", "六"];
const DOW_EN = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

function parseDowToken(tok) {
  const s = String(tok ?? "").trim().toUpperCase();
  const map = { SUN: 0, MON: 1, TUE: 2, WED: 3, THU: 4, FRI: 5, SAT: 6 };
  if (s in map) return map[s];
  if (/^[0-7]$/.test(s)) {
    const n = Number(s);
    return n === 7 ? 0 : n;
  }
  return null;
}

function describeDowField(dow, isZh) {
  const clean = String(dow ?? "").trim();
  if (!clean || clean === "*") return isZh ? "每天" : "Daily";
  if (clean === "1-5" || clean.toUpperCase() === "MON-FRI") return isZh ? "每个工作日" : "Weekdays";
  if (clean === "0,6" || clean === "6,0" || clean === "0,6" || clean.toUpperCase() === "SAT,SUN") {
    return isZh ? "每个周末" : "Weekends";
  }
  const rangeMatch = clean.match(/^([A-Za-z0-7]+)-([A-Za-z0-7]+)$/);
  if (rangeMatch) {
    const a = parseDowToken(rangeMatch[1]);
    const b = parseDowToken(rangeMatch[2]);
    if (a != null && b != null) {
      return isZh ? `每周${DOW_ZH[a]}至周${DOW_ZH[b]}` : `${DOW_EN[a]}-${DOW_EN[b]}`;
    }
  }
  const parts = clean.split(",").map(parseDowToken);
  if (parts.length > 0 && parts.every((x) => x != null)) {
    if (isZh) {
      return `每周${parts.map((d) => DOW_ZH[d]).join("、")}`;
    }
    return parts.map((d) => DOW_EN[d]).join(", ");
  }
  return null;
}

/**
 * Produce an accurate, human-readable description directly from a 5-field cron expression.
 * Returns `null` if the expression uses uncommon syntax so the caller can fall back to the raw expr.
 */
export function describeCronExpr(expr, isZh = false) {
  const parts = String(expr ?? "").trim().split(/\s+/);
  if (parts.length !== 5) return null;
  const [minF, hrF, domF, monF, dowF] = parts;
  if (monF !== "*") return null;

  let dayPrefix = "";
  if (domF === "*" && dowF === "*") {
    dayPrefix = isZh ? "每天" : "Daily";
  } else if (domF === "*" && dowF !== "*") {
    const dowDesc = describeDowField(dowF, isZh);
    if (!dowDesc) return null;
    dayPrefix = dowDesc;
  } else if (domF !== "*" && dowF === "*") {
    if (/^\d{1,2}$/.test(domF)) {
      dayPrefix = isZh ? `每月 ${Number(domF)} 日` : `Monthly day ${Number(domF)}`;
    } else {
      return null;
    }
  } else {
    return null;
  }

  // Every N minutes across all hours: `*/N * * * *`
  const minStep = minF.match(/^\*\/(\d+)$/);
  if (minStep && hrF === "*" && domF === "*" && dowF === "*") {
    const n = Number(minStep[1]);
    return isZh ? `每 ${n} 分钟` : `Every ${n}m`;
  }
  // Every hour at fixed minute: `M * * * *`
  if (/^\d{1,2}$/.test(minF) && hrF === "*") {
    const m = Number(minF);
    if (domF === "*" && dowF === "*") {
      if (m === 0) return isZh ? "每小时整点" : "Every hour";
      return isZh ? `每小时 :${pad2(m)}` : `Hourly at :${pad2(m)}`;
    }
    return isZh ? `${dayPrefix}每小时 :${pad2(m)}` : `${dayPrefix} hourly at :${pad2(m)}`;
  }
  // Every N hours: `M */N * * *`
  const hrStep = hrF.match(/^\*\/(\d+)$/);
  if (/^\d{1,2}$/.test(minF) && hrStep) {
    const m = Number(minF);
    const n = Number(hrStep[1]);
    const atMin = m === 0 ? "" : isZh ? ` :${pad2(m)}` : ` at :${pad2(m)}`;
    if (domF === "*" && dowF === "*") {
      return isZh ? `每 ${n} 小时${atMin}` : `Every ${n}h${atMin}`;
    }
    return isZh ? `${dayPrefix} 每 ${n} 小时${atMin}` : `${dayPrefix} every ${n}h${atMin}`;
  }
  // Time window with hour step: `M H1-H2/S` or `M H1-H2`
  const hrWindow = hrF.match(/^(\d{1,2})-(\d{1,2})(?:\/(\d+))?$/);
  if (hrWindow) {
    const h1 = Number(hrWindow[1]);
    const h2 = Number(hrWindow[2]);
    const stepH = hrWindow[3] ? Number(hrWindow[3]) : 1;
    if (minStep) {
      const n = Number(minStep[1]);
      return isZh
        ? `${dayPrefix} ${pad2(h1)}:00-${pad2(h2)}:00 每 ${n} 分钟`
        : `${dayPrefix} ${pad2(h1)}:00-${pad2(h2)}:00 every ${n}m`;
    }
    if (/^\d{1,2}$/.test(minF)) {
      const m = Number(minF);
      return isZh
        ? `${dayPrefix} ${pad2(h1)}:${pad2(m)}-${pad2(h2)}:${pad2(m)} 每 ${stepH} 小时`
        : `${dayPrefix} ${pad2(h1)}:${pad2(m)}-${pad2(h2)}:${pad2(m)} every ${stepH}h`;
    }
  }
  // Fixed minute + list of hours: `M H1,H2,...`
  if (/^\d{1,2}$/.test(minF) && /^(\d{1,2})(,\d{1,2})*$/.test(hrF)) {
    const m = Number(minF);
    const hours = hrF.split(",").map((h) => `${pad2(Number(h))}:${pad2(m)}`);
    const timeStr = hours.join(isZh ? "、" : ", ");
    return `${dayPrefix} ${timeStr}`;
  }
  return null;
}

/**
 * Format a job's schedule rule accurately from its structured `job.schedule` fields
 * (`kind`, `every_secs`, `run_at_ms`/`run_at`, `expr`, `timezone`, `repeat_times`).
 * Returns `{ label: string, expr: string | null, timezone: string | null, repeat: string | null }`.
 */
export function formatScheduleRule(job, isZh = false) {
  const sched = job?.schedule;
  const tz = typeof job?.timezone === "string" && job.timezone.trim() && job.timezone.trim().toLowerCase() !== "local"
    ? job.timezone.trim()
    : null;
  const repeat =
    sched?.kind !== "once" && typeof job?.repeat_times === "number" && job.repeat_times > 0
      ? isZh
        ? `${job.repeat_completed ?? 0}/${job.repeat_times}次`
        : `${job.repeat_completed ?? 0}/${job.repeat_times} runs`
      : null;

  if (!sched) {
    return { label: "?", expr: null, timezone: tz, repeat };
  }

  if (sched.kind === "manual") {
    return {
      label: isZh ? "手动执行" : "Manual only",
      expr: null,
      timezone: null,
      repeat: null,
    };
  }

  if (sched.kind === "once") {
    const exact = formatDateTime(sched.run_at, sched.run_at_ms);
    const label = exact !== "-"
      ? (isZh ? `单次 · ${exact}` : `Once · ${exact}`)
      : (sched.display || (isZh ? "单次" : "Once"));
    return { label, expr: null, timezone: tz, repeat: null };
  }

  if (sched.kind === "interval") {
    const formatted = formatIntervalRule(sched.every_secs, isZh);
    return {
      label: formatted || sched.display || "?",
      expr: null,
      timezone: tz,
      repeat,
    };
  }

  if (sched.kind === "cron") {
    const expr = typeof sched.expr === "string" && sched.expr.trim() ? sched.expr.trim() : null;
    const described = expr ? describeCronExpr(expr, isZh) : null;
    const label = described || sched.display || expr || "?";
    return {
      label,
      expr: expr && expr !== label ? expr : null,
      timezone: tz,
      repeat,
    };
  }

  return { label: sched.display || "?", expr: sched.expr || null, timezone: tz, repeat };
}

/**
 * Format the next execution time (or terminal/paused state) for a scheduled job with
 * local-timezone accuracy, seconds precision, and a live relative countdown.
 * Returns `{ text: string, tone: "normal" | "warning" | "muted" }`.
 */
export function formatJobNextRun(job, nowMs = Date.now(), isZh = false) {
  if (!job) return { text: `${isZh ? "下次" : "Next"}: -`, tone: "muted" };

  if (job.schedule?.kind === "manual") {
    if (job.running) {
      return { text: isZh ? "状态: 本次执行中" : "Status: running now", tone: "warning" };
    }
    if (job.state === "paused") {
      return { text: isZh ? "仅手动触发 · 已暂停" : "Manual only · paused", tone: "muted" };
    }
    return { text: isZh ? "仅手动触发（不定时）" : "Manual trigger only", tone: "muted" };
  }

  const nextMs = resolveEpochMs(job.next_run_at, job.next_run_at_ms);
  const nextPrefix = isZh ? "下次" : "Next";

  if (job.running) {
    if (nextMs != null) {
      const exact = formatDateTime(job.next_run_at, nextMs);
      const rel = formatRelativeCountdown(nextMs, nowMs, isZh);
      return {
        text: `${nextPrefix}: ${exact}${rel ? ` (${rel})` : ""}`,
        tone: "normal",
      };
    }
    return { text: `${nextPrefix}: ${isZh ? "本次执行中" : "running now"}`, tone: "warning" };
  }

  if (job.state === "paused" || (!job.enabled && job.state !== "completed" && job.state !== "error")) {
    return { text: `${nextPrefix}: ${isZh ? "已暂停" : "paused"}`, tone: "muted" };
  }

  if (job.state === "completed") {
    const doneMs = resolveEpochMs(job.last_run_at, job.last_run_at_ms);
    if (doneMs != null) {
      return {
        text: isZh
          ? `已结束 · 上次执行 ${formatDateTime(job.last_run_at, doneMs)}`
          : `Completed · last ${formatDateTime(job.last_run_at, doneMs)}`,
        tone: "muted",
      };
    }
    return { text: `${nextPrefix}: ${isZh ? "已结束" : "completed"}`, tone: "muted" };
  }

  if (nextMs != null) {
    const exact = formatDateTime(job.next_run_at, nextMs);
    const rel = formatRelativeCountdown(nextMs, nowMs, isZh);
    const isOverdue = nextMs < nowMs - 60_000;
    return {
      text: `${nextPrefix}: ${exact}${rel ? ` (${rel})` : ""}`,
      tone: isOverdue ? "warning" : "normal",
    };
  }

  return { text: `${nextPrefix}: -`, tone: "muted" };
}

function isFiveFieldCron(raw) {
  const s = String(raw ?? "").trim();
  const parts = s.split(/\s+/);
  return parts.length === 5 && FIVE_FIELD_CRON_RE.test(s) && parts.every((p) => /^[*\dA-Za-z/,-]+$/.test(p));
}

function formatCanonicalInterval(secs) {
  if (typeof secs !== "number" || !Number.isFinite(secs) || secs <= 0) return null;
  const s = Math.round(secs);
  if (s % 86400 === 0) return `every ${s / 86400}d`;
  if (s % 3600 === 0) return `every ${s / 3600}h`;
  if (s % 60 === 0) return `every ${s / 60}m`;
  return `every ${s}s`;
}

function normalizeNlText(raw) {
  return String(raw ?? "")
    .trim()
    .replace(/[０-９]/g, (ch) => String(ch.charCodeAt(0) - 0xff10))
    .replace(/：/g, ":")
    .replace(/[，、]/g, ",")
    .replace(/[～—–]/g, "-")
    .replace(/　/g, " ");
}

function parseSmallNumber(raw) {
  const s = String(raw ?? "").trim();
  if (!s) return null;
  if (/^\d+$/.test(s)) return Number(s);
  const digits = { 零: 0, 一: 1, 二: 2, 两: 2, 三: 3, 四: 4, 五: 5, 六: 6, 七: 7, 八: 8, 九: 9 };
  if (s === "十") return 10;
  if (s.length === 1 && s in digits) return digits[s];
  if (s.startsWith("十") && s.length === 2 && s[1] in digits) return 10 + digits[s[1]];
  if (s.endsWith("十") && s.length === 2 && s[0] in digits) return digits[s[0]] * 10;
  if (s.length === 3 && s[1] === "十" && s[0] in digits && s[2] in digits) {
    return digits[s[0]] * 10 + digits[s[2]];
  }
  return null;
}

function parseDurationSecsLocal(raw) {
  const s = normalizeNlText(raw).replace(/\s+/g, " ").trim();
  if (!s) return null;
  const lower = s.toLowerCase();

  // English special words
  if (/^half\s+(?:an?\s+)?hour$/.test(lower)) return 1800;
  if (/^(?:an?\s+)?hour$/.test(lower)) return 3600;
  if (/^(?:a\s+)?minute$/.test(lower)) return 60;
  if (/^(?:a\s+)?day$/.test(lower)) return 86400;

  const enMatch = lower.match(/^(\d+)\s*(s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days)$/);
  if (enMatch) {
    const n = Number(enMatch[1]);
    if (!Number.isFinite(n) || n <= 0) return null;
    const u = enMatch[2];
    if (u.startsWith("s")) return n;
    if (u.startsWith("m")) return n * 60;
    if (u.startsWith("h")) return n * 3600;
    if (u.startsWith("d")) return n * 86400;
  }

  // Chinese durations
  if (/^半个?小时$/.test(s)) return 1800;
  if (/^半分钟?$/.test(s)) return 30;
  if (/^(?:个?小时|时)$/.test(s)) return 3600;
  if (/^分钟?$/.test(s)) return 60;
  if (/^[天日]$/.test(s)) return 86400;
  const zhMatch = s.match(/^([\d零一二两三四五六七八九十]+)\s*(秒钟?|分钟?|个?小时|时|天|日)$/);
  if (zhMatch) {
    const n = parseSmallNumber(zhMatch[1]);
    if (n == null || n <= 0) return null;
    const u = zhMatch[2];
    if (u.startsWith("秒")) return n;
    if (u.startsWith("分")) return n * 60;
    if (u.includes("时")) return n * 3600;
    if (u === "天" || u === "日") return n * 86400;
  }
  return null;
}

function applyPeriod(hour, period) {
  if (hour < 0 || hour > 23) return null;
  if (period === "pm" || period === "evening" || period === "afternoon") {
    if (hour >= 1 && hour <= 11) return hour + 12;
    return hour;
  }
  if (period === "noon") {
    if (hour >= 1 && hour <= 6) return hour + 12;
    return hour;
  }
  if (period === "am" || period === "morning" || period === "dawn") {
    if (hour === 12) return 0;
    return hour;
  }
  return hour;
}

function parseClockTimeLocal(raw, defaultPeriod = null) {
  let s = normalizeNlText(raw).trim();
  if (!s) return null;
  const lower = s.toLowerCase();
  if (lower === "noon" || lower === "midday" || s === "正午") return { hour: 12, minute: 0 };
  if (lower === "midnight" || s === "午夜") return { hour: 0, minute: 0 };

  let period = defaultPeriod;
  const zhPeriods = [
    ["凌晨", "dawn"],
    ["清晨", "morning"],
    ["早晨", "morning"],
    ["早上", "morning"],
    ["上午", "morning"],
    ["中午", "noon"],
    ["午后", "afternoon"],
    ["下午", "afternoon"],
    ["傍晚", "evening"],
    ["晚上", "evening"],
    ["夜间", "evening"],
    ["夜里", "evening"],
  ];
  for (const [pfx, p] of zhPeriods) {
    if (s.startsWith(pfx)) {
      period = p;
      s = s.slice(pfx.length).trim();
      break;
    }
  }

  // HH:MM with optional am/pm
  const colonMatch = s.match(/^(\d{1,2}):(\d{2})(?:\s*(am|pm))?$/i);
  if (colonMatch) {
    const rawH = Number(colonMatch[1]);
    const m = Number(colonMatch[2]);
    if (m > 59) return null;
    const effPeriod = colonMatch[3] ? colonMatch[3].toLowerCase() : period;
    const h = applyPeriod(rawH, effPeriod);
    if (h == null || h > 23) return null;
    return { hour: h, minute: m };
  }

  // English 9am / 9pm
  const enHourMatch = s.match(/^(\d{1,2})\s*(am|pm)$/i);
  if (enHourMatch) {
    const rawH = Number(enHourMatch[1]);
    const h = applyPeriod(rawH, enHourMatch[2].toLowerCase());
    if (h == null || h > 23) return null;
    return { hour: h, minute: 0 };
  }

  // Chinese clock: 9点 / 9点半 / 9点一刻 / 9点三刻 / 9点15分 / 9点整
  const zhClock = s.match(/^([\d零一二两三四五六七八九十]+)\s*[点时](?:\s*(半|一刻|三刻|整|([\d零一二两三四五六七八九十]+)\s*分?))?$/);
  if (zhClock) {
    const rawH = parseSmallNumber(zhClock[1]);
    if (rawH == null) return null;
    let m = 0;
    const tail = zhClock[2];
    if (tail === "半") m = 30;
    else if (tail === "一刻") m = 15;
    else if (tail === "三刻") m = 45;
    else if (zhClock[3]) {
      const parsedM = parseSmallNumber(zhClock[3]);
      if (parsedM == null || parsedM > 59) return null;
      m = parsedM;
    }
    const h = applyPeriod(rawH, period);
    if (h == null || h > 23) return null;
    return { hour: h, minute: m };
  }

  return null;
}

function parseZhWeekdayChar(ch) {
  const map = { 日: 0, 天: 0, "7": 0, 一: 1, "1": 1, 二: 2, "2": 2, 三: 3, "3": 3, 四: 4, "4": 4, 五: 5, "5": 5, 六: 6, "6": 6 };
  return ch in map ? map[ch] : null;
}

function parseEnWeekdayToken(tok) {
  const map = {
    sun: 0, sunday: 0,
    mon: 1, monday: 1,
    tue: 2, tues: 2, tuesday: 2,
    wed: 3, weds: 3, wednesday: 3,
    thu: 4, thur: 4, thurs: 4, thursday: 4,
    fri: 5, friday: 5,
    sat: 6, saturday: 6,
  };
  const key = String(tok ?? "").trim().toLowerCase();
  return key in map ? map[key] : null;
}

function parseTimeWindowCron(dow, rest) {
  const s = normalizeNlText(rest).trim();
  // Chinese window: 09:00-18:00 每2小时 / 9点到18点每隔2小时
  const zhWin = s.match(/^(.+?)\s*(?:-|到|至)\s*(.+?)\s*每隔?\s*([\d零一二两三四五六七八九十]+)\s*(分钟?|个?小时|时)$/);
  if (zhWin) {
    const t1 = parseClockTimeLocal(zhWin[1]);
    const t2 = parseClockTimeLocal(zhWin[2]);
    const step = parseSmallNumber(zhWin[3]);
    if (t1 && t2 && step && step > 0 && t2.hour >= t1.hour) {
      if (zhWin[4].startsWith("分")) {
        return `*/${step} ${t1.hour}-${t2.hour} * * ${dow}`;
      }
      return `${t1.minute} ${t1.hour}-${t2.hour}/${step} * * ${dow}`;
    }
  }
  // English window: 9am-6pm every 2h / 09:00-18:00 every 30m
  const enWin = s.match(/^(.+?)\s*(?:-|to)\s*(.+?)\s+every\s+(\d+)\s*(m|min|mins|minute|minutes|h|hr|hrs|hour|hours)$/i);
  if (enWin) {
    const t1 = parseClockTimeLocal(enWin[1]);
    const t2 = parseClockTimeLocal(enWin[2]);
    const step = Number(enWin[3]);
    if (t1 && t2 && step > 0 && t2.hour >= t1.hour) {
      if (enWin[4].toLowerCase().startsWith("m")) {
        return `*/${step} ${t1.hour}-${t2.hour} * * ${dow}`;
      }
      return `${t1.minute} ${t1.hour}-${t2.hour}/${step} * * ${dow}`;
    }
  }
  return null;
}

function parseZhDayPrefixLocal(cleaned) {
  const fixedPrefixes = [
    ["每个工作日", "1-5"],
    ["每工作日", "1-5"],
    ["工作日", "1-5"],
    ["每个周末", "0,6"],
    ["每周末", "0,6"],
    ["周末", "0,6"],
    ["周六日", "0,6"],
    ["每天", "*"],
    ["每日", "*"],
  ];
  for (const [pfx, dow] of fixedPrefixes) {
    if (cleaned.startsWith(pfx)) {
      return { dow, rest: cleaned.slice(pfx.length).trim() };
    }
  }
  // 每周一、三、五 ... / 周一至周五 ...
  const dowMatch = cleaned.match(/^(?:每)?(?:周|星期|礼拜)([一二三四五六日天1-7](?:(?:\s*(?:,|至|到|-|和|及)\s*)(?:(?:周|星期|礼拜)?[一二三四五六日天1-7]))*)\s*(.*)$/);
  if (dowMatch) {
    const spec = dowMatch[1];
    const rest = dowMatch[2].trim();
    const rangeM = spec.match(/^([一二三四五六日天1-7])\s*(?:至|到|-)\s*(?:周|星期|礼拜)?([一二三四五六日天1-7])$/);
    if (rangeM) {
      const a = parseZhWeekdayChar(rangeM[1]);
      const b = parseZhWeekdayChar(rangeM[2]);
      if (a != null && b != null) return { dow: `${a}-${b}`, rest };
    }
    const items = spec
      .split(/\s*(?:,|和|及)\s*/)
      .map((part) => part.replace(/^(?:周|星期|礼拜)/, "").trim())
      .map(parseZhWeekdayChar);
    if (items.length > 0 && items.every((x) => x != null)) {
      return { dow: items.join(","), rest };
    }
  }
  return null;
}

function parseEnRecurringToCron(raw) {
  const s = normalizeNlText(raw).trim();
  const stripped = s.replace(/^every\s+/i, "").trim();
  let dow = null;
  let rest = "";

  const fixedEn = [
    [/^(?:day|daily|everyday)\b\s*(?:at\s+)?(.*)$/i, "*"],
    [/^(?:weekday|weekdays|workday|workdays)\b\s*(?:at\s+)?(.*)$/i, "1-5"],
    [/^(?:weekend|weekends)\b\s*(?:at\s+)?(.*)$/i, "0,6"],
  ];
  for (const [re, d] of fixedEn) {
    const m = stripped.match(re);
    if (m && m[1].trim()) {
      dow = d;
      rest = m[1].trim();
      break;
    }
  }
  if (!dow) {
    const dayWord = "(?:mon|monday|tue|tues|tuesday|wed|weds|wednesday|thu|thur|thurs|thursday|fri|friday|sat|saturday|sun|sunday)";
    const rangeRe = new RegExp(`^(${dayWord})\\s*(?:-|to|through)\\s*(${dayWord})\\b\\s*(?:at\\s+)?(.+)$`, "i");
    const rm = stripped.match(rangeRe);
    if (rm) {
      const a = parseEnWeekdayToken(rm[1]);
      const b = parseEnWeekdayToken(rm[2]);
      if (a != null && b != null) {
        dow = `${a}-${b}`;
        rest = rm[3].trim();
      }
    } else {
      const listRe = new RegExp(`^(${dayWord}(?:\\s*(?:,|and)\\s*${dayWord})*)\\b\\s*(?:at\\s+)?(.+)$`, "i");
      const lm = stripped.match(listRe);
      if (lm) {
        const days = lm[1].split(/\s*(?:,|and)\s*/i).map(parseEnWeekdayToken);
        if (days.length > 0 && days.every((x) => x != null)) {
          dow = days.join(",");
          rest = lm[2].trim();
        }
      }
    }
  }
  if (!dow || !rest) return null;

  const winExpr = parseTimeWindowCron(dow, rest);
  if (winExpr) return winExpr;
  const clk = parseClockTimeLocal(rest);
  if (clk) return `${clk.minute} ${clk.hour} * * ${dow}`;
  return null;
}

function stripZhTrailingAction(s) {
  return s.replace(/(?:执行|运行|触发|提醒我?|跑一次|执行一次|运行一次)$/, "").trim();
}

/**
 * Deterministic client-side schedule rule parser for zero-latency live preview in the edit/create form.
 * Returns `{ status: "empty" | "parsed" | "needs_ai", kind, label, expr, detail, isPast }`.
 */
export function parseNaturalSchedulePreview(raw, isZh = false, nowMs = Date.now()) {
  const original = String(raw ?? "").trim();
  if (!original) {
    return { status: "empty", kind: null, label: "", expr: null, detail: "", isPast: false };
  }
  if (isManualScheduleInput(original)) {
    return {
      status: "parsed",
      kind: "manual",
      label: isZh ? "手动执行" : "Manual only",
      expr: null,
      detail: isZh ? "不设定执行时间，仅手动触发" : "No schedule; trigger manually",
      isPast: false,
    };
  }
  const lower = original.toLowerCase();

  // 1) Standard 5-field cron expression
  if (isFiveFieldCron(original)) {
    const desc = describeCronExpr(original, isZh);
    return {
      status: "parsed",
      kind: "cron",
      label: desc || original,
      expr: desc && desc !== original ? original : original,
      detail: "",
      isPast: false,
    };
  }

  // 2) Built-in cron macros
  const macroMap = {
    "@hourly": "0 * * * *",
    hourly: "0 * * * *",
    "@daily": "0 0 * * *",
    "@midnight": "0 0 * * *",
    daily: "0 0 * * *",
    "@weekly": "0 0 * * 0",
    weekly: "0 0 * * 0",
    "@monthly": "0 0 1 * *",
    monthly: "0 0 1 * *",
    "@yearly": "0 0 1 1 *",
    "@annually": "0 0 1 1 *",
    yearly: "0 0 1 1 *",
    annually: "0 0 1 1 *",
  };
  if (lower in macroMap) {
    const expr = macroMap[lower];
    return {
      status: "parsed",
      kind: "cron",
      label: describeCronExpr(expr, isZh) || expr,
      expr,
      detail: "",
      isPast: false,
    };
  }

  // 3) Explicit ISO-8601 timestamp or "once at YYYY-MM-DD HH:MM"
  const onceAtBody = lower.startsWith("once at ") ? original.slice(8).trim() : null;
  const isoCandidate = onceAtBody || (ISO_TS_RE.test(original) ? original : null);
  if (isoCandidate) {
    const ms = resolveEpochMs(isoCandidate, null);
    const exact = formatDateTime(isoCandidate, ms);
    const rel = ms != null ? formatRelativeCountdown(ms, nowMs, isZh) : "";
    const isPast = ms != null && ms < nowMs - 60_000;
    return {
      status: "parsed",
      kind: "once",
      label: exact,
      expr: null,
      detail: rel,
      isPast,
    };
  }

  // 4) One-shot delay: "in 10m", "once in 30m", "10分钟后", "5分钟后执行"
  const norm = normalizeNlText(original);
  const cleanedZh = stripZhTrailingAction(norm);
  let delaySecs = null;
  if (lower.startsWith("once in ")) {
    delaySecs = parseDurationSecsLocal(original.slice(8));
  } else if (lower.startsWith("in ")) {
    delaySecs = parseDurationSecsLocal(original.slice(3));
  } else {
    for (const suffix of ["之后", "以后", "后"]) {
      if (cleanedZh.endsWith(suffix)) {
        const body = cleanedZh.slice(0, -suffix.length).trim();
        const secs = parseDurationSecsLocal(body);
        if (secs != null) {
          delaySecs = secs;
          break;
        }
      }
    }
  }
  if (delaySecs != null) {
    const targetMs = nowMs + delaySecs * 1000;
    const exact = formatDateTime(null, targetMs);
    const rel = formatRelativeCountdown(targetMs, nowMs, isZh);
    return {
      status: "parsed",
      kind: "once",
      label: exact,
      expr: null,
      detail: isZh ? `约 ${rel}触发` : `~${rel}`,
      isPast: false,
    };
  }

  // 5) One-shot relative calendar day + time (ZH & EN)
  const zhCalPrefixes = [
    ["今天", 0, null],
    ["今日", 0, null],
    ["今晚", 0, "evening"],
    ["明天", 1, null],
    ["明日", 1, null],
    ["明早", 1, "morning"],
    ["明晚", 1, "evening"],
    ["后天", 2, null],
  ];
  for (const [pfx, dayOff, defPeriod] of zhCalPrefixes) {
    if (cleanedZh.startsWith(pfx)) {
      const clk = parseClockTimeLocal(cleanedZh.slice(pfx.length).trim(), defPeriod);
      if (clk) {
        const d = new Date(nowMs);
        d.setDate(d.getDate() + dayOff);
        d.setHours(clk.hour, clk.minute, 0, 0);
        const targetMs = d.getTime();
        const exact = formatDateTime(null, targetMs);
        const rel = formatRelativeCountdown(targetMs, nowMs, isZh);
        return {
          status: "parsed",
          kind: "once",
          label: exact,
          expr: null,
          detail: rel,
          isPast: targetMs < nowMs - 60_000,
        };
      }
    }
  }
  const enCalMatch = lower.match(/^(today|tonight|tomorrow)\s+(?:at\s+)?(.+)$/);
  if (enCalMatch) {
    const dayOff = enCalMatch[1] === "tomorrow" ? 1 : 0;
    const defPeriod = enCalMatch[1] === "tonight" ? "evening" : null;
    const clk = parseClockTimeLocal(enCalMatch[2], defPeriod);
    if (clk) {
      const d = new Date(nowMs);
      d.setDate(d.getDate() + dayOff);
      d.setHours(clk.hour, clk.minute, 0, 0);
      const targetMs = d.getTime();
      const exact = formatDateTime(null, targetMs);
      const rel = formatRelativeCountdown(targetMs, nowMs, isZh);
      return {
        status: "parsed",
        kind: "once",
        label: exact,
        expr: null,
        detail: rel,
        isPast: targetMs < nowMs - 60_000,
      };
    }
  }

  // 6) Chinese recurring schedules -> 5-field cron
  const zhMonthly = cleanedZh.match(/^每个?月\s*([\d零一二两三四五六七八九十]+)\s*[号日]\s*(.+)$/);
  if (zhMonthly) {
    const dom = parseSmallNumber(zhMonthly[1]);
    const clk = parseClockTimeLocal(zhMonthly[2]);
    if (dom != null && dom >= 1 && dom <= 31 && clk) {
      const expr = `${clk.minute} ${clk.hour} ${dom} * *`;
      return { status: "parsed", kind: "cron", label: describeCronExpr(expr, isZh) || expr, expr, detail: "", isPast: false };
    }
  }
  for (const [pfx, period] of [["每晚", "evening"], ["每早", "morning"]]) {
    if (cleanedZh.startsWith(pfx)) {
      const clk = parseClockTimeLocal(cleanedZh.slice(pfx.length).trim(), period);
      if (clk) {
        const expr = `${clk.minute} ${clk.hour} * * *`;
        return { status: "parsed", kind: "cron", label: describeCronExpr(expr, isZh) || expr, expr, detail: "", isPast: false };
      }
    }
  }
  const zhDayPfx = parseZhDayPrefixLocal(cleanedZh);
  if (zhDayPfx && zhDayPfx.rest) {
    const winExpr = parseTimeWindowCron(zhDayPfx.dow, zhDayPfx.rest);
    if (winExpr) {
      return { status: "parsed", kind: "cron", label: describeCronExpr(winExpr, isZh) || winExpr, expr: winExpr, detail: "", isPast: false };
    }
    const clk = parseClockTimeLocal(zhDayPfx.rest);
    if (clk) {
      const expr = `${clk.minute} ${clk.hour} * * ${zhDayPfx.dow}`;
      return { status: "parsed", kind: "cron", label: describeCronExpr(expr, isZh) || expr, expr, detail: "", isPast: false };
    }
  }
  const bareZhWin = parseTimeWindowCron("*", cleanedZh);
  if (bareZhWin) {
    return { status: "parsed", kind: "cron", label: describeCronExpr(bareZhWin, isZh) || bareZhWin, expr: bareZhWin, detail: "", isPast: false };
  }

  // 7) English recurring natural language -> 5-field cron
  const enCron = parseEnRecurringToCron(original);
  if (enCron) {
    return { status: "parsed", kind: "cron", label: describeCronExpr(enCron, isZh) || enCron, expr: enCron, detail: "", isPast: false };
  }

  // 8) Recurring intervals (ZH & EN)
  let intervalSecs = null;
  if (cleanedZh.startsWith("每隔")) {
    intervalSecs = parseDurationSecsLocal(cleanedZh.slice(2));
  } else if (cleanedZh.startsWith("每")) {
    intervalSecs = parseDurationSecsLocal(cleanedZh.slice(1));
  } else if (lower.startsWith("every ")) {
    intervalSecs = parseDurationSecsLocal(original.slice(6));
  } else {
    intervalSecs = parseDurationSecsLocal(original);
  }
  if (intervalSecs != null) {
    const label = formatIntervalRule(intervalSecs, isZh);
    const canonical = formatCanonicalInterval(intervalSecs);
    return {
      status: "parsed",
      kind: "interval",
      label: label || canonical || original,
      expr: canonical && canonical.toLowerCase() !== (label || "").toLowerCase() ? canonical : null,
      detail: "",
      isPast: false,
    };
  }

  // 9) Fallback to regex classifier
  const legacy = previewScheduleInput(original, isZh);
  if (legacy.status === "recognized") {
    return {
      status: "parsed",
      kind: legacy.kind,
      label: legacy.label,
      expr: null,
      detail: "",
      isPast: false,
    };
  }
  return {
    status: "needs_ai",
    kind: null,
    label: "",
    expr: null,
    detail: legacy.label,
    isPast: false,
  };
}

/**
 * Determine the initial natural-language value for the edit form's schedule input.
 * Avoids dumping raw ISO-8601 timestamps or raw 5-field cron expressions into the
 * natural-language column because those are already displayed clearly in the Parsed Rule column.
 */
export function extractInitialScheduleInput(job) {
  const sched = job?.schedule;
  if (!sched) return "";
  const display = String(sched.display ?? "").trim();
  if (!display) return "";
  if (sched.kind === "once") {
    if (display === sched.run_at || ISO_TS_RE.test(display) || EN_ONCE_AT_RE.test(display)) {
      return "";
    }
    return display;
  }
  if (sched.kind === "cron") {
    if (display === sched.expr || isFiveFieldCron(display)) {
      return "";
    }
    return display;
  }
  return display;
}

function scheduleKindTag(kind, isZh) {
  switch (kind) {
    case "manual":
      return isZh ? "手动" : "Manual";
    case "once":
      return isZh ? "单次" : "Once";
    case "interval":
      return isZh ? "周期" : "Interval";
    case "cron":
      return "Cron";
    default:
      return isZh ? "规则" : "Rule";
  }
}

function stripOncePrefix(label) {
  return String(label ?? "").replace(/^(?:单次|Once)\s*·\s*/i, "");
}

/**
 * Compute the display model for the "Parsed Rule" column in the Create/Edit schedule form.
 */
export function resolveFormScheduleRule({
  input = "",
  aiResult = null,
  editingJob = null,
  initialInput = "",
  forceDirty = false,
  isZh = false,
  nowMs = Date.now(),
}) {
  const trimmed = String(input ?? "").trim();
  const initialTrimmed = String(initialInput ?? "").trim();

  // 1) Active AI optimization result
  if (aiResult) {
    let kind = aiResult.parsed?.kind ?? null;
    let primary = "";
    let expr = String(aiResult.schedule ?? "").trim() || null;

    if (aiResult.parsed) {
      const formatted = formatScheduleRule({ schedule: aiResult.parsed }, isZh);
      primary = kind === "once" ? stripOncePrefix(formatted.label) : formatted.label;
      if (kind === "once") expr = null;
      else if (formatted.expr) expr = formatted.expr;
    } else if (expr) {
      const parsed = parseNaturalSchedulePreview(expr, isZh, nowMs);
      kind = parsed.kind;
      primary = parsed.label || expr;
      if (kind === "once") expr = null;
      else if (expr === primary) expr = null;
    }

    const nextText = aiResult.nextRunAt
      ? `${isZh ? "下次" : "Next"}: ${formatDateTime(aiResult.nextRunAt)}`
      : null;
    const subParts = [
      aiResult.summary || (isZh ? "AI 已解析" : "Parsed by AI"),
      nextText,
    ].filter(Boolean);

    return {
      status: "ai",
      kind,
      kindTag: kind ? `AI · ${scheduleKindTag(kind, isZh)}` : (isZh ? "AI 解析" : "AI Parsed"),
      primary: primary || (expr ?? ""),
      expr: expr && expr !== primary ? expr : null,
      meta: null,
      subline: subParts.join(" · "),
      tone: "purple",
      isKeepingExisting: false,
    };
  }

  // 2) Editing an existing job with unchanged or blank natural-language input -> keep & display saved rule
  const isKeepingExisting = Boolean(
    editingJob?.schedule &&
      ((!forceDirty && trimmed === initialTrimmed) || trimmed === ""),
  );
  if (isKeepingExisting) {
    const rule = formatScheduleRule(editingJob, isZh);
    const nextInfo = formatJobNextRun(editingJob, nowMs, isZh);
    const kind = editingJob.schedule?.kind ?? null;
    const primary = kind === "once" ? stripOncePrefix(rule.label) : rule.label;
    const expr =
      kind === "cron"
        ? rule.expr
        : kind === "interval" && typeof editingJob.schedule?.every_secs === "number"
          ? formatCanonicalInterval(editingJob.schedule.every_secs)
          : null;
    const meta = [rule.timezone ? `[${rule.timezone}]` : null, rule.repeat].filter(Boolean).join(" · ") || null;
    const keepPrefix =
      trimmed === "" && initialTrimmed
        ? (isZh ? "保持当前规则" : "Keeping current rule")
        : (isZh ? "当前规则" : "Current rule");
    return {
      status: "saved",
      kind,
      kindTag: scheduleKindTag(kind, isZh),
      primary,
      expr: expr && expr.toLowerCase() !== primary.toLowerCase() ? expr : null,
      meta,
      subline: `${keepPrefix} · ${nextInfo.text}`,
      tone: nextInfo.tone === "warning" ? "warning" : "normal",
      isKeepingExisting: true,
    };
  }

  // 3) Empty input in Create mode
  if (!trimmed) {
    return {
      status: "empty",
      kind: null,
      kindTag: isZh ? "未设置" : "Empty",
      primary: isZh ? "等待输入时间描述" : "Waiting for schedule",
      expr: null,
      meta: null,
      subline: isZh ? "在右侧输入自然语言，如「每天早上9点」「10分钟后」" : "Type natural language on the right, e.g. \"every day at 9am\"",
      tone: "muted",
      isKeepingExisting: false,
    };
  }

  // 4) Live deterministic parsing of user's natural language / cron input
  const parsed = parseNaturalSchedulePreview(trimmed, isZh, nowMs);
  if (parsed.status === "parsed") {
    const subParts = [
      parsed.detail || null,
      parsed.isPast
        ? (isZh ? "时间已过，请调整为未来时间" : "Time is in the past")
        : (isZh ? "可直接保存" : "Ready to save"),
    ].filter(Boolean);
    return {
      status: "parsed",
      kind: parsed.kind,
      kindTag: scheduleKindTag(parsed.kind, isZh),
      primary: parsed.label,
      expr: parsed.expr && parsed.expr !== parsed.label ? parsed.expr : null,
      meta: null,
      subline: subParts.join(" · "),
      tone: parsed.isPast ? "warning" : "success",
      isKeepingExisting: false,
    };
  }

  // 5) Free-form natural language awaiting AI parsing
  return {
    status: "needs_ai",
    kind: null,
    kindTag: isZh ? "待 AI 解析" : "AI Parse",
    primary: isZh ? "自由自然语言描述" : "Free-form description",
    expr: null,
    meta: null,
    subline: isZh
      ? "点击「AI 优化」预览解析结果，或保存时自动解析"
      : "Click \"AI Optimize\" to preview, or auto-parse on save",
    tone: "purple",
    isKeepingExisting: false,
  };
}

const ANSI_ESCAPE_RE = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[P^_][^\x07\x1b]*(?:\x07|\x1b\\)|[()*+].|[@-Z\\-_])/g;
const UNPRINTABLE_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\uFFFD\uE000-\uF8FF]/g;
const BLOCK_ELEMENT_RE = /[\u2580-\u259F]/g;
const BOX_DRAWING_RE = /[\u2500-\u257F]/g;
const BRAILLE_RE = /[\u2800-\u28FF]/g;
const SOLID_BLOCK_ARTIFACT_RE = /[■▪◼◾⬛]/g;
const PURE_TUI_BORDER_LINE_RE = /^[\u2500-\u259F■▪◼◾⬛\s\t]+$/;
const BOX_SIDE_WRAP_RE = /^[│┃║]\s?(.*?)\s?[│┃║]$/;

function stripAnsiAndControl(raw) {
  const withoutAnsi = String(raw ?? "").replace(ANSI_ESCAPE_RE, "").replace(/\r\n/g, "\n");
  const lines = withoutAnsi.split("\n");
  const normalized = [];
  for (const rawLine of lines) {
    if (!rawLine.includes("\r") && !rawLine.includes("\x08")) {
      normalized.push(rawLine.replace(UNPRINTABLE_RE, ""));
      continue;
    }
    const buf = [];
    let cursor = 0;
    for (const ch of rawLine) {
      if (ch === "\r") {
        cursor = 0;
      } else if (ch === "\x08") {
        cursor = Math.max(0, cursor - 1);
      } else {
        if (cursor < buf.length) buf[cursor] = ch;
        else buf.push(ch);
        cursor += 1;
      }
    }
    normalized.push(buf.join("").replace(UNPRINTABLE_RE, ""));
  }
  return normalized.join("\n");
}

/**
 * Cleans archived run Markdown / CLI output for desktop rendering:
 * removes ANSI escape sequences, non-printable control/PUA/tofu characters,
 * Unicode block-art banners (e.g. Claude/Codex TUI mascots), and box borders
 * that otherwise render as black block blobs in proportional UI fonts.
 */
export function sanitizeCronOutputText(raw) {
  const base = stripAnsiAndControl(raw);
  const lines = base.split("\n");
  const out = [];
  let blankRun = 0;
  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (!trimmed) {
      if (out.length > 0 && blankRun === 0) {
        out.push("");
        blankRun = 1;
      }
      continue;
    }
    if (PURE_TUI_BORDER_LINE_RE.test(trimmed)) {
      continue;
    }
    let line = rawLine;
    const boxMatch = trimmed.match(BOX_SIDE_WRAP_RE);
    if (boxMatch) {
      line = boxMatch[1];
    }
    const hadBlockArt = BLOCK_ELEMENT_RE.test(line);
    BLOCK_ELEMENT_RE.lastIndex = 0;
    line = line
      .replace(BLOCK_ELEMENT_RE, "")
      .replace(BRAILLE_RE, "")
      .replace(SOLID_BLOCK_ARTIFACT_RE, "");
    if (hadBlockArt) {
      line = line.replace(/^\s+/, "");
    }
    const finalTrimmed = line.trim();
    if (!finalTrimmed || PURE_TUI_BORDER_LINE_RE.test(finalTrimmed)) {
      continue;
    }
    out.push(line.replace(/\s+$/, ""));
    blankRun = 0;
  }
  while (out.length > 0 && out[out.length - 1] === "") out.pop();
  return out.join("\n");
}

/**
 * Cleans single-line run preview / error text for run history rows.
 */
export function sanitizeCronPreviewText(raw) {
  return stripAnsiAndControl(raw)
    .replace(BLOCK_ELEMENT_RE, " ")
    .replace(BOX_DRAWING_RE, " ")
    .replace(BRAILLE_RE, " ")
    .replace(SOLID_BLOCK_ARTIFACT_RE, " ")
    .replace(/\s+/g, " ")
    .trim();
}
