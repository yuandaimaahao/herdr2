---
name: drove-setup
description: Configure Drove Roles (`Agent`, `Model`, `Thinking Effort`, `Strengths`, Fallback), Control-Plane AI (`Service URL` + `API Key` + AI policies), and optional Magpie Quota visibility. Guides users to `Herdr2 App -> Settings -> Drove` and verifies probe/connectivity via `h2 drove`.
disable-model-invocation: true
---

# `/drove-setup`: Configure Drove Roles & Services

In `herdr2`, Drove configuration lives in **`Herdr2 App -> Settings -> Drove`** (shared across local and SSH-connected remote machines via `--on <machine>`):

## 1. Recommended UI Setup (Interactive)

Ask the user to open **`Herdr2 App -> Settings -> Drove`** (or trigger `herdr2 do app.settings '{"section":"drove"}'`):
1. **Target Machine**: Select `This computer` or any configured SSH machine.
2. **Refresh Agents & AI Auto-Configure**:
   - Click **Refresh Agents** (`h2 drove probe --refresh`) to discover installed CLI presets (`claude`, `codex`, `agy`, `cursor`, `grok`, `opencode`, `copilot`, `kimi`, `qwen`, `pi`, `hermes`, `dsh`, `glm`, `zcode`, `trae`, `qodercn`, `codebuddy`) and their live model/effort options.
   - Click **AI Auto-Configure** (`h2 drove roles-ai-config`) to let Core AI automatically assign optimal agents, models, candidate strengths, and routing notes across roles.
3. **Roles**: Review or customize `Agent`, `Model`, `Thinking Effort` (`low` / `medium` / `high` / `xhigh`), optional `Strengths`, and optional global / per-candidate `Note` (e.g., time-window or quota-cost avoidance rules) plus multi-candidate Fallback chains per Role (`coder`, `tester`, `writer`, `illustrator`, `reviewer`, `researcher`, or custom roles).
4. **Control-Plane AI Assistant**: Reuses global Core AI by default (or enter custom `Service URL` + `API Key`, stored `0600` in `secrets/ai.key`), click **Save**, then **Test Connection**. Default control-plane policies use `conflictPolicy: "auto_worktree"`, `questionMode: "draft"`, and `loopDetect: "steer_once"`.
5. **Magpie Quota (Optional)**: Disabled by default; toggle ON only if using a local Magpie gateway.

## 2. CLI Verification & Diagnostics

```bash
h2 drove probe --refresh [--on <machine>]
h2 drove roles-ai-config [--on <machine>]
h2 drove settings [--on <machine>]
h2 drove ai-test [--url https://api.example.com/v1] [--on <machine>]
h2 drove status [--on <machine>]
```

For updating settings non-interactively with an API key without exposing secrets on process `argv`, write a temporary JSON payload and pass `--consume`:

```bash
h2 drove settings-set --file /tmp/drove-cfg.json --consume
```
