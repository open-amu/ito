"""Exercise the CI layout and its planning script without a hosted runner."""

import ast
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import textwrap
import unittest

from gate import JOBS, SCOPES, WINDOWS_SECTIONS

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"
WORKFLOW = WORKFLOWS / "ci.yml"


def text() -> str:
    return WORKFLOW.read_text(encoding="utf-8")


def job_names() -> list[str]:
    return re.findall(r"^  ([a-z_]+):\n", text().split("\njobs:\n", 1)[1], re.MULTILINE)


def section(job: str) -> str:
    jobs = "\n" + text().split("\njobs:\n", 1)[1]
    body = jobs.split(f"\n  {job}:\n", 1)[1]
    return re.split(r"\n  [a-z_]+:\n", body, maxsplit=1)[0]


def steps(job: str) -> list[str]:
    body = section(job).split("\n    steps:\n", 1)[1]
    return re.split(r"^      - ", body, flags=re.MULTILINE)[1:]


def plan_script() -> str:
    return textwrap.dedent(section("plan").split("run: |\n", 1)[1])


def targets() -> set[str]:
    source = (ROOT / "tools/network/platforms.py").read_text(encoding="utf-8")
    for node in ast.parse(source).body:
        if isinstance(node, ast.Assign) and any(
                isinstance(name, ast.Name) and name.id == "TARGETS" for name in node.targets):
            return set(ast.literal_eval(node.value))
    raise AssertionError("missing TARGETS")


