import json
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from scripts import arch_guard


class ArchGuardTests(unittest.TestCase):
    def _make_minimal_repo(self, root: pathlib.Path) -> pathlib.Path:
        (root / "vendor/ghostty").mkdir(parents=True)
        (root / "vendor/ghostty/build.zig").write_text("// zig\n", encoding="utf-8")
        (root / "vendor/PATCHES.md").write_text("# Patches\n- vendor/ghostty\n", encoding="utf-8")
        (root / "crates/herdr-proto/src").mkdir(parents=True)
        (root / "crates/herdr-proto/src/events.rs").write_text(
            '"created" => Some(Self::Created),\n"turn" => Some(Self::Turn),\n',
            encoding="utf-8",
        )
        (root / "herdr-core/crates/herdr2/src").mkdir(parents=True)
        (root / "herdr-core/crates/herdr2/src/wire.rs").write_text(
            "pub use herdr_proto::wire::HEADER;\n",
            encoding="utf-8",
        )
        (root / "herdr-app/src").mkdir(parents=True)
        (root / "herdr-app/src/hc.rs").write_text(
            "pub use herdr_proto::events::EventLines;\n",
            encoding="utf-8",
        )
        baseline = root / "baseline.json"
        data = arch_guard.build_baseline(root)
        baseline.write_text(json.dumps(data), encoding="utf-8")
        return baseline

    def test_clean_repo_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            baseline = self._make_minimal_repo(root)
            errs = arch_guard.run_all_checks(root, baseline, skip_qa=True)
            self.assertEqual(errs, [])

    def test_detects_stray_tilde_and_duplicate_ghostty(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            baseline = self._make_minimal_repo(root)
            (root / "~/.config").mkdir(parents=True)
            (root / "herdr-core/vendor/ghostty").mkdir(parents=True)
            errs = arch_guard.run_all_checks(root, baseline, skip_qa=True)
            joined = "\n".join(errs)
            self.assertIn("stray literal `~`", joined)
            self.assertIn("duplicate `herdr-core/vendor/ghostty`", joined)

    def test_detects_duplicate_dts_and_copy_pasted_mod_js(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            baseline = self._make_minimal_repo(root)
            mod_a = root / "herdr-app/defaults/mods/a"
            mod_b = root / "herdr-app/defaults/mods/b"
            mod_a.mkdir(parents=True)
            mod_b.mkdir(parents=True)
            (mod_a / "gpui-kit.d.ts").write_text("export {};\n", encoding="utf-8")
            big_js = "export const x = " + ("'a' + " * 1600) + "'end';\n"
            (mod_a / "helper.js").write_text(big_js, encoding="utf-8")
            (mod_b / "helper.js").write_text(big_js, encoding="utf-8")
            errs = arch_guard.check_defaults_dedup(root)
            joined = "\n".join(errs)
            self.assertIn("gpui-kit.d.ts", joined)
            self.assertIn("identical JS module", joined)

    def test_detects_blocking_sleep_and_unknown_event_kind(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            baseline = self._make_minimal_repo(root)
            (root / "herdr-core/crates/herdr2/src/runtime.rs").write_text(
                'pub async fn bad() { std::thread::sleep(std::time::Duration::from_millis(10)); }\n'
                'fn emit_test(c: &Core) { c.emit(st, "mystery_event", 1, val); }\n',
                encoding="utf-8",
            )
            errs = arch_guard.run_all_checks(root, baseline, skip_qa=True)
            joined = "\n".join(errs)
            self.assertIn("thread::sleep", joined)
            self.assertIn("mystery_event", joined)

    def test_enforces_48k_cap_on_new_files_and_cfg_in_sweep(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            baseline = self._make_minimal_repo(root)
            (root / "herdr-app/src/giant_new.rs").write_text("// " + ("x" * 52000) + "\n", encoding="utf-8")
            (root / "herdr-core/crates/herdr2/src/sweep.rs").write_text(
                "#[cfg(unix)]\npub fn bad_os_gate() {}\n",
                encoding="utf-8",
            )
            errs = arch_guard.check_ratchets(root, baseline)
            joined = "\n".join(errs)
            self.assertIn("giant_new.rs", joined)
            self.assertIn("sweep.rs", joined)


if __name__ == "__main__":
    unittest.main()
