"""tools/dev_gate.py: what the merge gate reads from cargo, libtest and pytest output."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import dev_gate  # noqa: E402


def _artifact(name, kind, exe, test=True):
    return json.dumps({
        "reason": "compiler-artifact",
        "target": {"name": name, "kind": [kind]},
        "profile": {"test": test},
        "executable": exe,
    })


def _warning(manifest, message, spans=True, rendered=None):
    return json.dumps({
        "reason": "compiler-message",
        "manifest_path": str(manifest),
        "message": {
            "level": "warning",
            "message": message,
            "spans": [{"file_name": "src/lib.rs"}] if spans else [],
            "rendered": rendered if rendered is not None else f"warning: {message}\n",
        },
    })


def test_test_binaries_are_labelled_by_crate_and_integration_target(tmp_path):
    lines = [
        _artifact("victory-gpu", "lib", "gpu.exe"),
        _artifact("load_probe", "test", "probe.exe"),
        _artifact("victory-gpu", "lib", None, test=False),
        "Compiling something",
    ]
    binaries, warnings = dev_gate.parse_cargo_messages(lines, tmp_path)
    assert binaries == [("victory_gpu", "gpu.exe"), ("load_probe[test]", "probe.exe")]
    assert warnings == []


def test_only_workspace_warnings_count_once_without_summaries(tmp_path):
    inside = tmp_path / "crates" / "victory-gpu" / "Cargo.toml"
    outside = tmp_path.parent / "registry" / "Cargo.toml"
    lines = [
        _warning(inside, "method `set` is never used"),
        _warning(inside, "method `set` is never used"),  # lib and lib test builds
        _warning(inside, "3 warnings emitted", spans=False),
        _warning(outside, "unused import"),
    ]
    _, warnings = dev_gate.parse_cargo_messages(lines, tmp_path)
    assert warnings == ["warning: method `set` is never used\n"]


def test_results_are_summed_over_libtest_and_read_from_pytest():
    libtest = (
        "test result: ok. 310 passed; 0 failed; 8 ignored; 0 measured\n"
        "test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured\n"
    )
    assert dev_gate.count_results("cargo", libtest) == (312, 1)
    assert dev_gate.count_results("pytest", "1 failed, 1341 passed, 323 skipped in 15.21s") == (1341, 1)
    assert dev_gate.count_results("pytest", "1342 passed, 323 skipped in 8.32s") == (1342, 0)
    assert dev_gate.count_results("policy", "asset policy: 220 files ok") == (0, 0)


def test_a_crashed_binary_counts_as_a_failure(tmp_path):
    step = dev_gate.Step("crash", [sys.executable, "-c", "import sys; sys.exit(3)"], tmp_path, "cargo")
    dev_gate.run_step(step)
    assert not step.ok and step.failed == 1


def test_a_step_times_out_on_running_seconds_only_not_while_a_quiet_run_suspends_it():
    sleeper = [sys.executable, "-c", "import time; time.sleep(30)"]
    proc = subprocess.Popen(sleeper, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    polls = []

    def held(pid):
        polls.append(pid)
        return len(polls) <= 3  # suspended for the first three polls
    _, why = dev_gate.wait_running(proc, timeout_s=0.2, poll_s=0.1, is_suspended=held)
    assert why == "timeout" and len(polls) == 5, "3 suspended polls did not count, then 2 running ones"
    quick = subprocess.Popen(
        [sys.executable, "-c", "print('done')"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    out, why = dev_gate.wait_running(quick, timeout_s=30, poll_s=0.1, is_suspended=lambda _: False)
    assert (out.strip(), why) == ("done", None)
    assert dev_gate.suspended(2**31 - 1) is False, "no such process"


# A one-thread libtest shard: runs the names after --exact in order; `b_hang` never ends.
FAKE_SHARD = """
import sys, time
names = sys.argv[sys.argv.index("--exact") + 1:]
print(f"running {len(names)} tests", flush=True)
for n in names:
    print(f"test {n} ... ", end="", flush=True)
    if n == "b_hang":
        time.sleep(120)
    print("FAILED" if n.startswith("bad") else "ok", flush=True)
