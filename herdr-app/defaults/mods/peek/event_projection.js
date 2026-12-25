// Pure projection of Core's durable communication event stream (`h2 message read`)
// into structured conversation-view cards, plus helpers for shared queue commands.
// Kept dependency-free so both the Peek view and Bun unit tests can import it.

const RECEIPT_KINDS = new Set([
  "message.delivered",
  "turn.started",
  "message.completed",
  "message.failed",
  "message.cancelled",
  "message.unknown",
  "message.recovery_required",
  "message.recovered",
  "message.acknowledged",
]);

const CANCELLABLE_STATUSES = new Set(["accepted", "queued", "delivered", "started", "unknown", "recovery_required"]);
const INTERRUPTIBLE_STATUSES = new Set(["delivered", "started", "unknown", "recovery_required"]);
const RETRYABLE_STATUSES = new Set(["failed", "cancelled", "unknown", "recovery_required"]);

function asObject(value) {
  return value && typeof value === "object" && !Array.isArray(value) ? value : {};
}

function asString(value) {
  return typeof value === "string" ? value : value == null ? "" : String(value);
}

function firstNonEmpty(...values) {
  for (const value of values) {
    if (typeof value === "string" && value.trim()) return value.trim();
    if (typeof value === "number" && Number.isFinite(value)) return String(value);
  }
  return "";
}

function eventKindOf(event) {
  return asString(event?.kind || event?.event_kind || event?.eventKind || event?.type || "event");
}

function eventPayloadOf(event) {
  return asObject(event?.payload ?? event?.data);
}

function eventSeqOf(event) {
  const n = Number(event?.seq ?? event?.sequence ?? 0);
  return Number.isFinite(n) ? Math.max(0, Math.floor(n)) : 0;
}

function eventIdOf(event, seq) {
  return firstNonEmpty(event?.event_id, event?.eventId, event?.id) || `evt-seq-${seq}`;
}

function eventTimeOf(event, payload) {
  const raw = event?.created_at ?? event?.createdAt ?? event?.ts_ms ?? payload?.created_at ?? payload?.createdAt ?? 0;
  const n = Number(raw);
  return Number.isFinite(n) ? Math.max(0, n) : 0;
}

/**
 * Detects missing sequence numbers between `afterSeq` (exclusive) and the
 * returned events. Events are sorted by `seq`; duplicate/out-of-order entries
 * are tolerated without inventing gaps.
 */
export function detectSequenceGap(events, afterSeq = 0) {
  const list = Array.isArray(events) ? events : [];
  const sorted = list
    .map((event) => ({ event, seq: eventSeqOf(event) }))
    .filter((entry) => entry.seq > 0)
    .sort((a, b) => a.seq - b.seq);
  let expected = Math.max(0, Number(afterSeq) || 0) + 1;
  for (const entry of sorted) {
    if (entry.seq > expected) {
      return {
        hasGap: true,
        gapFrom: expected,
        gapTo: entry.seq,
        missing: entry.seq - expected,
      };
    }
    if (entry.seq >= expected) expected = entry.seq + 1;
  }
  return { hasGap: false, gapFrom: null, gapTo: null, missing: 0 };
}

function isQuestionEvent(kind, payload) {
  const lowerKind = kind.toLowerCase();
  if (lowerKind.startsWith("question.")) return true;
  if (lowerKind.includes("question") && lowerKind.startsWith("message.")) return true;
  const messageKind = firstNonEmpty(payload.message_kind, payload.messageKind, payload.kind).toLowerCase();
  if (messageKind === "question" || messageKind.startsWith("question.")) return true;
  if (payload.question != null || payload.reply_to != null || payload.replyTo != null) return true;
  return false;
}

