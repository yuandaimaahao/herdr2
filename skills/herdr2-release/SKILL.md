---
name: herdr2-release
description: "Run the end-to-end Herdr2 release workflow: pre-release verification (tests, docs, QA drift), version bump across Cargo.toml & Windows installer files, local Linux/Windows build (scripts/release-local.sh), clean git commit, push to GitHub main, create/push release tag vX.Y.Z to trigger the macOS-only GitHub Actions workflow, monitor CI (handling macOS quirks & --failed reruns), then scripts/release-local.sh publish to upload local Linux/Windows artifacts and finalize SHA256SUMS + OTA manifests, and optionally run an end-to-end OTA upgrade smoke test."
---

# Herdr2 Release Workflow Skill

Use this skill whenever the user wants to **publish a new version of Herdr2** (full multi-platform installers on GitHub Releases), **push an OTA hot-update** (`ota-latest` rolling channel), or **verify an end-to-end OTA upgrade**.

## Platform Ownership (who builds what)

| Platform | Built by | Produced on | Artifacts |
| --- | --- | --- | --- |
| **macOS** (aarch64 + x86_64) | `.github/workflows/release.yml` on tag push | GitHub Actions `macos-15-intel` | `Herdr2-X.Y.Z-macos-*.dmg` + macOS OTA archives |
| **Linux** (x86_64) | `scripts/release-local.sh build` | maintainer's Linux machine | `herdr2_X.Y.Z_amd64.deb` + `herdr2-X.Y.Z-linux-x86_64.tar.gz` + Linux OTA archives |
| **Windows** (x86_64) | `scripts/release-local.sh build` (cargo-xwin cross) | maintainer's Linux machine | Windows OTA archives (`herdr2-app-windows-x86_64.tar.gz`, `herdr2-core-windows-x86_64.zip`); no Inno Setup `.exe` — users install via `app-install.ps1` |

`scripts/release-local.sh publish` (run after macOS CI succeeds) uploads the local installers & OTA archives via `gh release`, regenerates `SHA256SUMS.txt` over the full asset set, and re-publishes `app-latest.json` / `core-latest.json` with all platforms' targets. CI's first-pass macOS-only manifests are expected to be clobbered by this step; upload manifests LAST so clients never see a SHA-256 whose archive is still uploading.

## Release Channels Overview

| Channel | Trigger | What Gets Published | Who Receives It |
| --- | --- | --- | --- |
| **UI Hot-Update (No Restart)** | Push to `main` touching `herdr-app/defaults/**` (or `ota-update.yml` dispatch) | `herdr2-ui-bundle.tar.gz` + `ui-latest.json` on tag `ota-latest` | Existing installed Herdr2 users see top-right **Update / 更新** button (~200ms live reload, zero terminal interruption) |
| **Core / App Rolling OTA** | Push to `main` touching `herdr-core/**`, `drove-web/**`, or `herdr-app/src/**` | `core-latest.json` / `app-latest.json` + platform archives on tag `ota-latest` | Existing installed users via top-right **Update / 更新** button or `h2 update` |
| **Full Versioned Release** | Push git tag `vX.Y.Z` (or `release.yml` dispatch) | `Herdr2-X.Y.Z-macos-aarch64.dmg`, `Herdr2-X.Y.Z-macos-x86_64.dmg`, `herdr2_X.Y.Z_amd64.deb`, `herdr2-X.Y.Z-linux-x86_64.tar.gz`, `herdr2-install-SKILL.md`, `SHA256SUMS.txt` + syncs `ota-latest`; Windows installs via `app-install.ps1` from `ota-latest` | New & existing users downloading directly from GitHub Releases |

---

## Procedure: Full Versioned Release (`vX.Y.Z`)

### Step 1: Confirm Target Version & Clean Workspace

1. Inspect current versions, working tree, and remote tags:
   ```bash
   git status --short
   git branch -vv
   grep -m1 '^version' herdr-app/Cargo.toml herdr-core/crates/herdr2/Cargo.toml
   git ls-remote --tags origin
   ```
2. Check if target tag `vX.Y.Z` already exists on `origin` or locally:
   - If `vX.Y.Z` exists on `origin` as a real released Herdr2 version, bump to the next semver version instead of overwriting unless the user explicitly asks to re-tag.
   - If `vX.Y.Z` only exists locally from legacy upstream tags (not on `origin`), replace the local tag (`git tag -f -a vX.Y.Z -m "Herdr2 vX.Y.Z"`) after confirming `git ls-remote --tags origin` has no conflicting `vX.Y.Z`.
3. Update `version = "X.Y.Z"` in ALL versioned files and write **bilingual (Chinese + English) release notes** in `CHANGELOG.md` clearly listing both **New Features / 新增功能** and **Bug Fixes / 问题修复**:
   - `CHANGELOG.md` (`## vX.Y.Z` with `### 中文` and `### English` sections)
   - `herdr-app/Cargo.toml`
   - `herdr-core/crates/herdr2/Cargo.toml`
   - `herdr-app/distribution/windows/herdr2.iss` (`#define MyAppVersion "X.Y.Z"` default)
   - Refresh lockfiles so `--locked` passes in CI:
     ```bash
     (cd herdr-core && H2_SKIP_WEB_BUILD=1 cargo update -p herdr2)
     (cd herdr-app && cargo update -p herdr2)
     ```