bad = sum(n.startswith("bad") for n in names)
print(f"test result: {'FAILED' if bad else 'ok'}. {len(names) - bad} passed; {bad} failed; 0 ignored")
sys.exit(101 if bad else 0)
"""


def test_a_hung_test_fails_its_shard_quickly_and_the_rest_of_the_shard_still_runs(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gate, "STEP_POLL_S", 0.05)
    monkeypatch.setattr(dev_gate, "TEST_STALL_S", 1.0)
    names = ["a_one", "b_hang", "bad_c", "d_four"]
    step = dev_gate.Step("victory_gpu#1", [sys.executable, "-c", FAKE_SHARD, "--test-threads=1", "--exact", *names],
                         tmp_path, "cargo")
    dev_gate.run_step(step)
    assert not step.ok and step.secs < 30, "killed after the stall, not the step timeout"
    assert (step.passed, step.failed) == (2, 2), "a_one and d_four passed; b_hang hung; bad_c failed"
    assert "(test b_hang printed nothing for 1 s of running: killed as hung; 2 of the shard's tests go on" in step.output
    assert step.output.count("test a_one ...") == 1, "a test that ran is not run again"


def test_a_slow_test_that_keeps_printing_or_a_whole_binary_is_not_cut_by_the_stall_limit(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gate, "STEP_POLL_S", 0.05)
    monkeypatch.setattr(dev_gate, "TEST_STALL_S", 1.0)
    slow = "import time\nfor i in range(4):\n    print(i, flush=True); time.sleep(0.5)\nprint('test result: ok. 1 passed; 0 failed;')"
    step = dev_gate.Step("victory_gpu#1", [sys.executable, "-c", slow, "--exact", "x"], tmp_path, "cargo")
    dev_gate.run_step(step)
    assert step.ok and (step.passed, step.failed) == (1, 0)
    quiet = "import time; time.sleep(2); print('test result: ok. 3 passed; 0 failed;')"
    step = dev_gate.Step("victory_hle", [sys.executable, "-c", quiet], tmp_path, "cargo")
    dev_gate.run_step(step)
    assert step.ok and step.passed == 3, "unsharded binaries run many threads: silence is no hang there"

def test_unsharded_binaries_run_on_the_default_and_pytest_on_xdist_workers(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gate, "pytest_command", lambda python: [python, "-m", "pytest", "-q", "-n", "4"])
    build = dev_gate.Build(True, 1.0, [("victory_formats", "f.exe")])
    steps = dev_gate.plan(build, tmp_path, tmp_path, "python")
    commands = {s.label: s.cmd for s in steps}
    assert commands["victory_formats"] == ["f.exe"]
    assert commands["policy"] == ["cargo", "xtask", "policy"]
    assert commands["pytest"] == ["python", "-m", "pytest", "-q", "-n", "4"]


def test_pytest_uses_xdist_workers_only_when_the_interpreter_has_the_plugin(monkeypatch):
    seen = []

    def probe(returncode):
        def fake_run(cmd, **_kw):
            seen.append(cmd)
            return subprocess.CompletedProcess(cmd, returncode, b"", b"")
        return fake_run

    monkeypatch.setattr(dev_gate.subprocess, "run", probe(0))
    assert dev_gate.pytest_command("py") == ["py", "-m", "pytest", "-q", "-n", str(dev_gate.PYTEST_WORKERS)]
    assert seen == [["py", "-c", "import xdist"]]
    monkeypatch.setattr(dev_gate.subprocess, "run", probe(1))
    assert dev_gate.pytest_command("py") == ["py", "-m", "pytest", "-q"]

    def missing(cmd, **_kw):
        raise OSError("no such interpreter")

    monkeypatch.setattr(dev_gate.subprocess, "run", missing)
    assert dev_gate.pytest_command("py") == ["py", "-m", "pytest", "-q"]


def test_shards_hold_every_test_once_and_spread_neighbours():
    names = [f"m::t{i:02}" for i in range(20)]
    groups = dev_gate.shards(names, 6)
    assert len(groups) == 6 and all(groups)
    assert sorted(n for g in groups for n in g) == names
    assert groups[0][:2] == ["m::t00", "m::t06"]
    assert dev_gate.shards(names[:2], 6) == [["m::t00"], ["m::t01"]]


def test_shards_grow_in_number_before_a_command_line_grows_too_long():
    names = [f"module::a_long_test_name_{i:04}_" + "x" * 60 for i in range(2000)]
    groups = dev_gate.shards(names, 6)
    assert len(groups) > 6
    assert all(sum(len(n) + 3 for n in g) <= dev_gate.MAX_SHARD_ARGS_CHARS for g in groups)
    assert sorted(n for g in groups for n in g) == sorted(names)


@pytest.mark.parametrize("label", ["victory_shader", "victory_gpu"])
def test_sharded_binaries_run_as_one_thread_shards_covering_every_test(tmp_path, monkeypatch, label):
    names = [f"emit::valu_tests::t{i}" for i in range(13)]
    monkeypatch.setattr(dev_gate, "list_tests", lambda exe, cwd: names)
    build = dev_gate.Build(True, 1.0, [(label, "s.exe"), ("victory_formats", "f.exe")])
    steps = dev_gate.plan(build, tmp_path, tmp_path, "python")
    shard_steps = [s for s in steps if s.label.startswith(f"{label}#")]
    assert len(shard_steps) == dev_gate.SHARDED_BINARIES[label]
    for s in shard_steps:
        assert s.cmd[:3] == ["s.exe", "--test-threads=1", "--exact"]
    assert sorted(n for s in shard_steps for n in s.cmd[3:]) == sorted(names)
    assert {s.label: s.cmd for s in steps}["victory_formats"] == ["f.exe"]


@pytest.mark.parametrize("label", ["victory_shader", "victory_gpu"])
def test_a_sharded_binary_that_cannot_list_its_tests_runs_whole_on_one_thread(tmp_path, monkeypatch, label):
    # victory_gpu's tests share process-wide state: never libtest's default threads.
    monkeypatch.setattr(dev_gate, "list_tests", lambda exe, cwd: None)
    build = dev_gate.Build(True, 1.0, [(label, "s.exe")])
    steps = dev_gate.plan(build, tmp_path, tmp_path, "python")
    assert [s.cmd for s in steps if s.kind == "cargo"] == [["s.exe", "--test-threads=1"]]


def test_list_tests_reads_libtest_list_output(tmp_path, monkeypatch):
    out = "b::two: test\na::one: test\nc::bench: bench\n\n2 tests, 1 benchmark\n"
    seen = []

    def fake_run(cmd, **_kw):
        seen.append(cmd)
        return subprocess.CompletedProcess(cmd, 0, out, "")

    monkeypatch.setattr(dev_gate.subprocess, "run", fake_run)
    assert dev_gate.list_tests("s.exe", tmp_path) == ["a::one", "b::two"]
    assert seen == [["s.exe", "--list"]]
    monkeypatch.setattr(dev_gate.subprocess, "run", lambda cmd, **_kw: subprocess.CompletedProcess(cmd, 1, "", ""))
    assert dev_gate.list_tests("s.exe", tmp_path) is None


def test_the_log_counts_a_shards_tests_instead_of_listing_them(tmp_path):
    step = dev_gate.Step("victory_shader#1", ["s.exe", "--test-threads=1", "--exact", "a", "b"], tmp_path, "cargo")
    log = tmp_path / "gate.log"
    dev_gate.write_log(log, dev_gate.Build(True, 1.0), [step])
    assert "s.exe --test-threads=1 --exact <2 tests>" in log.read_text()


# A one-thread shard whose test `c_crash` dies with an access violation: every time, or (with a flag file named in
# argv[1]) only the first time.
CRASH_SHARD = """
import os, sys
flag = sys.argv[1]
names = sys.argv[sys.argv.index("--exact") + 1:]
for n in names:
    print(f"test {n} ... ", end="", flush=True)
    if n == "c_crash" and (flag == "always" or not os.path.exists(flag)):
        if flag != "always":
            open(flag, "w").close()
        os._exit(-1073741819)  # 0xC0000005
    print("ok", flush=True)
