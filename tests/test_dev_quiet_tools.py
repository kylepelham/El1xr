"""`--quiet` suspends every writer program, found by where it lives (worktrees, job folders under the
coordination root), and resumes it even when the run is killed (`dev_throttle` resume guard)."""

import os
import subprocess
import sys
import time
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_throttle  # noqa: E402


@pytest.mark.parametrize("exe, writer", [
    (r"E:\Gta6\AnyXboxX-wt\next\third_party\victory\target\debug\deps\victory_shader-a36f8e612bd97243.exe", True),
    (r"E:\Gta6\AnyXboxX-wt\rtlight\third_party\victory\target\release\deps\victory_gpu-0b0e89d4f0433163.exe", True),
    (r"E:\Gta6\AnyXboxX-wt\memcut\third_party\victory\target\release\victory.exe", True),
    (r"E:\Gta6\AnyXboxX-wt\portscout\scratch\victory_copy.exe", True),
    # rtlight's renamed victory.exe for an offline compare (26 cores in a quiet run, train b5ac 03_ls)
    (r"E:\Gta6\AnyXboxX-coord\rtlight\dev\vbnear\victory_near.exe", True),
    ("e:/gta6/anyxboxx-coord/lowersplit/dev/r6/victory.exe", True),
    # a writer's binary in the coordinator's Drift scratch folder (parts AD/AE)
    (r"C:\Users\Kyle\AppData\Local\Temp\Drift\scratch\ses_001a2150c310c000184485a6\aud\audit.exe", True),
    ("c:/users/kyle/appdata/local/temp/drift/scratch/ses_x/victory.exe", True),
    (r"C:\Users\Kyle\AppData\Local\Temp\Drift\other\tool.exe", False),
    (r"C:\Users\Kyle\AppData\Local\Temp\setup.exe", False),
    (r"E:\Gta6\AnyXboxX-coord\venv\Scripts\python.exe", False),
    (r"E:\Gta6\AnyXboxX\third_party\victory\target\release\victory.exe", False),  # Kyle's checkout
    (r"C:\Users\Kyle\.pyenv\pyenv-win\versions\3.13.3\python.exe", False),
    (r"C:\Program Files\Google\Chrome\chrome.exe", False),
    ("", False),
])
def test_writer_programs_are_known_by_where_they_live(exe, writer, monkeypatch):
    monkeypatch.setenv("LOCALAPPDATA", r"C:\Users\Kyle\AppData\Local")
    assert dev_throttle.is_worktree_tool(exe) is writer


class Proc:
    def __init__(self, pid, exe):
        self.pid, self.info, self.state = pid, {"name": Path(exe).name, "exe": exe}, "running"

    def suspend(self):
        self.state = "suspended"

    def resume(self):
        self.state = "running"

    def parents(self):
        return []

    def ppid(self):
        return 4


class Ps:
    NoSuchProcess = AccessDenied = Exception

    def __init__(self, procs):
        self.procs = procs
        self.mine = []

    def process_iter(self, _attrs):
        return list(self.procs)

    def Process(self):  # noqa: N802
        mine = self.mine

        class Me:
            pid = 1

            def parents(self):
                return []

            def children(self, recursive=False):
                return list(mine)
        return Me()


def test_quiet_suspends_a_job_folder_copy_and_resumes_it():
    near = Proc(501, r"E:\Gta6\AnyXboxX-coord\rtlight\dev\vbnear\victory_near.exe")
    deps = Proc(502, r"E:\Gta6\AnyXboxX-wt\next\third_party\victory\target\debug\deps\victory_near-1234.exe")
    venv = Proc(503, r"E:\Gta6\AnyXboxX-coord\venv\Scripts\python.exe")
    with dev_throttle.builds_suspended(Ps([near, deps, venv]), rescan_s=0, builds=False) as paused:
        assert paused == 2
        assert near.state == deps.state == "suspended" and venv.state == "running"
    assert near.state == deps.state == "running"


def test_scratch_tools_are_suspended_but_the_runs_own_game_never_is(monkeypatch):
    monkeypatch.setenv("LOCALAPPDATA", r"C:\Users\Kyle\AppData\Local")
    audit = Proc(601, r"C:\Users\Kyle\AppData\Local\Temp\Drift\scratch\ses_1\aud\audit.exe")
    game = Proc(602, r"E:\Gta6\AnyXboxX-wt\train\third_party\victory\target\release\victory.exe")
    ps = Ps([audit, game])
    ps.mine = [game]  # dev.py started the game
    with dev_throttle.builds_suspended(ps, rescan_s=0, builds=False) as paused:
        assert paused == 1
        assert audit.state == "suspended" and game.state == "running"
    assert audit.state == "running"


