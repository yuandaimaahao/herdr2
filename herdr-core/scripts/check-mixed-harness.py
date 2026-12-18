"""Run one real Core/Buildlink TLS round trip in an isolated local fixture."""
import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--multi-profile", action="store_true", help="also use a second isolated TLS server")
    args = parser.parse_args()
    core = Path(__file__).resolve().parents[1]
    src = Path(os.environ["BUILDLINK_SOURCE_DIR"]).resolve(strict=True)
    template = Path(os.environ["HARNESS_TEMPLATE_DIR"]).resolve(strict=True)
    cargo_home = os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))
    rustup_home = os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup"))
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(src / "tests"))
    from test_runtime import Runtime, atomic_json

    with tempfile.TemporaryDirectory(prefix="pair-loop-") as scratch:
        # No inherited user tmux server, device or global Git config.
        for k in list(os.environ):
            if k in ("ANDROID_SERIAL", "HERDR2_APP_HOME", "H2_SESSION") or k.startswith(
                ("TMUX", "GIT_", "BUILDLINK_", "HARNESS_")
            ):
                del os.environ[k]
        os.environ.update(HOME=scratch, TMUX_TMPDIR=scratch, GIT_CONFIG_NOSYSTEM="1")
        with ExitStack() as servers:
            Runtime.setUpClass()
            servers.callback(Runtime.tearDownClass)
            env = dict(Runtime.environment, PATH=str(src) + os.pathsep + os.environ["PATH"],
                       HARNESS_TEMPLATE_DIR=str(template), PAIR_TEST_REMOTE=str(Runtime.work),
                       PAIR_TEST_EXTERNAL=str(Runtime.other_project))
            env.pop("PAIR_TEST_SECOND", None)
            if args.multi_profile:
                class Second(Runtime):
                    pass

                Second.setUpClass()
                servers.callback(Second.tearDownClass)
                atomic_json(Runtime.config_home / "config.json",
                            {"profiles": {"buildlink": Runtime.profile, "other": Second.profile}})
                atomic_json(Runtime.runtime_home / "other/connection.json", Second.state)
                env["PAIR_TEST_SECOND"] = str(Second.other_project)
            name = "harness::mixed_buildlink_loopback"
            cmd = ["cargo", "test", "--locked", "-p", "herdr2", "--test", "pair", name,
                   "--", "--exact", "--ignored"]
            # Compile with the caller's Rust toolchain and cache, never a caller's h2 session.
            env["CARGO_HOME"] = cargo_home
            env["RUSTUP_HOME"] = rustup_home
            listed = subprocess.check_output(cmd + ["--list"], cwd=core, env=env, text=True)
            if name + ": test" not in listed.splitlines():
                raise RuntimeError("mixed integration test missing")
            subprocess.run(cmd, cwd=core, env=env, check=True)
    print("RESULT PASS  Herdr2 Pair + Harness + Buildlink loopback")


if __name__ == "__main__":
    main()