print(f"test result: ok. {len(names)} passed; 0 failed; 0 ignored")
"""


def test_a_test_that_crashes_its_shard_once_is_run_again_and_the_rest_still_runs(tmp_path):
    names = ["a_one", "c_crash", "d_four", "e_five"]
    step = dev_gate.Step("victory_shader#5", [sys.executable, "-c", CRASH_SHARD, str(tmp_path / "crashed"),
                                              "--test-threads=1", "--exact", *names], tmp_path, "cargo")
    dev_gate.run_step(step)
    assert step.ok and (step.passed, step.failed) == (4, 0), step.output
    assert "(test c_crash crashed the shard: exit 0xC0000005 (access violation); it and the 2 tests after it" in \
        step.output
    assert "WARN: crashed once and passed when run again: c_crash" in step.output
    assert step.output.count("test a_one ...") == 1


def test_a_test_that_crashes_its_shard_twice_fails_by_name_and_the_rest_still_runs(tmp_path):
    names = ["a_one", "c_crash", "d_four"]
    step = dev_gate.Step("victory_shader#5", [sys.executable, "-c", CRASH_SHARD, "always",
                                              "--test-threads=1", "--exact", *names], tmp_path, "cargo")
    dev_gate.run_step(step)
    assert not step.ok and (step.passed, step.failed) == (2, 1), step.output
    assert "(test c_crash crashed the shard again: exit 0xC0000005 (access violation); failed; 1 of the" in step.output
    assert step.output.count("test d_four ... ok") == 1
