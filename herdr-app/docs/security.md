# Security and privacy

## Mods have your access

A mod is trusted JavaScript running inside Herdr2. It can run programs with your environment, fetch URLs and read files.
The built-in file API limits writes to the app home, but a mod can run a program to write elsewhere. That is not a security boundary.
Mods can also run programs on connected machines.

There is no permission prompt for each program or network request. Read a mod before installing it, and treat it like a shell script you would run yourself.
Layouts can load mods. Check those references too.

## What stays on disk

The default app home is `~/.config/herdr2-app`, including on macOS and Windows (under your user home).
`XDG_CONFIG_HOME` changes the config root. `HERDR2_APP_HOME` selects an app home directly and takes precedence.

This folder holds your settings, keys, layouts, mods, generated agent guide and API types.
It also holds mod data, shared state, window positions, this screen's focus and zoom, and cached update notes.
Mods may store sensitive data here. Herdr2 does not encrypt this folder.
The [installed guide's file map](../defaults/AGENTS.md#the-files) explains the files.

Spaces, tabs and splits are stored in each machine's core document, not in the app home.
Terminals, ACP sessions, and their transcripts belong to [`herdr2-core` (`h2`)](https://github.com/yuandaimaahao/herdr2/tree/main/herdr-core).
Removing the app home does not stop the core or erase its data.

The app exposes a local control socket in its home so agents can inspect and drive the window.
Treat access to that home as access to the window and its commands.
Remote connections use SSH through the core.

## Updates and signing

Installed releases check GitHub Releases `ota-latest` manifests (`app-latest.json`, `ui-latest.json`, `core-latest.json` — or a custom `releases_url` / `HERDR2_RELEASES_URL`), download available updates, and verify SHA-256 checksums against the release manifest before unpacking or applying them:

- **Live UI bundle hot updates (`ui-latest.json`):** verify SHA-256 and host API compatibility, then hot-reload shipped layouts, mods, and frame screens in ~200ms without restarting the window or interrupting terminals (`ui_hot_update`: `"prompt"`, `"auto"`, or `"off"`).
- **Desktop app updates (`app-latest.json`):** stage beside the installed app and swap atomically on restart or quit while terminals continue running in `h2`.
- **Core updates (`core-latest.json`):** upgrade `h2` (`herdr2-core`) in the background via `h2 update` while preserving live terminals and `--keep` ACP sessions.
- Unconfigured source builds without `HERDR2_DEFAULT_RELEASES_URL`, `releases_url`, or `HERDR2_RELEASES_URL` do not check for updates automatically.

A checksum from the same service detects a damaged download; it is not an independent signature on the manifest.
The app does not verify a separate cryptographic signature on update manifests.

The release pipeline supports Apple Developer ID signing on macOS and Azure artifact signing on Windows when their credentials are configured.
Without them, packages can be unsigned or ad hoc signed.
On macOS the installer and updater verify certificate-signed bundles and preserve their signatures.
Apple notarization is tested separately; it is not required for publishing a release.
Do not assume every download is notarized or signed.

## Telemetry and Feedback

Upstream Herdr telemetry reporting, beta feedback submission, and release-notes media fetching have been removed in Herdr2. The app does not send usage telemetry or feedback to any external Herdr servers.
Feedback is drafted for you to review and send, not sent silently.

[Back to Herdr2](../README.md)
