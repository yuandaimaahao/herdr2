# Commands

Generated from the built binary's help. Do not edit by hand.
Run `just docs` to refresh it and `just docs-check` to check it.

[Start here](../README.md) for a short tour.

## h2

```text
h2 - hybrid PTY workspace & headless ACP multi-agent runtime

Usage: h2 <command> [options]
       h2               list live agents and terminals

Agents & terminals
  run [--agent A] [--prompt P] [argv|template [task]]
                              start a headless ACP sub-agent (--bg: don't wait)
  ls                          list live terminals and ACP agents (--all: finished too)
  get <a|t>                   show one agent's or terminal's full record
  read <a|t> [--last|--lines N]
                              print rendered transcript (ACP) or screen/history (PTY)
  attach <t>                  follow a live PTY terminal in the shell (Ctrl-\ then d)
  keys <t> <key>...           send named keys (enter, esc, ctrl+c, ...) to a PTY terminal
  kill <a|t>                  terminate an ACP agent or PTY terminal
  rm <a|t>                    remove a finished agent or terminal
  label <a|t> k=v...          set or clear labels (`k=` clears)
  keep <a|t> [--off]          resume crashed/restarted agent or shell

Communicate & control
  send <a|t> [--image F] [--resource F] [--resource-link U] [text]
                              queue ACP prompt/media or paste into PTY (--steer: cancel & deliver next)
  inbox ls|edit|rm <a> ...    inspect, edit, or remove prompts queued in an ACP inbox
  approve <a> [--option ID]   approve a blocked ACP agent's pending permission request
  deny <a> [--option ID]      deny a blocked ACP agent's pending permission request
  answer <a> [--answer T|--content J|--cancel]
                              answer or cancel a blocked ACP agent's pending question prompt
  config <a> --id K (--value V|--bool B)
                              set live ACP model, reasoning effort, fast mode, or session mode
  interrupt <a|t>             send ACP `session/cancel` or PTY interrupt (Esc / Ctrl-C)
  wait <a|t>                  wait until not `working` (--output X, --children any|all)
  put <a|t> <file>            stage a file beside agent or terminal, print path
  handoff <a|t> [--kind K] [--preset P] [--pty] [--into T] [--prompt TEXT]
                              hand off, fork, or merge session context across agents
  checkpoint ls|snap|diff|rollback <a|t>
                              hidden Git ref snapshots, pure turn diffs, and dual rollback
  session ls|read [t]         browse workspace CLI agent sessions & full-access resume commands
  cron ls|create|run|...      schedule recurring or one-shot ACP / CLI agent tasks

Non-agent & files
  exec [--on m] <cmd>         run non-agent command directly; exact stdout/stderr & exit code
  file read|write|edit [--on m] <path>
                              read, atomic-write from stdin, or exact-edit files

More
  templates                   list templates (~/.config/herdr2/templates)
  mcp                         run built-in stdio MCP server (`h2 mcp`)
  events                      follow ordered lifecycle events as JSON lines
  server start|stop|status|restart
                              manage background runtime daemon
  update [--version X|--from <file>]
                              update h2 binary and restart core cleanly
  machine add|ls|login|update|rename|rm
                              manage remote machines over SSH or `--via`
  connect                     JSON-RPC API over stdin/stdout
  drove status|web|probe|...  manage Drove DAG orchestration and Web UI
  skill status|install|ai-install
                              detect coding agents and install bundled Herdr2 skills
  adapter status|install|update
                              inspect, auto-install, or update managed ACP adapters
  ai status|settings-set|test manage shared Core AI assistant & cache stats
  im status|add|login|...     manage native IM bots (Feishu/Lark, WeChat, QQ, Telegram)
  gateway status|enable|pair|...
                              manage remote HTTP/WebSocket gateway for Android phone & tablet clients
  pair bind|dispatch|rebase|... 1-to-1 Master/Sub-Agent pairing & review
  worktree preflight|merge <a|t>
                              diagnose and merge isolated session worktrees back into origin
  schema                      print OpenRPC 1.3.2 JSON Schema

<a> / <t> is an agent (`a1`), terminal (`t1`), remote (`machine/a7`), or unique name.
Built-in `--agent` presets: agy, claude, codex, cursor, grok, dsh, opencode, copilot, kimi, qwen, pi, hermes, glm, zcode, trae, qodercn, codebuddy.
Options: --json (default when piped except read/file read/exec), -V --version, --licenses.
Per command: h2 <command> --help
Settings: ~/.config/herdr2/config.toml (Windows: %APPDATA%\herdr2\config.toml) (default_permissions, inject_mcp, [agents]).
Agent manual: h2 --skill
```

## h2 adapter

```text
Inspect, install, or update managed ACP adapters (`status`, `install`, `update`)

Usage: h2 adapter [OPTIONS] <COMMAND>

Commands:
  status   Inspect managed ACP adapters, companion CLIs, installation source, and versions
  install  Download and install missing managed ACP adapters from the official ACP Registry
  update   Refresh the official ACP Registry and update managed ACP adapters to the latest version
  config   Update ACP detection & runtime configuration in config.toml
  help     Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 adapter config

```text
Update ACP detection & runtime configuration in config.toml

Usage: h2 adapter config [OPTIONS]

Options:
      --auto-install <BOOL>         Automatically install missing managed ACP adapters (`true` or `false`) [possible values: true, false]
      --json                        JSON output even in a terminal
      --registry-url <URL>          Custom ACP Registry index URL
      --clear-registry-url          Reset `acp_registry_url` back to the official ACP Registry default
      --default-permissions <MODE>  Default ACP permission policy (`approve-reads`, `approve-all`, `ask`, `deny-all`) [possible values: approve-all, approve-reads, deny-all, ask]
      --inject-mcp <BOOL>           Auto-inject the built-in `herdr2` MCP server into ACP sessions (`true` or `false`) [possible values: true, false]
      --on <MACHINE>                Target remote machine (`h2 machine ls`)
  -h, --help                        Print help
```

## h2 adapter install

```text
Download and install missing managed ACP adapters from the official ACP Registry

Usage: h2 adapter install [OPTIONS] [PRESETS]...

Arguments:
  [PRESETS]...  Specific preset(s) to install (`claude`, `codex`, `pi`, `glm`)

Options:
      --all           Install all managed ACP adapters
      --json          JSON output even in a terminal
      --detected      Only install adapters for companion CLIs detected on PATH
      --force         Force re-install even if already installed
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 adapter status

```text
Inspect managed ACP adapters, companion CLIs, installation source, and versions

Usage: h2 adapter status [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --refresh       Refresh the official ACP Registry index before reporting latest versions
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 adapter update

```text
Refresh the official ACP Registry and update managed ACP adapters to the latest version

Usage: h2 adapter update [OPTIONS] [PRESETS]...

Arguments:
  [PRESETS]...  Specific preset(s) to update (`claude`, `codex`, `pi`, `glm`)

Options:
      --all           Update all managed ACP adapters
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 ai

```text
Inspect or configure the shared Core AI assistant (`ai status`, `ai settings-set`, `ai test`)

Usage: h2 ai [OPTIONS] <COMMAND>

Commands:
  status             Show shared Core AI assistant status, configuration, and KV-cache metrics
  settings-set       Update shared Core AI assistant settings from a JSON file
  models             Fetch available models from an AI endpoint (/models, OpenAI or Claude protocol)
  test               Test the shared Core AI assistant URL and API key
  probe-prompt-mode  Clear prior prompt-cache detection records, set prompt mode to auto, and re-detect shared-prefix vs compact mode
  handoff-recommend  Recommend a complementary target provider, handoff mode, and note for an upstream session
  briefing           Aggregate local & remote agents and Drove runs into a priority catch-up briefing
  summarize-agent    Generate or refresh a concise semantic title and progress micro-summary for an agent or terminal
  commit-message     Generate a concise Git commit message for uncommitted changes using Core AI
  polish-prompt      Polish a rough user prompt into a clearer, more structured prompt for an ACP or CLI agent
  predict-prompt     Predict contextual follow-up prompts or inline draft completions for an ACP or CLI agent
  help               Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 ai briefing

```text
Aggregate local & remote agents and Drove runs into a priority catch-up briefing

Usage: h2 ai briefing [OPTIONS]

Options:
      --json                         JSON output even in a terminal
      --on <ON>                      Target remote machine (`h2 machine ls`)
      --lang <LANG>                  Preferred language (`zh-CN` / `en`)
      --away-minutes <AWAY_MINUTES>  Away duration in minutes (optional context for executive headline)
      --no-ai                        Return deterministic aggregation only without calling Core AI
  -h, --help                         Print help
```

## h2 ai commit-message

```text
Generate a concise Git commit message for uncommitted changes using Core AI

Usage: h2 ai commit-message [OPTIONS]

Options:
      --cwd <CWD>    Git repository directory (defaults to current working directory)
      --json         JSON output even in a terminal
      --on <ON>      Target remote machine (`h2 machine ls`)
      --lang <LANG>  Preferred language (`zh-CN` / `en`)
      --no-ai        Return deterministic fallback without calling Core AI
  -h, --help         Print help
```

## h2 ai handoff-recommend

```text
Recommend a complementary target provider, handoff mode, and note for an upstream session

Usage: h2 ai handoff-recommend [OPTIONS] <SOURCE>

Arguments:
  <SOURCE>  Source agent or terminal (`a1`, `t1`, name, or `machine/a1`)

Options:
      --installed <INSTALLED>  Installed presets available on the target machine (repeatable or comma-separated)
      --json                   JSON output even in a terminal
      --lang <LANG>            Caller UI language (`zh` / `en`)
  -h, --help                   Print help
```

## h2 ai models

```text
Fetch available models from an AI endpoint (/models, OpenAI or Claude protocol)

Usage: h2 ai models [OPTIONS]

Options:
      --file <FILE>   
      --json          JSON output even in a terminal
      --url <URL>     
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
      --consume       Delete `--file` right after reading it
  -h, --help          Print help
```

## h2 ai polish-prompt

```text
Polish a rough user prompt into a clearer, more structured prompt for an ACP or CLI agent

Usage: h2 ai polish-prompt [OPTIONS] <PROMPT>

Arguments:
  <PROMPT>  Draft prompt text to polish

Options:
      --json               JSON output even in a terminal
      --target <TARGET>    Optional target agent or terminal (`a1`, `t1`, name, or `machine/a1`)
      --kind <KIND>        Target agent kind (`acp` or `cli`)
      --context <CONTEXT>  Optional extra context hint (workspace or task summary)
      --lang <LANG>        Preferred language (`zh-CN` / `en`)
      --on <ON>            Target remote machine (`h2 machine ls`)
  -h, --help               Print help
```

## h2 ai predict-prompt

```text
Predict contextual follow-up prompts or inline draft completions for an ACP or CLI agent

Usage: h2 ai predict-prompt [OPTIONS] [DRAFT]

Arguments:
  [DRAFT]  Optional partial draft prompt to complete (omit for next-turn prediction)

Options:
      --json               JSON output even in a terminal
      --target <TARGET>    Optional target agent or terminal (`a1`, `t1`, name, or `machine/a1`)
      --kind <KIND>        Target agent kind (`acp` or `cli`)
      --context <CONTEXT>  Optional extra context hint (workspace or task summary)
      --lang <LANG>        Preferred language (`zh-CN` / `en`)
      --max <MAX>          Maximum number of suggestions (1..=3)
      --fresh              Bypass local cache and generate fresh alternatives
      --on <ON>            Target remote machine (`h2 machine ls`)
  -h, --help               Print help
```

## h2 ai probe-prompt-mode

```text
Clear prior prompt-cache detection records, set prompt mode to auto, and re-detect shared-prefix vs compact mode