### Step 2: Pre-Release Verification Gate

Run all fast checks before committing/tagging (do NOT skip). **Important**: keep `--lib cli::skill` and `--test cli_docs --test skill` as separate commands — passing a lib filter alongside `--test` causes Cargo to filter out the integration tests (`0 passed; N filtered out`).

```bash
# 1. Release script & OTA manifest tests
python3 -m unittest discover -s scripts -p "test_*.py"

# 2. Frontend Mod & Welcome / Settings / Tabs unit tests
(cd herdr-app && bun test scripts/*.test.ts)

# 3. Core CLI unit tests + docs + Skill integration tests (separate commands!)
(cd herdr-core && H2_SKIP_WEB_BUILD=1 cargo test --locked -p herdr2 --lib cli::skill)
(cd herdr-core && H2_SKIP_WEB_BUILD=1 cargo test --locked -p herdr2 --test cli_docs --test skill)
# Also run `--test machines` if `machines.rs` changed, and `(cd drove-web && npm run build)` if `drove-web/` changed.

# 4. App updater, core discovery, hotkeys, and GPUI QuickJS render tests
(cd herdr-app && cargo test --locked --bin herdr2 -- \
  update::tests ui_update::tests core_bin::tests keys::tests \
  mods::render_tests::settings_sections_and_updates \
  mods::render_tests::brand_and_panel_buttons_render_by_default)

# 5. QA contract drift check
python3 scripts/qa/sync_check.py --drift
```

If `cli_docs` reports `docs/commands.md is stale`, refresh it with:
```bash
(cd herdr-core && H2_SKIP_WEB_BUILD=1 H2_UPDATE_DOCS=1 cargo test --locked -p herdr2 --test cli_docs)
```

If platform-gated Rust code (`#[cfg(windows)]` / `#[cfg(target_os = "macos")]`) was modified, audit the symbol paths against `Cargo.toml` features before pushing to avoid 25-minute CI round-trips.

### Step 3: Build Local Linux/Windows Artifacts (BEFORE tagging)

```bash
bash scripts/release-local.sh build
```

This bakes `HERDR2_DEFAULT_RELEASES_URL=https://github.com/<owner>/herdr2/releases/download/ota-latest` into both binaries (compile-time `option_env!`, same as CI), builds drove-web, then produces `dist/installers/` (deb + universal tar.gz) and `dist/ota/` (app/core archives for linux-x86_64 + windows-x86_64). Windows cross-compiles go through cargo-xwin + `scripts/zig-xwin.sh` (auto-installed on first run).

**Windows MSVC / Zig flags**: both `herdr-core/vendor/ghostty` and `herdr-app/vendor/ghostty` must keep MSVC 14.52 / Zig 0.16 flags (`-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH`, `-Wno-unused-command-line-argument`, `-Wno-pragma-clang-attribute`, `-Wno-array-bounds`) in `pkg/simdutf/build.zig` and `src/build/SharedDeps.zig`.

### Step 4: Commit, Push `main`, Tag `vX.Y.Z`, Push Tag

```bash
git push origin main
git tag -a vX.Y.Z -m "Herdr2 vX.Y.Z"
git push origin refs/tags/vX.Y.Z
```

The tag push triggers the macOS-only `release.yml`, which builds the DMGs, creates the versioned GitHub Release with macOS assets + notes, and publishes first-pass (macOS-only) SHA256SUMS / OTA manifests. It also publishes the UI OTA bundle to `ota-latest`.

*(If replacing an old unpushed local tag, use `git tag -f -a vX.Y.Z -m "Herdr2 vX.Y.Z"` before pushing.)*

### Step 5: Monitor GitHub Actions & Handle Known CI Quirks

1. List triggered workflows (prefer `gh api` with retries over long-lived `gh run watch`, which can exit on transient network EOFs):
   ```bash
   gh api repos/<owner>/herdr2/actions/runs?per_page=5 \
     --jq '.workflow_runs[] | {id, name, head_branch, status, conclusion, html_url}'
   ```
2. Inspect per-job progress:
   ```bash
   gh api repos/<owner>/herdr2/actions/runs/<run-id>/jobs \
     --jq '.jobs[] | {name, status, conclusion, started_at, completed_at, id, current_step: [.steps[] | select(.status=="in_progress") | .name]}'
   ```
