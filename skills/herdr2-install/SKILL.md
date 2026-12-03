---
name: herdr2-install
description: "Install or upgrade the Herdr2 desktop app, h2 core CLI/daemon, and all 5 Herdr2 companion skills (`herdr2`, `drove`, `drove-add`, `drove-setup`, `pair`) on macOS, Linux, Windows, or WSL directly from GitHub Releases. Use when the user asks to install Herdr2, set up h2, download Herdr2 from GitHub, or fix a Herdr2 installation."
---

# Herdr2 One-Stop Agent Installer Skill

Follow these exact steps to install **Herdr2** (desktop app + `h2` core daemon + 5 companion skills) cleanly on the user's machine from the official website (`https://herdr2.work`) and GitHub Releases (`https://github.com/yuandaimaahao/herdr2`).

## Step 1: Detect Platform & Architecture

Run a quick platform check first:
- **macOS**: `uname -s` is `Darwin`, `uname -m` is `arm64` (Apple Silicon) or `x86_64` (Intel Mac).
- **Linux / WSL**: `uname -s` is `Linux`, `uname -m` is `x86_64` (check if `/proc/version` mentions `Microsoft` for WSL — in WSL, install Linux `h2` core inside WSL AND optionally install the Windows desktop app on the Windows host).
- **Windows (PowerShell)**: `$env:OS -eq "Windows_NT"`, x64 (`AMD64`).

## Step 2: Download & Install from GitHub Releases

Default repository: `yuandaimaahao/herdr2`
- Official website: `https://herdr2.work`
- Latest full release page: `https://github.com/yuandaimaahao/herdr2/releases/latest`
- Rolling OTA channel: `https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest`

### Option A — macOS (Apple Silicon & Intel)

Run the one-line installer (auto-detects Apple Silicon `macos-aarch64` and Intel `macos-x86_64`, installing `~/Applications/Herdr2.app` + `~/.local/bin/herdr2` + `~/.local/bin/h2`), or install from the `.dmg` asset:

```bash
# Recommended: direct one-line installer (Apple Silicon & Intel)
curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.sh | sh
```

Or if installing from the `.dmg` asset (`macos-aarch64` or `macos-x86_64`) on GitHub Releases:
```bash
TAG=$(curl -fsSL https://api.github.com/repos/yuandaimaahao/herdr2/releases/latest | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
VER=${TAG#v}
ARCH=$([ "$(uname -m)" = "arm64" ] && echo aarch64 || echo x86_64)
DMG="/tmp/Herdr2-${VER}-macos-${ARCH}.dmg"
curl -fsSL "https://github.com/yuandaimaahao/herdr2/releases/download/${TAG}/Herdr2-${VER}-macos-${ARCH}.dmg" -o "$DMG"
MOUNT=$(hdiutil attach "$DMG" -nobrowse | awk '/\/Volumes\//{print $NF; exit}')
mkdir -p "$HOME/Applications" "$HOME/.local/bin"
rm -rf "$HOME/Applications/Herdr2.app"
cp -R "$MOUNT/Herdr2.app" "$HOME/Applications/Herdr2.app"
hdiutil detach "$MOUNT" -quiet || true
ln -sfn "$HOME/Applications/Herdr2.app/Contents/MacOS/Herdr2" "$HOME/.local/bin/herdr2"
ln -sfn "$HOME/Applications/Herdr2.app/Contents/Helpers/h2" "$HOME/.local/bin/h2"
```

### Option B — Linux

1. **Debian / Ubuntu (`.deb` single package — installs `/usr/bin/herdr2` + `/usr/bin/h2` + desktop launcher)**:
   ```bash
   TAG=$(curl -fsSL https://api.github.com/repos/yuandaimaahao/herdr2/releases/latest | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
   VER=${TAG#v}
   DEB="/tmp/herdr2_${VER}_amd64.deb"
   curl -fsSL "https://github.com/yuandaimaahao/herdr2/releases/download/${TAG}/herdr2_${VER}_amd64.deb" -o "$DEB"
   sudo apt-get install -y "$DEB"
   ```
2. **Any Linux distro without sudo (universal bundle or one-liner)**:
   ```bash
   curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.sh | sh
   ```
3. **Headless Linux server / WSL (CLI & daemon only, no GUI needed)**:
   ```bash
   curl -fsSL https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/core-install.sh | sh
   ```

### Option C — Windows (x64, PowerShell)

Run the official PowerShell one-liner (recommended — installs the desktop app into `%LOCALAPPDATA%\Programs\herdr2`, `h2` Core into `%LOCALAPPDATA%\Programs\h2`, updates user `PATH`, and creates Start Menu shortcuts with no admin rights required):

```powershell
irm https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.ps1 | iex
```

Fallback (only if a standalone `Herdr2-Setup-*-windows-x86_64.exe` installer asset is present on the latest GitHub Release):
```powershell
$rel = Invoke-RestMethod "https://api.github.com/repos/yuandaimaahao/herdr2/releases/latest"
$asset = $rel.assets | Where-Object { $_.name -like "Herdr2-Setup-*-windows-x86_64.exe" } | Select-Object -First 1
if ($asset) {
  $exe = Join-Path $env:TEMP $asset.name
  Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $exe
  Start-Process -FilePath $exe -ArgumentList "/VERYSILENT", "/NORESTART" -Wait
} else {
  irm https://github.com/yuandaimaahao/herdr2/releases/download/ota-latest/app-install.ps1 | iex
}
```

## Step 3: Verify Installation & Start Core Daemon

Make sure `~/.local/bin` (Unix) or `%LOCALAPPDATA%\Programs\h2` & `%LOCALAPPDATA%\Programs\herdr2` (Windows) are on `PATH`, then verify:

```bash
h2 --version
h2 server start
h2 server status
herdr2 --version
```

## Step 4: Install All 5 Herdr2 Companion Skills into Local Agents

Install the 5 bundled companion skills (`herdr2`, `drove`, `drove-add`, `drove-setup`, and `pair`) into all detected coding agents (Antigravity, Claude Code, Codex, Grok, OpenCode, TRAE CLI, ZCode, Windsurf, etc.):

```bash
h2 skill install --all
h2 skill status
```

If the user uses a custom skills directory (e.g., `~/.my-agent/skills`), install there directly:
```bash
h2 skill install --target ~/.my-agent/skills
```

> Note: Future `h2 update` and desktop OTA updates automatically run `h2 skill sync` to keep all already-installed companion skills synchronized with the latest `h2` build.

## Step 5: First Launch & Core AI Setup

1. Launch the Herdr2 desktop app (`herdr2` or open from Applications / Start Menu).
2. On first launch, the Welcome wizard guides configuring **Core AI** — **DeepSeek Official API** is recommended:
   - Service URL: `https://api.deepseek.com/v1`
   - Model: `deepseek-chat`
   - API Key portal: `https://platform.deepseek.com/api_keys`
3. After entering the API key and passing the connectivity test, Prompt Polish (`Ctrl+Alt+P`), Contextual Prompt Prediction (`Ctrl+Alt+G`), and smart CLI status arbitration are ready to use.
4. Future releases support unified one-click local + SSH remote upgrades via the top-right **Update / 更新** button (including optional **AI Update**) or `h2 update`, with ~200ms zero-restart UI bundle hot updates.