/** Maps one raw Core event kind to a conversation card type. */
export function classifyEventType(kind, payload = {}) {
  const lower = String(kind ?? "").trim().toLowerCase();
  if (lower.startsWith("artifact.")) return "artifact";
  if (lower === "pair.question" || lower === "pair.proposal") return "question";
  if (lower.startsWith("task.") || lower.startsWith("pair.")) return "task";
  if (isQuestionEvent(lower, asObject(payload))) return "question";
  if (RECEIPT_KINDS.has(lower)) return "receipt";
  if (lower.startsWith("message.") || lower.startsWith("turn.")) return "message";
  if (lower.startsWith("question")) return "question";
  return "message";
}

/** Derives a stable status label from event payload or event kind. */
export function statusForEvent(kind, payload = {}) {
  const p = asObject(payload);
  const explicit = firstNonEmpty(p.status, p.outcome, p.task_status, p.taskStatus);
  if (explicit) return explicit;
  const lower = String(kind ?? "").trim().toLowerCase();
  const map = {
    "message.accepted": "accepted",
    "message.queued": "queued",
    "message.delivered": "delivered",
    "turn.started": "started",
    "message.completed": "completed",
    "message.failed": "failed",
    "message.cancelled": "cancelled",
    "message.unknown": "unknown",
    "message.recovery_required": "recovery_required",
    "message.recovered": "recovered",
    "message.acknowledged": "acknowledged",
    "artifact.created": "created",
    "pair.dispatched": "dispatched",
    "pair.task_status": "updated",
  };
  if (map[lower]) return map[lower];
  const dot = lower.lastIndexOf(".");
  if (dot >= 0 && dot < lower.length - 1) return lower.slice(dot + 1);
  return lower || "unknown";
}

function extractBodyText(payload) {
  const p = asObject(payload);
  const body = p.body;
  if (typeof body === "string" && body.trim()) return body.trim();
  if (body && typeof body === "object") {
    const fromBody = firstNonEmpty(body.text, body.summary, body.message, body.objective);
    if (fromBody) return fromBody;
  }
  const question = p.question;
  if (typeof question === "string" && question.trim()) return question.trim();
  if (question && typeof question === "object") {
    const fromQuestion = firstNonEmpty(question.text, question.title, question.question, question.prompt);
    if (fromQuestion) return fromQuestion;
  }
  return firstNonEmpty(p.text, p.summary, p.message, p.objective, p.detail, p.reason, p.hint);
}

function collectArtifactIds(event, payload) {
  const p = asObject(payload);
  const ids = [];
  const push = (value) => {
    if (typeof value === "string" && value.trim() && !ids.includes(value.trim())) ids.push(value.trim());
  };
  push(p.artifact_id);
  push(p.artifactId);
  if (Array.isArray(p.artifact_refs)) p.artifact_refs.forEach(push);
  if (Array.isArray(p.artifactRefs)) p.artifactRefs.forEach(push);
  const body = asObject(p.body);
  push(body.artifact_id);
  push(body.artifactId);
  if (Array.isArray(body.artifact_refs)) body.artifact_refs.forEach(push);
  if (Array.isArray(event?.artifact_refs)) event.artifact_refs.forEach(push);
  return ids;
}

function targetForEvent(event, payload) {
  const p = asObject(payload);
  const explicit = firstNonEmpty(
    event?.recipient,
    event?.target,
    p.recipient,
    p.target,
    p.to,
    p.worker,
    p.sub_addr,
    p.subAddr,
    p.recipient_id,
  );
  if (explicit) return explicit;
  const source = firstNonEmpty(event?.source);
  const session = firstNonEmpty(event?.session_id, event?.sessionId);
  if (session && source && source !== session) return session;
  return null;
}

/** Computes the actions offered by a card in the conversation view. */
export function actionsForCard(card) {
  const actions = [];
  const type = card?.type;
  const status = String(card?.status ?? "").toLowerCase();
  if (type === "artifact" && card?.artifactId) actions.push("view_artifact");
  if (card?.messageId) {
    if (CANCELLABLE_STATUSES.has(status)) actions.push("cancel");
    if (INTERRUPTIBLE_STATUSES.has(status)) actions.push("interrupt");
    if (RETRYABLE_STATUSES.has(status)) actions.push("retry");
  } else if (RETRYABLE_STATUSES.has(status) && card?.bodyText) {
    actions.push("retry");
  }
  return actions;
}