class LayoutTests(unittest.TestCase):
    def required_step(self, job, marker, *, condition=None):
        """Check the guard and command on the same step, ignoring comments and other jobs."""
        self.assertNotRegex(section(job), r"(?m)^ +(?:- )?continue-on-error:")
        matches = [step for step in steps(job) if marker in (line.strip() for line in step.splitlines())]
        self.assertEqual(len(matches), 1, f"expected one {job} step containing {marker}")
        guards = re.findall(r"(?m)^(?:        )?if: (.+)$", matches[0])
        self.assertEqual(guards, [condition] if condition else [])
        return matches[0]

    def assert_invocation(self, step, mode, *expected):
        """Record the selected arguments and ensure the job propagates a failed check."""
        script = textwrap.dedent(step.split("\n        run: |\n", 1)[1])
        script = script.replace("${{ matrix.mode }}", mode)
        with tempfile.TemporaryDirectory() as directory:
            probe = Path(directory) / "tools/check.sh"
            probe.parent.mkdir()
            probe.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\nexit "$CHECK_EXIT"\n', encoding="utf-8")
            probe.chmod(probe.stat().st_mode | stat.S_IXUSR)
            for status in (0, 1):
                with self.subTest(mode=mode, status=status):
                    env = {"MODE": mode, "PATH": os.environ["PATH"], "CHECK_EXIT": str(status)}
                    result = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                                            cwd=directory, env=env, text=True, capture_output=True)
                    self.assertEqual(result.stdout.splitlines(), list(expected))
                    self.assertEqual(result.returncode, status, result.stderr)

    def test_one_workflow_reports_one_check(self):
        self.assertEqual(sorted(path.name for path in WORKFLOWS.iterdir()), ["ci.yml"])

    def test_marking_a_draft_ready_replans_the_apple_checks(self):
        trigger = text().split("\non:\n", 1)[1].split("\n\n", 1)[0]
        events = re.search(r"(?m)^  pull_request:\n    types: \[([^\]]+)\]$", trigger)
        self.assertIsNotNone(events)
        self.assertIn("  push:\n    branches: [main]\n", trigger)
        self.assertIn("  workflow_dispatch:", trigger.splitlines())
        self.assertCountEqual([event.strip() for event in events[1].split(",")],
                              ["opened", "synchronize", "reopened", "ready_for_review"])
        plan = self.required_step("plan", "id: scope")
        self.assertIn("\n          EVENT: ${{ github.event_name }}\n", plan)
        self.assertIn("\n          DRAFT: ${{ github.event.pull_request.draft }}\n", plan)

    def test_each_core_filesystem_runs_once_on_its_own_linux_runner(self):
        self.required_step("core", "uses: ./.github/actions/check-core")
        self.assertIn("core_replay", job_names())
        job = section("core_replay")
        setup, matrix = job.split("\n      matrix:\n", 1)
        self.assertIn("    runs-on: ubuntu-latest\n", setup)
        self.assertNotRegex(setup, r"(?m)^ +if:")
        self.assertIn("\n      fail-fast: false", setup)
        self.assertEqual(matrix.split("\n    steps:", 1)[0], "        filesystem: [xfs, ext4, btrfs]")
        step = self.required_step("core_replay", "FILESYSTEM: ${{ matrix.filesystem }}")
        required = [
            "rustup toolchain install",
            "cargo fetch --locked",
            "cargo test --locked --workspace --lib --tests --no-run",
            "cargo test --locked --workspace --manifest-path tests/Cargo.toml --lib --tests --no-run",
            "docker pull ubuntu:26.04",
            "sudo -n apt-get install -y --no-install-recommends xfsprogs e2fsprogs btrfs-progs util-linux",
            "cargo build --locked --manifest-path tests/Cargo.toml --bin remount_probe",
            './tools/ci/remount.sh tests/target/debug/remount_probe core "$FILESYSTEM"',
        ]
        self.assertEqual([line.strip() for line in step.splitlines() if line.strip() in required], required)

    def test_native_replay_builds_once_apart_from_debug_and_runs_every_volume(self):
        self.assertIn("native_replay", job_names())
        replay = section("native_replay")
        self.assertIn("    runs-on: ubuntu-latest\n", replay)
        self.assertIn("    timeout-minutes: 45\n", replay)
        self.assertIn("    if: needs.plan.outputs.native == 'true'\n", replay)
        self.assertNotIn("remount.sh", section("native"))
        self.required_step("native_replay", "uses: ./.github/actions/prepare-native")
        step = self.required_step("native_replay", "./tools/ci/remount.sh tests/target/debug/remount_probe native")
        required = [
            "sudo -n apt-get install -y --no-install-recommends xfsprogs e2fsprogs btrfs-progs util-linux",
            "cargo build --locked --manifest-path tests/Cargo.toml --bin remount_probe",
            "./tools/check.sh native --prepare-replay",
            "./tools/ci/remount.sh tests/target/debug/remount_probe native",
        ]
        self.assertEqual([line.strip() for line in step.splitlines() if line.strip() in required], required)

    @unittest.skipUnless(os.name == "posix", "Linux remount harness")
    def test_only_an_explicit_core_filesystem_can_narrow_the_full_remount_list(self):
        # Stop after argument parsing. Never touch the host's mounts or run a build.
        script = (ROOT / "tools/ci/remount.sh").read_text(encoding="utf-8")
        args, marker, _ = script.partition("owner=$(id -u)")
        self.assertTrue(marker)
        self.assertIn('for fs in "$@"; do', script)
        filesystems = ["xfs", "ext4", "btrfs"]

        def parse(*options):
            return subprocess.run(["sh", "-c", args + 'printf "%s\\n" "$@"', "probe", "/bin/sh", *options],
                                  text=True, capture_output=True)

        for lane in ("core", "native"):
            self.assertEqual(parse(lane).stdout.splitlines(), filesystems)
        for fs in filesystems:
            self.assertEqual(parse("core", fs).stdout.splitlines(), [fs])
        for options in (("core", ""), ("core", "xfs", "xfs"), ("core", "other"),
                        ("native", "ext4"), ("core", "xfs btrfs"), ("other", "ext4")):
            self.assertEqual(parse(*options).returncode, 2)

    def test_every_native_matrix_entry_runs_its_own_mode(self):
        commands = {
            "debug": (),
            "release": ("--release",),
            "address": ("--sanitizer", "address"),
            "undefined": ("--sanitizer", "undefined"),
        }
        matrix = section("native").split("\n      matrix:\n", 1)[1].split("\n    steps:", 1)[0]
        modes = re.fullmatch(r"        mode: \[([^\]]+)\]", matrix)
        self.assertIsNotNone(modes, "expected a single mode axis without exclusions")
        self.assertCountEqual([mode.strip() for mode in modes[1].split(",")], commands.keys())
        step = self.required_step("native", "MODE: ${{ matrix.mode }}")
        for mode, flags in commands.items():
            self.assert_invocation(step, mode, "native", *flags)

    def test_wan_uses_both_plain_builds_and_matches_their_profiles(self):
        step = self.required_step("native", "id: wan",
                                  condition="matrix.mode == 'debug' || matrix.mode == 'release'")
        self.assert_invocation(step, "debug", "network", "wan")
        self.assert_invocation(step, "release", "network", "wan", "--release")

    def test_full_apple_release_is_independent_of_debug_and_simulator_time(self):
        self.assertIn("macos_release", job_names())
        header = section("macos_release").split("\n    steps:\n", 1)[0]
        self.assertIn("    needs: plan\n", header)
        self.assertIn("    if: needs.plan.outputs.native == 'true' && needs.plan.outputs.macos_release == 'true'\n",
                      header)
        self.assertIn("    runs-on: macos-latest\n", header)
        self.assertIn("    timeout-minutes: 90\n", header)
        self.assertIn("      release: ${{ steps.release.outcome }}", header)
        checkout = self.required_step("macos_release", "uses: actions/checkout@v4")
        prepare = self.required_step("macos_release", "uses: ./.github/actions/prepare-native")
        cache = self.required_step("macos_release", "uses: ./.github/actions/native-cache")
        release = self.required_step("macos_release", "id: release")
        self.assertEqual(steps("macos_release")[:4], [checkout, prepare, cache, release])
        self.assertIn("        run: ./tools/check.sh native --release\n", release)
        self.assertEqual(text().count("run: ./tools/check.sh native --release\n"), 1)
        for job in ("macos_core", "macos_debug", "macos_ios"):
            self.assertNotIn("release:", section(job))
            self.assertNotIn("native --release", section(job))

    def test_three_independent_jobs_cover_all_apple_targets_on_ready_pull_requests(self):
        self.assertEqual(text().count("runs-on: macos-"), 4)
        self.assertNotIn("runner: macos", text())
        apple = "needs.plan.outputs.macos == 'true'"
        native = "needs.plan.outputs.native == 'true'"
        platform = "needs.plan.outputs.platform == 'true'"
        always = "${{ !cancelled() }}"
        mobile = "${{ !cancelled() && " + native + " }}"
        store = "${{ !cancelled() && " + platform + " }}"
        guards = {"macos_core": apple, "macos_debug": f"{apple} && {native}",
                  "macos_ios": f"{apple} && ({platform} || {native})"}
        commands = {
            "macos_core": {"core": ("uses: ./.github/actions/check-core", always)},
            "macos_debug": {"debug": ("run: ./tools/check.sh native", always)},
            "macos_ios": {
                "darwin": ("run: ./tools/check.sh platform aarch64-apple-darwin --exercise", store),
                "ios": ("run: ./tools/check.sh platform aarch64-apple-ios", store),
                "simulator": ("run: ./tools/check.sh platform aarch64-apple-ios-sim --exercise", store),
                "device_engine": ("run: ./tools/check.sh mobile aarch64-apple-ios", mobile),
                "sim_engine": ("run: ./tools/check.sh mobile aarch64-apple-ios-sim --exercise", mobile),
            },
        }
        self.assertIn("rustup toolchain install\n", section("macos_ios"))
        self.assertIn("rustup target add aarch64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim\n",
                      section("macos_ios"))
        for job, checks in commands.items():
            header = section(job).split("\n    steps:\n", 1)[0]
            self.assertEqual(re.findall(r"(?m)^    needs: (.+)$", header), ["plan"])
            self.assertEqual(re.findall(r"(?m)^    if: (.+)$", header), [guards[job]])
            self.assertIn("    runs-on: macos-latest", header.splitlines())
            self.assertIn("    timeout-minutes: 90", header.splitlines())
            self.assertEqual(steps(job)[0], self.required_step(job, "uses: actions/checkout@v4"))
            outputs = header.split("\n    outputs:\n", 1)[1].splitlines()
            self.assertCountEqual(outputs, [f"      {key}: ${{{{ steps.{key}.outcome }}}}" for key in checks])
            for key, (command, condition) in checks.items():
                step = self.required_step(job, f"id: {key}", condition=condition)
                self.assertEqual(step, self.required_step(job, command, condition=condition))
            if job != "macos_core":
                condition = mobile if job == "macos_ios" else always
                for action in ("prepare-native", "native-cache"):
                    self.required_step(job, f"uses: ./.github/actions/{action}", condition=condition)
                self.required_step(job, "run: ccache --show-stats", condition=condition)
            for step in steps(job)[2 if job == "macos_ios" else 1:]:
                self.assertIn("if: ${{ !cancelled()", step)

    def test_windows_core_always_runs_the_portable_checks_with_x64_msvc(self):
        job = section("windows_core")
        self.assertIn("    name: Core (Windows, ${{ matrix.suite }})\n", job)
        self.assertIn("    timeout-minutes: 30\n", job)
        self.assertIn("    strategy:\n      fail-fast: false\n      matrix:\n"
                      "        suite: [workspace, contracts]\n    steps:\n", job)
        self.assertIn("    runs-on: windows-2025\n", job)
        self.assertNotRegex(job, r"(?m)^    (?:needs|if):")
        self.required_step("windows_core", "run: rustup toolchain install")
        step = self.required_step("windows_core", "shell: pwsh")
        self.assertIn("vswhere.exe", step)
        self.assertIn("-requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64", step)
        self.assertIn("VsDevCmd.bat", step)
        self.assertIn("""cmd /d /c 'call "%VSDEVCMD%" -arch=x64 -host_arch=x64 && python -X utf8 -B tools/check.py windows-core ${{ matrix.suite }}'"""
                      "\n          exit $LASTEXITCODE\n", step)

    def test_windows_native_jobs_run_only_on_their_planned_events_with_lf_checkout(self):
        windows = "needs.plan.outputs.windows == 'true'"
        address = ("(github.event_name == 'workflow_dispatch' || "
                   "(github.event_name == 'push' && github.ref == 'refs/heads/main'))")
        for mode, suite in (("release", "workspace"), ("release", "contracts"),
                            ("address", "workspace"), ("address", "contracts")):
            job = f"windows_{suite}" if mode == "release" else f"windows_address_{suite}"
            guard = windows if mode == "release" else f"{windows} && {address}"
            label = f"{mode}, {suite}"
            with self.subTest(job=job):
                header = section(job).split("\n    steps:\n", 1)[0]
                self.assertIn(f"    name: Native (Windows, {label})", header.splitlines())
                self.assertIn("    runs-on: windows-2025", header.splitlines())
                self.assertEqual(re.findall(r"(?m)^    needs: (.+)$", header), ["plan"])
                limit = 60 if mode == "release" else 90
                self.assertIn(f"    timeout-minutes: {limit}", header.splitlines())
                self.assertIn("      RUST_TEST_THREADS: '1'", header.splitlines())
                self.assertEqual(re.findall(r"(?m)^    if: (.+)$", header), [guard])
                env = re.split(r"\n    \S", header.split("\n    env:\n", 1)[1], maxsplit=1)[0]
                for setting in ("GIT_CONFIG_COUNT: '1'", "GIT_CONFIG_KEY_0: core.autocrlf",
                                "GIT_CONFIG_VALUE_0: 'false'"):
                    self.assertIn("      " + setting, env.splitlines())
                checkout = self.required_step(job, "uses: actions/checkout@v4")
                prepare = self.required_step(job, "uses: ./.github/actions/prepare-windows-native")
                self.assertEqual(steps(job)[:2], [checkout, prepare])
                self.required_step(job, "run: python -X utf8 -B tools/windows/native_cache.py report")
                self.assertIn(f"\n        with:\n          mode: {mode}\n", prepare)

    def test_windows_native_outputs_match_their_independent_msvc_checks(self):
        for job, names in WINDOWS_SECTIONS.items():
            with self.subTest(job=job):
                header = section(job).split("\n    steps:\n", 1)[0]
                outputs = re.split(r"\n    \S", header.split("\n    outputs:\n", 1)[1], maxsplit=1)[0]
                self.assertCountEqual(outputs.splitlines(),
                                      [f"      {name}: ${{{{ steps.{name}.outcome }}}}" for name in names])
                flags = {"windows_address_workspace": " --sanitizer address --windows-suite workspace",
                         "windows_address_contracts": " --sanitizer address --windows-suite contracts",
                         "windows_workspace": " --windows-suite workspace",
                         "windows_contracts": " --windows-suite contracts"}[job]
                commands = {"native": "native --release" + flags, "local": "windows-files local",
                            "admin": "windows-files admin"}
                checks = []
                for name in names:
                    step = self.required_step(job, f"id: {name}")
                    self.assertIn("        shell: pwsh", step.splitlines())
                    script = textwrap.dedent(step.split("\n        run: |\n", 1)[1]).strip()
                    self.assertEqual(script.splitlines(), [
                        ". ./tools/windows/msvc.ps1",
                        f"python -X utf8 -B tools/check.py {commands[name]}",
                    ])
                    checks.append(step)
                self.assertCountEqual([step for step in steps(job) if "tools/check.py" in step], checks)

    def test_engine_mobile_builds_use_the_native_plan_and_only_exercise_the_simulator(self):
        self.assertIn("    if: needs.plan.outputs.native == 'true'\n", section("android"))
        self.required_step("android", "uses: ./.github/actions/prepare-native")
        self.required_step("android", "run: ./tools/check.sh mobile aarch64-linux-android")
        for suffix in ("", "-sim --exercise"):
            self.required_step("macos_ios", f"run: ./tools/check.sh mobile aarch64-apple-ios{suffix}",
                               condition="${{ !cancelled() && needs.plan.outputs.native == 'true' }}")

    def test_every_platform_target_is_exercised(self):
        self.required_step("platforms", 'run: ./tools/check.sh platform "${{ matrix.target }}" --exercise',
                           condition="runner.os != 'Windows'")
        self.required_step("platforms", 'run: python -X utf8 -B tools/check.py platform "${{ matrix.target }}" --exercise',
                           condition="runner.os == 'Windows'")
        self.assertIn("- target: x86_64-pc-windows-msvc\n            runner: windows-2025\n", section("platforms"))
        matrix = re.findall(r"- target: (\S+)\n", section("platforms"))
        apple = re.findall(r"run: \./tools/check\.sh platform (\S+)", section("macos_ios"))
        self.assertEqual(len(matrix + apple), len(set(matrix + apple)))
        self.assertEqual(set(matrix + apple), targets())

    def test_every_job_reports_to_the_gate(self):
        names = job_names()
        self.assertEqual(len(names), len(set(names)))
        needs = re.search(r"\n    needs: \[([^\]]*)\]\n", section("result")).group(1)
        listed = [name.strip() for name in needs.split(",")]
        self.assertEqual(sorted(listed), sorted(set(names) - {"result"}))
        self.assertEqual(sorted(listed), sorted(["plan", *JOBS]))

    def test_the_gate_always_reads_every_result(self):
        gate = section("result")
        self.assertIn("    name: CI result\n", gate)
        self.assertIn("    if: always()\n", gate)
        step = self.required_step("result", "run: python3 -B tools/native/gate.py")
        self.assertIn("NEEDS: ${{ toJSON(needs) }}\n", step)
        self.assertIn("PR_DRAFT: ${{ github.event.pull_request.draft }}\n", step)

    def test_plan_outputs_are_the_gate_scopes(self):
        outputs = section("plan").split("\n    outputs:\n", 1)[1].split("\n    steps:\n", 1)[0]
        found = re.findall(r"^      ([a-z_]+): \$\{\{ steps\.scope\.outputs\.([a-z_]+) \}\}$",
                           outputs, re.MULTILINE)
        self.assertEqual([name for name, _ in found], list(SCOPES))
        self.assertTrue(all(name == source for name, source in found))

    def test_only_pull_requests_share_a_cancellable_group(self):
        workflow = text()
        self.assertIn("format('pr-{0}', github.event.pull_request.number) || github.run_id", workflow)
        self.assertIn("  cancel-in-progress: true\n", workflow)

    def test_sanitizer_objects_never_share_the_plain_cache(self):
        self.assertIn("family: ${{ (matrix.mode == 'address' || matrix.mode == 'undefined') "
                      "&& matrix.mode || 'plain' }}", section("native"))
        for job in ("network", "macos_debug", "macos_ios", "macos_release", "native_replay"):
            self.assertIn("family: plain\n", section(job))

    def test_each_native_build_saves_its_own_objects(self):
        lanes = {
            "native": "${{ matrix.mode }}",
            "network": "network",
            "native_replay": "replay",
            "macos_debug": "debug",
            "macos_ios": "ios",
            "macos_release": "release",
        }
        for job, lane in lanes.items():
            with self.subTest(job=job):
                cache, = [step for step in steps(job) if step.startswith("uses: ./.github/actions/native-cache\n")]
                self.assertIn(f"\n          lane: {lane}\n", cache)