def test_the_guard_waits_for_the_owner_then_resumes(tmp_path, monkeypatch):
    state = tmp_path / dev_throttle.SUSPENDED_STATE
    state.write_text('{"owner_pid": 77, "owner_create_time": 5.0, "pids": []}', encoding="utf-8")
    alive = iter([True, True, False])
    monkeypatch.setattr(dev_throttle, "_pid_alive", lambda _ps, pid, created: pid == 77 and next(alive))
    monkeypatch.setattr(dev_throttle, "held_by_other", lambda _p: False)
    calls = []
    monkeypatch.setattr(dev_throttle, "resume_suspended_builds",
                        lambda psutil_module, state_file: calls.append(state_file) or [9])
    slept = []
    got = dev_throttle.resume_guard(77, 5.0, state, psutil_module=object(), sleep=slept.append)
    assert got == [9] and calls == [state] and len(slept) == 2


def test_the_guard_leaves_when_the_run_cleaned_up_or_another_run_owns_the_state(tmp_path, monkeypatch):
    state = tmp_path / dev_throttle.SUSPENDED_STATE
    monkeypatch.setattr(dev_throttle, "resume_suspended_builds", lambda **_k: pytest.fail("resumed"))
    assert dev_throttle.resume_guard(77, None, state, psutil_module=object()) == []
    state.write_text('{"owner_pid": 78, "pids": []}', encoding="utf-8")
    assert dev_throttle.resume_guard(77, None, state, psutil_module=object()) == []


def test_the_guard_waits_while_another_run_holds_the_gpu_lock(tmp_path, monkeypatch):
    state = tmp_path / dev_throttle.SUSPENDED_STATE
    state.write_text('{"owner_pid": 77, "pids": []}', encoding="utf-8")
    monkeypatch.setattr(dev_throttle, "_pid_alive", lambda *_a: False)
    held = iter([True, True, True, False])
    monkeypatch.setattr(dev_throttle, "held_by_other", lambda _p: next(held))
    monkeypatch.setattr(dev_throttle, "resume_suspended_builds", lambda psutil_module, state_file: [3])
    slept = []
    assert dev_throttle.resume_guard(77, None, state, psutil_module=object(), sleep=slept.append) == [3]
    assert len(slept) == 3


def test_the_guard_starts_detached_and_out_of_the_job(tmp_path):
    seen = []

    def popen(cmd, **kwargs):
        seen.append((cmd, kwargs))
        if len(seen) == 1 and os.name == "nt":
            raise OSError("the job does not allow breakaway")
        return "guard"

    assert dev_throttle._start_resume_guard(tmp_path / "s.json", 42, 1.5, popen=popen) == "guard"
    cmd = seen[-1][0]
    assert cmd[2:] == ["resume-guard", "42", "1.5", str(tmp_path / "s.json")]
    if os.name == "nt":
        assert seen[0][1]["creationflags"] & dev_throttle._CREATE_BREAKAWAY_FROM_JOB
        assert not seen[1][1]["creationflags"] & dev_throttle._CREATE_BREAKAWAY_FROM_JOB
        assert seen[1][1]["creationflags"] & dev_throttle._DETACHED_PROCESS


@pytest.mark.skipif(os.name != "nt", reason="Windows suspend/resume")
def test_a_killed_quiet_run_has_its_suspended_program_resumed_by_the_guard(tmp_path):
    """End to end with real processes: a 'run' suspends a busy writer program, is killed with
    TerminateProcess (no atexit, no signal handler), and the guard resumes the program."""
    psutil = pytest.importorskip("psutil")
    victim = subprocess.Popen([sys.executable, "-c", "import time\nwhile True: time.sleep(0.05)"])
    run = None
    try:
        state = tmp_path / dev_throttle.SUSPENDED_STATE
        script = (
            "import sys, time, psutil\n"
            f"sys.path.insert(0, {str(TOOLS)!r})\n"
            "import dev_throttle\n"
            f"victim = psutil.Process({victim.pid})\n"
            "dev_throttle._worktree_tools = lambda _ps: [victim]\n"
            "dev_throttle._build_tree = lambda _ps: []\n"
            f"with dev_throttle.builds_suspended(state_file=dev_throttle.Path({str(state)!r}), rescan_s=0):\n"
            "    print('suspended', flush=True)\n"
            "    time.sleep(600)\n"
        )
        run = subprocess.Popen([sys.executable, "-c", script], stdout=subprocess.PIPE, text=True)
        assert run.stdout.readline().strip() == "suspended"
        assert psutil.Process(victim.pid).status() == psutil.STATUS_STOPPED
        assert state.exists()
        psutil.Process(run.pid).kill()  # TerminateProcess: nothing in the run gets to clean up
        run.wait(10)
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and psutil.Process(victim.pid).status() == psutil.STATUS_STOPPED:
            time.sleep(0.2)
        assert psutil.Process(victim.pid).status() != psutil.STATUS_STOPPED
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and state.exists():
            time.sleep(0.2)
        assert not state.exists()
    finally:
        if run is not None and run.poll() is None:
            run.kill()
        with __import__("contextlib").suppress(Exception):
            psutil.Process(victim.pid).resume()
        victim.kill()