/** Projects a single Core EventRecord into a structured card. */
export function projectEvent(rawEvent, options = {}) {
  if (!rawEvent || typeof rawEvent !== "object") return null;
  const seq = eventSeqOf(rawEvent);
  const eventId = eventIdOf(rawEvent, seq);
  const kind = eventKindOf(rawEvent);
  const payload = eventPayloadOf(rawEvent);
  const type = classifyEventType(kind, payload);
  const status = statusForEvent(kind, payload);
  const artifactIds = collectArtifactIds(rawEvent, payload);
  const readThrough = Number(options.readThroughSeq ?? 0) || 0;
  const unread = options.unread === true || seq > readThrough;
  const source = firstNonEmpty(rawEvent.source, rawEvent.sender, "core");
  const target = targetForEvent(rawEvent, payload);
  const sessionId = firstNonEmpty(rawEvent.session_id, rawEvent.sessionId, payload.session_id, payload.sessionId) || null;
  const messageId = firstNonEmpty(rawEvent.message_id, rawEvent.messageId, payload.message_id, payload.messageId) || null;
  const taskId = firstNonEmpty(rawEvent.task_id, rawEvent.taskId, payload.task_id, payload.taskId) || null;
  const turnId = firstNonEmpty(rawEvent.turn_id, rawEvent.turnId, payload.turn_id, payload.turnId) || null;
  const taskVersionRaw = payload.task_version ?? payload.taskVersion ?? rawEvent.task_version;
  const taskVersion = taskVersionRaw == null || !Number.isFinite(Number(taskVersionRaw)) ? null : Number(taskVersionRaw);
  const replyTo = firstNonEmpty(payload.reply_to, payload.replyTo) || null;
  const bodyText = extractBodyText(payload);
  const createdAt = eventTimeOf(rawEvent, payload);
  const card = {
    id: eventId,
    eventId,
    event_id: eventId,
    seq,
    type,
    kind: type,
    eventKind: kind,
    status,
    source,
    target,
    sessionId,
    messageId,
    taskId,
    taskVersion,
    turnId,
    replyTo,
    createdAt,
    unread,
    isUnread: unread,
    bodyText,
    text: bodyText,
    aiExtracted: payload.source === "ai_extracted",
    artifactIds,
    artifactId: artifactIds[0] ?? null,
    payload,
    actions: [],
    canContinue: false,
  };
  card.actions = actionsForCard(card);
  card.canContinue = card.actions.length > 0;
  return card;
}

/** Projects a full list of Core events into cards and stream metadata. */
export function projectEvents(events, options = {}) {
  const list = Array.isArray(events) ? events.filter((event) => event && typeof event === "object") : [];
  const sorted = list
    .map((event, index) => ({ event, index, seq: eventSeqOf(event) }))
    .sort((a, b) => (a.seq - b.seq) || (a.index - b.index))
    .map((entry) => entry.event);
  const afterSeq = Math.max(0, Number(options.afterSeq ?? 0) || 0);
  const readThroughSeq = Math.max(0, Number(options.readThroughSeq ?? 0) || 0);
  const cards = sorted.map((event) => projectEvent(event, { readThroughSeq })).filter(Boolean);
  const computedGap = detectSequenceGap(sorted, afterSeq);
  const explicitGap = options.hasGap === true;
  const lastSeq = cards.reduce((max, card) => Math.max(max, card.seq), 0);
  const nextSeq = Math.max(afterSeq, lastSeq, Number(options.nextSeq ?? 0) || 0);
  const gap = explicitGap
    ? {
        hasGap: true,
        gapFrom: computedGap.gapFrom ?? afterSeq + 1,
        gapTo: computedGap.gapTo ?? (cards[0]?.seq ?? nextSeq),
        missing: computedGap.missing || Math.max(0, (cards[0]?.seq ?? afterSeq + 1) - (afterSeq + 1)),
      }
    : computedGap;
  return {
    ok: true,
    degraded: false,
    reason: null,
    error: null,
    cards,
    events: sorted,
    hasGap: gap.hasGap,
    gap,
    nextSeq,
    readThroughSeq,
    unreadCount: cards.filter((card) => card.unread).length,
    hasEvents: cards.length > 0,
  };
}

