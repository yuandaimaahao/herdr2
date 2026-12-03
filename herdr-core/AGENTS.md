# herdr2

If AGENTS.local.md exists, read it too: the maintainer's local rules.

`herdr2` (CLI command `h2`) is a persistent dual-plane background daemon and
multi-agent orchestration runtime:
- **Headless ACP plane (`a*`)**: spawns and drives coding agents over stdio NDJSON
  without PTYs or terminal emulation, tracks structured state and transcripts, queues
  prompts, mediates permissions and form elicitations, and injects an MCP coordination server.
- **Workspace PTY plane (`t*`)**: hosts interactive shells and native CLI agents inside
  persistent `holder` processes (`pty_reg`), bridged cleanly across local and SSH machines.

Read the code. This file only holds what reading won't tell you: the rules,
the traps, and the handful of decisions that look arbitrary until you know
why.

`h2 --skill` prints the manual in `crates/herdr2/src/SKILL.md`. The
installable skill is the short stub in `skills/herdr2/SKILL.md`: it says
when to use h2 and points to `h2 --skill`, so it rarely changes.
Keep the manual current when changing agent-facing behavior.

## The dual-plane rule

Keep the two execution planes strictly separated:
- **ACP agents (`a*`)** are purely headless over stdio NDJSON. Never give `a*` sessions a PTY,
  never pass terminal identity variables (`TERM`, `COLORTERM`, `TERM_PROGRAM`), and never scrape
  ANSI screens for them. Advertise `terminal: false` and
  `fs: { readTextFile: false, writeTextFile: false }` in ACP `initialize`.
- **Workspace terminals (`t*`)** live exclusively in `holder` + `pty_reg` for human interactive
  shells and native TUI/CLI coding agents.

## Rules that aren't in the code

- Coexists cleanly alongside legacy `herdr-core` (`hc`): distinct binary (`herdr2`/`h2`),
  env vars (`H2_*`, `HERDR2_*`), config (`~/.config/herdr2`), state (`~/.local/state/herdr2`),
  and runtime sockets (`$XDG_RUNTIME_DIR/herdr2`).
- Every action reports what was observed, never what was assumed.
- One API; the CLI is one call per command. The schema is generated from one
  method table, so params and results in `api/types.rs` are also CLI args and
  the published schema. Change them and regenerate:
  `H2_UPDATE_SCHEMA=1 cargo test -p herdr2 --test m0`.
- Lean, KISS, always. Fewer lines, fewer files, fewer dependencies.
- Deciding code stays separate from IO, so it tests without processes.
- Gate per OS only where the OS really behaves differently, and keep it in
  `platform/` (`unix.rs`, `windows.rs`) behind one interface: shared code
  calls `platform::…` and has no `#[cfg]` of its own.
- Aim for source files under ~32 KB, hard cap 48 KB because read tools stop
  near 50. Split along a real seam when you next touch one that's over.

## Traps

- Tests and smokes run in isolated sessions (`H2_SESSION`) with scratch XDG
  paths under `/var/tmp`. Never touch the machine's real `herdr-core` (`hc`)
  or its running sessions. Clean up scratch data.
- `just install` replaces the installed binary and restarts core. Keeping `--keep`
  agents resumes them via ACP `session/load`.
- A dependency change needs `just notices`; a test fails if a crate is missing
  from the notices.
- `rustfmt.toml` width 120 is the format and CI checks it: `just fmt`.
  `just lint` is fmt, clippy, and clippy for Windows from Linux. `just check`
  is lint plus the whole suite.

## Contributing & releases

Work on a feature branch and open a pull request to `main` on
[github.com/yuandaimaahao/herdr2](https://github.com/yuandaimaahao/herdr2).
CI (`just check` + doc/schema checks) must pass before merging. Use clear
lowercase conventional commit messages (`feat:`, `fix:`, `docs:`, `chore:`).

Release notes live in the repository root `../CHANGELOG.md` using bilingual
`## vX.Y.Z (YYYY-MM-DD)` sections covering user-facing changes across Core,
Desktop App, Drove, and Skills. Follow the end-to-end release checklist in
`../skills/herdr2-release/SKILL.md` when cutting a `vX.Y.Z` tag and publishing
GitHub Releases + `ota-latest` manifests.
