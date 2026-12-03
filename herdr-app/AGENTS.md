# Herdr2 Desktop App (`herdr2`)

The Herdr2 desktop app (`herdr2`): a native GPUI + `libghostty-vt` client of
`herdr2-core` (`h2`) in the [yuandaimaahao/herdr2](https://github.com/yuandaimaahao/herdr2) monorepo.

If `AGENTS.local.md` exists, read it too: local maintainer rules.

## Compatibility

Preserve compatibility with released versions and installed user data under
`~/.config/herdr2-app` (or `$HERDR2_APP_HOME`). Discuss breaking schema or
config changes before altering documented behavior.

## Keeping the native host core lean

The Rust host (`src/` — model, machine layout documents, commands, terminal rendering,
and shared mod APIs) stays focused; panels, menus, dialogs, and workflows live in
JavaScript mods (`defaults/mods/` and `defaults/frame/`). Before growing the Rust
core instead of writing or extending a mod, ask three questions:

1. Does the native host itself act on it (changing window/terminal behavior, not only UI layout)?
2. Can only the native host observe it (for example while no mod is mounted)?
3. Can mods not implement it cleanly and performantly through `herdr` / `h2` APIs?

If all three are no, keep it in mods.

`herdr2 --skill` prints the window manual in `src/SKILL.md`.
Keep it current when changing agent-facing behavior.

## The guide users' agents read

`defaults/AGENTS.md` is written into every user's `~/.config/herdr2-app` on
every start: it is how their agents learn what the app can do. Any change to
what users or agents can do (a command, a `settings.json` key, a layout or mod
capability, or a home file) must update `defaults/AGENTS.md` in the same change.
`cargo test` checks that `defaults/AGENTS.md` names every command
(`commands::tests::the_guide_names_every_command`) and every `settings.json` key
(`settings::tests::the_guide_explains_every_setting`). Keep it concise and accurate;
`gpui-kit.d.ts` and `herdr.d.ts` hold the full TypeScript surface.

## What ships in the box

`defaults/` is embedded into the app (and packaged into hot-updatable UI bundles):
29 shipped mods (`defaults/mods/*`), `frame/` (`welcome`, `settings`), `layouts/*.json`
(`main`, `terminals`, `win98`), `programs.json`, `themes/*.json`, `keys.json`
(Linux, Windows), and `keys.macos.json` (macOS). Shipped layouts and mods are
refreshed on start; user-edited shipped files are preserved aside as `*-edited`
copies. `keys.json` is installed when missing, and unedited release originals in
`src/keys/shipped/` are upgraded automatically while custom edits are never overwritten.

## Platform differences

Gate per OS only where the OS genuinely behaves differently. A one-line
`cfg!(windows)` next to a platform quirk with a short comment is fine; larger
platform logic belongs in dedicated modules rather than `#[cfg]` scattered
through shared code. Keep Windows, macOS, and Linux behavior covered by tests.

## Building and testing

- `just build`, `just test` (Bun mod tests + `cargo test --locked`), `just docs-check`.
- `just install` builds a release binary and runs the platform installer (`~/.local/share/herdr2` + `~/.local/bin/herdr2` on Linux, `~/Applications/Herdr2.app` on macOS, `%LOCALAPPDATA%\Programs\herdr2` on Windows).
- For fast zero-recompile UI/mod iteration during development, use `../scripts/dev.sh` (or `../scripts/dev.ps1` on Windows) which points `dev_defaults_dir` / `HERDR2_DEV_DEFAULTS` at `herdr-app/defaults/`.

Never run a bare `target/*/herdr2` (with no arguments) on a machine where you
use Herdr2 without setting `HERDR2_APP_HOME` to a scratch directory and an
isolated `H2_SESSION`: otherwise it opens a second window against your live setup.
Read-only subcommands (`--help`, `commands`) are safe.

On Linux, test window/UI automation inside the isolated QA sandbox (`../scripts/qa/sandbox.sh`):
it provisions a private `H2_SESSION`, isolated `HERDR2_APP_HOME`, and headless display
under `/var/tmp/herdr2-qa-*` so nothing touches your real desktop or running `h2` daemon.
Never synthesize pointer or keyboard input on a user's live display, and tear down
the sandbox (`../scripts/qa/sandbox.sh down`) when finished.

## Contributing & releases

Work on a feature branch and open a pull request to `main` on
[github.com/yuandaimaahao/herdr2](https://github.com/yuandaimaahao/herdr2).
CI (`just test` and `just docs-check`) must pass before merging. Use lowercase
conventional commits (`feat:`, `fix:`, `docs:`, `chore:`).

Release notes are maintained in the monorepo root `../CHANGELOG.md` using
bilingual `## vX.Y.Z (YYYY-MM-DD)` entries. End-to-end version bumps, tag builds,
GitHub Releases installers (`.dmg`, `.exe`, `.deb`, `.tar.gz`), and rolling
`ota-latest` hot-update channel verification follow `../skills/herdr2-release/SKILL.md`.

Never stop, signal, or restart a user's live `herdr2` app or `h2` core daemon.
Always use an isolated `HERDR2_APP_HOME` and `H2_SESSION` for automated tests.