/** Builds a degraded projection used when the event stream is unavailable. */
export function degradedProjection(reason = "unavailable", error = null, options = {}) {
  const afterSeq = Math.max(0, Number(options.afterSeq ?? 0) || 0);
  const readThroughSeq = Math.max(0, Number(options.readThroughSeq ?? 0) || 0);
  return {
    ok: false,
    degraded: true,
    reason: String(reason || "unavailable"),
    error: error == null ? null : String(error),
    cards: [],
    events: [],
    hasGap: false,
    gap: { hasGap: false, gapFrom: null, gapTo: null, missing: 0 },
    nextSeq: afterSeq,
    readThroughSeq,
    unreadCount: 0,
    hasEvents: false,
  };
}

function parseJsonMaybe(raw) {
  if (raw == null) return { ok: false, value: null, error: "empty output" };
  if (typeof raw === "object") return { ok: true, value: raw, error: null };
  const text = String(raw).trim();
  if (!text) return { ok: false, value: null, error: "empty output" };
  try {
    return { ok: true, value: JSON.parse(text), error: null };
  } catch (err) {
    return { ok: false, value: null, error: String(err?.message ?? err) };
  }
}

function cliErrorMessage(result, fallback) {
  const candidates = [result?.stderr, result?.stdout];
  for (const raw of candidates) {
    const parsed = parseJsonMaybe(raw);
    if (parsed.ok && parsed.value && typeof parsed.value === "object") {
      const err = parsed.value.error;
      if (err && typeof err === "object") {
        const message = firstNonEmpty(err.message, err.hint, err.kind);
        if (message) return message;
      }
      if (typeof err === "string" && err.trim()) return err.trim();
    }
    if (typeof raw === "string" && raw.trim()) return raw.trim();
  }
  return fallback;
}

/**
 * Projects the result of `h2 message read --session <addr> --after <seq> --json`.
 * Accepts either a raw JSON string/object or an exec result `{code, stdout, stderr}`.
 * Empty event lists and parse/command failures degrade gracefully instead of throwing.
 */
export function projectMessageReadResult(input, options = {}) {
  const afterSeq = Math.max(0, Number(options.afterSeq ?? 0) || 0);
  const readThroughSeq = Math.max(0, Number(options.readThroughSeq ?? 0) || 0);
  let payload = input;
  if (typeof input === "string") {
    const parsed = parseJsonMaybe(input);
    if (!parsed.ok) return degradedProjection("parse_error", parsed.error, { afterSeq, readThroughSeq });
    payload = parsed.value;
  } else if (input && typeof input === "object" && ("stdout" in input || "stderr" in input || "code" in input)) {
    const code = input.code;
    if (code !== undefined && Number(code) !== 0) {
      return degradedProjection(
        "command_failed",
        cliErrorMessage(input, `message read failed (exit ${code})`),
        { afterSeq, readThroughSeq },
      );
    }
    const raw = typeof input.stdout === "string" ? input.stdout : input.stdout;
    if (raw && typeof raw === "object") {
      payload = raw;
    } else {
      const parsed = parseJsonMaybe(raw);
      if (!parsed.ok) return degradedProjection("parse_error", parsed.error, { afterSeq, readThroughSeq });
      payload = parsed.value;
    }
  }
  if (!payload || typeof payload !== "object" || !Array.isArray(payload.events)) {
    return degradedProjection("parse_error", "message read response is missing an events array", {
      afterSeq,
      readThroughSeq,
    });
  }
  const projection = projectEvents(payload.events, {
    afterSeq,
    readThroughSeq,
    hasGap: payload.has_gap === true,
    nextSeq: Number(payload.next_seq ?? 0) || 0,
  });
  projection.sessionId = firstNonEmpty(payload.session_id, payload.sessionId) || options.session || null;
  if (!projection.cards.length) {
    return {
      ...projection,
      degraded: true,
      reason: "empty",
      error: null,
      hasEvents: false,
    };
  }
  return projection;
}