Usage: h2 ai probe-prompt-mode [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 ai settings-set

```text
Update shared Core AI assistant settings from a JSON file

Usage: h2 ai settings-set [OPTIONS] --file <FILE>

Options:
      --file <FILE>   
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
      --consume       Delete the input JSON file right after reading it (safe for API keys)
  -h, --help          Print help
```

## h2 ai status

```text
Show shared Core AI assistant status, configuration, and KV-cache metrics

Usage: h2 ai status [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 ai summarize-agent

```text
Generate or refresh a concise semantic title and progress micro-summary for an agent or terminal

Usage: h2 ai summarize-agent [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Target agent or terminal (`a1`, `t1`, name, or `machine/a1`)

Options:
      --json         JSON output even in a terminal
      --lang <LANG>  Preferred language (`zh-CN` / `en`)
      --no-ai        Return deterministic summary only without calling Core AI
  -h, --help         Print help
```

## h2 ai test

```text
Test the shared Core AI assistant URL and API key

Usage: h2 ai test [OPTIONS]

Options:
      --file <FILE>    
      --json           JSON output even in a terminal
      --url <URL>      
      --model <MODEL>  
      --on <MACHINE>   Target remote machine (`h2 machine ls`)
      --consume        Delete `--file` right after reading it
  -h, --help           Print help
```

## h2 answer

```text
Answer or cancel a blocked agent's pending ACP question prompt

Usage: h2 answer [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
  -a, --answer <TEXT>   Plain-text answer (option number, option label, or custom free-form reply)
      --json            JSON output even in a terminal
      --content <JSON>  Structured JSON object mapping question field IDs to selected/custom values
      --cancel          Cancel / dismiss the pending question prompt without answering
  -h, --help            Print help
```

## h2 approve

```text
Approve a blocked agent's pending ACP permission request

Usage: h2 approve [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json             JSON output even in a terminal
      --option <OPTION>  Explicit ACP permission `optionId` to choose (default: first matching option)
  -h, --help             Print help
```

## h2 attach

```text
Follow live output of an interactive PTY terminal (Ctrl-\ then d detaches)

Usage: h2 attach [OPTIONS] [TERMINAL]

Arguments:
  [TERMINAL]  The terminal: `t7`, a name, or `machine/t7`

Options:
      --json               JSON output even in a terminal
      --observe            Watch only: never type or resize
      --history <HISTORY>  Scrollback lines to show first (main screen only) [default: 0]
  -h, --help               Print help
```

## h2 checkpoint

```text
Hidden Git ref checkpoints, pure turn diffs, and session/workspace rollback (`ls`, `snap`, `diff`, `rollback`)

Usage: h2 checkpoint [OPTIONS] <COMMAND>

Commands:
  ls        List hidden Git ref checkpoints and workspace isolation state
  snap      Manually capture a checkpoint for an agent or terminal (defaults to current pane/agent)
  diff      Show the pure authored diff between two checkpoints
  rollback  Roll back session state (and optionally workspace files) to an earlier turn
  bisect    Locate which checkpoint turn most likely introduced a bug or regression
  help      Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 checkpoint bisect

```text
Locate which checkpoint turn most likely introduced a bug or regression

Usage: h2 checkpoint bisect [OPTIONS] --query <QUERY> <TARGET>

Arguments:
  <TARGET>  Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name

Options:
      --json           JSON output even in a terminal
      --query <QUERY>  Symptom or regression query (e.g. "which turn broke auth tests?")
      --lang <LANG>    Caller UI language (`zh` / `en`)
  -h, --help           Print help
```

## h2 checkpoint diff

```text
Show the pure authored diff between two checkpoints

Usage: h2 checkpoint diff [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name

Options:
      --from <FROM>  Starting checkpoint turn (defaults to highest snapshot before `to`)
      --json         JSON output even in a terminal
      --to <TO>      Ending checkpoint turn (defaults to latest checkpoint)
  -h, --help         Print help
```

## h2 checkpoint ls

```text
List hidden Git ref checkpoints and workspace isolation state

Usage: h2 checkpoint ls [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 checkpoint rollback

```text
Roll back session state (and optionally workspace files) to an earlier turn

Usage: h2 checkpoint rollback [OPTIONS] --to <TO> <TARGET>

Arguments:
  <TARGET>  Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name

Options:
      --json      JSON output even in a terminal
      --to <TO>   Target checkpoint turn (`0` = baseline before turn 1)
      --no-files  Rewind conversation memory only; keep current workspace files intact
      --confirm   Confirm destructive file restore on a main checkout or with co-located idle shells
  -h, --help      Print help
```

## h2 checkpoint snap

```text
Manually capture a checkpoint for an agent or terminal (defaults to current pane/agent)

Usage: h2 checkpoint snap [OPTIONS] [TARGET]

Arguments:
  [TARGET]  Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name

Options:
      --json           JSON output even in a terminal
      --label <LABEL>  Optional bookmark label recorded alongside this checkpoint
  -h, --help           Print help
```

## h2 config

```text
Configure a live ACP session option (model, reasoning effort, fast mode, session mode)

Usage: h2 config [OPTIONS] --id <ID> <AGENT>

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`

Options:
      --id <ID>        Option id to set (e.g. `model`, `reasoning_effort`, `fast-mode`, `mode`)
      --json           JSON output even in a terminal
      --value <VALUE>  String option value (for select options such as model, reasoning effort, or mode)
      --bool <BOOL>    Boolean option value (`true` or `false`, e.g. for `fast-mode`) [possible values: true, false]
  -h, --help           Print help
```

## h2 connect

```text
Speak the protocol over stdin/stdout (`ssh box herdr2 connect`)

Usage: h2 connect [OPTIONS]

Options:
      --json               JSON output even in a terminal
      --session <SESSION>  The h2 session to reach, like H2_SESSION (one command that reads the same in sh, cmd and PowerShell)
  -h, --help               Print help
```

## h2 cron

```text
Schedule recurring or one-shot tasks for ACP or CLI agents (`ls`, `create`, `edit`, `pause`, `resume`, `run`, `cancel`, `rm`, `runs`, `output`, `status`)

Usage: h2 cron [OPTIONS] <COMMAND>

Commands:
  ls                 List scheduled jobs (use `--all` to include paused and completed jobs) [alias: list]
  get                Show one scheduled job's full definition and live status
  create             Create a scheduled job targeting an ACP agent (`--kind acp`) or CLI agent (`--kind cli`) [alias: add]
  edit               Edit an existing scheduled job
  pause              Pause a scheduled job without deleting it
  resume             Resume a paused or completed job
  run                Trigger a task immediately (by task number `#1`/`1`, job ID, prefix, or exact name)
  cancel             Cancel a job's live in-flight run without modifying its schedule
  rm                 Remove a scheduled job and its archived outputs [aliases: remove, delete]
  runs               Show durable execution history across all jobs or for one job (use `--trash` for recycle bin) [alias: history]
  run-trash          Move one finished run, all finished runs of a job, or all finished runs into the recycle bin
  run-restore        Restore one trashed run, all trashed runs of a job, or all trashed runs from the recycle bin
  run-purge          Permanently delete a trashed run record and its archived Markdown output file
  runs-empty-trash   Permanently delete all trashed runs (or one job's trashed runs) and their archived output files
  output             Print the full archived Markdown output of a run (or a job's latest run)
  status             Check scheduler status, active runs, and next due job
  tick               Evaluate due jobs once right now (optionally waiting for dispatched runs to finish)
  optimize-schedule  Parse and optimize a natural-language or cron schedule description via Core AI
  help               Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 cron cancel

```text
Cancel a job's live in-flight run without modifying its schedule

Usage: h2 cron cancel [OPTIONS] <JOB>

Arguments:
  <JOB>  Job ID, unique ID prefix, or exact name

Options:
      --json             JSON output even in a terminal
      --reason <REASON>  Optional cancellation note
      --on <MACHINE>     Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help             Print help
```

## h2 cron create

```text
Create a scheduled job targeting an ACP agent (`--kind acp`) or CLI agent (`--kind cli`)

Usage: h2 cron create [OPTIONS] <SCHEDULE> [PROMPT] [-- <ARGV>...]

Arguments:
  <SCHEDULE>
          Schedule: natural language (`'每天早上9点'`, `'工作日 9:30'`, `'每30分钟'`, `'10分钟后'`, `'every monday 9am'`), 5-field cron (`'0 9 * * *'`), or ISO-8601 timestamp

  [PROMPT]
          Optional prompt or task instruction delivered to the agent on each run

  [ARGV]...
          Explicit command argv after `--` overriding preset defaults

Options:
      --json
          JSON output even in a terminal

      --name <NAME>
          Optional human-friendly job name

      --kind <KIND>
          Target execution plane: `acp` (headless ACP agent, default) or `cli` (PTY CLI agent)

          Possible values:
          - acp: Headless structured ACP agent (`a*`)
          - cli: Interactive PTY CLI agent or shell command (`t*`)
          
          [default: acp]

      --agent <AGENT>
          Built-in agent preset (`claude`, `codex`, `agy`, `hermes`, `zcode`, ...) or template name

      --line <LINE>
          Shell command line for `--kind cli` jobs (e.g. `claude -p "check build"` or a script)

      --cwd <CWD>
          Working directory for the scheduled run

      --model <MODEL>
          Optional model override

      --effort <EFFORT>
          Optional reasoning effort override (`low`, `medium`, `high`, ...)

      --mode <MODE>
          Optional ACP session mode override

      --permissions <PERMISSIONS>
          ACP permission policy (`approve-all` by default for unattended cron runs)
          
          [possible values: approve-all, approve-reads, deny-all, ask]

      --system-prompt <SYSTEM_PROMPT>
          Optional ACP system prompt override

      --no-mcp
          Disable built-in `herdr2` MCP injection on ACP runs

      --env <KEY=VAL>
          Extra environment variables (`KEY=VAL`, repeatable)

      --label <KEY=VALUE>
          Extra labels on spawned agents/terminals (`key=value`, repeatable)

      --target <TARGET>
          Dispatch prompt into an existing live agent (`a*`) or terminal (`t*`) / name instead of spawning

      --keep-session
          Keep freshly spawned session alive after the run finishes for inspection

      --reuse-session
          Reuse a dedicated warm session across runs (auto-respawns if exited)

      --continuity
          Inject this job's previous run output into the next prompt

      --context-from <JOB>
          Inject the latest output from another job ID/name into this job's prompt (repeatable)

      --repeat <REPEAT>
          Optional repeat limit (omit for unlimited recurring runs)

      --timezone <TIMEZONE>
          Timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`)

      --grace-minutes <GRACE_MINUTES>
          Catch-up grace window override in minutes (`0` = never catch up, max 1440)

      --catch-up <CATCH_UP>
          Whether overdue recurring runs past grace catch up once (`on`) or skip (`off`)
          
          [possible values: on, off]

      --timeout <TIMEOUT>
          Per-run execution timeout in seconds (`0` = unlimited, default 600)

      --notify-im <ACCOUNT>
          Herdr2 IM bot account ID (e.g. `feishu` or `auto`) to auto-notify after runs

      --notify-im-peer <PEER_ID>
          IM peer/chat ID (e.g. Feishu `oc_...` or `ou_...`) for post-run notifications (defaults to last active peer)

      --notify-im-on <always|failure|off>
          When to auto-notify via IM: `always` (default when IM target set), `failure`, or `off`

      --paused
          Create paused without scheduling `next_run_at`

      --paused-reason <PAUSED_REASON>
          Audit reason recorded when creating with `--paused`

      --on <MACHINE>
          Target execution device (`h2 machine ls`, or `local`)
          
          [alias: --device]

  -h, --help
          Print help (see a summary with '-h')
```

## h2 cron edit

```text
Edit an existing scheduled job

Usage: h2 cron edit [OPTIONS] <JOB> [-- <ARGV>...]

Arguments:
  <JOB>
          Job ID, unique ID prefix, or exact name

  [ARGV]...
          Replace command argv after `--`

Options:
      --json
          JSON output even in a terminal

      --schedule <SCHEDULE>
          

      --prompt <PROMPT>
          

      --name <NAME>
          

      --kind <KIND>
          Possible values:
          - acp: Headless structured ACP agent (`a*`)
          - cli: Interactive PTY CLI agent or shell command (`t*`)

      --agent <AGENT>
          

      --line <LINE>
          

      --cwd <CWD>
          

      --model <MODEL>
          

      --effort <EFFORT>
          

      --mode <MODE>
          

      --permissions <PERMISSIONS>
          [possible values: approve-all, approve-reads, deny-all, ask]

      --system-prompt <SYSTEM_PROMPT>
          

      --no-mcp <NO_MCP>
          [possible values: true, false]

      --target <TARGET>
          

      --keep-session <KEEP_SESSION>
          [possible values: true, false]

      --reuse-session <REUSE_SESSION>
          [possible values: true, false]

      --continuity <CONTINUITY>
          [possible values: true, false]

      --context-from <JOB>
          

      --repeat <REPEAT>
          Repeat count (`0` clears limit back to unlimited)

      --timezone <TIMEZONE>
          

      --grace-minutes <GRACE_MINUTES>
          

      --catch-up <CATCH_UP>
          [possible values: on, off]

      --timeout <TIMEOUT>
          

      --notify-im <ACCOUNT>
          Set Herdr2 IM bot account ID for post-run notifications (pass `""` to clear)

      --notify-im-peer <PEER_ID>
          Set IM peer/chat ID for post-run notifications (pass `""` to clear)

      --notify-im-on <always|failure|off>
          Set IM notification policy: `always`, `failure`, or `off` (pass `""` to clear)

      --on <MACHINE>
          Target execution device (`h2 machine ls`, or `local`)
          
          [alias: --device]

  -h, --help
          Print help (see a summary with '-h')
```

## h2 cron get

```text
Show one scheduled job's full definition and live status

Usage: h2 cron get [OPTIONS] <JOB>

Arguments:
  <JOB>  Job ID, unique ID prefix, task number (`#1`, `<machine>/#1`), or exact name

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron ls

```text
List scheduled jobs (use `--all` to include paused and completed jobs)

Usage: h2 cron ls [OPTIONS]

Options:
      --all           Include paused, completed, and errored jobs
      --json          JSON output even in a terminal
      --here          Only list tasks on this machine without aggregating remote devices
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron optimize-schedule

```text
Parse and optimize a natural-language or cron schedule description via Core AI

Usage: h2 cron optimize-schedule [OPTIONS] <SCHEDULE>

Arguments:
  <SCHEDULE>  Schedule description (natural language or cron expression) to parse and optimize

Options:
      --json                 JSON output even in a terminal
      --timezone <TIMEZONE>  Optional timezone (`local`, `UTC`, `+08:00`, or IANA name like `Asia/Shanghai`)
      --lang <LANG>          Preferred language (`zh-CN` / `en`)
      --on <MACHINE>         Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help                 Print help
```

## h2 cron output

```text
Print the full archived Markdown output of a run (or a job's latest run)

Usage: h2 cron output [OPTIONS] <ID>

Arguments:
  <ID>  Run ID (`r...`) or job ID/name (when `--job` is set or target doesn't start with `r`)

Options:
      --job           Treat `id` explicitly as a job reference and read its latest output
      --json          JSON output even in a terminal
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron pause

```text
Pause a scheduled job without deleting it

Usage: h2 cron pause [OPTIONS] <JOB>

Arguments:
  <JOB>  Job ID, unique ID prefix, or exact name

Options:
      --json             JSON output even in a terminal
      --reason <REASON>  Optional audit reason
      --on <MACHINE>     Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help             Print help
```

## h2 cron resume

```text
Resume a paused or completed job

Usage: h2 cron resume [OPTIONS] <JOB>

Arguments:
  <JOB>  Job ID, unique ID prefix, or exact name

Options:
      --at <AT>       Re-arm next run at an explicit ISO-8601 timestamp
      --json          JSON output even in a terminal
      --run-now       Re-arm to fire immediately on the next tick
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron rm

```text
Remove a scheduled job and its archived outputs

Usage: h2 cron rm [OPTIONS] <JOB>

Arguments:
  <JOB>  Job ID, unique ID prefix, or exact name

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron run

```text
Trigger a task immediately (by task number `#1`/`1`, job ID, prefix, or exact name)

Usage: h2 cron run [OPTIONS] <JOB>

Arguments:
  <JOB>
          Task number (e.g. `#1` or `1`), job ID, unique ID prefix, or exact name

Options:
      --json
          JSON output even in a terminal

      --prompt <PROMPT>
          Optional one-off extra prompt appended for this run

      --mode <MODE>
          Execution mode: `current` (run in current Agent, default inside an Agent) or `new` (spawn a fresh Agent)

          Possible values:
          - current: Execute inside the current Agent session/context (default when invoked from an Agent)
          - new:     Spawn a fresh Agent session according to the task's own configuration

      --new
          Shorthand for `--mode new`: spawn a brand-new Agent session for this task

      --target <TARGET>
          Explicit live Agent (`a*`) or Terminal (`t*`) target when executing in `current` mode

      --wait
          Wait synchronously for this run to complete and print its output

      --on <MACHINE>
          Target execution device (`h2 machine ls`, or `local`)
          
          [alias: --device]

  -h, --help
          Print help (see a summary with '-h')
```

## h2 cron run-purge

```text
Permanently delete a trashed run record and its archived Markdown output file

Usage: h2 cron run-purge [OPTIONS] <RUN_ID>

Arguments:
  <RUN_ID>  Run ID (or unique prefix) to delete permanently

Options:
      --force         Allow deleting an active (non-trashed) finished run directly without moving it to the recycle bin first
      --json          JSON output even in a terminal
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron run-restore

```text
Restore one trashed run, all trashed runs of a job, or all trashed runs from the recycle bin

Usage: h2 cron run-restore [OPTIONS] [RUN_ID]

Arguments:
  [RUN_ID]  Trashed run ID (or unique prefix) to restore

Options:
      --job <JOB>     Restore all trashed runs belonging to this job ID, prefix, or name
      --json          JSON output even in a terminal
      --all           Restore all trashed runs across all jobs
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron run-trash

```text
Move one finished run, all finished runs of a job, or all finished runs into the recycle bin

Usage: h2 cron run-trash [OPTIONS] [RUN_ID]

Arguments:
  [RUN_ID]  Run ID (or unique prefix) to move to the recycle bin

Options:
      --job <JOB>     Move all finished runs of this job ID, prefix, or name to the recycle bin
      --json          JSON output even in a terminal
      --all           Move all finished runs across all jobs to the recycle bin
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron runs

```text
Show durable execution history across all jobs or for one job (use `--trash` for recycle bin)

Usage: h2 cron runs [OPTIONS] [JOB]

Arguments:
  [JOB]  Optional job ID, prefix, task number (`#1`, `<machine>/#1`), or name filter

Options:
      --json           JSON output even in a terminal
      --limit <LIMIT>  Maximum rows to display (1..=500, default 20) [default: 20]
      --trash          Show trashed runs in the recycle bin instead of active history
      --here           Only list runs on this machine without aggregating remote devices
      --on <MACHINE>   Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help           Print help
```

## h2 cron runs-empty-trash

```text
Permanently delete all trashed runs (or one job's trashed runs) and their archived output files

Usage: h2 cron runs-empty-trash [OPTIONS]

Options:
      --job <JOB>     Optional job ID, prefix, or name filter (omit to empty the entire recycle bin)
      --json          JSON output even in a terminal
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron status

```text
Check scheduler status, active runs, and next due job

Usage: h2 cron status [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 cron tick

```text
Evaluate due jobs once right now (optionally waiting for dispatched runs to finish)

Usage: h2 cron tick [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --wait          Wait for all jobs dispatched by this tick to finish
      --on <MACHINE>  Target execution device (`h2 machine ls`, or `local`) [alias: --device]
  -h, --help          Print help
```

## h2 deny

```text
Deny a blocked agent's pending ACP permission request

Usage: h2 deny [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json             JSON output even in a terminal
      --option <OPTION>  Explicit ACP permission `optionId` to choose (default: first matching option)
  -h, --help             Print help
```

## h2 drove

```text
Manage multi-agent Drove orchestration (`drove status`, `drove web`, `drove settings`, ...)

Usage: h2 drove [OPTIONS] [COMMAND]

Commands:
  worktrees        List worker, reserved, retired and unclaimed worktrees
  gc               Inspect or safely retry pending worktree releases
  recovery         Manage Git recovery snapshots without changing the owner checkout
  candidates       Review a page of pinned patches, risk reasons and batch eligibility
  approve          Merge 1–8 explicitly reviewed candidates from a JSON array of taskId, candidate and reviewId
  ack-notice       Acknowledge the current decision reminder without approving or answering anything
  stats            Summarize task outcomes, cost coverage and measured parallelism
  recap            Resume coordination from a bounded snapshot of blockers, outcomes and recovery options
  diff             Inspect a frozen candidate, a live worktree, or a run-wide file summary
  merge            Integrate the verified candidate on the coordinator branch
  merged           Register a manually integrated commit
  reject           Send the isolated checkout back for rework
  rollback         Discard an unmerged task or revert its isolated landing (preview with --dry-run)
  rebase           Replay a pinned candidate onto the current target branch inside its worktree
  status           Show Drove web server, configured roles, AI status, and active runs
  web              Print or open the Drove Web UI URL in the browser
  runs             List Drove runs (read-only) [alias: ls]
  roles            Show configured Drove roles, models, and routing policy (read-only)
  settings         Read Drove configuration, resolved roles, and AI connection status
  settings-set     Update Drove configuration from a JSON file (removes temp file if requested)
  probe            Probe installed ACP agents and discover their live model & effort options
  ai-test          Test the lightweight AI assistant URL and API key
  roles-ai-config  Use the configured AI assistant model to auto-configure Drove roles, models, candidate strengths, and routing notes
  magpie-test      Test the optional Magpie quota gateway
  use              Set the active default Run ID for subsequent CLI commands
  plan             Create a Drove Run from a YAML/JSON plan file or stdin and launch its DAG
  add              Append one or more tasks to an existing Run
  quick            Quickly launch a single-task Run from the command line
  explore          Start one to eight read-only researcher tasks with structured findings
  wait             Wait for pending coordinator messages, task failures, or Run completion
  inbox            List unread coordinator inbox messages for a Run
  show             Inspect a Run, Task, or Message snapshot by ID
  ack              Acknowledge a coordinator inbox message
  reply            Reply to a worker question or escalation message
  send             Send guidance to a running task worker (or interrupt current turn)
  inspect          Inspect structured diagnostics and recent items for a task or attempt
  takeover         Hold a retained task checkout for direct coordinator edits (or release the hold)
  verify           Verify coordinator edits on a held task as a new attributable attempt
  revert-round     Explicitly restore exact files to the selected attempt's own round start (preview, then apply)
  retry            Retry a task with optional hint or new role/agent/model
  route            Override role/agent/model/effort assignment on a pending/ready task (or switch a running worker's model in place with `--in-place`)
  edit             Edit an unstarted (`pending`/`ready`/`skipped`/`failed`) task's spec, dependencies, isolation, or timeouts in place
  cancel           Cancel a specific task (by ID/key) or an entire Run
  complete         Finalize a Run (runs Run-level verify gate if configured)
  pause            Pause scheduling new tasks in a Run
  resume           Resume a paused Run
  worker           Worker protocol subcommands invoked by spawned worker ACP sessions
  install          Install Drove agent skills (`drove`, `drove-add`, `drove-setup`)
  help             Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 drove ack

```text
Acknowledge a coordinator inbox message

Usage: h2 drove ack [OPTIONS] <MESSAGE_ID>

Arguments:
  <MESSAGE_ID>  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove ack-notice

```text
Acknowledge the current decision reminder without approving or answering anything

Usage: h2 drove ack-notice [OPTIONS] <RUN> <NOTICE>

Arguments:
  <RUN>     Run ID
  <NOTICE>  Notice ID from recap

Options:
      --json     JSON output even in a terminal
      --on <ON>  Target remote machine
  -h, --help     Print help
```

## h2 drove add

```text
Append one or more tasks to an existing Run

Usage: h2 drove add [OPTIONS]

Options:
      --json                 JSON output even in a terminal
      --run <RUN>            Run ID (defaults to `drove use` or latest active run)
      --file <FILE>          
      --stdin                
      --key <KEY>            
      --title <TITLE>        
      --change <CHANGE>      
      --role <ROLE>          
      --deps <DEPS>          
      --verify <VERIFY>      
      --worktree             
      --fork-from <SOURCE>   Warm-fork initial context from `coordinator` or an upstream `<task_key>`
      --channels <CHANNELS>  Subscribe this task to shared contract channels (comma-separated)
      --on <MACHINE>         
  -h, --help                 Print help
```

## h2 drove ai-test

```text
Test the lightweight AI assistant URL and API key

Usage: h2 drove ai-test [OPTIONS]

Options:
      --file <FILE>    
      --json           JSON output even in a terminal
      --url <URL>      
      --model <MODEL>  
      --on <MACHINE>   
      --consume        Delete `--file` right after reading it
  -h, --help           Print help
```

## h2 drove approve

```text
Merge 1–8 explicitly reviewed candidates from a JSON array of taskId, candidate and reviewId

Usage: h2 drove approve [OPTIONS] --file <FILE> <RUN>

Arguments:
  <RUN>  Run ID, optionally prefixed with machine/

Options:
      --file <FILE>      JSON file containing only the selected entries
      --json             JSON output even in a terminal
      --resume <RESUME>  Continue a batch with a fresh review file for its exact remaining items
      --on <ON>          Target remote machine
  -h, --help             Print help
```

## h2 drove cancel

```text
Cancel a specific task (by ID/key) or an entire Run

Usage: h2 drove cancel [OPTIONS] [TARGET]

Arguments:
  [TARGET]  

Options:
      --json          JSON output even in a terminal
      --skip-ok       Detach this cancelled task from downstream pending tasks so downstream tasks are not cascade-skipped
      --run <RUN>     
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove candidates

```text
Review a page of pinned patches, risk reasons and batch eligibility

Usage: h2 drove candidates [OPTIONS] <RUN>

Arguments:
  <RUN>  Run ID, optionally prefixed with machine/

Options:
      --json             JSON output even in a terminal
      --offset <OFFSET>  Start at nextOffset from the previous page [default: 0]
      --on <ON>          Target remote machine
  -h, --help             Print help
```

## h2 drove complete

```text
Finalize a Run (runs Run-level verify gate if configured)

Usage: h2 drove complete [OPTIONS] [RUN]

Arguments:
  [RUN]  Run ID (positional or via `--run`)

Options:
      --json               JSON output even in a terminal
      --run <RUN>          Run ID (equivalent to positional `<RUN>`)
      --summary <SUMMARY>  
      --force              
      --on <MACHINE>       
  -h, --help               Print help
```

## h2 drove diff

```text
Inspect a frozen candidate, a live worktree, or a run-wide file summary

Usage: h2 drove diff [OPTIONS] [TASK]

Arguments:
  [TASK]  Task key or ID

Options:
      --json                 JSON output even in a terminal
      --live                 Read current worktree contents relative to the attempt base
      --attempt [<ATTEMPT>]  Show only the selected attempt's round diff versus its actual round start (default: current delivery attempt)
      --all                  Summarize live files and path overlaps across isolated tasks in this run
      --run <RUN>            Run ID for a task key or --all
      --on <ON>              Target remote machine
  -h, --help                 Print help
```

## h2 drove edit

```text
Edit an unstarted (`pending`/`ready`/`skipped`/`failed`) task's spec, dependencies, isolation, or timeouts in place

Usage: h2 drove edit [OPTIONS] <TASK>

Arguments:
  <TASK>  

Options:
      --file <FILE>                
      --json                       JSON output even in a terminal
      --stdin                      
      --title <TITLE>              
      --target <TARGET>            
      --change <CHANGE>            
      --acceptance <ACCEPTANCE>    
      --constraints <CONSTRAINTS>  
      --ownership <OWNERSHIP>      
      --verify <VERIFY>            
      --deps <DEPS>                
      --clear-deps                 
      --role <ROLE>                
      --worktree                   
      --no-worktree                
      --timeout <TIMEOUT>          
      --no-review                  
      --run <RUN>                  
      --on <MACHINE>               
  -h, --help                       Print help
```

## h2 drove explore

```text
Start one to eight read-only researcher tasks with structured findings

Usage: h2 drove explore [OPTIONS] <TOPIC>...

Arguments:
  <TOPIC>...  One quoted question per independent researcher

Options:
      --cwd <CWD>
          Repository on the target machine
      --json
          JSON output even in a terminal
      --max-concurrency <MAX_CONCURRENCY>
          [default: 4]
      --reuse-researcher
          Opt in to reusing an idle healthy read-only researcher within this explore Run (default starts fresh restricted ACP sessions)
      --wait
          Wait for results or a coordinator decision
      --timeout <TIMEOUT>
          Maximum wait in seconds
      --on <ON>
          Target remote machine
  -h, --help
          Print help
```

## h2 drove gc

```text
Inspect or safely retry pending worktree releases

Usage: h2 drove gc [OPTIONS]

Options:
      --json       JSON output even in a terminal
      --run <RUN>  Limit inventory to one Run
      --on <ON>    Target remote machine (`h2 machine ls`)
      --dry-run    Preview retained worktrees without taking snapshots or releasing files (default)
      --apply      Retry release of known retired checkouts after all safety checks
  -h, --help       Print help
```

## h2 drove inbox

```text
List unread coordinator inbox messages for a Run

Usage: h2 drove inbox [OPTIONS] [RUN]

Arguments:
  [RUN]  Run ID (positional or via `--run`)

Options:
      --json          JSON output even in a terminal
      --run <RUN>     Run ID (equivalent to positional `<RUN>`)
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove inspect

```text
Inspect structured diagnostics and recent items for a task or attempt

Usage: h2 drove inspect [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Task key or ID

Options:
      --json                      JSON output even in a terminal
      --since-read                Show only what changed since your last acknowledged read of the frozen candidate
      --record-read               Acknowledge the current frozen candidate as your latest read
      --candidate <CANDIDATE>     Exact pinned candidate commit, required with --record-read
      --evidence-digest <DIGEST>  Evidence digest from `--since-read`, required to acknowledge provider candidates
      --path <REPO/FILE>          Restrict a `--since-read` delta to one literal repo/file path (display only)
      --compact                   Condensed one-glance projection (identity, status, candidate, check evidence); no transcript
      --section <SECTION>         Return only one evidence slice: verify, review, files, evidence or failure
      --run <RUN>                 Run ID for a task key
      --tail <TAIL>               Number of recent transcript items to return (1..=200, default 30) [default: 30]
      --on <MACHINE>              Target remote machine
  -h, --help                      Print help
```

## h2 drove install

```text
Install Drove agent skills (`drove`, `drove-add`, `drove-setup`)

Usage: h2 drove install [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --target <DIR>  
  -h, --help          Print help
```

## h2 drove magpie-test

```text
Test the optional Magpie quota gateway

Usage: h2 drove magpie-test [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --url <URL>     
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove merge

```text
Integrate the verified candidate on the coordinator branch

Usage: h2 drove merge [OPTIONS] --candidate <CANDIDATE> <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --run <RUN>              Run ID when using a task key
      --on <ON>                Target remote machine
      --candidate <CANDIDATE>  Exact candidate commit or provider digest from h2 drove diff TASK
  -h, --help                   Print help
```

## h2 drove merged

```text
Register a manually integrated commit

Usage: h2 drove merged [OPTIONS] --candidate <CANDIDATE> --commit <COMMIT> <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --run <RUN>              Run ID when using a task key
      --on <ON>                Target remote machine
      --candidate <CANDIDATE>  Exact candidate commit or provider digest from h2 drove diff TASK
      --commit <COMMIT>        Full SHA of the actual commit on the target branch
  -h, --help                   Print help
```

## h2 drove pause

```text
Pause scheduling new tasks in a Run

Usage: h2 drove pause [OPTIONS] [RUN]

Arguments:
  [RUN]  Run ID (positional or via `--run`)

Options:
      --json          JSON output even in a terminal
      --run <RUN>     Run ID (equivalent to positional `<RUN>`)
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove plan

```text
Create a Drove Run from a YAML/JSON plan file or stdin and launch its DAG

Usage: h2 drove plan [OPTIONS]

Options:
      --dry-run
          Validate the complete graph and preview dependencies without starting a run [alias: --validate-only]
      --json
          JSON output even in a terminal
      --file <FILE>
          Plan YAML or JSON file (`{ objective?, maxConcurrency?, verify?, verifyPolicy?, tasks: [...] }` or task list)
      --stdin
          Read plan YAML/JSON from stdin
      --objective <OBJECTIVE>
          Run objective (defaults to plan `objective` or directory name)
      --cwd <CWD>
          Workspace root (defaults to plan cwd, then current working directory)
      --max-concurrency <MAX_CONCURRENCY>
          Maximum parallel workers (1..16)
      --verify <VERIFY>
          Run-level verification command executed on `complete`
      --session <SESSION>
          Override coordinator session address (defaults to `$H2_AGENT_ID` or `$H2_TERMINAL_ID`)
      --on <MACHINE>
          
  -h, --help
          Print help
```

## h2 drove probe

```text
Probe installed ACP agents and discover their live model & effort options

Usage: h2 drove probe [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
      --refresh       Run live ACP initialize+session/new probing instead of quick cache/PATH scan
  -h, --help          Print help
```

## h2 drove quick

```text
Quickly launch a single-task Run from the command line

Usage: h2 drove quick [OPTIONS] <PROMPT>

Arguments:
  <PROMPT>  

Options:
      --json                JSON output even in a terminal
      --role <ROLE>         [default: coder]
      --cwd <CWD>           
      --verify <VERIFY>     
      --worktree            
      --fork-from <SOURCE>  Warm-fork initial context from `coordinator`
      --wait                
      --on <MACHINE>        
  -h, --help                Print help
```

## h2 drove rebase

```text
Replay a pinned candidate onto the current target branch inside its worktree

Usage: h2 drove rebase [OPTIONS] <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --run <RUN>              Run ID when using a task key
      --candidate <CANDIDATE>  Exact pinned candidate. Omit to rebase the current pin
      --delegate               Leave a conflict paused in the isolated worktree and hand it back to a worker
      --on <MACHINE>           Target remote machine
  -h, --help                   Print help
```

## h2 drove recap

```text
Resume coordination from a bounded snapshot of blockers, outcomes and recovery options

Usage: h2 drove recap [OPTIONS] <RUN>

Arguments:
  <RUN>  Run ID, optionally prefixed with machine/

Options:
      --json                         JSON output even in a terminal
      --limit <LIMIT>                Maximum tasks, actions and messages per section (1–50) [default: 12]
      --since-ms <SINCE_MS>          Include tasks and decision history updated at or after this cursor [default: 0]
      --budget-bytes <BUDGET_BYTES>  Maximum compact JSON bytes (4096–131072) [default: 32768]
      --on <ON>                      Target remote machine
  -h, --help                         Print help
```

## h2 drove recovery

```text
Manage Git recovery snapshots without changing the owner checkout

Usage: h2 drove recovery [OPTIONS] <COMMAND>

Commands:
  list     List immutable Drove recovery snapshots
  inspect  Display the saved patch
  restore  Materialize the saved tree outside the owner repository
  help     Print this message or the help of the given subcommand(s)

Options:
      --json         JSON output even in a terminal
      --repo <REPO>  Git owner checkout. Defaults to the local current directory
      --on <ON>      Target remote machine (`h2 machine ls`)
  -h, --help         Print help
```

## h2 drove recovery inspect

```text
Display the saved patch

Usage: h2 drove recovery inspect [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Drove recovery ID or full ref name (`refs/herdr2/recovery/<id>`)

Options:
      --json         JSON output even in a terminal
      --repo <REPO>  Git owner checkout. Defaults to the local current directory
      --on <ON>      Target remote machine (`h2 machine ls`)
  -h, --help         Print help
```

## h2 drove recovery list

```text
List immutable Drove recovery snapshots

Usage: h2 drove recovery list [OPTIONS]

Options:
      --json         JSON output even in a terminal
      --repo <REPO>  Git owner checkout. Defaults to the local current directory
      --on <ON>      Target remote machine (`h2 machine ls`)
  -h, --help         Print help
```

## h2 drove recovery restore

```text
Materialize the saved tree outside the owner repository

Usage: h2 drove recovery restore [OPTIONS] --to <DIR> <TARGET>

Arguments:
  <TARGET>  Drove recovery ID or full ref name (`refs/herdr2/recovery/<id>`)

Options:
      --json         JSON output even in a terminal
      --repo <REPO>  Git owner checkout. Defaults to the local current directory
      --to <DIR>     Destination directory (absolute path; must be new or empty and outside the owner repository)
      --on <ON>      Target remote machine (`h2 machine ls`)
  -h, --help         Print help
```

## h2 drove reject

```text
Send the isolated checkout back for rework

Usage: h2 drove reject [OPTIONS] --candidate <CANDIDATE> <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --run <RUN>              Run ID when using a task key
      --on <ON>                Target remote machine
      --candidate <CANDIDATE>  Exact candidate commit or provider digest from h2 drove diff TASK
      --reason <REASON>        Changes the worker should make in the retained checkout
  -h, --help                   Print help
```

## h2 drove reply

```text
Reply to a worker question or escalation message

Usage: h2 drove reply [OPTIONS] <MESSAGE_ID> <BODY>

Arguments:
  <MESSAGE_ID>  
  <BODY>        

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove resume

```text
Resume a paused Run

Usage: h2 drove resume [OPTIONS] [RUN]

Arguments:
  [RUN]  Run ID (positional or via `--run`)

Options:
      --json          JSON output even in a terminal
      --takeover      Bind this live local session to a Run paused when its coordinator closed
      --run <RUN>     Run ID (equivalent to positional `<RUN>`)
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove retry

```text
Retry a task with optional hint or new role/agent/model

Usage: h2 drove retry [OPTIONS] <TASK>

Arguments:
  <TASK>  

Options:
      --from-attempt <FROM_ATTEMPT>
          Retry only the failed attempt identified by recap. Reject stale decisions
      --json
          JSON output even in a terminal
      --hint <HINT>
          Supply repair guidance for the next worker
      --role <ROLE>
          
      --agent <AGENT>
          
      --model <MODEL>
          
      --effort <EFFORT>
          
      --review-agent <REVIEW_AGENT>
          
      --review-model <REVIEW_MODEL>
          
      --no-review
          
      --fresh
          
      --user-override
          Explicit user-approved override to bypass a tripped review hard circuit breaker (`awaiting_user_decision`)
      --override-reason <OVERRIDE_REASON>
          Optional audit note explaining the user's decision when passing `--user-override`
      --run <RUN>
          
      --on <MACHINE>
          
  -h, --help
          Print help
```

## h2 drove revert-round

```text
Explicitly restore exact files to the selected attempt's own round start (preview, then apply)

Usage: h2 drove revert-round [OPTIONS] --token <TOKEN> --attempt <ATTEMPT> <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --token <TOKEN>          Fencing token from the takeover result
      --attempt <ATTEMPT>      Current author/exec attempt ID of the round to revert
      --file <PATH>            Exact repository-relative file to restore to the round start (repeatable)
      --dry-run                Read-only preview; prints the expectedTree token required by apply
      --expected-tree <TOKEN>  Confirmation token from --dry-run; required for apply
      --run <RUN>              Run ID for a task key
      --on <MACHINE>           Target remote machine (`h2 machine ls`)
  -h, --help                   Print help
```

## h2 drove roles

```text
Show configured Drove roles, models, and routing policy (read-only)

Usage: h2 drove roles [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 drove roles-ai-config

```text
Use the configured AI assistant model to auto-configure Drove roles, models, candidate strengths, and routing notes

Usage: h2 drove roles-ai-config [OPTIONS]

Options:
      --file <FILE>                
      --json                       JSON output even in a terminal
      --mode <MODE>                Configuration scope: `models`, `strengths`, `notes`, or `all`
      --instruction <INSTRUCTION>  Optional preference instruction for how roles should be assigned
      --apply                      Explicitly confirm applying the AI-generated role configuration to drove.json
      --dry-run                    Preview without saving to drove.json
      --language <LANGUAGE>        Preferred language for strength tags and rationale (e.g. zh-CN or en)
      --on <MACHINE>               
      --consume                    Delete `--file` right after reading it
  -h, --help                       Print help
```

## h2 drove rollback

```text
Discard an unmerged task or revert its isolated landing (preview with --dry-run)

Usage: h2 drove rollback [OPTIONS] <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --run <RUN>              Run ID for a task key
      --on <MACHINE>           Target remote machine
      --candidate <CANDIDATE>  Exact candidate commit or provider digest from h2 drove diff TASK (required unless --dry-run)
      --dry-run                Preview the discard or revert without mutating tasks, refs, worktrees, the owner checkout or the index
      --expected-tree <TOKEN>  Fingerprint token from a --dry-run preview; the rollback refuses to run if the checkout, task, run or downstream state drifted
  -h, --help                   Print help
```

## h2 drove route

```text
Override role/agent/model/effort assignment on a pending/ready task (or switch a running worker's model in place with `--in-place`)

Usage: h2 drove route [OPTIONS] <TASK>

Arguments:
  <TASK>  

Options:
      --json             JSON output even in a terminal
      --role <ROLE>      
      --agent <AGENT>    
      --model <MODEL>    
      --effort <EFFORT>  
      --worker <WORKER>  
      --in-place         Switch the live worker's model/effort in place without restarting a running attempt
      --run <RUN>        
      --on <MACHINE>     
  -h, --help             Print help
```

## h2 drove runs

```text
List Drove runs (read-only)

Usage: h2 drove runs [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --trash         List trashed runs instead of active/completed runs
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 drove send

```text
Send guidance to a running task worker (or interrupt current turn)

Usage: h2 drove send [OPTIONS] <TASK> <TEXT>

Arguments:
  <TASK>  
  <TEXT>  

Options:
      --interrupt                        
      --json                             JSON output even in a terminal
      --kind <KIND>                      
      --target-version <TARGET_VERSION>  
      --run <RUN>                        
      --on <MACHINE>                     
  -h, --help                             Print help
```

## h2 drove settings

```text
Read Drove configuration, resolved roles, and AI connection status

Usage: h2 drove settings [OPTIONS]

Options:
      --json               JSON output even in a terminal
      --section <SECTION>  Return only a specific section (`roles`, `agents`, `ai`, `magpie`, `config`)
      --compact            Return a compact summary without full probed model lists
      --on <MACHINE>       
  -h, --help               Print help
```

## h2 drove settings-set

```text
Update Drove configuration from a JSON file (removes temp file if requested)

Usage: h2 drove settings-set [OPTIONS] --file <FILE>

Options:
      --file <FILE>   
      --json          JSON output even in a terminal
      --on <MACHINE>  
      --consume       Delete the input JSON file right after reading it (safe for API keys)
  -h, --help          Print help
```

## h2 drove show

```text
Inspect a Run, Task, or Message snapshot by ID

Usage: h2 drove show [OPTIONS] [ID]

Arguments:
  [ID]  Run ID, Task ID (`tsk_...`), or Message ID (`msg_...`)

Options:
      --json          JSON output even in a terminal
      --run <RUN>     Run ID (equivalent to positional `<RUN_ID>`)
      --full          Include full task spec (`change`, `acceptance`, `constraints`) instead of compact summaries
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 drove stats

```text
Summarize task outcomes, cost coverage and measured parallelism

Usage: h2 drove stats [OPTIONS] [RUN_POS]

Arguments:
  [RUN_POS]  Run ID (defaults to the current Run)

Options:
      --json       JSON output even in a terminal
      --run <RUN>  Run ID, equivalent to the positional argument
      --on <ON>    Target remote machine
  -h, --help       Print help
```

## h2 drove status

```text
Show Drove web server, configured roles, AI status, and active runs

Usage: h2 drove status [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 drove takeover

```text
Hold a retained task checkout for direct coordinator edits (or release the hold)

Usage: h2 drove takeover [OPTIONS] <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                   JSON output even in a terminal
      --release                Release an existing hold and restore the pre-takeover state (edits are kept)
      --token <TOKEN>          Fencing token from the takeover result (required with --release)
      --candidate <CANDIDATE>  Exact pinned candidate commit, required when taking over a pending candidate
      --run <RUN>              Run ID for a task key
      --on <MACHINE>           Target remote machine
  -h, --help                   Print help
```

## h2 drove use

```text
Set the active default Run ID for subsequent CLI commands

Usage: h2 drove use [OPTIONS] <RUN_ID>

Arguments:
  <RUN_ID>  

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 drove verify

```text
Verify coordinator edits on a held task as a new attributable attempt

Usage: h2 drove verify [OPTIONS] --token <TOKEN> <TASK>

Arguments:
  <TASK>  Task key or ID

Options:
      --json                           JSON output even in a terminal
      --token <TOKEN>                  Fencing token from the takeover result
      --summary <SUMMARY>              Optional completion summary recorded on the verification attempt
      --data <DATA>                    Optional JSON matching the task outputSchema
      --check-status <CHECK_STATUS>    Self-reported check verdict; required when the task's verifyMode is `worker` or `both`
      --check-summary <CHECK_SUMMARY>  Commands run and their outcomes for the self-reported check (required when status is passed)
      --run <RUN>                      Run ID for a task key
      --on <MACHINE>                   Target remote machine
  -h, --help                           Print help
```

## h2 drove wait

```text
Wait for pending coordinator messages, task failures, or Run completion

Usage: h2 drove wait [OPTIONS] [RUN]

Arguments:
  [RUN]  Run ID (positional or via `--run`)

Options:
      --json                   JSON output even in a terminal
      --run <RUN>              Run ID (equivalent to positional `<RUN>`)
      --timeout <TIMEOUT>      [default: 300]
      --now                    Read the current decisions and progress immediately, including after reconnect
      --since-seq <SINCE_SEQ>  [default: 0]
      --on-task-done           Return as soon as any additional task reaches a terminal state (not only full Run settlement) [alias: --on-change]
      --full                   Return full task specs instead of compact task summaries
      --on <MACHINE>           
  -h, --help                   Print help
```

## h2 drove web

```text
Print or open the Drove Web UI URL in the browser

Usage: h2 drove web [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --run <RUN>     Pre-select a run ID (`run_...` or `machine/run_...`)
      --on <MACHINE>  Target remote machine
      --no-open       Print URL only without launching a browser
  -h, --help          Print help
```

## h2 drove worker

```text
Worker protocol subcommands invoked by spawned worker ACP sessions

Usage: h2 drove worker [OPTIONS] <COMMAND>

Commands:
  context       Print current worker & active attempt context from the daemon
  inbox         Drain unread notes sent to this worker attempt
  ask           Ask the coordinator a blocking question and print the reply
  note          Post a non-blocking progress note to the coordinator
  read          Read a dependency task result, `#contract:<seq>`, verify log, or review patch slice
  contract      Publish or list shared interface contracts on a Run channel
  check-path    Fast zero-RPC check whether target file paths satisfy the worker role's `allowedPaths`
  guard-hook    Fast zero-RPC PreToolUse hook reading tool JSON from stdin and exiting 2 on out-of-scope edits
  patch-init    Record idempotent pre-edit `git write-tree` / directory baseline(s) before modifying 1..N repos
  patch-export  Export unified diff across initialized/specified repos (or `--stdin`) into this attempt's `.patch` slot
  done          Submit task attempt completion or explicit failure to the Drove daemon gates
  help          Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 drove worker ask

```text
Ask the coordinator a blocking question and print the reply

Usage: h2 drove worker ask [OPTIONS] <QUESTION>

Arguments:
  <QUESTION>  

Options:
      --json                   JSON output even in a terminal
      --options <OPTIONS>      
      --recommend <RECOMMEND>  
      --why <WHY>              
      --timeout <TIMEOUT>      [default: 300]
      --attempt <ATTEMPT>      Optional explicit attempt ID (defaults to worker's live active attempt)
  -h, --help                   Print help
```

## h2 drove worker check-path

```text
Fast zero-RPC check whether target file paths satisfy the worker role's `allowedPaths`

Usage: h2 drove worker check-path [OPTIONS] <PATHS>...

Arguments:
  <PATHS>...  

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 drove worker context

```text
Print current worker & active attempt context from the daemon

Usage: h2 drove worker context [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 drove worker contract

```text
Publish or list shared interface contracts on a Run channel

Usage: h2 drove worker contract [OPTIONS]

Options:
      --json               JSON output even in a terminal
      --publish            Publish a contract entry (omit to list contracts)
      --channel <CHANNEL>  [default: main]
      --key <KEY>          
      --summary <SUMMARY>  
      --data <DATA>        
      --attempt <ATTEMPT>  
  -h, --help               Print help
```

## h2 drove worker done

```text
Submit task attempt completion or explicit failure to the Drove daemon gates

Usage: h2 drove worker done [OPTIONS]

Options:
      --json                           JSON output even in a terminal
      --outcome <OUTCOME>              [default: done]
      --summary <SUMMARY>              
      --reason <REASON>                
      --data <DATA>                    
      --files <FILES>                  
      --no-retry                       
      --no-changes                     Declare explicitly that this task required zero code/file modifications (skips `.patch` requirement)
      --check-status <CHECK_STATUS>    Self-reported check verdict (`passed`/`failed`/`skipped`); required by verifyMode `worker`/`both`
      --check-summary <CHECK_SUMMARY>  Commands run and their outcomes for the self-reported check (required when status is passed)
      --attempt <ATTEMPT>              Optional explicit attempt ID (defaults to worker's live active attempt)
      --spec-revision <SPEC_REVISION>  
  -h, --help                           Print help
```

## h2 drove worker guard-hook

```text
Fast zero-RPC PreToolUse hook reading tool JSON from stdin and exiting 2 on out-of-scope edits

Usage: h2 drove worker guard-hook [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 drove worker inbox

```text
Drain unread notes sent to this worker attempt

Usage: h2 drove worker inbox [OPTIONS]

Options:
      --attempt <ATTEMPT>  Optional explicit attempt ID (defaults to worker's live active attempt)
      --json               JSON output even in a terminal
  -h, --help               Print help
```

## h2 drove worker note

```text
Post a non-blocking progress note to the coordinator

Usage: h2 drove worker note [OPTIONS] <TEXT>

Arguments:
  <TEXT>  

Options:
      --json               JSON output even in a terminal
      --subject <SUBJECT>  
      --attempt <ATTEMPT>  Optional explicit attempt ID (defaults to worker's live active attempt)
  -h, --help               Print help
```

## h2 drove worker patch-export

```text
Export unified diff across initialized/specified repos (or `--stdin`) into this attempt's `.patch` slot

Usage: h2 drove worker patch-export [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...  Optional repository or directory roots when `patch-init` was not called beforehand

Options:
      --files <FILES>      Optional comma-separated file filter restricting exported diff paths
      --json               JSON output even in a terminal
      --append             Append to existing `<attempt_id>.patch` instead of overwriting (for combining local + remote/multi-repo diffs)
      --stdin              Read unified diff text from stdin (e.g. `buildlink exec '...' | h2 drove worker patch-export --stdin`)
      --from-file <PATH>   Import unified diff text from a local file (e.g. transferred from a remote host)
      --attempt <ATTEMPT>  
  -h, --help               Print help
```

## h2 drove worker patch-init

```text
Record idempotent pre-edit `git write-tree` / directory baseline(s) before modifying 1..N repos

Usage: h2 drove worker patch-init [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...  Target Git repository or directory roots (defaults to worker workspace cwd)

Options:
      --attempt <ATTEMPT>  
      --json               JSON output even in a terminal
  -h, --help               Print help
```

## h2 drove worker read

```text
Read a dependency task result, `#contract:<seq>`, verify log, or review patch slice

Usage: h2 drove worker read [OPTIONS] <TARGET>

Arguments:
  <TARGET>  

Options:
      --json               JSON output even in a terminal
      --offset <OFFSET>    [default: 0]
      --limit <LIMIT>      [default: 65536]
      --grep <GREP>        
      --path <JSON_PATH>   Optional JSON dot-path selector (e.g. `items.0.path`) when reading structured task/contract data
      --attempt <ATTEMPT>  Optional explicit attempt ID (defaults to worker's live active attempt)
  -h, --help               Print help
```

## h2 drove worktrees

```text
List worker, reserved, retired and unclaimed worktrees

Usage: h2 drove worktrees [OPTIONS]

Options:
      --json       JSON output even in a terminal
      --run <RUN>  Limit inventory to one Run
      --on <ON>    Target remote machine (`h2 machine ls`)
  -h, --help       Print help
```

## h2 events

```text
Follow fact changes as they happen (one JSON line each when piped)

Usage: h2 events [OPTIONS]

Options:
      --agent <AGENT>              Only this agent
      --json                       JSON output even in a terminal
      --terminal <TERMINAL>        Only this terminal
      --children-of <CHILDREN_OF>  Only children of this agent or terminal
      --label <K=V>                Only records carrying all of these labels (repeatable)
      --doc <NAME>                 Documents by name (repeatable); a name ending in `*` is a prefix. Naming narrows, so documents alone hear only them — name an agent or terminal for both
      --here-only                  Skip machines: hear only what happens on this core
  -h, --help                       Print help
```

## h2 exec

```text
Run a non-agent command, here or on a machine: exact stdout/stderr and exit code

Usage: h2 exec [OPTIONS] <ARGV>...

Arguments:
  <ARGV>...  Program and arguments, run as given (no shell)

Options:
      --json               JSON output even in a terminal
      --on <MACHINE>       Run it on another machine (see `h2 machine ls`)
      --cwd <CWD>          Working directory (default: where h2 runs; through the API, the core's; with --on, that machine's home)
      --env <K=V>          Set on top of the core's environment, key=value (repeatable)
      --timeout <TIMEOUT>  Seconds before it and everything it started are ended (default 60, at most 600)
  -i, --stdin              Feed what is piped into h2 to its stdin
  -h, --help               Print help
```

## h2 file

```text
Read, write or edit a file here or on a machine

Usage: h2 file [OPTIONS] <COMMAND>

Commands:
  read   Print a text file, or lines of it (--offset, --limit)
  write  Write what is piped in as the file, making missing folders
  edit   Replace exact text found once (--old X --new Y, repeatable); all or none
  help   Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 file edit

```text
Replace exact text found once (--old X --new Y, repeatable); all or none

Usage: h2 file edit [OPTIONS] --old <OLD> --new <NEW> <PATH>

Arguments:
  <PATH>  The file: absolute, or from `cwd`

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  On another machine (see `h2 machine ls`)
      --cwd <CWD>     Where a relative path starts (default: where h2 runs; through the API, the core's; with --on, that machine's home)
      --old <OLD>     Exact text found once in the file (repeatable, paired with --new in order)
      --new <NEW>     What replaces it
  -h, --help          Print help
```

## h2 file read

```text
Print a text file, or lines of it (--offset, --limit)

Usage: h2 file read [OPTIONS] <PATH>

Arguments:
  <PATH>  The file: absolute, or from `cwd`

Options:
      --json             JSON output even in a terminal
      --on <MACHINE>     On another machine (see `h2 machine ls`)
      --cwd <CWD>        Where a relative path starts (default: where h2 runs; through the API, the core's; with --on, that machine's home)
      --offset <OFFSET>  The first line to give, from 1
      --limit <LIMIT>    At most this many lines (default: all, up to 8 MB)
  -h, --help             Print help
```

## h2 file write

```text
Write what is piped in as the file, making missing folders

Usage: h2 file write [OPTIONS] <PATH>

Arguments:
  <PATH>  The file: absolute, or from `cwd`

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  On another machine (see `h2 machine ls`)
      --cwd <CWD>     Where a relative path starts (default: where h2 runs; through the API, the core's; with --on, that machine's home)
  -h, --help          Print help
```

## h2 gateway

```text
Manage the remote HTTP/WebSocket gateway for Android phone & tablet clients (`status`, `enable`, `disable`, `pair`, `devices`, `revoke`)

Usage: h2 gateway [OPTIONS] <COMMAND>

Commands:
  status   Show remote gateway listen status, bind address, public URL, and active connections
  enable   Enable and start the remote WebSocket gateway (persisted across restarts)
  disable  Stop and disable the remote WebSocket gateway
  pair     Generate a one-time pairing code and terminal QR code for an Android phone or tablet
  devices  List authorized mobile/tablet devices
  revoke   Revoke a paired device token and immediately disconnect its live WebSocket sessions
  help     Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 gateway devices

```text
List authorized mobile/tablet devices

Usage: h2 gateway devices [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 gateway disable

```text
Stop and disable the remote WebSocket gateway

Usage: h2 gateway disable [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 gateway enable

```text
Enable and start the remote WebSocket gateway (persisted across restarts)

Usage: h2 gateway enable [OPTIONS]

Options:
      --bind <HOST:PORT>  Listen address (`HOST:PORT`, default `127.0.0.1:7798`)
      --json              JSON output even in a terminal
      --public-url <URL>  Public base URL (e.g. `https://h2.example.com`) embedded in pairing QR codes
  -h, --help              Print help
```

## h2 gateway pair

```text
Generate a one-time pairing code and terminal QR code for an Android phone or tablet

Usage: h2 gateway pair [OPTIONS]

Options:
      --json           JSON output even in a terminal
      --url <URL>      Override public URL in the pairing QR code (e.g. `https://h2.example.com`)
      --ttl <SECONDS>  Pairing code validity in seconds (default 300, range 30..=900)
  -h, --help           Print help
```

## h2 gateway revoke

```text
Revoke a paired device token and immediately disconnect its live WebSocket sessions

Usage: h2 gateway revoke [OPTIONS] <DEVICE_ID>

Arguments:
  <DEVICE_ID>  Device ID from `h2 gateway devices` (e.g. `dev_...`)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 gateway status

```text
Show remote gateway listen status, bind address, public URL, and active connections

Usage: h2 gateway status [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 get

```text
Show one agent or terminal

Usage: h2 get [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --compact  Omit large `available_commands` and `config_options` catalogs from JSON output
      --json     JSON output even in a terminal
  -h, --help     Print help
```

## h2 handoff

```text
Hand off, fork, open a side chat, or merge back context across ACP/PTY agents

Usage: h2 handoff [OPTIONS] <SOURCE> [ARGV]...

Arguments:
  <SOURCE>
          Source agent or terminal (`a1`, `t1`, name, or `machine/a1`)

  [ARGV]...
          Explicit target command/arguments when spawning with `--pty` (or custom ACP command)

Options:
      --json
          JSON output even in a terminal

      --kind <KIND>
          Lineage kind (`handoff`, `fork`, or `side-chat`)

          Possible values:
          - handoff:      Continue the same line of work in a new or different agent/provider
          - fork:         Branch off to explore or re-implement independently from a turn/state
          - side-chat:    Open a temporary side-channel discussion without replacing the main session
          - send-context: Forward recent session context directly into another currently live session
          - session:      Run inside a daemon-owned session worktree isolated from the origin checkout (`agent.run --worktree` / `terminal.run --worktree`); merged back on demand
          
          [default: handoff]

      --preset <AGENT>
          Target preset/program (`claude`, `codex`, `agy`, ...)

      --pty
          Launch an interactive PTY terminal (`t*`) target instead of headless ACP (`a*`)

      --into <TARGET>
          Deliver delta/summary into an existing agent or terminal instead of creating a new one

      --from-turn <FROM_TURN>
          First turn from the source transcript to include (1-based, inclusive)

      --to-turn <TO_TURN>
          Last turn from the source transcript to include (1-based, inclusive)

      --recent-turns <N>
          Include only the most recent N turns from the source transcript (ignored when `from_turn` is set; 0 = all)

      --max-bytes <BYTES>
          Maximum byte budget for the generated handoff package (defaults to 24 KiB)

      --prompt <TEXT>
          Optional initial instruction sent after staging handoff context

      --note <TEXT>
          Short user note included in the generated handoff package header

      --cwd <CWD>
          Working directory override (defaults to source agent/terminal cwd)

      --name <NAME>
          Optional unique name for the newly spawned target

      --model <MODEL>
          Model override for newly spawned ACP or PTY agent targets

      --effort <EFFORT>
          Reasoning effort override (`low`, `medium`, `high`, `xhigh`, `max`) for newly spawned targets

      --keep
          Keep newly spawned target alive across restarts (`--keep`)

      --worktree
          When `kind == fork`, create an isolated Git worktree on its own branch (carrying uncommitted changes) so the forked session can commit freely

      --merge-worktree
          When merging back (`--into`), instruct the target/parent agent to merge code from the source session's fork worktree branch into the main workspace without deleting the worktree or branch

      --raw
          Skip semantic memory distillation / merge-back takeaway compression and send raw bounded turns

      --wait
          With `--prompt`: wait for the first turn on the target to finish

      --timeout <TIMEOUT>
          With `--wait`: seconds before returning early (default: config, else 180)

      --cols <COLS>
          Initial columns when spawning a PTY target (`--pty`)

      --rows <ROWS>
          Initial rows when spawning a PTY target (`--pty`)

  -h, --help
          Print help (see a summary with '-h')
```

## h2 im

```text
Manage native IM Bots (Feishu/Lark, WeChat ClawBot, QQ Bot, Telegram) (`status`, `add`, `update`, `rm`, `start`, `stop`, `login`, `allowlist`, `test`, `send`, `logs`)

Usage: h2 im [OPTIONS] <COMMAND>

Commands:
  status        Show IM bot accounts, connection status, and bound sessions
  add           Add a new IM bot account (currently: feishu)
  update        Update an existing IM bot account's configuration or secrets
  rm            Remove an IM bot account and its stored credentials
  start         Start / connect an IM bot account
  stop          Stop / disconnect an IM bot account
  login         Start one-click QR app registration (Feishu)
  login-status  Poll current QR login state for an IM bot account
  login-cancel  Cancel an in-progress QR login flow
  allowlist     Manage sender allowlist (`add <sender>`, `rm <sender>`, `clear`)
  test          Send a test message to the last active peer of an online IM bot
  send          Send a message through an online Herdr2 IM bot (e.g. Feishu) to a chat/user or last active peer
  logs          Show recent IM diagnostics log lines
  daemon        Run the standalone IM bot gateway daemon in this process (persistent across core restarts)
  restart       Restart the standalone IM bot gateway daemon
  help          Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 im add

```text
Add a new IM bot account (currently: feishu)

Usage: h2 im add [OPTIONS] [PLATFORM]

Arguments:
  [PLATFORM]  Platform (currently: feishu)

Options:
      --file <FILE>
          JSON payload file (safe for passing secrets; combine with --consume)
      --json
          JSON output even in a terminal
      --consume
          Delete --file immediately after reading
      --name <NAME>
          
      --app-id <APP_ID>
          
      --app-secret <APP_SECRET>
          
      --bot-token <BOT_TOKEN>
          
      --domain <DOMAIN>
          
      --proxy <PROXY>
          
      --mode <acp|cli>
          Execution mode: `acp` (headless structured agent) or `cli` (interactive PTY agent)
      --cli-output-mode <auto|transcript|clean|raw>
          Output rendering mode for CLI (PTY) sessions: `auto`, `transcript`, `clean`, or `raw`
      --preset <PRESET>
          
      --machine <MACHINE>
          
      --model <MODEL>
          
      --effort <EFFORT>
          
      --cwd <CWD>
          
      --no-start
          
      --on <MACHINE>
          
  -h, --help
          Print help
```

## h2 im allowlist

```text
Manage sender allowlist (`add <sender>`, `rm <sender>`, `clear`)

Usage: h2 im allowlist [OPTIONS] <ID> <ACTION> [SENDER_ID]

Arguments:
  <ID>         
  <ACTION>     
  [SENDER_ID]  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im daemon

```text
Run the standalone IM bot gateway daemon in this process (persistent across core restarts)

Usage: h2 im daemon [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 im login

```text
Start one-click QR app registration (Feishu)

Usage: h2 im login [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --no-wait       Start in background and return immediately without blocking for scan completion
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im login-cancel

```text
Cancel an in-progress QR login flow

Usage: h2 im login-cancel [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im login-status

```text
Poll current QR login state for an IM bot account

Usage: h2 im login-status [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im logs

```text
Show recent IM diagnostics log lines

Usage: h2 im logs [OPTIONS]

Options:
      --json           JSON output even in a terminal
      --lines <LINES>  [default: 50]
      --on <MACHINE>   
  -h, --help           Print help
```

## h2 im restart

```text
Restart the standalone IM bot gateway daemon

Usage: h2 im restart [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 im rm

```text
Remove an IM bot account and its stored credentials

Usage: h2 im rm [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im send

```text
Send a message through an online Herdr2 IM bot (e.g. Feishu) to a chat/user or last active peer

Usage: h2 im send [OPTIONS] [TEXT]

Arguments:
  [TEXT]  Message text (pass `-` or pipe stdin, or use `--text-file`)

Options:
  -a, --account <ACCOUNT>  IM bot account ID (e.g. `feishu`). Defaults to auto-selecting an online bot (preferring Feishu)
      --json               JSON output even in a terminal
      --to <TO>            Target peer/chat ID (e.g. Feishu `oc_...` chat_id or `ou_...` open_id). Defaults to last active peer
      --text-file <FILE>   Read message text from a UTF-8 file instead of an inline argument
      --on <MACHINE>       
  -h, --help               Print help
```

## h2 im start

```text
Start / connect an IM bot account

Usage: h2 im start [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im status

```text
Show IM bot accounts, connection status, and bound sessions

Usage: h2 im status [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im stop

```text
Stop / disconnect an IM bot account

Usage: h2 im stop [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im test

```text
Send a test message to the last active peer of an online IM bot

Usage: h2 im test [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json          JSON output even in a terminal
      --text <TEXT>   
      --on <MACHINE>  
  -h, --help          Print help
```

## h2 im update

```text
Update an existing IM bot account's configuration or secrets

Usage: h2 im update [OPTIONS] <ID>

Arguments:
  <ID>  Account ID (e.g. feishu)

Options:
      --file <FILE>
          
      --json
          JSON output even in a terminal
      --consume
          
      --name <NAME>
          
      --app-id <APP_ID>
          
      --app-secret <APP_SECRET>
          
      --bot-token <BOT_TOKEN>
          
      --domain <DOMAIN>
          
      --proxy <PROXY>
          
      --mode <acp|cli>
          Execution mode: `acp` (headless structured agent) or `cli` (interactive PTY agent)
      --cli-output-mode <auto|transcript|clean|raw>
          Output rendering mode for CLI (PTY) sessions: `auto`, `transcript`, `clean`, or `raw`
      --preset <PRESET>
          
      --machine <MACHINE>
          
      --model <MODEL>
          
      --effort <EFFORT>
          
      --cwd <CWD>
          
      --reconnect
          
      --on <MACHINE>
          
  -h, --help
          Print help
```

## h2 inbox

```text
Inspect, edit, or remove prompts queued in an ACP agent's serial inbox

Usage: h2 inbox [OPTIONS] <COMMAND>

Commands:
  ls            List queued prompts waiting in an agent's inbox
  edit          Edit a queued prompt before its turn begins
  rm            Remove a queued prompt before its turn begins
  send          Interrupt the active turn if needed and immediately send a queued prompt
  resume        Re-enqueue paused prompts preserved across a restart/reboot and resume delivery
  clear-paused  Discard paused prompts preserved across a restart/reboot
  help          Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 inbox clear-paused

```text
Discard paused prompts preserved across a restart/reboot

Usage: h2 inbox clear-paused [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 inbox edit

```text
Edit a queued prompt before its turn begins

Usage: h2 inbox edit [OPTIONS] <AGENT> <ID> <TEXT>

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`
  <ID>     Queued inbox item id (`inbox[].id` from `h2 get`)
  <TEXT>   Replacement prompt text

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 inbox ls

```text
List queued prompts waiting in an agent's inbox

Usage: h2 inbox ls [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 inbox resume

```text
Re-enqueue paused prompts preserved across a restart/reboot and resume delivery

Usage: h2 inbox resume [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 inbox rm

```text
Remove a queued prompt before its turn begins

Usage: h2 inbox rm [OPTIONS] <AGENT> <ID>

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`
  <ID>     Queued inbox item id (`inbox[].id` from `h2 get`)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 inbox send

```text
Interrupt the active turn if needed and immediately send a queued prompt

Usage: h2 inbox send [OPTIONS] <AGENT> <ID>

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`
  <ID>     Queued inbox item id (`inbox[].id` from `h2 get`)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 interrupt

```text
Send ACP `session/cancel` to stop the current turn cleanly

Usage: h2 interrupt [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json               JSON output even in a terminal
      --timeout <TIMEOUT>  Seconds to wait for cancellation effect (default 10)
  -h, --help               Print help
```

## h2 keep

```text
Keep a live agent recoverable via `session/load` (--off disables)

Usage: h2 keep [OPTIONS] <AGENT>

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`

Options:
      --json  JSON output even in a terminal
      --off   Keep this live agent recoverable across crash or planned restart
  -h, --help  Print help
```

## h2 keys

```text
Send named keys (enter, esc, tab, ctrl+c, ...) to a live PTY terminal

Usage: h2 keys [OPTIONS] <TERMINAL> <KEYS>...

Arguments:
  <TERMINAL>  The terminal: `t7`, a name, or `machine/t7`
  <KEYS>...   Key names: enter, esc, tab, up, ctrl+c, alt+x, f5, a, ...

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 kill

```text
End an agent process (HUP, then escalate)

Usage: h2 kill [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 label

```text
Set labels (key=value; key= removes)

Usage: h2 label [OPTIONS] <AGENT> <K=V>...

Arguments:
  <AGENT>   The agent: `a7`, a name, or `machine/a7`
  <K=V>...  Labels to set, key=value; `key=` removes one

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 ls

```text
List live agents

Usage: h2 ls [OPTIONS]

Options:
      --all          Include finished agents
      --json         JSON output even in a terminal
      --label <K=V>  Only agents carrying all of these labels (repeatable)
      --here-only    Skip machines: only this core's own agents
  -h, --help         Print help
```

## h2 machine

```text
Other machines, reached over ssh

Usage: h2 machine [OPTIONS] <COMMAND>

Commands:
  add     Add a machine you reach with ssh: h2 machine add vps
  ls      List the machines added here
  login   Log in again (a password or code) after the machine says it needs one. On Windows: reconnect once its SSH keys work
  update  Copy this h2 there and restart h2 there
  rename  Give a machine a new name here
  rm      Forget a machine (its agents keep running there)
  help    Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 machine add

```text
Add a machine you reach with ssh: h2 machine add vps

Usage: h2 machine add [OPTIONS] [TARGET]

Arguments:
  [TARGET]  How ssh reaches it: `vps`, `can@10.0.0.7`, `can@10.0.0.7:2222`, a Host from ~/.ssh/config

Options:
      --json                  JSON output even in a terminal
  -p, --port <PORT>           SSH port (1-65535) when not included in `target`
  -u, --user <USER>           SSH username when not included in `target`
      --via <COMMAND>         Reach it with this command instead of ssh: it is given a shell line to run there as its last argument, like ssh (`ssh -p 2222 -i key user@ip`, `fly ssh console -a app --pty=false -C`)
      --temp                  Mark it short-lived (a sandbox for a task), so clients can show it apart from machines that stay. h2 treats it like any other; remove it with `h2 machine rm`
      --install               Copy this h2 there when it has none or one too old, without asking
      --password-file <FILE>  Read the SSH password from a local file once to authenticate and install your SSH public key
      --consume               Delete `--password-file` immediately after reading it
      --name <NAME>           What to call it here (default: the target's host)
      --session <SESSION>     The h2 session on that machine (default: its default)
  -h, --help                  Print help
```

## h2 machine login

```text
Log in again (a password or code) after the machine says it needs one. On Windows: reconnect once its SSH keys work

Usage: h2 machine login [OPTIONS] <MACHINE>

Arguments:
  <MACHINE>  The machine's name

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 machine ls

```text
List the machines added here

Usage: h2 machine ls [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 machine rename

```text
Give a machine a new name here

Usage: h2 machine rename [OPTIONS] <MACHINE> <NEW_NAME>

Arguments:
  <MACHINE>   The machine's name now
  <NEW_NAME>  Its new name. Addresses with the old one stop working

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 machine rm

```text
Forget a machine (its agents keep running there)

Usage: h2 machine rm [OPTIONS] <MACHINE>

Arguments:
  <MACHINE>  The machine's name

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 machine update

```text
Copy this h2 there and restart h2 there

Usage: h2 machine update [OPTIONS] <MACHINE>

Arguments:
  <MACHINE>  The machine's name

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 mcp

```text
Run the built-in stdio MCP server (`h2 mcp`)

Usage: h2 mcp [OPTIONS]

Options:
      --json               JSON output even in a terminal
      --profile <PROFILE>  Tool surface profile (`default`, `drove-worker`, `pair-main` or `pair-worker`)
  -h, --help               Print help
```

## h2 pair

```text
1-to-1 Master/Sub-Agent pairing (`bind`, `unbind`, `status`, `ls`, `dispatch`, `steer`, `diff`, `rollback`, `reset`, `config`, `config-set`)

Usage: h2 pair [OPTIONS] <COMMAND>

Commands:
  acknowledge  Confirm the current main's binding notice without authorizing or starting work
  bypass       Allow the bound main session to edit the paired repository directly for the current turn only
  config       Read global and per-workspace default Pair Mode configuration
  config-set   Update global Pair Mode default sub-agent configuration (`pair.json`)
  bind         Bind a sub-agent (headless ACP by default, or background PTY CLI via `--kind cli`) to a main CLI (`t*`) or ACP (`a*`) session. Prepares the isolated checkout and starts the worker immediately; failures and interactive startup prompts are reported on the binding
  unbind       Unbind the paired sub-agent from a main session (optionally keeping its process alive)
  status       Show the paired sub-agent status, config, and recent dispatch history for a main session [alias: get]
  plan         Compatibility alias for status --compact. Legacy planning options are ignored
  stats        Report retained task attempts, usage coverage, cost and verification outcomes
  result       Read one section of a retained dispatch without rerunning the task
  ls           List all active 1-to-1 pair bindings and default Pair Mode configuration [alias: list]
  worktrees    Inspect all active, hibernated, retired, quarantined, and on-disk orphan Pair worktrees (read-only)
  gc           Preview or safely clean up retired Pair worktrees (defaults to read-only dry-run)
  recovery     Inspect, restore, or explicitly delete immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`)
  refs         Read-only cross-session aware inventory of hidden `refs/herdr2/*` refs in a repository
  explore      Investigate code read-only: default reuses the bound worker and its isolated checkout; restricted starts a fresh read-only ACP process (Linux bwrap and sandbox required)
  receipt      Submit a version 1 completion report as JSON on stdin. Only for the assigned local Pair worker
  worker       Run task, progress, ask, propose, blocked, ack or inbox as the assigned worker. Pipe a JSON object on stdin
  inbox        Read dispatch messages for this main after a sequence number
  wait         Wait for messages or settlement for up to 30 seconds
  reply        Answer an open question for this main without modifying requirements
  resume       Explicitly continue the latest paused task asynchronously after all answers
  dispatch     Delegate a concrete task to the paired sub-agent and return its reply, diff stat, and reported checks
  steer        Send mid-turn steering guidance to the paired sub-agent
  inspect      Show changes since the last recorded read. Does not approve or merge
  diff         Inspect the pinned diff for the latest or specified dispatch, or its live worktree with `--live`
  takeover     Take over a failed or rejected dispatch in its original isolated checkout
  finish       Finish the active Main takeover and integrate the checkout directly
  merge        Accept a pending candidate by fast-forward or apply its snapshot delta to the working tree
  merged       Owner-only: record the real commit produced by a manual integration of a pending candidate
  reject       Owner-only: return a pending candidate to the worker for edits (rework, nothing discarded)
  rebase       Rebase a pinned task-branch candidate onto the current target branch tip (owner only, inside the isolated worktree)
  rollback     Discard unmerged edits, undo an applied delta or revert an isolated commit. Legacy records use saved patches
  clear        Clear the paired worker's context. Restarts only that worker when in-place clear is unsupported
  compact      Ask the paired worker to compact its context in place
  reset        Terminate the live paired sub-agent and clear its context while keeping the binding
  patch        Sub-agent-authored per-dispatch `.patch` recorder & scoped exporter (zero-RPC local Git helper)
  help         Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 pair acknowledge

```text
Confirm the current main's binding notice without authorizing or starting work

Usage: h2 pair acknowledge [OPTIONS] --notice-id <NOTICE_ID>

Options:
      --json                   JSON output even in a terminal
      --notice-id <NOTICE_ID>  Current binding.awareness.noticeId from pair status --compact
  -h, --help                   Print help
```

## h2 pair bind

```text
Bind a sub-agent (headless ACP by default, or background PTY CLI via `--kind cli`) to a main CLI (`t*`) or ACP (`a*`) session. Prepares the isolated checkout and starts the worker immediately; failures and interactive startup prompts are reported on the binding

Usage: h2 pair bind [OPTIONS]

Options:
      --json
          JSON output even in a terminal

      --main <MAIN>
          Main agent or terminal (`t*`, `a*`, or name). Defaults to current `$H2_AGENT_ID` / `$H2_TERMINAL_ID`

      --agent <AGENT>
          ACP sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...) or custom command spec. Omit to use default

      --kind <KIND>
          Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`)

          Possible values:
          - acp: Headless ACP agent session (`a*`); `agent` names an ACP preset or command spec
          - cli: Background PTY CLI session (`t*`); `agent` may stay empty and `argv` carries the command line

      --cli
          Shorthand for `--kind cli` (background PTY CLI sub-agent)

      --arg <ARGV>
          Custom CLI command/argument (repeatable) used when `kind` is `cli`

      --clear-args
          Clear the bound custom CLI command/arguments

      --model <MODEL>
          Optional model override

      --effort <EFFORT>
          Optional reasoning effort (`low`, `medium`, `high`, `xhigh`)

      --fast <FAST>
          Enable or disable fast execution mode for adapters supporting it (e.g. Codex)
          
          [possible values: true, false]

      --permissions <PERMISSIONS>
          ACP permission policy (`approve-all` by default)
          
          [possible values: approve-all, approve-reads, deny-all, ask]

      --sandbox <SANDBOX>
          Run the sub-agent under Herdr2's OS sandbox (default true)
          
          [possible values: true, false]

      --auto-checkpoint <AUTO_CHECKPOINT>
          Legacy checkpoint preference. Worktree isolation is always enabled
          
          [possible values: true, false]

      --auto-sync-context <AUTO_SYNC_CONTEXT>
          Sync recent main-session context to the sub-agent on first dispatch (default true)
          
          [possible values: true, false]

      --timeout <TIMEOUT>
          Default wait timeout in seconds per dispatch

      --idle-ttl <IDLE_TTL>
          Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation)

      --system-prompt <SYSTEM_PROMPT>
          Optional system prompt appended to the sub-agent

      --reviewer-access <REVIEWER_ACCESS>
          Reviewer access. Restricted requires ACP and Linux bwrap on the target

          Possible values:
          - prompt:     Read-only instructions and local post-turn checks
          - restricted: ACP read permission requests only, read-only Linux mounts for the checkout and owner

      --reviewer <AGENT>
          Enable an independent reviewer agent (`<AGENT>` ACP preset)

      --reviewer-enabled <REVIEWER_ENABLED>
          Enable/disable the reviewer (`--no-reviewer` removes it entirely)
          
          [possible values: true, false]

      --no-reviewer
          Disable and remove the bound reviewer

      --reviewer-kind <REVIEWER_KIND>
          Reviewer execution plane: `acp` (default) or `cli`

          Possible values:
          - acp: Headless ACP agent session (`a*`); `agent` names an ACP preset or command spec
          - cli: Background PTY CLI session (`t*`); `agent` may stay empty and `argv` carries the command line

      --reviewer-cli
          Shorthand for `--reviewer-kind cli`

      --reviewer-arg <ARG>
          Reviewer custom CLI command/argument (repeatable)

      --clear-reviewer-args
          Clear the reviewer's custom CLI command/arguments

      --reviewer-model <REVIEWER_MODEL>
          Reviewer model override

      --reviewer-effort <REVIEWER_EFFORT>
          Reviewer reasoning effort (`low`, `medium`, `high`, `xhigh`, `max`)

      --reviewer-fast <REVIEWER_FAST>
          Reviewer fast execution mode
          
          [possible values: true, false]

      --review-rounds <N>
          Review rounds per subtask (`1..=5`, default 2)
          
          [alias: --reviewer-max-rounds]

      --cwd <CWD>
          Optional working directory override

      --lazy
          Deprecated/advanced: defer worker startup until the first dispatch or worker-mode explore instead of starting it eagerly at bind

      --spawn-reviewer
          Also spawn the configured reviewer session immediately instead of waiting for the first review turn

      --on <MACHINE>
          Target remote machine (`h2 machine ls`)

  -h, --help
          Print help (see a summary with '-h')
```

## h2 pair bypass

```text
Allow the bound main session to edit the paired repository directly for the current turn only

Usage: h2 pair bypass [OPTIONS]

Options:
      --json             JSON output even in a terminal
      --main <MAIN>      Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --reason <REASON>  Short reason why direct local editing is needed for this turn (e.g. user explicitly waived delegation)
      --on <MACHINE>     Target remote machine (`h2 machine ls`)
  -h, --help             Print help
```

## h2 pair clear

```text
Clear the paired worker's context. Restarts only that worker when in-place clear is unsupported

Usage: h2 pair clear [OPTIONS]

Options:
      --json               JSON output even in a terminal
      --main <MAIN>        Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --timeout <TIMEOUT>  Seconds to wait for an in-place CLI clear to settle (1-600)
      --on <MACHINE>       Target remote machine (`h2 machine ls`)
  -h, --help               Print help
```

## h2 pair compact

```text
Ask the paired worker to compact its context in place

Usage: h2 pair compact [OPTIONS]

Options:
      --focus <FOCUS>      What the summary should keep. One line
      --json               JSON output even in a terminal
      --main <MAIN>        Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --timeout <TIMEOUT>  Seconds to wait for compact to settle (1-600)
      --on <MACHINE>       Target remote machine (`h2 machine ls`)
  -h, --help               Print help
```

## h2 pair config

```text
Read global and per-workspace default Pair Mode configuration

Usage: h2 pair config [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair config-set

```text
Update global Pair Mode default sub-agent configuration (`pair.json`)

Usage: h2 pair config-set [OPTIONS]

Options:
      --agent <AGENT>
          Default ACP sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...)

      --json
          JSON output even in a terminal

      --kind <KIND>
          Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`)

          Possible values:
          - acp: Headless ACP agent session (`a*`); `agent` names an ACP preset or command spec
          - cli: Background PTY CLI session (`t*`); `agent` may stay empty and `argv` carries the command line

      --cli
          Shorthand for `--kind cli` (background PTY CLI sub-agent)

      --arg <ARGV>
          Custom CLI command/argument (repeatable) used when `kind` is `cli`

      --clear-args
          Clear the configured custom CLI command/arguments

      --model <MODEL>
          Default model override

      --effort <EFFORT>
          Default reasoning effort (`low`, `medium`, `high`, `xhigh`)

      --fast <FAST>
          Enable or disable fast execution mode for adapters supporting it (e.g. Codex)
          
          [possible values: true, false]

      --permissions <PERMISSIONS>
          Default ACP permission policy (`approve-all`, `approve-reads`, `ask`, `deny-all`)
          
          [possible values: approve-all, approve-reads, deny-all, ask]

      --sandbox <SANDBOX>
          Enable or disable OS process sandboxing for paired sub-agents
          
          [possible values: true, false]

      --auto-checkpoint <AUTO_CHECKPOINT>
          Legacy checkpoint preference. Worktree isolation is always enabled
          
          [possible values: true, false]

      --auto-sync-context <AUTO_SYNC_CONTEXT>
          Enable or disable first-turn distilled context sync from main -> sub
          
          [possible values: true, false]

      --timeout <TIMEOUT>
          Default wait timeout in seconds per dispatch

      --idle-ttl <IDLE_TTL>
          Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation)

      --auto-bind <AUTO_BIND>
          Auto-bind newly opened main sessions with the default sub-agent
          
          [possible values: true, false]

      --guard-mode <GUARD_MODE>
          Delegation guardrail for direct local edits inside the bound repo (`confirm-once`, `strict`, `nudge`)

          Possible values:
          - confirm-once: Block the first direct local edit to the bound repo per turn so the main agent delegates instead; a second attempt or explicit `h2 pair bypass` allows the turn to proceed (default)
          - strict:       Always block direct local edits to the bound repo until `h2 pair bypass` or `h2 pair takeover`
          - nudge:        Never block; inject a non-blocking delegation reminder on direct local edits

      --reviewer-access <REVIEWER_ACCESS>
          Reviewer access. Restricted requires ACP and Linux bwrap on the target

          Possible values:
          - prompt:     Read-only instructions and local post-turn checks
          - restricted: ACP read permission requests only, read-only Linux mounts for the checkout and owner

      --reviewer <AGENT>
          Enable an independent reviewer agent (`<AGENT>` ACP preset)

      --reviewer-enabled <REVIEWER_ENABLED>
          Enable/disable the reviewer (`--no-reviewer` removes it entirely)
          
          [possible values: true, false]

      --no-reviewer
          Shorthand for `--reviewer-no-reviewer`: disable and remove the bound reviewer

      --reviewer-kind <REVIEWER_KIND>
          Reviewer execution plane: `acp` (default) or `cli`

          Possible values:
          - acp: Headless ACP agent session (`a*`); `agent` names an ACP preset or command spec
          - cli: Background PTY CLI session (`t*`); `agent` may stay empty and `argv` carries the command line

      --reviewer-cli
          Shorthand for `--reviewer-kind cli`

      --reviewer-arg <ARG>
          Reviewer custom CLI command/argument (repeatable)

      --clear-reviewer-args
          Clear the reviewer's custom CLI command/arguments

      --reviewer-model <REVIEWER_MODEL>
          Reviewer model override

      --reviewer-effort <REVIEWER_EFFORT>
          Reviewer reasoning effort (`low`, `medium`, `high`, `xhigh`, `max`)

      --reviewer-fast <REVIEWER_FAST>
          Reviewer fast execution mode
          
          [possible values: true, false]

      --review-rounds <N>
          Review rounds per subtask (`1..=5`, default 2)
          
          [alias: --reviewer-max-rounds]

      --workspace <DIR>
          Save the sub-agent spec as a per-workspace override for `<DIR>` instead of global default

      --clear-workspace <DIR>
          Remove the per-workspace default override for `<DIR>`

      --clear-default
          Clear the configured default sub-agent

      --on <MACHINE>
          Target remote machine (`h2 machine ls`)

  -h, --help
          Print help (see a summary with '-h')
```

## h2 pair diff

```text
Inspect the pinned diff for the latest or specified dispatch, or its live worktree with `--live`

Usage: h2 pair diff [OPTIONS]

Options:
      --attempt                        Show this worker round only, relative to its recorded starting tree
      --json                           JSON output even in a terminal
      --main <MAIN>                    Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --dispatch-id <DISPATCH_ID>      Specific dispatch ID (`dp_...`). Defaults to the latest dispatch
      --live                           Read staged, unstaged and untracked edits in the active isolated worktree
      --external-repo <EXTERNAL_REPO>  Read only the named external repository's saved review patches
      --path <PATH>                    Filter unified diff to a specific relative file path
      --on <MACHINE>                   Target remote machine (`h2 machine ls`)
  -h, --help                           Print help
```

## h2 pair dispatch

```text
Delegate a concrete task to the paired sub-agent and return its reply, diff stat, and reported checks

Usage: h2 pair dispatch [OPTIONS] [TASK]

Arguments:
  [TASK]
          Concrete task specification for the sub-agent (omit or pass `-` with `--stdin` to read from stdin)

Options:
      --compact
          Return a summary without worker reply, patch or logs. Inspect pair diff and pair result by ID

      --json
          JSON output even in a terminal

      --stdin
          Read the task specification from standard input (ideal for multi-line heredocs `<<'EOF'`)

      --main <MAIN>
          Main agent or terminal (`t*`, `a*`, or name). Defaults to current session

      --title <TITLE>
          Optional concise title for history/UI display

      --files <FILES>
          Focus file paths (comma-separated or repeatable)

      --acceptance <ACCEPTANCE>
          Acceptance criteria for the delegated task

      --constraints <CONSTRAINTS>
          Guardrails or out-of-scope constraints

      --check <CHECK>
          Optional lightweight syntax/type-check command the sub-agent may run before final `--verify`

      --verify <VERIFY>
          Optional check for the worker to run and report. Core never runs it

      --sync-context <SYNC_CONTEXT>
          Force or skip first-turn main->sub context sync
          
          [possible values: true, false]

      --strict-files
          Require relative `--files` paths. Restore only this round’s out-of-scope edits before publication

      --no-wait
          Return immediately without waiting for the sub-agent turn to settle

      --wake-main
          Allow one automatic ACP Main turn on completion. Never types into a terminal

      --new-task
          Save unfinished edits and refresh the checkout for an unrelated task. Resolve pending candidates first

      --from-dirty
          Dispatch from a temporary working-tree snapshot when the main worktree has uncommitted edits, without touching HEAD

      --review <auto|force|skip>
          Independent review policy for this dispatch: `auto` (default), `force` (even without local file changes), or `skip`

          Possible values:
          - auto:  Review runs after worker completion when local files changed (default)
          - force: Always run review, even with no local file changes (e.g. remote/external workspace edits)
          - skip:  Skip review for this dispatch (low-risk mechanical slices)

      --timeout <TIMEOUT>
          Timeout in seconds for waiting on this dispatch

      --on <MACHINE>
          Target remote machine (`h2 machine ls`)

  -h, --help
          Print help (see a summary with '-h')
```

## h2 pair explore

```text
Investigate code read-only: default reuses the bound worker and its isolated checkout; restricted starts a fresh read-only ACP process (Linux bwrap and sandbox required)

Usage: h2 pair explore [OPTIONS] <TASK>

Arguments:
  <TASK>
          Question for the investigator. Returns source citations and open questions

Options:
      --json
          JSON output even in a terminal

      --mode <worker|restricted>
          Explore mode: `worker` reuses the bound CLI/ACP worker and its checkout; `restricted` starts a fresh read-only ACP process (Linux bwrap + sandbox required)

          Possible values:
          - worker:     Reuse the bound CLI or ACP worker, its context and isolated checkout (default)
          - restricted: Start a fresh restricted read-only ACP process (Linux bwrap + sandbox required)

      --main <MAIN>
          Main agent or terminal. Defaults to the current session

      --on <MACHINE>
          Target remote machine

  -h, --help
          Print help (see a summary with '-h')
```

## h2 pair finish

```text
Finish the active Main takeover and integrate the checkout directly

Usage: h2 pair finish [OPTIONS]

Options:
      --dispatch-id <DISPATCH_ID>  Require this specific latest dispatch
      --json                       JSON output even in a terminal
      --main <MAIN>                Bound main agent or terminal
      --task-id <TASK_ID>          Require this specific takeover task
      --on <MACHINE>               Target remote machine
  -h, --help                       Print help
```

## h2 pair gc

```text
Preview or safely clean up retired Pair worktrees (defaults to read-only dry-run)

Usage: h2 pair gc [OPTIONS]

Options:
      --apply                  Execute safe release of eligible retired checkouts (never removes active bindings or unverified data)
      --json                   JSON output even in a terminal
      --checkout <CHECKOUT>    Limit GC to one checkout ID or path
      --retry                  Re-attempt quarantined, needs_attention, or backed-off retired checkouts
      --include-clean-orphans  With `--apply`, also remove on-disk orphans proven 100% clean against their recorded baseline
      --discard-digest <SHA>   With `--apply --checkout ID`, explicitly discard a quarantined checkout only if its live fingerprint still matches
      --on <MACHINE>           Target remote machine (`h2 machine ls`)
  -h, --help                   Print help
```

## h2 pair inbox

```text
Read dispatch messages for this main after a sequence number

Usage: h2 pair inbox [OPTIONS] --id <ID>

Options:
      --id <ID>        Dispatch ID from this main
      --json           JSON output even in a terminal
      --after <AFTER>  Last read sequence number [default: 0]
  -h, --help           Print help
```

## h2 pair inspect

```text
Show changes since the last recorded read. Does not approve or merge

Usage: h2 pair inspect [OPTIONS] --id <DISPATCH_ID>

Options:
      --id <DISPATCH_ID>                   Latest dispatch ID
      --json                               JSON output even in a terminal
      --candidate <CANDIDATE>              Record that you have examined this exact candidate commit
      --evidence-digest <EVIDENCE_DIGEST>  Required with --candidate when there are external patches
      --main <MAIN>                        Main agent or terminal. Defaults to the current session
      --on <MACHINE>                       Target remote machine
  -h, --help                               Print help
```

## h2 pair ls

```text
List all active 1-to-1 pair bindings and default Pair Mode configuration

Usage: h2 pair ls [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair merge

```text
Accept a pending candidate by fast-forward or apply its snapshot delta to the working tree

Usage: h2 pair merge [OPTIONS]

Options:
      --json                       JSON output even in a terminal
      --main <MAIN>                Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --dispatch-id <DISPATCH_ID>  Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate
      --candidate <CANDIDATE>      Explicit candidate commit SHA; must match the dispatch's pinned candidate
      --on <MACHINE>               Target remote machine (`h2 machine ls`)
  -h, --help                       Print help
```

## h2 pair merged

```text
Owner-only: record the real commit produced by a manual integration of a pending candidate

Usage: h2 pair merged [OPTIONS] --commit <COMMIT>

Options:
      --json                       JSON output even in a terminal
      --main <MAIN>                Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --dispatch-id <DISPATCH_ID>  Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate
      --commit <COMMIT>            Real commit now on the target branch representing the integrated work
      --on <MACHINE>               Target remote machine (`h2 machine ls`)
  -h, --help                       Print help
```

## h2 pair patch

```text
Sub-agent-authored per-dispatch `.patch` recorder & scoped exporter (zero-RPC local Git helper)

Usage: h2 pair patch [OPTIONS] <COMMAND>

Commands:
  record  Idempotently snapshot pre-edit Git working tree(s) into `<dispatch_id>.ledger.tsv` without touching `HEAD` or `.git/index`
  export  Export the incremental unified diff (scoped to `--files` when given) into `<temp>/herdr2-pair-diffs/<id>.patch`
  help    Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 pair patch export

```text
Export the incremental unified diff (scoped to `--files` when given) into `<temp>/herdr2-pair-diffs/<id>.patch`

Usage: h2 pair patch export [OPTIONS]

Options:
      --id <ID>           Dispatch ID (`dp_...`). Defaults to `$H2_PAIR_DISPATCH_ID`
      --json              JSON output even in a terminal
      --repo <DIR>        Additional Git repository directory/directories (repeatable; uses recorded ledger repos by default)
      --files <FILES>     Comma-separated or repeatable list of files modified by this sub-agent (excludes unrelated concurrent edits)
      --source <SOURCE>   External repository label for --stdin or --from-file. Use one label per repository
      --append            Append to an existing `<id>.patch` (e.g. combining local + remote multi-repo patches)
      --stdin             Read raw unified diff text from stdin (e.g. piped from `buildlink exec` / `ssh`) instead of local Git repos
      --from-file <PATH>  Import raw unified diff text from a local file (e.g. transferred from a remote host) instead of local Git repos
      --keep-ledger       Keep `<id>.ledger.tsv` on disk after export (now default; retained for CLI compatibility)
  -h, --help              Print help
```

## h2 pair patch record

```text
Idempotently snapshot pre-edit Git working tree(s) into `<dispatch_id>.ledger.tsv` without touching `HEAD` or `.git/index`

Usage: h2 pair patch record [OPTIONS] [REPOS]...

Arguments:
  [REPOS]...  Git repository directory/directories to record (defaults to `.`)

Options:
      --id <ID>  Dispatch ID (`dp_...`). Defaults to `$H2_PAIR_DISPATCH_ID`
      --json     JSON output even in a terminal
  -h, --help     Print help
```

## h2 pair plan

```text
Compatibility alias for status --compact. Legacy planning options are ignored

Usage: h2 pair plan [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --main <MAIN>   Main agent or terminal. Defaults to the current session
      --on <MACHINE>  Target remote machine
  -h, --help          Print help
```

## h2 pair rebase

```text
Rebase a pinned task-branch candidate onto the current target branch tip (owner only, inside the isolated worktree)

Usage: h2 pair rebase [OPTIONS]

Options:
      --json                       JSON output even in a terminal
      --main <MAIN>                Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --dispatch-id <DISPATCH_ID>  Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate
      --delegate                   On conflicts, keep the rebase paused and let the bound worker resolve it in the isolated worktree
      --on <MACHINE>               Target remote machine (`h2 machine ls`)
  -h, --help                       Print help
```

## h2 pair receipt

```text
Submit a version 1 completion report as JSON on stdin. Only for the assigned local Pair worker

Usage: h2 pair receipt [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 pair recovery

```text
Inspect, restore, or explicitly delete immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`)

Usage: h2 pair recovery [OPTIONS] <COMMAND>

Commands:
  list     List immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`) in a repository (read-only)
  inspect  Inspect metadata, diff stat, and bounded patch of a recovery snapshot ref (read-only)
  restore  Materialize a recovery snapshot into a new or empty directory outside the owner repository
  delete   Atomically delete a recovery ref only if its current OID matches `--expected-oid`
  help     Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 pair recovery delete

```text
Atomically delete a recovery ref only if its current OID matches `--expected-oid`

Usage: h2 pair recovery delete [OPTIONS] --expected-oid <SHA> <TARGET>

Arguments:
  <TARGET>  Recovery ID or full ref name (`refs/herdr2/recovery/<id>`)

Options:
      --expected-oid <SHA>  Exact full commit OID from `h2 pair recovery list`
      --json                JSON output even in a terminal
      --repo <DIR>          Git repository path (defaults to current bound workspace or CWD)
      --on <MACHINE>        Target remote machine (`h2 machine ls`)
  -h, --help                Print help
```

## h2 pair recovery inspect

```text
Inspect metadata, diff stat, and bounded patch of a recovery snapshot ref (read-only)

Usage: h2 pair recovery inspect [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Recovery ID or full ref name (`refs/herdr2/recovery/<id>`)

Options:
      --json          JSON output even in a terminal
      --repo <DIR>    Git repository path (defaults to current bound workspace or CWD)
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair recovery list

```text
List immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`) in a repository (read-only)

Usage: h2 pair recovery list [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --repo <DIR>    Git repository path (defaults to current bound workspace or CWD)
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair recovery restore

```text
Materialize a recovery snapshot into a new or empty directory outside the owner repository

Usage: h2 pair recovery restore [OPTIONS] --to <DIR> <TARGET>

Arguments:
  <TARGET>  Recovery ID or full ref name (`refs/herdr2/recovery/<id>`)

Options:
      --json          JSON output even in a terminal
      --to <DIR>      Destination directory (absolute path; must be new or empty and outside the owner repository)
      --repo <DIR>    Git repository path (defaults to current bound workspace or CWD)
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair refs

```text
Read-only cross-session aware inventory of hidden `refs/herdr2/*` refs in a repository

Usage: h2 pair refs [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --repo <DIR>    Git repository path (defaults to current bound workspace or CWD)
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair reject

```text
Owner-only: return a pending candidate to the worker for edits (rework, nothing discarded)

Usage: h2 pair reject [OPTIONS]

Options:
      --json                       JSON output even in a terminal
      --main <MAIN>                Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --dispatch-id <DISPATCH_ID>  Specific dispatch ID (`dp_...`). Defaults to the latest pending candidate
      --on <MACHINE>               Target remote machine (`h2 machine ls`)
  -h, --help                       Print help
```

## h2 pair reply

```text
Answer an open question for this main without modifying requirements

Usage: h2 pair reply [OPTIONS] --id <ID> --task-rev <TASK_REV> --reply-to <REPLY_TO> <TEXT>

Arguments:
  <TEXT>  Clarification for the worker

Options:
      --json                 JSON output even in a terminal
      --main <MAIN>          Local main address for a desktop reply outside an agent session
      --selected <SELECTED>  Exact option text (required for proposals)
      --id <ID>              Dispatch ID from this main
      --task-rev <TASK_REV>  Current task revision of the question
      --reply-to <REPLY_TO>  Question message ID
  -h, --help                 Print help
```

## h2 pair reset

```text
Terminate the live paired sub-agent and clear its context while keeping the binding

Usage: h2 pair reset [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --main <MAIN>   Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair result

```text
Read one section of a retained dispatch without rerunning the task

Usage: h2 pair result [OPTIONS] --id <DISPATCH_ID>

Options:
      --id <DISPATCH_ID>   Exact dispatch ID in this binding
      --json               JSON output even in a terminal
      --section <SECTION>  Select the summary, verification log, review, file list or external evidence [default: summary] [possible values: summary, verify, review, files, evidence, task]
      --main <MAIN>        Main agent or terminal. Defaults to current session
      --on <MACHINE>       Target remote machine
  -h, --help               Print help
```

## h2 pair resume

```text
Explicitly continue the latest paused task asynchronously after all answers

Usage: h2 pair resume [OPTIONS] --id <ID> --task-rev <TASK_REV>

Options:
      --id <ID>              Paused dispatch ID from this main
      --json                 JSON output even in a terminal
      --task-rev <TASK_REV>  Current task revision
  -h, --help                 Print help
```

## h2 pair rollback

```text
Discard unmerged edits, undo an applied delta or revert an isolated commit. Legacy records use saved patches

Usage: h2 pair rollback [OPTIONS]

Options:
      --expected-tree <EXPECTED_TREE>  Confirm the live checkout fingerprint from --dry-run (required for Main edits)
      --json                           JSON output even in a terminal
      --main <MAIN>                    Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --dispatch-id <DISPATCH_ID>      Specific dispatch ID (`dp_...`). Defaults to latest dispatch
      --force                          Legacy only. Overwrite post-dispatch workspace changes with the full pre-dispatch snapshot
      --dry-run                        Preview mode/affectedFiles/conflicts/warnings without touching the workspace
      --on <MACHINE>                   Target remote machine (`h2 machine ls`)
  -h, --help                           Print help
```

## h2 pair stats

```text
Report retained task attempts, usage coverage, cost and verification outcomes

Usage: h2 pair stats [OPTIONS]

Options:
      --json               JSON output even in a terminal
      --task-id <TASK_ID>  Limit the report to one retained task, including all its attempts
      --main <MAIN>        Main agent or terminal. Defaults to the current session
      --on <MACHINE>       Target remote machine
  -h, --help               Print help
```

## h2 pair status

```text
Show the paired sub-agent status, config, and recent dispatch history for a main session

Usage: h2 pair status [OPTIONS]

Options:
      --compact       Show the active task and latest summary without history or logs
      --json          JSON output even in a terminal
      --main <MAIN>   Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair steer

```text
Send mid-turn steering guidance to the paired sub-agent

Usage: h2 pair steer [OPTIONS] <TEXT>

Arguments:
  <TEXT>  Steering guidance text

Options:
      --dispatch-id <DISPATCH_ID>  Only act on this dispatch ID
      --json                       JSON output even in a terminal
      --main <MAIN>                Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --no-interrupt               Queue behind the current turn instead of interrupting immediately
      --rev-kind <KIND>            Task-record revision kind: append (default), correct or replace
      --target-version <N>         Revision version this correct/replace rewrites (0 = original goal)
      --rev-task-id <ID>           Task identity guard: refuse when the active task differs
      --on <MACHINE>               Target remote machine (`h2 machine ls`)
  -h, --help                       Print help
```

## h2 pair takeover

```text
Take over a failed or rejected dispatch in its original isolated checkout

Usage: h2 pair takeover [OPTIONS]

Options:
      --json                       JSON output even in a terminal
      --main <MAIN>                Bound main agent or terminal. Defaults to the calling session
      --dispatch-id <DISPATCH_ID>  Require this specific latest worker dispatch
      --on <MACHINE>               Target remote machine
  -h, --help                       Print help
```

## h2 pair unbind

```text
Unbind the paired sub-agent from a main session (optionally keeping its process alive)

Usage: h2 pair unbind [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --main <MAIN>   Main agent or terminal (`t*`, `a*`, or name). Defaults to current session
      --keep-sub      Detach the live worker and keep its checkout until exit. Stops the reviewer
      --force         Force destructive unbind even if a pending candidate or Main takeover is unresolved
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 pair wait

```text
Wait for messages or settlement for up to 30 seconds

Usage: h2 pair wait [OPTIONS] --id <ID>

Options:
      --id <ID>            Dispatch ID from this main
      --json               JSON output even in a terminal
      --after <AFTER>      Last read sequence number [default: 0]
      --timeout <TIMEOUT>  Seconds to wait (0-30) [default: 15]
  -h, --help               Print help
```

## h2 pair worker

```text
Run task, progress, ask, propose, blocked, ack or inbox as the assigned worker. Pipe a JSON object on stdin

Usage: h2 pair worker [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 pair worktrees

```text
Inspect all active, hibernated, retired, quarantined, and on-disk orphan Pair worktrees (read-only)

Usage: h2 pair worktrees [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 put

```text
Stage a local file beside a live agent (on its machine); prints its path

Usage: h2 put [OPTIONS] <AGENT> <FILE>

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`
  <FILE>   The file's name, kept so `.png` stays `.png` (CLI: the local file to send)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 read

```text
Print an agent's transcript or final assistant text (`--last`)

Usage: h2 read [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json                   JSON output even in a terminal
      --lines <LINES>          Trailing rendered transcript lines (default: full transcript)
      --last                   Print only the final assistant text from the latest turn
      --wait                   Wait for the agent to finish its current turn or block before reading
      --timeout <TIMEOUT>      With `--wait`: seconds before returning early (default: config, else 180)
      --from-turn <FROM_TURN>  First turn to include when slicing transcript entries (1-based, inclusive)
      --to-turn <TO_TURN>      Last turn to include when slicing transcript entries (1-based, inclusive)
  -h, --help                   Print help
```

## h2 rm

```text
Remove a finished agent

Usage: h2 rm [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent: `a7`, a name, or `machine/a7`

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 run

```text
Start an ACP agent preset, command, or template: `h2 run claude "fix tests"`

Usage: h2 run [OPTIONS] [ARGV]...

Arguments:
  [ARGV]...
          Preset/command and arguments, or a template name and its task

Options:
      --agent <AGENT>
          ACP preset name (`claude`, `codex`, `agy`, ...) or explicit command line

      --json
          JSON output even in a terminal

      --prompt <TEXT>
          Initial prompt queued right after ACP session setup

      --system-prompt <TEXT>
          System prompt appended via `_meta.systemPrompt` on session creation

      --model <MODEL>
          Model override passed to `session/set_config_option` (`model`)

      --effort <EFFORT>
          Reasoning effort override passed to `session/set_config_option` (`reasoning_effort` / `thought_level`)

      --mode <MODE>
          Session mode override passed to `session/set_mode`

      --permissions <MODE>
          Permission policy (`approve-all`, `approve-reads`, `deny-all`, `ask`, `dangerously-skip-permissions`)
          
          [possible values: approve-all, approve-reads, deny-all, ask]

      --dangerously-skip-permissions
          Skip all permission checks (`approve-all` policy plus `bypassPermissions` session mode when supported)

      --no-mcp
          Disable injecting the built-in `herdr2` MCP server into `mcpServers`

      --name <NAME>
          Name, unique among live agents: 1-32 of a-z 0-9 - _ 

      --cwd <CWD>
          Working directory (default: where h2 runs; through the API, the core's; with --on, that machine's home)

      --on <MACHINE>
          Run it on another machine (see `h2 machine ls`); its address is `machine/a7`

      --label <K=V>
          Labels, key=value (repeatable)

      --parent <PARENT>
          Parent agent (default: the agent it is started from)

      --no-parent
          No parent, even when started from an agent

      --no-notify
          Don't send automated notes about it to its parent

      --outlive-parent
          Keep it running when its parent finishes (by default it ends too)

      --rm
          Remove it right after it exits (once a waiting parent has seen it)

      --keep
          Keep recovering via `session/load` (if supported) after crash or restart

      --bg
          Start it and return immediately

      --timeout <TIMEOUT>
          Seconds before a wait checks in, leaving it running (default: config `wait_timeout`, else 180)

      --worktree <MODE>
          Isolate this session in a daemon-owned Git worktree (`auto` only when the checkout is busy or dirty, `always`, or `off`); merge back with `h2 worktree merge <TARGET>`

          Possible values:
          - auto:   Isolate only when the origin checkout is occupied: dirty, another live session working in it, or the repository sets `herdr2.sessionWorktree=always`
          - always: Always isolate into a fresh session worktree
          - off:    Never isolate; run in the requested checkout

      --worktree-name <NAME>
          Optional custom branch/worktree name when isolating with `--worktree` (e.g. `feat/login`)

  -h, --help
          Print help (see a summary with '-h')
```

## h2 schema

```text
Every API method with its JSON Schema, for app builders

Usage: h2 schema [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 send

```text
Queue a prompt into an agent's ACP inbox (or --steer to cancel & deliver next)

Usage: h2 send [OPTIONS] <AGENT> [TEXT]

Arguments:
  <AGENT>  The agent: `a7`, a name, or `machine/a7`
  [TEXT]   Prompt text queued for the agent's ACP inbox (may be empty when sending `--image`/`--resource`/`content`)

Options:
      --image <FILE>         Attach one or more local image files (PNG/JPEG/WebP/GIF/SVG, <= 8 MB) as native ACP image blocks
      --json                 JSON output even in a terminal
      --resource <FILE>      Attach one or more local files as ACP embedded resource blocks (text or binary <= 8 MB)
      --resource-link <URI>  Attach one or more URIs or file paths as ACP `resource_link` blocks
      --steer                Cancel the active ACP turn (`session/cancel`) and deliver this prompt next
      --if <STATUS>          Only enqueue if the status is exactly this [possible values: idle, working]
      --wait                 Wait for the turn this send triggers
      --timeout <TIMEOUT>    With wait: seconds before it checks in (default: config, else 180)
      --from <FROM>          Sender address attributed in `<h2 from="...">` tags (default: caller)
  -h, --help                 Print help
```

## h2 server

```text
Start, stop or inspect the core

Usage: h2 server [OPTIONS] <COMMAND>

Commands:
  start    
  stop     
  status   
  restart  Restart the core (e.g. after an update); kept agents resume via `session/load`
  help     Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 server restart

```text
Restart the core (e.g. after an update); kept agents resume via `session/load`

Usage: h2 server restart [OPTIONS]

Options:
      --fresh  Take this shell's environment for new agents; run from outside an agent
      --json   JSON output even in a terminal
  -h, --help   Print help
```

## h2 server start

```text
Usage: h2 server start [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 server status

```text
Usage: h2 server status [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 server stop

```text
Usage: h2 server stop [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 session

```text
Inspect historical CLI agent sessions for a workspace and generate full-access resume commands (`ls`, `read`)

Usage: h2 session [OPTIONS] <COMMAND>

Commands:
  ls    List historical CLI agent sessions for a workspace and CLI agent, with full-access resume commands
  read  Read structured conversation entries of a historical CLI agent session
  help  Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 session ls

```text
List historical CLI agent sessions for a workspace and CLI agent, with full-access resume commands

Usage: h2 session ls [OPTIONS] [TARGET]

Arguments:
  [TARGET]  Optional live terminal (`t1` or `machine/t1`) to infer workspace and CLI agent

Options:
      --cwd <CWD>      Workspace directory path (overrides `target`'s cwd when given)
      --json           JSON output even in a terminal
      --agent <AGENT>  CLI agent kind (`claude`, `codex`, `agy`, `cursor`, `grok`, `zcode`, `opencode`, `qwen`, `gemini`, `pi`, `hermes`, ...)
      --on <MACHINE>   Target remote machine (`h2 machine ls`)
      --limit <LIMIT>  Maximum number of sessions to return (default 60)
  -h, --help           Print help
```

## h2 session read

```text
Read structured conversation entries of a historical CLI agent session

Usage: h2 session read [OPTIONS] <SESSION_ID>

Arguments:
  <SESSION_ID>  Session ID to inspect

Options:
      --agent <AGENT>    CLI agent kind (`claude`, `codex`, `agy`, `cursor`, `grok`, `zcode`, `opencode`, ...)
      --json             JSON output even in a terminal
      --target <TARGET>  Optional terminal (`t1` or `machine/t1`) to infer agent, workspace, or remote machine
      --cwd <CWD>        Workspace directory hint
      --on <MACHINE>     Target remote machine (`h2 machine ls`)
      --limit <LIMIT>    Maximum entries to return (default 500)
  -h, --help             Print help
```

## h2 skill

```text
Detect coding agents and install/update bundled Herdr2 companion skills (`status`, `install`, `sync`, `ai-install`)

Usage: h2 skill [OPTIONS] <COMMAND>

Commands:
  status      Inspect detected coding agent skill directories and installed Herdr2 skill versions
  install     Install or update bundled Herdr2 companion skills (`herdr2`, `drove`, `drove-add`, `drove-setup`)
  sync        Update all already-installed bundled Herdr2 skills to this h2 build's version
  ai-install  Use built-in Core AI to inspect local or remote coding agents and install Herdr2 skills automatically
  help        Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 skill ai-install

```text
Use built-in Core AI to inspect local or remote coding agents and install Herdr2 skills automatically

Usage: h2 skill ai-install [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --query <TEXT>  Optional hint about a custom agent name or desired skill location
      --lang <LANG>   Preferred explanation language (`zh-CN` or `en`)
      --dry-run       Plan only without writing skill files to disk
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 skill install

```text
Install or update bundled Herdr2 companion skills (`herdr2`, `drove`, `drove-add`, `drove-setup`)

Usage: h2 skill install [OPTIONS]

Options:
      --all              Install into all detected agent skill directories
      --json             JSON output even in a terminal
      --detected-only    Only install into agents actually detected on disk/PATH (do not create fallback dirs)
      --agent <AGENT>    Target a specific known agent ID (e.g. claude, codex, agy, cursor, grok, opencode, hermes, zcode, trae, qoder, ...)
      --target <DIR>     Target a custom skills root directory
      --skills <SKILLS>  Comma-separated subset of skills to install (default: all bundled skills)
      --on <MACHINE>     Target remote machine (`h2 machine ls`)
  -h, --help             Print help
```

## h2 skill status

```text
Inspect detected coding agent skill directories and installed Herdr2 skill versions

Usage: h2 skill status [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 skill sync

```text
Update all already-installed bundled Herdr2 skills to this h2 build's version

Usage: h2 skill sync [OPTIONS]

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Target remote machine (`h2 machine ls`)
  -h, --help          Print help
```

## h2 templates

```text
Templates you can run by name (~/.config/herdr2/templates)

Usage: h2 templates [OPTIONS]

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 update

```text
Swap this h2 for another build and restart core

Usage: h2 update [OPTIONS]

Options:
      --from <FILE>      A herdr2 binary to use (default: download the latest release)
      --json             JSON output even in a terminal
      --version <X.Y.Z>  At least this release (`0.1.4`): nothing changes when this h2 is already that or newer
      --force            Allow an older version (saved state only moves forward), or a release of another protocol generation
  -h, --help             Print help
```

## h2 wait

```text
Wait for children (--children any) or one agent; a message to you also ends it

Usage: h2 wait [OPTIONS] [AGENT]

Arguments:
  [AGENT]  The agent; with `children`, whose children (default: the caller)

Options:
      --children <CHILDREN>  Wait on children instead: all = until none is working, any = next news or a message to you [possible values: any, all]
      --json                 JSON output even in a terminal
      --output <OUTPUT>      End when streamed transcript output after the wait starts contains this text. Blocked, error or exit end it too
      --timeout <TIMEOUT>    Seconds before it checks in (default: config `wait_timeout`, else 180)
      --no-timeout           Wait indefinitely until status, exit, output, or message (for background runners)
  -h, --help                 Print help
```

## h2 workspace

```text
Discover independent Git repositories below a project directory and show their status

Usage: h2 workspace [OPTIONS] <COMMAND>

Commands:
  repos          Discover independent Git repositories below a project directory
  worktree-plan  Plan read-only multi-repository session worktrees without creating them
  commit         Stage and commit selected repository-relative paths in independent Git repositories
  help           Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 workspace commit

```text
Stage and commit selected repository-relative paths in independent Git repositories

Usage: h2 workspace commit [OPTIONS] --selection <REPO:PATH> --message <TEXT>

Options:
      --cwd <CWD>              Project directory. It may be a non-Git directory containing independent Git repositories. Defaults to the current directory
      --json                   JSON output even in a terminal
      --selection <REPO:PATH>  Repository/path selection in `REPO:PATH` form (repeatable; REPO is a logical name from `workspace repos`)
  -m, --message <TEXT>         Commit message shared by every selected repository
      --dry-run                Validate selections and report the planned per-repository commits without running Git
  -h, --help                   Print help
```

## h2 workspace repos

```text
Discover independent Git repositories below a project directory

Usage: h2 workspace repos [OPTIONS]

Options:
      --cwd <CWD>       Project directory. It may be a non-Git directory containing independent Git repositories. Defaults to the current directory
      --json            JSON output even in a terminal
      --max-depth <N>   Maximum subdirectory depth below the workspace root to scan (1 = direct children; default: unlimited)
      --exclude <NAME>  Directory names to skip while scanning (repeatable). The workspace root itself is never excluded
  -h, --help            Print help
```

## h2 workspace worktree-plan

```text
Plan read-only multi-repository session worktrees without creating them

Usage: h2 workspace worktree-plan [OPTIONS] --session-tag <TAG>

Options:
      --cwd <CWD>          Project directory. It may be a non-Git directory containing independent Git repositories. Defaults to the current directory
      --json               JSON output even in a terminal
      --session-tag <TAG>  Session tag used for planned worktree branches and daemon-state paths
      --max-depth <N>      Maximum subdirectory depth below the workspace root to scan (1 = direct children; default: unlimited)
      --exclude <NAME>     Directory names to skip while scanning (repeatable). The workspace root itself is never excluded
  -h, --help               Print help
```

## h2 worktree

```text
Preflight or merge a session worktree back into its origin checkout

Usage: h2 worktree [OPTIONS] <COMMAND>

Commands:
  preflight  Diagnose a session worktree merge-back: dirty files, origin ahead commits, trial-merge conflicts
  merge      Merge a session worktree back into its origin checkout (fast-forward or in-worktree auto-rebase; never deletes unmerged work)
  help       Print this message or the help of the given subcommand(s)

Options:
      --json  JSON output even in a terminal
  -h, --help  Print help
```

## h2 worktree merge

```text
Merge a session worktree back into its origin checkout (fast-forward or in-worktree auto-rebase; never deletes unmerged work)

Usage: h2 worktree merge [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Session address or name whose worktree merges back

Options:
      --json             JSON output even in a terminal
      --no-cleanup       Keep the worktree even after a successful merge
      --no-auto-resolve  Never hand conflict resolution to the live session
      --on <MACHINE>     Merge a session on another machine
  -h, --help             Print help
```

## h2 worktree preflight

```text
Diagnose a session worktree merge-back: dirty files, origin ahead commits, trial-merge conflicts

Usage: h2 worktree preflight [OPTIONS] <TARGET>

Arguments:
  <TARGET>  Session address or name (`a7`, `t3`, or a label name)

Options:
      --json          JSON output even in a terminal
      --on <MACHINE>  Diagnose a session on another machine
  -h, --help          Print help
```
