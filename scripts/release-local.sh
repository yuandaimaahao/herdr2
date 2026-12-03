#!/usr/bin/env bash
# Local Linux/Windows release build & publish — the counterpart to the macOS-only
# GitHub Actions workflow (.github/workflows/release.yml).
#
#   scripts/release-local.sh build     Build Linux + Windows artifacts into dist/
#                                      (run BEFORE pushing the release tag)
#   scripts/release-local.sh publish   Upload local artifacts with `gh release`
#                                      (run AFTER the macOS CI workflow succeeded)
#
# What each side owns:
#   CI   : macOS DMGs + macOS OTA archives + versioned Release creation + notes
#          + UI OTA bundle (+ first-pass macOS-only SHA256SUMS / manifests).
#   Local: Linux .deb/.tar.gz installers, Linux/Windows OTA archives, final
#          SHA256SUMS and app/core *-latest.json manifests for ALL platforms.
#
# Requires: cargo, node/npm, zig, python3, gh (authenticated), dpkg for the .deb;
# Windows cross-builds use cargo-xwin (auto-installed on first run).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

REMOTE_URL="$(git remote get-url origin)"
REPO_SLUG="$(echo "$REMOTE_URL" | sed -e 's|.*github.com[:/]||' -e 's|\.git$||')"
OTA_TAG="ota-latest"
OTA_BASE_URL="https://github.com/$REPO_SLUG/releases/download/$OTA_TAG"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' herdr-app/Cargo.toml | head -n 1)"
TAG="v$VERSION"

log() { printf '\n[release-local] %s\n' "$*"; }