3. **Known CI Characteristics & Recovery Playbook**:
   - **Expected duration**: `macos-15-intel` (cross-compiling `--target aarch64-apple-darwin` to avoid GitHub `macos-latest`/`macos-15` arm64 pool 15-minute capacity timeouts) ~35–65m depending on Intel host load.
   - **Do NOT cancel `Build herdr-core & herdr-app + macOS DMG` early**: slow Intel hosts can legitimately take 50–65 minutes to compile both Rust release workspaces + Zig Ghostty + GPUI + QuickJS JIT.
   - **Hung `mlugg/setup-zig@v2`**: If step `Run mlugg/setup-zig@v2` stays `in_progress` for >10 minutes, the Zig mirror download has stalled. Cancel the run (`gh run cancel <run-id> --repo <owner>/herdr2`), wait ~20–30s for `status: completed`, then run:
     ```bash
     gh run rerun <run-id> --failed --repo <owner>/herdr2
     ```
     This preserves already-succeeded jobs & artifacts and only reruns the failed ones + `publish`.

### Step 6: Publish Local Artifacts & Verify the Release

Once the CI `publish` job has succeeded:

```bash
bash scripts/release-local.sh publish
```

Then verify assets on BOTH `vX.Y.Z` and `ota-latest`:

```bash
gh release view vX.Y.Z --repo <owner>/herdr2
gh release view ota-latest --repo <owner>/herdr2
```

Confirm assets on `vX.Y.Z` (5):
- `Herdr2-X.Y.Z-macos-aarch64.dmg` & `Herdr2-X.Y.Z-macos-x86_64.dmg` (verify macOS job log shows `Mach-O 64-bit executable arm64` / `x86_64` for both `herdr-core` and `Herdr2`)
- `herdr2_X.Y.Z_amd64.deb`
- `herdr2-X.Y.Z-linux-x86_64.tar.gz`
- `SHA256SUMS.txt` (must cover ALL assets) & `herdr2-install-SKILL.md`

Confirm assets on `ota-latest`:
- `herdr2-app-{linux-x86_64,windows-x86_64,macos-aarch64,macos-x86_64}.tar.gz`
- `herdr2-core-{linux-x86_64,windows-x86_64}.tar.gz` / `.zip` + `herdr2-core-macos-*.tar.gz`
- `app-latest.json` / `core-latest.json` / `ui-latest.json` whose `targets` cover every platform, plus `app-install.*`, `core-install.*`, `core-*-manifest.json`, `herdr2-ui-bundle.tar.gz`

### Step 7: End-to-End OTA Hot-Update Smoke Test (Old Version -> `vX.Y.Z`)

When verifying OTA hot-update end-to-end on Linux (always in an isolated temp dir so the user's real `~/.local/bin` and `~/.config/herdr2-app` are untouched):

1. **Snapshot previous version (`vPREV`)** before or from `vPREV` GitHub Release (`herdr2-PREV-linux-x86_64.tar.gz` or prior `ota-latest` archives).
2. **Core OTA (`h2 update`)**:
   - Extract `vPREV` `herdr2` core binary into `/tmp/<test>/bin/h2`, confirm `./h2 --version` prints `h2 PREV`.
   - Run with isolated `HOME=/tmp/<test>/home` and live `HERDR2_RELEASES_URL=https://github.com/<owner>/herdr2/releases/download/ota-latest`:
     - `h2 update --check` (or `h2 update`) -> downloads `core-latest.json` + `herdr2-core-linux-x86_64.tar.gz`, verifies SHA-256, swaps binary in-place.
     - Confirm `./h2 --version` now prints `h2 X.Y.Z`.
3. **App OTA (`app-latest.json` + binary swap)**:
   - Extract `vPREV` app tarball (`herdr2/herdr2` + `herdr2/herdr2.svg`) into `/tmp/<test>/app/herdr2`, confirm `./herdr2 --version` prints `herdr2 PREV`.
   - Fetch live `app-latest.json`, verify `version == X.Y.Z` and target `linux-x86_64` SHA-256, and exercise real `herdr2` startup/check-and-swap (or `herdr-app` updater flow) against live `ota-latest`, confirming the upgraded executable prints `herdr2 X.Y.Z`.
4. **UI Hot-Update (`ui-latest.json` + `herdr2-ui-bundle.tar.gz`)**:
   - Verify live `ui-latest.json` version (`X.Y.Z-ui.N`), download `herdr2-ui-bundle.tar.gz`, verify SHA-256, and run `herdr-app` UI hot-update apply against live `ota-latest` in an isolated `app_dir`, verifying `ui-bundle.json` receipt and live mod/frame sync without restart.

---

## Procedure: UI-Only OTA Hot-Update (No New Version Tag Needed)

When you only changed JS UI/mods/layouts/themes under `herdr-app/defaults/`:

1. Run `(cd herdr-app && bun test scripts/*.test.ts)` and `python3 scripts/qa/sync_check.py --drift`.
2. Commit & push to `origin main`:
   ```bash
   git push origin main
   ```
3. `.github/workflows/ota-update.yml` automatically packs `herdr2-ui-bundle.tar.gz` + `ui-latest.json` into `ota-latest` within ~15 seconds.
4. Or trigger manually if needed:
   ```bash
   gh workflow run ota-update.yml --repo <owner>/herdr2 -f build_ui=true
   ```
5. Users' running Herdr2 windows detect the new `ui-latest.json` and display the top-right **Update / 更新** button for instant no-restart hot deployment.