// ---------------------------------------------------------------------------
// CLI argument builders and result parsers for the shared Core queue.
// ---------------------------------------------------------------------------

export function buildMessageReadArgs(session, after = 0, options = {}) {
  const args = [
    "message",
    "read",
    "--session",
    String(session ?? ""),
    "--after",
    String(Math.max(0, Number(after) || 0)),
  ];
  if (options.limit != null && Number.isFinite(Number(options.limit))) {
    args.push("--limit", String(Math.max(1, Math.floor(Number(options.limit)))));
  }
  args.push("--json");
  return args;
}

export function buildMessageSendArgs({
  session,
  sender = "ui",
  recipient,
  kind = "message.send",
  text = "",
  body = null,
  taskId = null,
  taskVersion = null,
  replyTo = null,
  idempotencyKey = null,
  allowQueue = true,
  json = true,
} = {}) {
  const args = [
    "message",
    "send",
    "--session",
    String(session ?? recipient ?? ""),
    "--sender",
    String(sender ?? "ui"),
    "--recipient",
    String(recipient ?? session ?? ""),
    "--kind",
    String(kind || "message.send"),
  ];
  if (taskId) args.push("--task", String(taskId));
  if (taskVersion != null && Number.isFinite(Number(taskVersion))) args.push("--version", String(Number(taskVersion)));
  if (replyTo) args.push("--reply-to", String(replyTo));
  if (idempotencyKey) args.push("--idempotency-key", String(idempotencyKey));
  if (allowQueue) args.push("--allow-queue");
  if (body != null) args.push("--body", typeof body === "string" ? body : JSON.stringify(body));
  if (json) args.push("--json");
  const trailing = text == null ? "" : String(text);
  if (trailing) args.push("--", trailing);
  return args;
}

export function buildMessageCancelArgs(session, messageId, options = {}) {
  const args = ["message", "cancel", "--session", String(session ?? ""), "--id", String(messageId ?? "")];
  if (options.source) args.push("--source", String(options.source));
  args.push("--json");
  return args;
}

export function buildMessageInterruptArgs(session, messageId, options = {}) {
  const args = ["message", "interrupt", "--session", String(session ?? ""), "--id", String(messageId ?? "")];
  if (options.source) args.push("--source", String(options.source));
  args.push("--json");
  return args;
}

/** Parses an `h2 ... --json` exec result into `{ ok, code, data, error }`. */
export function parseCliJsonResult(result) {
  if (!result || typeof result !== "object") {
    return { ok: false, code: -1, data: null, error: "empty command result" };
  }
  const code = Number.isFinite(Number(result.code)) ? Number(result.code) : 0;
  if (code !== 0) {
    return { ok: false, code, data: null, error: cliErrorMessage(result, `command failed (exit ${code})`) };
  }
  const parsed = parseJsonMaybe(result.stdout);
  if (!parsed.ok) return { ok: false, code, data: null, error: parsed.error };
  return { ok: true, code, data: parsed.value, error: null };
}

/** Parses `h2 message send --json`, requiring a durable message_id. */
export function parseMessageSendResult(result) {
  const parsed = parseCliJsonResult(result);
  if (!parsed.ok) return { ok: false, unavailable: true, error: parsed.error, data: null, messageId: null, status: null };
  const data = asObject(parsed.data);
  const message = asObject(data.message);
  const messageId = firstNonEmpty(message.message_id, message.messageId, data.message_id, data.messageId);
  if (!messageId) {
    return {
      ok: false,
      unavailable: true,
      error: "message send response is missing a message_id",
      data,
      messageId: null,
      status: null,
    };
  }
  return {
    ok: true,
    unavailable: false,
    error: null,
    data,
    messageId,
    status: firstNonEmpty(data.status, message.status) || "queued",
    duplicate: data.duplicate === true,
  };
}