class PlanTests(unittest.TestCase):
    def run_plan(self, event: str, draft: str, base: str = "", diff: str = "",
                 fetch: int = 0) -> dict[str, str]:
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            git = folder / "git"
            git.write_text(textwrap.dedent("""\
                #!/bin/sh
                case "$1" in
                  fetch) exit "$FAKE_FETCH" ;;
                  diff) printf '%s\\000' "$FAKE_DIFF" ;;
                  *) exit 1 ;;
                esac
                """), encoding="utf-8")
            git.chmod(git.stat().st_mode | stat.S_IXUSR)
            output = folder / "output"
            env = {"PATH": f"{folder}{os.pathsep}{os.environ['PATH']}", "BASE_SHA": base,
                   "EVENT": event, "DRAFT": draft, "GITHUB_OUTPUT": str(output),
                   "FAKE_DIFF": diff, "FAKE_FETCH": str(fetch)}
            subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", plan_script()],
                           cwd=ROOT, env=env, check=True, capture_output=True)
            return dict(line.split("=", 1) for line in output.read_text().splitlines())

    def test_drafts_skip_macos_and_pull_requests_skip_macos_release(self):
        cases = {
            ("pull_request", "true"): ("false", "false"),
            ("pull_request", "false"): ("true", "false"),
            ("push", ""): ("true", "true"),
            ("workflow_dispatch", ""): ("true", "true"),
        }
        for (event, draft), (macos, release) in cases.items():
            with self.subTest(event=event, draft=draft):
                plan = self.run_plan(event, draft)
                self.assertEqual(plan, {"native": "true", "platform": "true", "windows": "true",
                                        "macos": macos, "macos_release": release})

    def test_scopes_follow_the_complete_diff(self):
        base = "1" * 40
        for path, native, platform, windows in (
                ("tools/network/smoke.py", "false", "false", "false"),
                ("native/ito-lt-sys/cpp/abi.cpp", "true", "false", "true"),
                ("tools/network/platforms.py", "true", "true", "true"),
                ("tools/network/store_ios.py", "true", "true", "true"),
                ("tools/network/store_android.py", "false", "true", "true"),
                ("adapters/ito-credentials/src/lib.rs", "true", "true", "true"),
                ("adapters/ito-winfs-sys/src/open.rs", "true", "false", "true"),
                ("tools/windows/msvc.ps1", "false", "false", "true"),
                ("tests/platform/windows/admin.rs", "false", "false", "true"),
                ("tests/platform/roots.rs", "false", "false", "true")):
            with self.subTest(path=path):
                plan = self.run_plan("pull_request", "false", base, path)
                self.assertEqual((plan["native"], plan["platform"], plan["windows"]),
                                 (native, platform, windows))

    def test_an_unavailable_base_runs_everything(self):
        for base, fetch in (("", 0), ("0" * 40, 0), ("1" * 40, 1)):
            with self.subTest(base=base, fetch=fetch):
                plan = self.run_plan("pull_request", "false", base, "tools/network/smoke.py", fetch)
                self.assertEqual((plan["native"], plan["platform"], plan["windows"]), ("true", "true", "true"))


if __name__ == "__main__":
    unittest.main()
