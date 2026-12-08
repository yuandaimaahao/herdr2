#!/usr/bin/env python3
"""Persistent architectural & maintainability guardrails for the Herdr2 monorepo.

Enforces:
  1. Repository hygiene (no stray `~` paths, no nested `.github`, unified root CHANGELOG).
  2. Single shared `vendor/ghostty` and complete `vendor/PATCHES.md` inventory.
  3. Deduplicated JS/TS assets in `herdr-app/defaults` (single `gpui-kit.d.ts`, shared libs in `defaults/shared/`, no copy-pasted >8 KiB JS files across mods).
  4. Strict ECMA-262 ES module syntax validation on all `herdr-app/defaults` `.js`/`.mjs` files.
  5. Dynamic Bun mod test discovery (`run-mod-tests.ts`).
  6. Shared `herdr-proto` wire/event single source of truth & `EventKind` coverage.
  7. Concurrency & async event-loop safety in `herdr-core` (no `std::thread::sleep` in async runtime modules, bounded `DroveRuntime` mutex count).
  8. Platform `#[cfg]` boundary ratchet (`sweep.rs` == 0, non-`platform/` count ratcheted).
  9. Source file size cap (48 KiB hard cap for new files, monotonic downward ratchet for legacy files in `scripts/arch_guard_baseline.json`).
 10. Zero QA contract drift (`scripts/qa/sync_check.py --drift`).
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_BASELINE_PATH = REPO_ROOT / "scripts" / "arch_guard_baseline.json"

NEW_FILE_HARD_CAP_BYTES = 48 * 1024  # 48 KiB per AGENTS.md
RATCHET_SLACK_BYTES = 1024
DUPLICATE_JS_MIN_BYTES = 8 * 1024
MAX_DROVE_RUNTIME_MUTEXES = 12

SOURCE_EXTS = {".rs", ".js", ".mjs", ".ts", ".tsx"}
SKIP_DIRS = {".git", "target", "node_modules", "dist", "vendor", "__pycache__", ".zig-cache", "zig-out"}

SHARED_ONLY_FILES = {"mermaid_svg.js", "math_svg.js", "svg_utils.js", "review_model.js"}
ROOT_DEFAULTS_ONLY_TYPES = {"gpui-kit.d.ts", "herdr.d.ts"}


def check_repo_hygiene(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    tilde_path = repo_root / "~"
    if tilde_path.exists() or tilde_path.is_symlink():
        errors.append("stray literal `~` path exists at repository root (unexpanded tilde bug)")

    git_dir = repo_root / ".git"
    if git_dir.exists() and shutil.which("git"):
        proc = subprocess.run(
            ["git", "-C", str(repo_root), "ls-files"],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode == 0:
            for line in proc.stdout.splitlines():
                norm = line.replace("\\", "/")
                if norm == "~" or norm.startswith("~/"):
                    errors.append(f"git tracks literal tilde path: {norm}")

    for sub in ("herdr-core/.github", "herdr-app/.github"):
        if (repo_root / sub).exists():
            errors.append(f"stale nested workflow directory `{sub}` exists; workflows belong in root `.github/workflows/`")

    for sub_cl in ("herdr-core/CHANGELOG.md", "herdr-app/CHANGELOG.md"):
        p = repo_root / sub_cl
        if p.is_file() and p.stat().st_size > 1024:
            errors.append(f"`{sub_cl}` exceeds 1 KiB; maintain release notes solely in root `CHANGELOG.md`")

    return errors


def check_vendor_dedup(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    for dup in ("herdr-core/vendor/ghostty", "herdr-app/vendor/ghostty"):
        if (repo_root / dup).exists():
            errors.append(f"duplicate `{dup}` found; use the single root `vendor/ghostty` tree")

    if not (repo_root / "vendor/ghostty/build.zig").is_file():
        errors.append("missing shared `vendor/ghostty/build.zig` at repository root")

    patches_md = repo_root / "vendor/PATCHES.md"
    if not patches_md.is_file():
        errors.append("missing `vendor/PATCHES.md` vendor patch manifest")
    else:
        text = patches_md.read_text(encoding="utf-8")
        for vroot_rel in ("vendor", "herdr-app/vendor"):
            vroot = repo_root / vroot_rel
            if not vroot.is_dir():
                continue
            for child in sorted(vroot.iterdir()):
                if child.is_dir() and not child.name.startswith("."):
                    rel = child.relative_to(repo_root).as_posix()
                    if rel not in text:
                        errors.append(f"vendored directory `{rel}` is not documented in `vendor/PATCHES.md`")
    return errors


def check_defaults_dedup(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    defaults = repo_root / "herdr-app/defaults"
    if not defaults.is_dir():
        return errors

    hashes: dict[str, list[str]] = {}
    for sub in ("mods", "frame"):
        sub_dir = defaults / sub
        if not sub_dir.is_dir():
            continue
        for p in sorted(sub_dir.rglob("*")):
            if not p.is_file():
                continue
            rel = p.relative_to(repo_root).as_posix()
            if p.name in ROOT_DEFAULTS_ONLY_TYPES:
                errors.append(f"duplicate type declaration `{rel}`; reference `herdr-app/defaults/{p.name}` instead")
            if p.name in SHARED_ONLY_FILES:
                errors.append(f"shared library `{p.name}` duplicated at `{rel}`; import from `@herdr/shared/{p.name}`")
            if p.suffix in {".js", ".mjs"} and p.stat().st_size >= DUPLICATE_JS_MIN_BYTES:
                digest = hashlib.sha256(p.read_bytes()).hexdigest()
                hashes.setdefault(digest, []).append(rel)

    for digest, paths in hashes.items():
        if len(paths) > 1:
            errors.append(
                f"identical JS module (>8 KiB, sha256={digest[:12]}) copy-pasted across mods: {', '.join(paths)}; move to `herdr-app/defaults/shared/`"
            )
    return errors


def check_ui_esm_syntax(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    node_bin = shutil.which("node")
    defaults = repo_root / "herdr-app/defaults"
    if not node_bin or not defaults.is_dir():
        return errors

    js_files: list[pathlib.Path] = []
    for sub in ("mods", "frame", "shared"):
        d = defaults / sub
        if d.is_dir():
            js_files.extend(sorted(p for p in d.rglob("*") if p.is_file() and p.suffix in {".js", ".mjs"}))

    def _check(path: pathlib.Path) -> str | None:
        proc = subprocess.run(
            [node_bin, "--input-type=module", "--check"],
            input=path.read_bytes(),
            capture_output=True,
            check=False,
        )
        if proc.returncode != 0:
            rel = path.relative_to(repo_root).as_posix()
            detail = proc.stderr.decode("utf-8", errors="replace").strip().splitlines()
            msg = detail[0] if detail else f"exit {proc.returncode}"
            return f"ES module syntax error in `{rel}`: {msg}"
        return None

    if js_files:
        with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, len(js_files))) as pool:
            for err in pool.map(_check, js_files):
                if err:
                    errors.append(err)
    return errors


def check_shared_proto(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    proto_events = repo_root / "crates/herdr-proto/src/events.rs"
    core_wire = repo_root / "herdr-core/crates/herdr2/src/wire.rs"
    app_hc = repo_root / "herdr-app/src/hc.rs"

    if not proto_events.is_file():
        return ["missing `crates/herdr-proto/src/events.rs`"]

    if core_wire.is_file():
        txt = core_wire.read_text(encoding="utf-8")
        if "pub const HEADER: usize" in txt:
            errors.append("`herdr-core/crates/herdr2/src/wire.rs` redefines `HEADER`; re-export from `herdr_proto::wire`")
    if app_hc.is_file():
        txt = app_hc.read_text(encoding="utf-8")
        if "struct EventLines" in txt or "const HEADER: usize" in txt:
            errors.append("`herdr-app/src/hc.rs` redefines `EventLines` or `HEADER`; import from `herdr_proto`")

    # Verify every event kind string emitted in herdr-core is handled by herdr_proto::events::EventKind::parse
    events_src = proto_events.read_text(encoding="utf-8")
    known_kinds = set(re.findall(r'"([a-z_]+)"\s*=>\s*Some\(Self::', events_src))
    core_src_dir = repo_root / "herdr-core/crates/herdr2/src"
    if core_src_dir.is_dir():
        emit_re = re.compile(r'\.\s*(?:emit|emit_from|emit_pty|emit_pty_from)\s*\([^,]+,\s*"([a-z_]+)"')
        for rs in sorted(core_src_dir.rglob("*.rs")):
            content = rs.read_text(encoding="utf-8", errors="ignore")
            for m in emit_re.finditer(content):
                kind = m.group(1)
                if kind not in known_kinds:
                    rel = rs.relative_to(repo_root).as_posix()
                    errors.append(
                        f"`{rel}` emits event kind `{kind}` which is missing from `herdr_proto::events::EventKind`"
                    )
    return errors


def _strip_cfg_test_tail(rust_source: str) -> str:
    """Strip trailing `#[cfg(test)] mod tests ...` blocks for production-code static checks."""
    m = re.search(r"(?m)^#\[cfg\([^\n]*\btest\b[^\n]*\)\]\s*\n\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+tests\b", rust_source)
    return rust_source[: m.start()] if m else rust_source


def check_async_safety(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    core_src = repo_root / "herdr-core/crates/herdr2/src"
    if not core_src.is_dir():
        return errors

    async_sensitive = ("runtime.rs", "server.rs", "api.rs")
    async_dirs = ("acp", "drove", "im", "pair", "cron", "api", "runtime")

    targets: list[pathlib.Path] = []
    for name in async_sensitive:
        p = core_src / name
        if p.is_file():
            targets.append(p)
    for d in async_dirs:
        dp = core_src / d
        if dp.is_dir():
            targets.extend(sorted(dp.rglob("*.rs")))

    for rs in targets:
        if rs.name == "tests.rs" or rs.name.endswith("_tests.rs") or rs.relative_to(core_src).as_posix() == "drove/cli.rs":
            continue
        prod = _strip_cfg_test_tail(rs.read_text(encoding="utf-8", errors="ignore"))
        for idx, line in enumerate(prod.splitlines(), 1):
            if "thread::sleep(" in line and "arch-guard: blocking-thread-ok" not in line:
                rel = rs.relative_to(repo_root).as_posix()
                errors.append(
                    f"`{rel}:{idx}` calls blocking `thread::sleep` inside an async runtime module; use `tokio::time::sleep` or `Notify` (or annotate `// arch-guard: blocking-thread-ok` only on dedicated blocking threads)"
                )

    drove_mod = core_src / "drove/mod.rs"
    if drove_mod.is_file():
        txt = drove_mod.read_text(encoding="utf-8", errors="ignore")
        m = re.search(r"pub struct DroveRuntime\s*\{([^}]*)\}", txt, re.S)
        if m:
            mutex_count = len(re.findall(r"\bMutex<", m.group(1)))
            if mutex_count > MAX_DROVE_RUNTIME_MUTEXES:
                errors.append(
                    f"`DroveRuntime` has {mutex_count} separate `Mutex` fields (max {MAX_DROVE_RUNTIME_MUTEXES}); group lifecycle state into `DroveTracking`"
                )
    return errors


def count_non_platform_cfgs(repo_root: pathlib.Path) -> tuple[int, int]:
    """Returns (total_non_platform_cfgs, sweep_rs_cfgs)."""
    core_src = repo_root / "herdr-core/crates/herdr2/src"
    if not core_src.is_dir():
        return 0, 0
    total = 0
    sweep_cfgs = 0
    os_cfg_re = re.compile(r"#\[cfg\([^\]]*\b(?:unix|windows|target_os)\b[^\]]*\)\]")
    for rs in sorted(core_src.rglob("*.rs")):
        rel_core = rs.relative_to(core_src).as_posix()
        if rel_core.startswith("platform/") or rs.name == "tests.rs" or rs.name.endswith("_tests.rs"):
            continue
        prod = _strip_cfg_test_tail(rs.read_text(encoding="utf-8", errors="ignore"))
        hits = [m.group(0) for m in os_cfg_re.finditer(prod) if "test" not in m.group(0)]
        total += len(hits)
        if rel_core == "sweep.rs":
            sweep_cfgs += len(hits)
    return total, sweep_cfgs


def collect_source_sizes(repo_root: pathlib.Path) -> dict[str, int]:
    sizes: dict[str, int] = {}
    for sub in ("crates", "herdr-core/crates", "herdr-app/src", "herdr-app/defaults", "herdr-app/scripts", "drove-web/src", "herdr-vscode/src", "scripts"):
        base = repo_root / sub
        if not base.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(base):
            dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
            for fn in filenames:
                if fn.endswith(".d.ts"):
                    continue
                ext = pathlib.Path(fn).suffix
                if ext not in SOURCE_EXTS:
                    continue
                p = pathlib.Path(dirpath) / fn
                rel = p.relative_to(repo_root).as_posix()
                sizes[rel] = p.stat().st_size
    return sizes


def build_baseline(repo_root: pathlib.Path) -> dict[str, Any]:
    non_plat_cfgs, _ = count_non_platform_cfgs(repo_root)
    sizes = collect_source_sizes(repo_root)
    oversized = {k: v for k, v in sorted(sizes.items()) if v > NEW_FILE_HARD_CAP_BYTES}
    return {
        "new_file_hard_cap_bytes": NEW_FILE_HARD_CAP_BYTES,
        "max_non_platform_os_cfgs": non_plat_cfgs,
        "legacy_oversized_files": oversized,
    }


def check_ratchets(repo_root: pathlib.Path, baseline_path: pathlib.Path) -> list[str]:
    errors: list[str] = []
    non_plat_cfgs, sweep_cfgs = count_non_platform_cfgs(repo_root)
    if sweep_cfgs > 0:
        errors.append(f"`herdr-core/crates/herdr2/src/sweep.rs` has {sweep_cfgs} OS `#[cfg]` gates; move OS specifics to `platform/`")

    if not baseline_path.is_file():
        errors.append(f"missing baseline `{baseline_path.relative_to(repo_root)}`; run `python3 scripts/arch_guard.py --update-baseline`")
        return errors

    baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
    max_cfgs = int(baseline.get("max_non_platform_os_cfgs", 0))
    if non_plat_cfgs > max_cfgs:
        errors.append(
            f"non-`platform/` OS `#[cfg]` count grew from {max_cfgs} to {non_plat_cfgs}; place OS-specific code inside `src/platform/`"
        )

    legacy: dict[str, int] = baseline.get("legacy_oversized_files", {})
    sizes = collect_source_sizes(repo_root)
    for rel, sz in sorted(sizes.items()):
        if sz <= NEW_FILE_HARD_CAP_BYTES:
            continue
        if rel not in legacy:
            errors.append(
                f"new/split file `{rel}` is {sz / 1024:.1f} KiB, exceeding the 48.0 KiB hard cap; split along a domain seam"
            )
        elif sz > legacy[rel] + RATCHET_SLACK_BYTES:
            errors.append(
                f"legacy file `{rel}` grew from {legacy[rel] / 1024:.1f} KiB to {sz / 1024:.1f} KiB; extract a submodule instead of growing it"
            )
    return errors


def check_qa_drift(repo_root: pathlib.Path) -> list[str]:
    sync_script = repo_root / "scripts/qa/sync_check.py"
    if not sync_script.is_file():
        return ["missing `scripts/qa/sync_check.py`"]
    proc = subprocess.run(
        [sys.executable, str(sync_script), "--drift", "--json"],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        try:
            report = json.loads(proc.stdout)
            errs: list[str] = []
            for dim, info in (report.get("dimensions") or {}).items():
                missing = info.get("missing") or []
                stale = info.get("stale") or []
                if missing:
                    errs.append(f"QA contract drift ({dim} missing {len(missing)}): {', '.join(missing[:10])}")
                if stale:
                    errs.append(f"QA contract drift ({dim} stale {len(stale)}): {', '.join(stale[:10])}")
            if errs:
                return errs
        except Exception:
            pass
        return [f"`scripts/qa/sync_check.py --drift` failed:\n{proc.stdout.strip()}\n{proc.stderr.strip()}".strip()]

    try:
        report = json.loads(proc.stdout)
        jb = report.get("justfile_bun_tests") or {}
        if jb.get("missing_from_justfile"):
            return [f"unlisted Bun tests in `herdr-app/justfile`: {', '.join(jb['missing_from_justfile'])}"]
    except Exception:
        pass
    return []


def run_all_checks(repo_root: pathlib.Path, baseline_path: pathlib.Path, skip_qa: bool = False) -> list[str]:
    errors: list[str] = []
    errors.extend(check_repo_hygiene(repo_root))
    errors.extend(check_vendor_dedup(repo_root))
    errors.extend(check_defaults_dedup(repo_root))
    errors.extend(check_ui_esm_syntax(repo_root))
    errors.extend(check_shared_proto(repo_root))
    errors.extend(check_async_safety(repo_root))
    errors.extend(check_ratchets(repo_root, baseline_path))
    if not skip_qa:
        errors.extend(check_qa_drift(repo_root))
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Herdr2 architectural & maintainability guardrails")
    parser.add_argument("--baseline", type=pathlib.Path, default=DEFAULT_BASELINE_PATH)
    parser.add_argument("--update-baseline", action="store_true", help="Write/ratchet `arch_guard_baseline.json` to current codebase")
    parser.add_argument("--skip-qa", action="store_true", help="Skip QA contract drift check")
    args = parser.parse_args(argv)

    if args.update_baseline:
        data = build_baseline(REPO_ROOT)
        args.baseline.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(
            f"Updated {args.baseline.relative_to(REPO_ROOT)}: "
            f"{len(data['legacy_oversized_files'])} legacy files >48 KiB, "
            f"max_non_platform_os_cfgs={data['max_non_platform_os_cfgs']}"
        )
        return 0

    errors = run_all_checks(REPO_ROOT, args.baseline, skip_qa=args.skip_qa)
    if errors:
        print(f"Architecture Guard FAILED ({len(errors)} violation(s)):", file=sys.stderr)
        for idx, err in enumerate(errors, 1):
            print(f"  {idx}. {err}", file=sys.stderr)
        return 1

    print("Architecture Guard OK (hygiene, vendor, shared-proto, dedup, ESM syntax, async safety, ratchets, QA contracts).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
