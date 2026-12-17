# Herdr2 Android Client (Phone + Tablet)

Single-APK native Android client (Kotlin + Jetpack Compose + Material 3 Adaptive) for connecting to a remote `herdr-core` (`h2`) daemon over self-hosted **frp** or home LAN.

## Modules

- `:core:proto` — Pure-JVM 9-byte multiplexed wire frame codec (`Wire`), JSON-RPC 2.0 envelopes (`JsonRpc`), `EventLines` reducer, and `herdr2://pair` URI parser.
- `:core:network` — Single-WebSocket OkHttp multiplexed client (`GatewayClient`) with 20s Ping/Pong keepalive, automatic LAN-first / frp fallback routing, exponential backoff reconnect, and pairing HTTP client (`PairClient`).
- `:app` — Adaptive UI shell:
  - **Phone (`Compact`, < 600dp)**: Bottom 4-Tab thumb-zone navigation (`收件箱` / `会话` / `Drove` / `工作区`), Action Inbox first, quick Approve/Deny cards.
  - **Tablet (`Medium` / `Expanded`, >= 600dp)**: Left `NavigationRail`, session sidebar, main workstation pane, and toggleable right inspector.

## Local Build & Test

Requires JDK 21 (installed at `~/.local/jdks/temurin-21`) and Android SDK 36 (`~/Android/Sdk`):

```bash
cd herdr-android
JAVA_HOME="$HOME/.local/jdks/temurin-21" ANDROID_HOME="$HOME/Android/Sdk" \
  ./gradlew :core:proto:test :core:network:testDebugUnitTest :app:assembleDebug
```

Debug APK output: `app/build/outputs/apk/debug/app-debug.apk`.

## Pairing with Ubuntu `herdr-core` over frp

On your home Ubuntu server:

```bash
h2 gateway enable --bind 127.0.0.1:7798 --public-url https://h2.example.com
h2 gateway pair
```

Forward `127.0.0.1:7798` via `frpc` to your VPS Caddy/Nginx HTTPS reverse proxy, then enter the URL and one-time pairing code (or paste the `herdr2://pair?...` link) in the Android app.
