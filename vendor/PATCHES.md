# Herdr2 Vendored Dependencies & Local Patches (`HERDR:`)

This manifest documents every vendored upstream dependency in the Herdr2 monorepo, its upstream repository and baseline commit/tag, and all local patches (marked `HERDR:` in source comments).

> **Anti-drift rule**: `vendor/ghostty` at the repository root is the **single** Ghostty VT source tree shared by both `herdr-core/crates/ghostty-vt` and `herdr-app/crates/ghostty-sys`. Never duplicate `vendor/ghostty` inside sub-workspaces (`scripts/arch_guard.py` enforces this in CI).

## 1. Root Shared Vendor (`vendor/`)

| Path | Upstream Source | Pinned Revision | Local Patches & Rationale |
| :--- | :--- | :--- | :--- |
| `vendor/ghostty` | `https://github.com/ghostty-org/ghostty` | `291fd050b9e9c293c8adb6a140742649b7e42d3a` | 1. `pkg/wuffs/build.zig`: Forward `b.libc_file` into `translate-c` so Linux -> Windows `x86_64-windows-msvc` cross-builds via `cargo-xwin` locate MSVC CRT/UCRT headers.<br>2. `pkg/simdutf/build.zig` & `src/build/SharedDeps.zig`: MSVC 14.52 / Zig 0.16 compatibility flags (`-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH`, `-Wno-unused-command-line-argument`, `-Wno-pragma-clang-attribute`, `-Wno-array-bounds`).<br>3. `src/terminal/formatter.zig`: VT mode emission skips the raw DEC mouse-event (`9/1000/1002/1003`) and mouse-format (`1005/1006/1015/1016`) mode bits, which go stale when a later mode supersedes or disables tracking (`terminal.flags.mouse_event`/`mouse_format` are the only authoritative state); the formatter instead emits exactly one event mode from `flags.mouse_event` (when `!= .none`) and one format mode from `flags.mouse_format` (when `!= .x10`). Prevents `paint()` replay from resurrecting mouse tracking on a fresh viewer (locks scroll/selection in Herdr2 after reattach).<br>4. `src/terminal/c/terminal.zig`: `get(.mouse_tracking)` reports `flags.mouse_event != .none` (was OR-ing stale `modes` bits), and `set(.mode)` keeps `flags.mouse_event`/`flags.mouse_format` in sync with mouse event/format modes, matching the stream handler's semantics. |

## 2. Desktop App Vendor (`herdr-app/vendor/`)

| Path | Upstream Source | Pinned Revision | Local Patches (`HERDR:`) |
| :--- | :--- | :--- | :--- |
| `herdr-app/vendor/gpui-kit` | Internal / GPUI Kit (`gpui-base`, `gpui-shell`) | Workspace rev | Inline ghost-text preview & soft-wrap in multi-line textareas, synchronous completion key interceptor (`set_before_key_handler`), boundary-scoped `TextSelectionLayer` hit testing & suppressed deferred focus guard for multi-`ShellRoot` windows, cell-scoped reading-order drag selection for Markdown/HTML tables (`table_selection.rs`), CJK-friendly Markdown emphasis rules, inline `data:image/*` decoding, Markdown code-block Copy button (`code_block_copy`), pure-Rust `regex-fancy` syntax highlighting, cross-machine drag paths, and `@herdr/shared` common JS module resolution. |
| `herdr-app/vendor/gpui-pre` | Zed GPUI (`0.3.8` pre) | `=0.3.8` | Production `render-to-image` frame capture without `test-support` deps, OpenType table & unscaled terminal cell metrics, explicit cell-boundary cluster placement, zero-extent collapsed mask clipping fixes.<br>Offscreen text viewport culling (`HERDR:` in `elements/text.rs` and `text_system/line.rs`): `TextLayout::paint_lines` skips the whole layout when its bounds miss `window.content_mask()`, skips lines entirely above the clip, and stops at the first line below it; `paint_line`/`paint_line_background` return before `paint_layer` when `line_paint_bounds` misses the clip, and inside a partially visible wrapped line they suppress glyph/underline/strikethrough/background paints on rows entirely above the clip and stop once a row starts below it — the wrap and decoration state machines (wraps, decoration runs, colors, `prev_glyph_position`, `glyph_origin`, ongoing span origins) keep running unchanged so visible rows render identically to unculled painting. Bounds-touching rows count as culled, matching `Bounds::intersects` strict-edge semantics. Cuts O(total characters) offscreen glyph and stroke work during long-conversation scrolling. |
| `herdr-app/vendor/gpui-pre-linux` | Zed GPUI Linux (`0.3.8` pre) | `=0.3.8` | Window maximize -> half-screen tile resize fix, production frame capture, Wayland `wl_pointer` scroll-frame arbitration (`HERDR:` in `wayland/client.rs`): `AxisSource` is optional and resets per `Frame`, plain `Axis` is never dropped (wheels without `AxisValue120`/`AxisDiscrete` scroll as pixels), and discrete steps always win over concurrent continuous motion regardless of event order (`resolve_wayland_scroll_frame`). |
| `herdr-app/vendor/gpui-pre-macos` | Zed GPUI macOS (`0.3.8` pre) | `=0.3.8` | Idle vsync sleep optimization (stops waking `CVDisplayLink` when window has no pending frames), safe native view teardown. |
| `herdr-app/vendor/gpui-pre-wgpu` | Zed GPUI WGPU (`0.3.8` pre) | `=0.3.8` | Zero-dimension Swash alpha bitmap panic guard, deterministic headless/window frame capture replay. |
| `herdr-app/vendor/gpui-pre-windows` | Zed GPUI Windows (`0.3.8` pre) | `=0.3.8` | Runtime `D3DCompile` HLSL shader compilation for cross-builds, plain-quad fast shader batching & MSAA path texture memory reduction, native Win32 dead-key completion, `WNDCLASSEXW` large/small icon assignment. |
| `herdr-app/vendor/gpui-pre-apple` | Zed GPUI Apple (`0.3.8` pre) | `=0.3.8` | Matched companion crate for patched `gpui-pre-macos`. |
| `herdr-app/vendor/quickjs-jit-runtime` | `https://github.com/longbridge/quickjs-jit` | `96593cd7a54440ac060a391b8baea7e9a3cf1393` | Applied `longbridge/quickjs-jit#38` avoiding redundant call-feedback cloning on refresh scans (~40% main-thread CPU reduction on UI mods). |
| `herdr-app/vendor/taffy` | `https://github.com/DioxusLabs/taffy` | `v0.13.0` | Lazy `unwrap_or_else` min-content measurement so unused flex min-content sizes are not eagerly computed. |
| `herdr-app/vendor/zed-xim` | Zed XIM client | Vendored rev | Graceful error handling on malformed XIM server messages and `fcitx4` multi-message buffer framing fix. |
| `herdr-app/vendor/xim-ctext` | `xim-ctext` | Vendored rev | `COMPOUND_TEXT` initial charset fixed to ASCII + ISO-8859-1 instead of UTF-8 to prevent panics. |

## Maintenance Checklist When Updating Any Vendored Component

1. Search existing `HERDR:` markers in the target vendor directory (`git grep "HERDR:" <dir>`) and port or retire each patch explicitly.
2. Update pinned commit/version in this file and in `herdr-app/licenses/inventory.json` (or `herdr-core/distribution/notices/`).
3. Regenerate license notices:
   - `cd herdr-core && just notices`
   - `cd herdr-app && just notices`
4. Run `python3 scripts/arch_guard.py` and full test suites (`just test`).