/** Parses `h2 message cancel|interrupt --json` or `h2 artifact read --json`. */
export function parseMessageCommandResult(result) {
  const parsed = parseCliJsonResult(result);
  if (!parsed.ok) return { ok: false, error: parsed.error, data: null };
  const data = asObject(parsed.data);
  return {
    ok: true,
    error: null,
    data,
    status: firstNonEmpty(data.status, data.outcome) || null,
    outcome: firstNonEmpty(data.outcome) || null,
    phase: firstNonEmpty(data.phase) || null,
    commandId: firstNonEmpty(data.command_id, data.commandId) || null,
  };
}

// ---------------------------------------------------------------------------
// Thin async wrappers around an injected `h2` binding. Every helper catches
// command/transport failures so the conversation view can degrade cleanly.
// ---------------------------------------------------------------------------

export async function readEventStream(h2, terminal, after = 0, readThroughSeq = 0, options = {}) {
  if (typeof h2 !== "function" || !terminal) {
    return degradedProjection("unavailable", "Core queue unavailable", { afterSeq: after, readThroughSeq });
  }
  try {
    const res = await h2(buildMessageReadArgs(terminal, after, options), { timeout: 15000 });
    return projectMessageReadResult(res, { afterSeq: after, readThroughSeq, session: terminal });
  } catch (err) {
    return degradedProjection("unavailable", String(err?.message ?? err), { afterSeq: after, readThroughSeq });
  }
}

export async function sendCoreMessage(h2, terminal, text, options = {}) {
  if (typeof h2 !== "function" || !terminal || !String(text ?? "").trim()) {
    return { ok: false, unavailable: true, error: "Core queue unavailable", data: null, messageId: null, status: null };
  }
  const idempotencyKey = options.idempotencyKey || `ui:${terminal}:${Date.now()}:${options.seq ?? 1}`;
  try {
    const res = await h2(
      buildMessageSendArgs({
        session: terminal,
        sender: options.sender || "ui",
        recipient: options.recipient || terminal,
        kind: options.kind || "message.send",
        text,
        body: options.body ?? null,
        taskId: options.taskId ?? null,
        taskVersion: options.taskVersion ?? null,
        replyTo: options.replyTo ?? null,
        idempotencyKey,
        allowQueue: options.allowQueue !== false,
      }),
      { timeout: 15000 },
    );
    return parseMessageSendResult(res);
  } catch (err) {
    return { ok: false, unavailable: true, error: String(err?.message ?? err), data: null, messageId: null, status: null };
  }
}

export async function cancelCoreMessage(h2, session, messageId) {
  if (typeof h2 !== "function" || !session || !messageId) {
    return { ok: false, error: "Core queue unavailable", data: null };
  }
  try {
    const res = await h2(buildMessageCancelArgs(session, messageId), { timeout: 15000 });
    return parseMessageCommandResult(res);
  } catch (err) {
    return { ok: false, error: String(err?.message ?? err), data: null };
  }
}

export async function interruptCoreMessage(h2, session, messageId) {
  if (typeof h2 !== "function" || !session || !messageId) {
    return { ok: false, error: "Core queue unavailable", data: null };
  }
  try {
    const res = await h2(buildMessageInterruptArgs(session, messageId), { timeout: 15000 });
    return parseMessageCommandResult(res);
  } catch (err) {
    return { ok: false, error: String(err?.message ?? err), data: null };
  }
}

export async function readCoreArtifact(h2, artifactId) {
  if (typeof h2 !== "function" || !artifactId) {
    return { ok: false, error: "Core queue unavailable", data: null };
  }
  try {
    const res = await h2(["artifact", "read", String(artifactId), "--json"], { timeout: 15000 });
    return parseMessageCommandResult(res);
  } catch (err) {
    return { ok: false, error: String(err?.message ?? err), data: null };
  }
}
