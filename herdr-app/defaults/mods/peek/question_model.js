// Question-card model for ACP sessions: elicitation normalization (Tier 1),
// explicit `herdr-question` fenced JSON blocks (Tier 2), and plain-text choice
// extraction from finished assistant turns (Tier 3). Kept dependency-free so
// both `acp_model.js` and tests can import it without cycles.

/**
 * Returns true when a tool call represents an interactive user-question tool
 * (`ask_question`, `AskUserQuestion`, `request_user_input`, or `Asking "..."`).
 */
export function isQuestionTool(toolKind, title = "") {
  const kind = String(toolKind ?? "").trim().toLowerCase();
  const label = String(title ?? "").trim().toLowerCase();
  if (
    kind === "ask_question" ||
    kind === "ask_user_question" ||
    kind === "askuserquestion" ||
    kind === "request_user_input" ||
    kind === "ask_user" ||
    kind === "prompt_user"
  ) {
    return true;
  }
  return (
    /\b(ask_question|ask_user_question|askuserquestion|request_user_input|ask_user|prompt_user)\b/.test(label) ||
    /^asking\s+["'“]/.test(label)
  );
}

function cleanPromptishLine(rawLine) {
  return String(rawLine ?? "")
    .trim()
    .replace(/^#{1,6}\s+/, "")
    .replace(/^(?:[-*•>]\s*)+/, "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .trim();
}

function markerKind(token) {
  return /^\d/.test(String(token ?? "")) ? "n" : "a";
}

function markerTokenValue(token) {
  const t = String(token ?? "").trim();
  if (!t) return null;
  if (/^\d{1,2}$/.test(t)) return Number.parseInt(t, 10);
  if (/^[A-Fa-f]$/.test(t)) return t.toUpperCase().charCodeAt(0);
  return null;
}

/**
 * Splits a concise option title from its description on ` — ` / ` – ` / ` - `
 * or a colon, guarding URLs, drive letters and long left sides.
 */
function splitOptionLabelDescription(text) {
  const t = String(text ?? "").trim();
  if (!t) return { label: "", description: null };
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(t) || /^[A-Za-z]:[\\/]/.test(t)) {
    return { label: t, description: null };
  }
  let m = t.match(/^(.{1,60}?)\s+[—–]\s+(.+)$/s);
  if (m && m[1].trim() && m[2].trim()) return { label: m[1].trim(), description: m[2].trim() };
  m = t.match(/^(.{1,60}?)\s+-\s+(.{4,})$/s);
  if (m && m[1].trim() && !/[-/]$/.test(m[1].trim())) return { label: m[1].trim(), description: m[2].trim() };
  m = t.match(/^(.{1,60}?)：\s*(.+)$/s);
  if (m && m[1].trim() && m[2].trim()) return { label: m[1].trim(), description: m[2].trim() };
  m = t.match(/^(.{1,60}?):\s+(.+)$/s);
  if (m && m[1].trim() && m[2].trim()) return { label: m[1].trim(), description: m[2].trim() };
  return { label: t, description: null };
}

/**
 * Parses one plain-text option line: `[1] x`, `1. x`, `1) x`, `A. x`, `A) x`,
 * `1、x`, `选项 A：x`, `方案 1：x`, optionally behind bullets/bold and with a
 * leading `(Recommended)` marker or a trailing ` — description` split.
 */
function parseChatOptionLine(rawLine) {
  let s = String(rawLine ?? "").trim();
  if (!s) return null;
  s = s.replace(/^(?:[-*•❯›>]\s*)+/, "").trim();
  s = s.replace(/^(?:\*\*|__|`)*/, "");
  let m = s.match(/^\[(\d{1,2}|[A-Fa-f])\]\s*(.+)$/);
  let style = null;
  let rest = null;
  let token = null;
  if (m) {
    style = `${markerKind(m[1])}:b`;
    [token, rest] = [m[1], m[2]];
  } else {
    m = s.match(/^(?:选项|方案)\s*(\d{1,2}|[A-Fa-f])\s*[：:.)、]\s*(.+)$/);
    if (m) {
      style = `${markerKind(m[1])}:z`;
      [token, rest] = [m[1], m[2]];
    }
  }
  if (!m) {
    m = s.match(/^(\d{1,2}|[A-Fa-f])([.):、：])\s*(.+)$/);
    if (m) {
      const delim = m[2] === "." ? "d" : m[2] === ")" ? "p" : m[2] === "：" || m[2] === ":" ? "c" : "e";
      style = `${markerKind(m[1])}:${delim}`;
      [token, rest] = [m[1], m[3]];
    }
  }
  if (!m) return null;
  let text = String(rest ?? "").replace(/\*\*/g, "");
  let recommended = false;
  const rec = text.match(/^(?:\(recommended\)|（推荐）|\[recommended\]|【推荐】)\s*/i);
  if (rec) {
    recommended = true;
    text = text.slice(rec[0].length);
  }
  const { label, description } = splitOptionLabelDescription(text);
  if (!label) return null;
  return { value: label, label, description, recommended, marker: style, token };
}

function looksLikeQuestionPromptLine(rawLine) {
  const clean = cleanPromptishLine(rawLine);
  if (!clean || clean.length < 3) return false;
  if (/[?？][:：]?\s*$/.test(clean)) return true;
  return /(?:请选择|请确认|请指定|偏好|方案|选项|choose|select|which|prefer|options?:)/i.test(clean);
}

const EXPLICIT_CHOICE_ASK_RE =
  /请选择|请回复|请确认|请告知|请指示|选哪|你倾向|倾向哪|哪种方案|哪个方案|回复数字|回复字母|回复编号|choose|select|which option|which one|let me know which|reply with/i;

/**
 * A short closing line right after an option group that asks the user to pick
 * (`请选择`, `reply with 1/2/3`, or any short line ending with `?`/`？`).
 */
function isClosingAskLine(rawLine) {
  const clean = cleanPromptishLine(rawLine);
  if (!clean || clean.length > 120) return false;
  if (/[?？]\s*$/.test(clean)) return true;
  return EXPLICIT_CHOICE_ASK_RE.test(clean);
}

const INFO_HEADING_RE =
  /^summary\b|已完成以下|已完成如下|以下修改|以下改动|修改内容|修复内容|改动内容|变更内容|处理内容|结果如下|following changes|changes made|steps taken|what (?:i|we) (?:did|changed)|summary of changes/i;

/** Obvious informational headings (`修复内容：`, `Changes made:` …) that must not become cards on their own. */
function isInformationalHeadingLine(rawLine) {
  const clean = cleanPromptishLine(rawLine);
  if (!clean || clean.length > 80) return false;
  return INFO_HEADING_RE.test(clean);
}

function optionsLookConsistent(options) {
  if (options.length < 2 || options.length > 10) return false;
  const style = options[0].marker;
  if (!style) return false;
  let prevValue = null;
  for (const o of options) {
    if (o.marker !== style) return false;
    const v = markerTokenValue(o.token);
    if (prevValue !== null && v !== null && v <= prevValue) return false;
    if (v !== null) prevValue = v;
  }
  return true;
}

/**
 * Gathers the final assistant turn context shared by chat-fallback extraction:
 * the newest turn's joined assistant text, whether a question tool ran, and
 * the "no user reply after the last assistant message" invariant.
 */
function collectChatTurnContext(entries, st) {
  const list = Array.isArray(entries) ? entries : [];
  if (list.length === 0 || st === "working" || st === "starting" || st === "ended") return null;
  const maxTurn = list.reduce((m, e) => Math.max(m, Number(e?.turn) || 0), 0);
  if (maxTurn <= 0) return null;

  let lastAssistantIdx = -1;
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i]?.kind === "assistant" && Number(list[i]?.turn) === maxTurn && String(list[i]?.text ?? "").trim()) {
      lastAssistantIdx = i;
      break;
    }
  }
  if (lastAssistantIdx < 0) return null;
  for (let i = lastAssistantIdx + 1; i < list.length; i++) {
    if (list[i]?.kind === "user") return null;
  }

  const turnEntries = list.filter((e) => Number(e?.turn) === maxTurn);
  const hadQuestionTool = turnEntries.some(
    (e) => e?.kind === "tool_call" && isQuestionTool(e.tool_kind, e.title),
  );
  const assistantText = turnEntries
    .filter((e) => e?.kind === "assistant")
    .map((e) => String(e?.text ?? ""))
    .join("\n\n")
    .trim();
  if (!assistantText) return null;
  return { maxTurn, assistantText, hadQuestionTool };
}

const STRUCTURED_FENCE_INFO_RE = /^(`{3,}|~{3,})[ \t]*(herdr[-_]question|herdr[-_]choices)[ \t]*$/i;

function normalizeStructuredOption(o) {
  if (typeof o === "string") {
    const t = o.trim();
    return t ? { value: t, label: t, description: null, recommended: false } : null;
  }
  if (!o || typeof o !== "object" || Array.isArray(o)) return null;
  const label = String(o.label ?? o.value ?? "").trim();
  if (!label) return null;
  return {
    value: String(o.value ?? label),
    label,
    description: o.description ? String(o.description).trim() : null,
    recommended: o.recommended === true,
  };
}

function normalizeStructuredQuestion(raw, idx) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const questionText = String(raw.question ?? "").trim();
  if (!questionText) return null;
  const options = (Array.isArray(raw.options) ? raw.options : [])
    .map(normalizeStructuredOption)
    .filter(Boolean);
  if (options.length === 0) return null;
  const multi = Boolean(raw.multiSelect ?? raw.multi_select);
  const id = raw.id ? String(raw.id) : `herdr_q_${idx + 1}`;
  return {
    id,
    header: raw.header ? String(raw.header).trim() : null,
    question: questionText,
    multi_select: multi,
    required: raw.required !== undefined ? Boolean(raw.required) : false,
    allow_custom: (raw.allowCustom ?? raw.allow_custom) !== undefined ? Boolean(raw.allowCustom ?? raw.allow_custom) : true,
    custom_field_id: `${id}_other`,
    other_sentinel: null,
    field_type: multi ? "array" : "string",
    default_value: raw.defaultValue !== undefined ? raw.defaultValue : raw.default_value !== undefined ? raw.default_value : null,
    options,
  };
}

/** Parses the JSON body of one fenced block into `{ title, questions }`, or `null` when malformed. */
function parseStructuredBlock(rawBody) {
  let data;
  try {
    data = JSON.parse(String(rawBody ?? ""));
  } catch {
    return null;
  }
  if (!data || typeof data !== "object" || Array.isArray(data)) return null;
  const rawQuestions = Array.isArray(data.questions) && data.questions.length > 0 ? data.questions : [data];
  const questions = [];
  for (const raw of rawQuestions) {
    const q = normalizeStructuredQuestion(raw, questions.length);
    if (q) questions.push(q);
  }
  if (questions.length === 0) return null;
  return { title: data.title ? String(data.title).trim() : null, questions };
}

/**
 * Tier 2: extracts an explicit ```` ```herdr-question ```` fenced JSON block from the
 * final assistant reply of the newest turn. Returns a `chat_fallback`-shaped
 * question card (submitted through `h2 send`), or `null` when no valid block exists.
 */
export function extractStructuredBlockQuestion(entries, st = null) {
  const ctx = collectChatTurnContext(entries, st);
  if (!ctx) return null;
  const lines = ctx.assistantText.replace(/\r\n/g, "\n").split("\n");
  const questions = [];
  let title = null;
  for (let i = 0; i < lines.length; i++) {
    const open = lines[i].trim().match(STRUCTURED_FENCE_INFO_RE);
    if (!open) continue;
    const closingRe = open[1].startsWith("~") ? /^~{3,}[ \t]*$/ : /^`{3,}[ \t]*$/;
    const body = [];
    let j = i + 1;
    for (; j < lines.length; j++) {
      if (closingRe.test(lines[j].trim())) break;
      body.push(lines[j]);
    }
    if (j >= lines.length) break;
    i = j;
    const parsed = parseStructuredBlock(body.join("\n"));
    if (!parsed) continue;
    if (!title && parsed.title) title = parsed.title;
    questions.push(...parsed.questions);
  }
  if (questions.length === 0) return null;
  return {
    mode: "chat_fallback",
    request_id: `chat-turn-${ctx.maxTurn}`,
    session_id: "",
    tool_call_id: null,
    title: title || questions[0].question,
    questions,
  };
}

function relaxedGroupPasses(group, isLast) {
  if (!optionsLookConsistent(group.options)) return false;
  const promptOk = looksLikeQuestionPromptLine(group.promptLine);
  const trailing = group.trailing ?? [];
  const closingAsk = trailing.find((l) => isClosingAskLine(l)) ?? "";
  const explicitAsk = trailing.some((l) => EXPLICIT_CHOICE_ASK_RE.test(cleanPromptishLine(l)));
  const cue = promptOk || (isLast && Boolean(closingAsk));
  if (!cue) return false;
  if (isInformationalHeadingLine(group.promptLine) && !explicitAsk) return false;
  if (!group.multi_select && closingAsk && /多选|可多选|multi[- ]?select|select all that apply/i.test(closingAsk)) {
    group.multi_select = true;
    group.field_type = "array";
  }
  if (!group.promptLine && closingAsk && group.question === "Please choose an option:") {
    group.question = cleanPromptishLine(closingAsk);
  }
  return true;
}

/**
 * Tier 3: extracts structured question card items from chat-fallback assistant
 * output (e.g. when an adapter printed `Question?\n- [1] Option A\n- [2] Option B`
 * instead of `elicitation/create`). Without a question tool or a blocked turn,
 * finished turns (`idle`/`done`/`null`) are parsed too, gated by strict
 * cue/consistency/tail heuristics so informational lists never become cards.
 */
export function extractChatFallbackQuestion(entries, st = null) {
  const ctx = collectChatTurnContext(entries, st);
  if (!ctx) return null;
  const { maxTurn, assistantText, hadQuestionTool } = ctx;
  const strict = hadQuestionTool || st === "blocked";

  const lines = assistantText.replace(/\r\n/g, "\n").split("\n");
  const groups = [];
  let inFence = false;
  let pendingPromptLines = [];
  let trailingLines = [];
  let current = null;

  const promptFromPending = () => {
    const cands = pendingPromptLines
      .slice(-2)
      .map((l) => l.replace(/^#{1,6}\s+/, "").replace(/\*\*([^*]+)\*\*/g, "$1").trim())
      .filter(Boolean);
    return cands[cands.length - 1] ?? "";
  };

  const commit = () => {
    if (current && current.options.length >= 2) groups.push(current);
    current = null;
  };

  const assignTrailing = () => {
    const prev = groups[groups.length - 1];
    if (prev && !prev._trailingSet) {
      prev.trailing = trailingLines;
      prev._trailingSet = true;
    }
  };

  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (/^(`{3,}|~{3,})/.test(trimmed)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    if (!trimmed) {
      if (current && current.options.length >= 2) {
        commit();
        pendingPromptLines = [];
      }
      continue;
    }
    const opt = parseChatOptionLine(trimmed);
    if (opt) {
      if (!current) {
        const promptLine = promptFromPending();
        if (strict && !looksLikeQuestionPromptLine(promptLine) && !hadQuestionTool) {
          pendingPromptLines = [];
          continue;
        }
        assignTrailing();
        trailingLines = [];
        const multi = /多选|multi[- ]?select|select all that apply|可多选/i.test(promptLine);
        current = {
          id: `chat_q_${groups.length + 1}`,
          header: null,
          question: promptLine || "Please choose an option:",
          multi_select: multi,
          required: false,
          allow_custom: true,
          custom_field_id: `chat_q_${groups.length + 1}_other`,
          other_sentinel: null,
          field_type: multi ? "array" : "string",
          default_value: null,
          options: [],
          promptLine,
          trailing: [],
          _trailingSet: false,
        };
      }
      current.options.push(opt);
    } else {
      if (current) {
        commit();
        pendingPromptLines = [];
      }
      pendingPromptLines.push(trimmed);
      trailingLines.push(trimmed);
    }
  }
  commit();
  assignTrailing();

  if (groups.length === 0) return null;

  if (!strict) {
    const tail = groups[groups.length - 1].trailing ?? [];
    if (tail.length > 2 || tail.join("\n").length > 240) return null;
  }

  const kept = strict ? groups : groups.filter((g, gi) => relaxedGroupPasses(g, gi === groups.length - 1));
  if (kept.length === 0) return null;

  const questions = kept.map((g, i) => {
    const id = `chat_q_${i + 1}`;
    return {
      id,
      header: g.header,
      question: g.question,
      multi_select: g.multi_select,
      required: g.required,
      allow_custom: g.allow_custom,
      custom_field_id: `${id}_other`,
      other_sentinel: g.other_sentinel,
      field_type: g.field_type,
      default_value: g.default_value,
      options: g.options.map((o) => ({
        value: o.value,
        label: o.label,
        description: o.description,
        recommended: o.recommended === true,
      })),
    };
  });
  return {
    mode: "chat_fallback",
    request_id: `chat-turn-${maxTurn}`,
    session_id: "",
    tool_call_id: null,
    title: questions[0].question,
    questions,
  };
}

/**
 * Normalizes a live `pending_question` record (Tier 1), an explicit structured
 * `herdr-question` block (Tier 2), or a plain-text choice prompt from a finished
 * turn (Tier 3) for the Peek Question Card.
 */
export function normalizePendingQuestion(rawQuestion, entries = [], st = null) {
  if (rawQuestion && typeof rawQuestion === "object" && Array.isArray(rawQuestion.questions) && rawQuestion.questions.length > 0) {
    const questions = rawQuestion.questions
      .filter((q) => q && typeof q === "object" && q.id)
      .map((q) => ({
        id: String(q.id),
        header: q.header ? String(q.header).trim() : null,
        question: String(q.question || q.header || q.id).trim(),
        multi_select: Boolean(q.multi_select),
        required: Boolean(q.required),
        allow_custom: q.allow_custom !== undefined ? Boolean(q.allow_custom) : true,
        custom_field_id: q.custom_field_id ? String(q.custom_field_id) : null,
        other_sentinel: q.other_sentinel ? String(q.other_sentinel) : null,
        field_type: String(q.field_type || (q.multi_select ? "array" : "string")),
        default_value: q.default_value ?? null,
        options: Array.isArray(q.options)
          ? q.options
              .filter((o) => o && typeof o === "object" && o.value !== undefined)
              .map((o) => ({
                value: String(o.value),
                label: String(o.label ?? o.value),
                description: o.description ? String(o.description).trim() : null,
                recommended: o.recommended === true,
              }))
          : [],
      }));
    if (questions.length > 0) {
      return {
        mode: "elicitation",
        request_id: String(rawQuestion.request_id || "q-live"),
        session_id: String(rawQuestion.session_id || ""),
        tool_call_id: rawQuestion.tool_call_id ? String(rawQuestion.tool_call_id) : null,
        title: String(rawQuestion.title || questions[0].question),
        questions,
      };
    }
  }
  const structured = extractStructuredBlockQuestion(entries, st);
  if (structured) return structured;
  return extractChatFallbackQuestion(entries, st);
}

function isRecommendedOption(opt) {
  if (opt?.recommended === true) return true;
  const hay = `${opt?.label ?? ""} ${opt?.description ?? ""}`;
  return /\(recommended\)|（推荐）|\brecommended\b|推荐/i.test(hay);
}

/**
 * Builds initial selection draft state for a normalized `pending_question`,
 * pre-selecting `default_value` or the `(Recommended)` / first option on single-select questions.
 */
export function createQuestionDraft(questionObj) {
  const byId = {};
  const list = Array.isArray(questionObj?.questions) ? questionObj.questions : [];
  for (const q of list) {
    let selected = [];
    let customText = "";
    if (q.default_value !== null && q.default_value !== undefined) {
      if (Array.isArray(q.default_value)) {
        selected = q.default_value.map(String);
      } else if (typeof q.default_value === "boolean") {
        selected = [q.default_value ? "true" : "false"];
      } else if (q.options.length > 0) {
        selected = [String(q.default_value)];
      } else {
        customText = String(q.default_value);
      }
    } else if (!q.multi_select && q.options.length > 0) {
      const rec = q.options.find(isRecommendedOption) ?? q.options[0];
      if (rec) selected = [rec.value];
    }
    byId[q.id] = { selected, customText };
  }
  return {
    requestId: questionObj?.request_id ?? "",
    stepIndex: 0,
    answers: byId,
  };
}

/**
 * Returns true when a question item has at least one selected option or non-empty custom answer
 * (or is optional with non-empty submission across the form).
 */
export function isQuestionItemAnswered(q, entryDraft) {
  const custom = String(entryDraft?.customText ?? "").trim();
  const sel = Array.isArray(entryDraft?.selected) ? entryDraft.selected.filter(Boolean) : [];
  return sel.length > 0 || custom.length > 0;
}

/**
 * Builds the submission payload (`{ mode: "elicitation", content }` or `{ mode: "chat_fallback", text }`)
 * from the user's selections and custom write-ins, or `null` if required answers are missing.
 */
export function buildQuestionSubmission(questionObj, draft) {
  if (!questionObj || !Array.isArray(questionObj.questions) || questionObj.questions.length === 0) {
    return null;
  }
  const answers = draft?.answers ?? {};
  let anyProvided = false;
  for (const q of questionObj.questions) {
    const answered = isQuestionItemAnswered(q, answers[q.id]);
    if (answered) anyProvided = true;
    if (q.required && !answered) return null;
  }
  if (!anyProvided) return null;

  if (questionObj.mode === "chat_fallback") {
    const lines = [];
    for (const q of questionObj.questions) {
      const d = answers[q.id] ?? {};
      const custom = String(d.customText ?? "").trim();
      const sel = Array.isArray(d.selected) ? d.selected.filter(Boolean) : [];
      const chosen = !q.multi_select && custom
        ? custom
        : [...sel, ...(custom ? [custom] : [])].join("; ");
      if (!chosen) continue;
      if (questionObj.questions.length === 1) {
        lines.push(chosen);
      } else {
        lines.push(`${q.question}\n→ ${chosen}`);
      }
    }
    const text = lines.join("\n\n").trim();
    return text ? { mode: "chat_fallback", text } : null;
  }

  const content = {};
  for (const q of questionObj.questions) {
    const d = answers[q.id] ?? {};
    const custom = String(d.customText ?? "").trim();
    const sel = Array.isArray(d.selected) ? d.selected.filter(Boolean) : [];

    if (q.multi_select) {
      if (sel.length > 0) {
        content[q.id] = sel;
      } else if (custom && q.other_sentinel) {
        content[q.id] = [q.other_sentinel];
      }
      if (custom) {
        if (q.custom_field_id) {
          content[q.custom_field_id] = custom;
        } else if (sel.length === 0) {
          content[q.id] = [custom];
        }
      }
      continue;
    }

    if (custom) {
      if (q.custom_field_id) {
        content[q.custom_field_id] = custom;
        if (q.other_sentinel) {
          content[q.id] = q.other_sentinel;
        }
      } else if (q.field_type === "integer" && /^-?\d+$/.test(custom)) {
        content[q.id] = Number.parseInt(custom, 10);
      } else if (q.field_type === "number" && Number.isFinite(Number(custom))) {
        content[q.id] = Number(custom);
      } else {
        content[q.id] = custom;
      }
    } else if (sel.length > 0) {
      const first = sel[0];
      if (q.field_type === "boolean") {
        content[q.id] = first === "true";
      } else if (q.field_type === "integer" && /^-?\d+$/.test(first)) {
        content[q.id] = Number.parseInt(first, 10);
      } else if (q.field_type === "number" && Number.isFinite(Number(first))) {
        content[q.id] = Number(first);
      } else {
        content[q.id] = first;
      }
    }
  }
  return { mode: "elicitation", content };
}
