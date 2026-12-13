// Pure helpers for turning a CLI session's resume command into `tab.new` args.

/**
 * Splits a shell-quoted resume command string into an argv array.
 * Handles POSIX single quotes (`'a'\''b'`), double quotes (`"a \"b\""`), and
 * preserves Windows backslashes inside double quotes unless escaping `"` or `\`.
 */
export function parseResumeCommandArgv(command) {
  const src = String(command ?? "").trim();
  if (!src) return [];
  const argv = [];
  let cur = "";
  let hasToken = false;
  let quote = null;

  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    if (quote === "'") {
      if (ch === "'") {
        quote = null;
      } else {
        cur += ch;
      }
      continue;
    }
    if (quote === '"') {
      if (ch === '"') {
        quote = null;
      } else if (ch === "\\" && i + 1 < src.length && (src[i + 1] === '"' || src[i + 1] === "\\")) {
        cur += src[++i];
      } else {
        cur += ch;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      hasToken = true;
      continue;
    }
    if (ch === "\\" && i + 1 < src.length && (src[i + 1] === "'" || src[i + 1] === '"' || src[i + 1] === " ")) {
      cur += src[++i];
      hasToken = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (hasToken) {
        argv.push(cur);
        cur = "";
        hasToken = false;
      }
      continue;
    }
    cur += ch;
    hasToken = true;
  }

  if (hasToken) {
    argv.push(cur);
  }
  return argv;
}

/**
 * Builds `tab.new` arguments to resume a historical CLI agent session in a new tab.
 */
export function buildSessionResumeTabArgs({ resumeCommand, agentName, space, cwd } = {}) {
  const argv = parseResumeCommandArgv(resumeCommand);
  if (argv.length === 0) return null;
  const args = { argv };
  const name = String(agentName ?? "").trim();
  if (name) args.name = name;
  const sp = String(space ?? "").trim();
  if (sp) args.space = sp;
  const folder = String(cwd ?? "").trim();
  if (folder) args.folder = folder;
  return args;
}