find_iscc() {
  if [[ -n ${INNO_ISCC:-} && -x ${INNO_ISCC} ]]; then
    echo "$INNO_ISCC"
    return 0
  fi
  if command -v iscc >/dev/null 2>&1; then
    command -v iscc
    return 0
  fi
  if command -v ISCC.exe >/dev/null 2>&1; then
    command -v ISCC.exe
    return 0
  fi
  local win_local=""
  if [[ -x /mnt/c/Windows/System32/cmd.exe ]]; then
    win_local="$(timeout 5 /mnt/c/Windows/System32/cmd.exe /c 'echo %LOCALAPPDATA%' </dev/null 2>/dev/null | tr -d '\r' || true)"
    [[ -n "$win_local" ]] && win_local="$(wslpath "$win_local")"
  fi
  local cand
  for cand in \
    "${win_local:+$win_local/Programs/Inno Setup 6/ISCC.exe}" \
    "${win_local:+$win_local/Programs/Antigravity IDE/_/resources/app/node_modules/innosetup/bin/ISCC.exe}" \
    "/mnt/c/Program Files (x86)/Inno Setup 6/ISCC.exe" \
    "/mnt/c/Program Files/Inno Setup 6/ISCC.exe"; do
    if [[ -n "$cand" && -x "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  return 1
}

ensure_xwin() {
  if ! command -v cargo-xwin >/dev/null 2>&1; then
    log "Installing cargo-xwin (first run only)"
    cargo install cargo-xwin --locked
  fi
}

build() {
  log "Building Herdr2 $VERSION (linux-x86_64 + windows-x86_64) — macOS is built by CI"
  log "Baking default releases URL: $OTA_BASE_URL"
  export HERDR2_DEFAULT_RELEASES_URL="$OTA_BASE_URL"
  export H2_REQUIRE_WEB_BUNDLE=1

  log "1/7 drove-web bundle"
  (cd drove-web && { [ -d node_modules ] || npm ci; } && npm run build)

  log "2/7 herdr-core (linux-x86_64)"
  (cd herdr-core && cargo build --release --locked -p herdr2)

  log "3/7 herdr-app (linux-x86_64) + OTA archive"
  bash herdr-app/scripts/package
  mkdir -p dist/installers dist/ota
  cp herdr-app/dist/herdr2-linux-x86_64.tar.gz dist/ota/herdr2-app-linux-x86_64.tar.gz
  sh herdr-core/scripts/package herdr-core/target/release/herdr2 dist/ota/herdr2-core-linux-x86_64.tar.gz

  log "4/7 Linux installers (.deb + universal tar.gz)"
  bash scripts/package-linux-installer.sh \
    herdr-app/target/release/herdr2 \
    herdr-core/target/release/herdr2 \
    "$VERSION" x86_64 dist/installers

  log "5/7 herdr-core (windows-x86_64 cross via cargo-xwin)"
  ensure_xwin
  # xwin pulls the MSVC/UCRT SDK from aka.ms & Microsoft CDNs, which are often
  # unreachable from CN networks; route through the local proxy when present.
  if command -v ss >/dev/null 2>&1 && ss -tln 2>/dev/null | grep -q '127.0.0.1:7890 '; then
    export HTTPS_PROXY="${HTTPS_PROXY:-http://127.0.0.1:7890}"
    export HTTP_PROXY="${HTTP_PROXY:-http://127.0.0.1:7890}"
    log "Using local proxy 127.0.0.1:7890 for MSVC SDK download"
  fi
  export ZIG="$ROOT/scripts/zig-xwin.sh"
  # cargo-xwin's embedded downloader ignores proxies; pre-fill its cache with the
  # standalone xwin CLI (which honors --https-proxy) and narrow arches to x86_64.
  XWIN_CACHE="$HOME/.cache/cargo-xwin/xwin"
  if [[ ! -f $XWIN_CACHE/DONE || ! -d $XWIN_CACHE/crt/lib ]]; then
    command -v xwin >/dev/null 2>&1 || cargo install xwin --locked
    XWIN_P=(${HTTPS_PROXY:+--https-proxy "$HTTPS_PROXY"})
    xwin --accept-license --cache-dir "$XWIN_CACHE" "${XWIN_P[@]}" download
    xwin --accept-license --cache-dir "$XWIN_CACHE" "${XWIN_P[@]}" unpack
    xwin --accept-license --cache-dir "$XWIN_CACHE" "${XWIN_P[@]}" splat
    # cargo-xwin expects crt/ & sdk/ at the cache root; the CLI splats into splat/.
    mv "$XWIN_CACHE"/splat/crt "$XWIN_CACHE"/splat/sdk "$XWIN_CACHE/" 2>/dev/null || true
    rmdir "$XWIN_CACHE/splat" 2>/dev/null || true
    printf 'x86_64\n' > "$XWIN_CACHE/DONE"
  fi
  export XWIN_ARCH=x86_64
  (cd herdr-core && cargo xwin build --release --locked --target x86_64-pc-windows-msvc -p herdr2)

  log "6/7 herdr-app (windows-x86_64 cross) + OTA archive"
  bash herdr-app/scripts/package x86_64-pc-windows-msvc
  cp herdr-app/dist/herdr2-windows-x86_64.tar.gz dist/ota/herdr2-app-windows-x86_64.tar.gz

  log "7/8 herdr-core Windows OTA zip"
  python3 - "$ROOT" <<'PYEOF'
import pathlib, sys, zipfile
root = pathlib.Path(sys.argv[1])
core_bin = root / "herdr-core/target/x86_64-pc-windows-msvc/release/herdr2.exe"
assert core_bin.is_file(), f"missing {core_bin}"
out = root / "dist/ota/herdr2-core-windows-x86_64.zip"
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.write(core_bin, "herdr2.exe")
    z.write(root / "herdr-core/LICENSE", "LICENSE")
    z.write(root / "herdr-core/crates/herdr2/THIRD-PARTY-NOTICES", "THIRD-PARTY-NOTICES")
print(f"wrote {out}")
PYEOF

  log "8/8 Windows Inno Setup installer (Herdr2-Setup-$VERSION-windows-x86_64.exe)"
  local iscc_bin=""
  if iscc_bin="$(find_iscc)"; then
    rm -rf dist/stage-app dist/stage-core
    mkdir -p dist/stage-app dist/stage-core
    tar -xzf dist/ota/herdr2-app-windows-x86_64.tar.gz -C dist/stage-app --strip-components=1
    cp herdr-core/target/x86_64-pc-windows-msvc/release/herdr2.exe dist/stage-core/herdr2-core.exe
    cp herdr-core/target/x86_64-pc-windows-msvc/release/herdr2.exe dist/stage-core/h2.exe
    cp herdr-core/LICENSE dist/stage-core/LICENSE
    cp herdr-core/crates/herdr2/THIRD-PARTY-NOTICES dist/stage-core/THIRD-PARTY-NOTICES
    local iss_arg="$ROOT/herdr-app/distribution/windows/herdr2.iss"
    local app_stage_arg="$ROOT/dist/stage-app"
    local core_stage_arg="$ROOT/dist/stage-core"
    local out_dir_arg="$ROOT/dist/installers"
    if [[ "$iscc_bin" == *.exe ]] && command -v wslpath >/dev/null 2>&1; then
      iss_arg="$(wslpath -w "$iss_arg")"
      app_stage_arg="$(wslpath -w "$app_stage_arg")"
      core_stage_arg="$(wslpath -w "$core_stage_arg")"
      out_dir_arg="$(wslpath -w "$out_dir_arg")"
    fi
    "$iscc_bin" \
      "/DMyAppVersion=$VERSION" \
      "/DAppStageDir=$app_stage_arg" \
      "/DCoreStageDir=$core_stage_arg" \
      "/DOutputDir=$out_dir_arg" \
      "$iss_arg" </dev/null
    rm -rf dist/stage-app dist/stage-core
  else
    log "WARNING: ISCC.exe / iscc not found; skipping Herdr2-Setup-$VERSION-windows-x86_64.exe (set INNO_ISCC to override)"
  fi

  log "Local build complete:"
  ls -lh dist/installers dist/ota
}

publish() {
  log "Publishing local Linux/Windows artifacts for $TAG -> $REPO_SLUG"
  command -v gh >/dev/null 2>&1 || { echo "gh CLI required" >&2; exit 1; }

  for f in dist/installers/herdr2_"$VERSION"_amd64.deb \
           dist/installers/herdr2-"$VERSION"-linux-x86_64.tar.gz \
           dist/ota/herdr2-app-linux-x86_64.tar.gz \
           dist/ota/herdr2-core-linux-x86_64.tar.gz \
           dist/ota/herdr2-app-windows-x86_64.tar.gz \
           dist/ota/herdr2-core-windows-x86_64.zip; do
    [[ -s $f ]] || { echo "missing $f — run scripts/release-local.sh build first" >&2; exit 1; }
  done

  gh release view "$TAG" --repo "$REPO_SLUG" >/dev/null 2>&1 \
    || { echo "Release $TAG not found — push the tag and let the macOS CI workflow create it first" >&2; exit 1; }

  # Direct GitHub connectivity is usually fine; retries below absorb the flakiness.
  # Set RELEASE_LOCAL_PROXY=1 to route transfers through the local proxy instead.
  if [[ ${RELEASE_LOCAL_PROXY:-} == 1 ]] && command -v ss >/dev/null 2>&1 && ss -tln 2>/dev/null | grep -q '127.0.0.1:7890 '; then
    export HTTPS_PROXY="${HTTPS_PROXY:-http://127.0.0.1:7890}"
    export HTTP_PROXY="${HTTP_PROXY:-http://127.0.0.1:7890}"
    log "Using local proxy 127.0.0.1:7890 for GitHub transfers"
  fi

  # uploads.github.com is flaky from some networks; retry every transfer.
  retry() {
    local attempt=1
    until "$@"; do
      if [ "$attempt" -ge 4 ]; then
        echo "command failed after $attempt attempts: $*" >&2
        return 1
      fi
      log "retry $((++attempt))/4: $*"
      sleep 10
    done
  }

  log "1/5 Upload Linux & Windows installers to $TAG"
  local installer_assets=(
    "dist/installers/herdr2_${VERSION}_amd64.deb"
    "dist/installers/herdr2-${VERSION}-linux-x86_64.tar.gz"
  )
  local win_setup="dist/installers/Herdr2-Setup-${VERSION}-windows-x86_64.exe"
  if [[ -s "$win_setup" ]]; then
    installer_assets+=("$win_setup")
  else
    log "WARNING: $win_setup not found — uploading Linux installers only"
  fi
  retry gh release upload "$TAG" "${installer_assets[@]}" --repo "$REPO_SLUG" --clobber

  log "2/5 Regenerate SHA256SUMS over the full asset set"
  rm -rf dist/release-assets && mkdir -p dist/release-assets
  retry gh release download "$TAG" --repo "$REPO_SLUG" --dir dist/release-assets --clobber
  (cd dist/release-assets && rm -f SHA256SUMS.txt && sha256sum * > SHA256SUMS.txt)
  retry gh release upload "$TAG" dist/release-assets/SHA256SUMS.txt --repo "$REPO_SLUG" --clobber

  log "3/5 Merge local OTA archives with macOS archives from $OTA_TAG"
  rm -rf dist/ota-all && mkdir -p dist/ota-all
  cp dist/ota/herdr2-app-* dist/ota/herdr2-core-* dist/ota-all/
  retry gh release download "$OTA_TAG" --repo "$REPO_SLUG" --dir dist/ota-all --clobber \
    --pattern 'herdr2-app-macos-*' --pattern 'herdr2-core-macos-*'

  log "4/5 Generate OTA notes + complete manifests (all platforms)"
  python3 scripts/release.py notes \
    --tag "$TAG" --version "$VERSION" --repo "$REPO_SLUG" \
    --out dist/release-notes.md --ota-summary-out dist/ota-notes.txt
  OTA_NOTES="$(tr -d '\r\n' < dist/ota-notes.txt)"
  [ -n "$OTA_NOTES" ] || OTA_NOTES="Herdr2 $TAG"
  python3 scripts/release.py manifest \
    --github-release \
    --dir dist/ota-all \
    --base-url "$OTA_BASE_URL" \
    --app-version "$VERSION" \
    --core-version "$VERSION" \
    --notes "$OTA_NOTES"

  log "5/5 Upload archives & install scripts first, manifests last"
  retry gh release upload "$OTA_TAG" \
    dist/ota-all/herdr2-app-* \
    dist/ota-all/herdr2-core-* \
    dist/ota-all/app-install.* \
    dist/ota-all/core-install.* \
    dist/ota-all/core-*-manifest.json \
    --repo "$REPO_SLUG" --clobber
  retry gh release upload "$OTA_TAG" \
    dist/ota-all/app-latest.json \
    dist/ota-all/core-latest.json \
    --repo "$REPO_SLUG" --clobber

  # Fallback: the macOS CI normally publishes the UI OTA bundle; pack one here if missing.
  if ! gh release view "$OTA_TAG" --repo "$REPO_SLUG" --json assets \
      --jq '.assets[].name' | grep -qx 'ui-latest.json'; then
    log "ui-latest.json missing on $OTA_TAG — packing UI OTA bundle"
    python3 scripts/release.py ui --github-release \
      --version "$VERSION-ui.0" --base-url "$OTA_BASE_URL" \
      --out dist/ota-ui --notes "$OTA_NOTES"
    retry gh release upload "$OTA_TAG" dist/ota-ui/herdr2-ui-bundle.tar.gz dist/ota-ui/ui-latest.json \
      --repo "$REPO_SLUG" --clobber
  fi

  log "Done. Verify:"
  gh release view "$TAG" --repo "$REPO_SLUG" --json assets --jq '.assets[].name'
  echo "--- app-latest.json targets:"
  python3 -c "import json,sys; print('\n'.join(sorted(json.load(open('dist/ota-all/app-latest.json'))['targets'])))"
  echo "--- core-latest.json targets:"
  python3 -c "import json,sys; print('\n'.join(sorted(json.load(open('dist/ota-all/core-latest.json'))['targets'])))"
}

case "${1:-help}" in
  build) build ;;
  publish) publish ;;
  *)
    echo "usage: scripts/release-local.sh build|publish" >&2
    exit 2
    ;;
esac
