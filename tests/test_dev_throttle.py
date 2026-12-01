"""tools/dev_throttle.py caps parallel builds machine-wide and refuses builds on a nearly full drive."""

import contextlib
import importlib.util
import sys
import time
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_throttle  # noqa: E402


def load_dev():
    spec = importlib.util.spec_from_file_location("dev", TOOLS / "dev.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_build_slots_admit_only_their_count(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "2")
    with dev_throttle.build_slot(tmp_path, "a") as first, dev_throttle.build_slot(tmp_path, "b") as second:
        assert first != second
        with pytest.raises(TimeoutError):
            with dev_throttle.build_slot(tmp_path, "c", timeout_s=0.3):
                pass
    with dev_throttle.build_slot(tmp_path, "d", timeout_s=0.3) as again:
        assert again.name in ("build0.lock", "build1.lock")


def test_released_slot_is_reused(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "1")
    for tag in ("a", "b"):
        with dev_throttle.build_slot(tmp_path, tag, timeout_s=0.3) as slot:
            assert slot.name == "build0.lock"


def test_throttled_command_refuses_a_nearly_full_drive(monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev.dev_throttle, "disk_free_gb", lambda _path: 12.0)
    ran = []
    command = dev.throttled("build")(lambda args: ran.append(args) or 0)
    assert command(None) == 1
    assert not ran
    assert capsys.readouterr().out.startswith("DEV build FAIL disk_free_gb=12 need=40")


def test_throttled_command_runs_inside_a_slot(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setattr(dev, "ensure_coord_dirs", lambda: None)
    monkeypatch.setattr(dev.dev_throttle, "disk_free_gb", lambda _path: 500.0)
    monkeypatch.setattr(dev.dev_throttle, "below_normal_priority", lambda: None)
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "1")

    def body(_args):
        with pytest.raises(TimeoutError):
            with dev_throttle.build_slot(tmp_path, "other", timeout_s=0.3):
                pass
        return 0

    assert dev.throttled("gate")(body)(None) == 0


def test_a_gate_holds_its_build_slot_for_the_build_only(tmp_path, monkeypatch):
    import dev_gate

    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "1")
    seen = {}

    def slot_is_free():
        try:
            with dev_throttle.build_slot(tmp_path, "other", timeout_s=0.3):
                return True
        except TimeoutError:
            return False

    def fake_build(_manifest, _crate):
        seen["during_build"] = slot_is_free()
        return dev_gate.Build(True, 0.0, [("victory_formats", "f.exe")])

    def fake_run_all(steps):
        seen["during_tests"] = slot_is_free()
        for s in steps:
            s.ok = True
        return steps

    monkeypatch.setattr(dev_gate, "build", fake_build)
    monkeypatch.setattr(dev_gate, "run_all", fake_run_all)
    ok, _b, _fields = dev_gate.gate(
        tmp_path, tmp_path, tmp_path, tmp_path / "gate.log", None,
        lambda: dev_throttle.build_slot(tmp_path, "gate", timeout_s=0.3),
    )
    assert ok
    assert seen == {"during_build": False, "during_tests": True}


def test_gate_and_test_commands_wait_for_no_slot_before_their_build(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setattr(dev, "ensure_coord_dirs", lambda: None)
    monkeypatch.setattr(dev.dev_throttle, "disk_free_gb", lambda _path: 500.0)
    monkeypatch.setattr(dev.dev_throttle, "below_normal_priority", lambda: None)
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "1")

    def body(_args):
        with dev_throttle.build_slot(tmp_path, "other", timeout_s=0.3):
            pass
        return 0

    assert dev.throttled("gate", whole=False)(body)(None) == 0


def test_all_build_slots_block_every_build(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "3")
    with dev_throttle.all_build_slots(tmp_path, "quiet"):
        with pytest.raises(TimeoutError):
            with dev_throttle.build_slot(tmp_path, "build", timeout_s=0.3):
                pass
    with dev_throttle.build_slot(tmp_path, "build", timeout_s=0.3):
        pass


def test_quiet_bench_flag_holds_all_slots(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "2")
    monkeypatch.setattr(dev.dev_throttle, "builds_suspended", lambda **_: contextlib.nullcontext(0))
    args = dev.build_parser().parse_args(["bench", "--quiet"])
    with dev._quiet(args, "bench"):
        with pytest.raises(TimeoutError):
            with dev_throttle.build_slot(tmp_path, "build", timeout_s=0.3):
                pass
    monkeypatch.setattr(dev.dev_throttle, "builds_idle", lambda: contextlib.nullcontext(0))
    monkeypatch.setattr(dev.dev_throttle, "builds_aside", lambda **_: contextlib.nullcontext(0))
    loud = dev.build_parser().parse_args(["bench"])
    with dev._quiet(loud, "bench"):
        with dev_throttle.build_slot(tmp_path, "build", timeout_s=0.3):
            pass


def test_free_build_slots_leave_writers_one_and_never_wait(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "3")
    with dev_throttle.free_build_slots(tmp_path, "run") as held:
        assert len(held) == 2
        # Writers keep exactly one slot while the run lasts.
        with dev_throttle.build_slot(tmp_path, "writer", timeout_s=0.3) as slot:
            assert slot not in held
            with pytest.raises(TimeoutError):
                with dev_throttle.build_slot(tmp_path, "writer2", timeout_s=0.3):
                    pass
    # Released at the end: all three are free again.
    with dev_throttle.all_build_slots(tmp_path, "after", timeout_s=0.3):
        pass


def test_free_build_slots_take_only_what_is_free(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "3")
    with dev_throttle.build_slot(tmp_path, "running", timeout_s=0.3) as running:
        with dev_throttle.free_build_slots(tmp_path, "run") as held:
            # One build runs: the two free slots are taken, none is waited for.
            assert len(held) == 2 and running not in held
    with dev_throttle.build_slot(tmp_path, "a", timeout_s=0.3), dev_throttle.build_slot(tmp_path, "b", timeout_s=0.3):
        with dev_throttle.free_build_slots(tmp_path, "run") as held:
            # Two builds run: the last slot is taken, writers keep their two.
            assert len(held) == 1


def test_free_build_slots_do_not_wait_when_all_are_busy(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "2")
    with dev_throttle.all_build_slots(tmp_path, "builds", timeout_s=0.3):
        # No poll sleep, and no blocking lock (msvcrt's LK_LOCK retries for about 10 s): a wall bound well under
        # that, loose enough for a loaded machine.
        def no_sleep(s):
            raise AssertionError(f"free_build_slots slept {s} s")
        monkeypatch.setattr(dev_throttle.time, "sleep", no_sleep)
        started = time.monotonic()
        with dev_throttle.free_build_slots(tmp_path, "run") as held:
            assert held == []
        assert time.monotonic() - started < 5.0


def test_a_single_slot_is_left_to_writers(tmp_path, monkeypatch):
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "1")
    with dev_throttle.free_build_slots(tmp_path, "run") as held:
        assert held == []
        with dev_throttle.build_slot(tmp_path, "writer", timeout_s=0.3):
            pass


def test_loud_capture_holds_free_slots(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setenv("ANYXBOXX_BUILD_SLOTS", "3")
    monkeypatch.setattr(dev.dev_throttle, "builds_idle", lambda: contextlib.nullcontext(0))
    monkeypatch.setattr(dev.dev_throttle, "builds_aside", lambda **_: contextlib.nullcontext(0))
    suspended = []
    monkeypatch.setattr(dev.dev_throttle, "builds_suspended", lambda **kw: suspended.append(kw) or contextlib.nullcontext(0))
    args = dev.build_parser().parse_args(["capture"])
    with dev._quiet(args, "capture"):
        # A loud run suspends the worktree test programs (not the builds), as a quiet one does.
        assert suspended == [{"builds": False, "state_file": tmp_path / dev_throttle.SUSPENDED_STATE}]
        with dev_throttle.build_slot(tmp_path, "writer", timeout_s=0.3):
            with pytest.raises(TimeoutError):
                with dev_throttle.build_slot(tmp_path, "writer2", timeout_s=0.3):
                    pass


class FakePsutil:
    """Just enough of psutil for `builds_idle`: named processes with children and a class."""

    class NoSuchProcess(Exception):
        pass

    class AccessDenied(Exception):
        pass

    def __init__(self):
        self.procs = []

    def add(self, name, nice, created=1.0, parent=None):
        proc = FakeProc(self, len(self.procs) + 100, name, nice, created, parent)
        self.procs.append(proc)
        return proc

    def process_iter(self, _attrs):
        return [p for p in self.procs if p.alive]


class FakeProc:
    def __init__(self, ps, pid, name, nice, created, parent):
        self.ps, self.pid, self.info, self._nice, self.created, self.parent = (
            ps, pid, {"name": name}, nice, created, parent
        )
        self.alive = True

    def _check(self):
        if not self.alive:
            raise FakePsutil.NoSuchProcess()

    def children(self, recursive=False):
        self._check()
        out = [p for p in self.ps.procs if p.parent is self and p.alive]
        if recursive:
            for child in list(out):
                out.extend(child.children(recursive=True))
        return out

    def nice(self, value=None):
        self._check()
        if value is None:
            return self._nice
        self._nice = value

    def create_time(self):
        self._check()
        return self.created


def test_builds_run_idle_for_the_run_and_get_their_class_back():
    ps = FakePsutil()
    below, normal, idle = 0x4000, 0x20, dev_throttle.IDLE_PRIORITY_CLASS
    cargo = ps.add("cargo.exe", below)
    rustc = ps.add("rustc.exe", below, parent=cargo)
    link = ps.add("link.exe", normal, parent=rustc)
    other = ps.add("Code.exe", normal)
    gone = ps.add("rustc.exe", below)
    changed = ps.add("rustc.exe", below)
    with dev_throttle.builds_idle(ps) as lowered:
        assert lowered == 5
        assert [p.nice() for p in (cargo, rustc, link, gone, changed)] == [idle] * 5
        assert other.nice() == normal
        # Meanwhile: one ends, someone else sets one's class, cargo starts a new rustc (idle, inherited).
        gone.alive = False
        changed.nice(normal)
        late = ps.add("rustc.exe", idle, created=time.time() + 1, parent=cargo)
    assert (cargo.nice(), rustc.nice(), link.nice()) == (below, below, normal)
    assert changed.nice() == normal
    assert late.nice() == below
    assert other.nice() == normal


def test_builds_idle_is_a_no_op_without_psutil(monkeypatch):
    monkeypatch.setattr(dev_throttle.os, "name", "posix")
    with dev_throttle.builds_idle() as lowered:
        assert lowered == 0


class _SuspendProc:
    def __init__(self, pid, name, exe=""):
        self.pid, self.info, self.state = pid, {"name": name, "exe": exe}, "running"

    def children(self, recursive=False):
        return []

    def parents(self):
        return list(getattr(self, "ancestors", []))

    def suspend(self):
        self.state = "suspended"

    def resume(self):
        self.state = "running"


class _SuspendPsutil:
    NoSuchProcess = AccessDenied = Exception

    def __init__(self, procs, children_of_me=()):
        self.procs = procs
        self.children_of_me = list(children_of_me)

    def process_iter(self, _attrs):
        return list(self.procs)

    def Process(self):
        ps = self

        class _Me:
            pid = 1

            def parents(self):
                return []

            def children(self, recursive=False):
                return list(ps.children_of_me)
        return _Me()


def test_quiet_suspends_builds_and_worktree_tools_then_resumes():
    rustc = _SuspendProc(201, "rustc.exe")
    translate = _SuspendProc(202, "victory.exe", r"E:\Gta6\AnyXboxX-wt\shaderperf\third_party\victory\target\release\victory.exe")
    browser = _SuspendProc(203, "chrome.exe", r"C:\Program Files\Google\Chrome\chrome.exe")
    ps = _SuspendPsutil([rustc, translate, browser])
    with dev_throttle.builds_suspended(ps, rescan_s=0) as paused:
        assert paused == 2
        assert rustc.state == translate.state == "suspended"
        assert browser.state == "running"
    assert rustc.state == translate.state == "running"


def test_quiet_suspends_tests_started_during_the_run_but_spares_the_game():
    game = _SuspendProc(301, "victory.exe", r"E:\Gta6\AnyXboxX-wt\train\third_party\victory\target\release\victory.exe")
    ps = _SuspendPsutil([], children_of_me=[game])
    with dev_throttle.builds_suspended(ps, rescan_s=0.05) as paused:
        assert paused == 0
        late = _SuspendProc(302, "victory_gpu-1.exe", r"E:\Gta6\AnyXboxX-wt\racefix\third_party\victory\target\debug\deps\victory_gpu-1.exe")
        ps.procs.extend([game, late])
        deadline = time.time() + 5
        while late.state != "suspended" and time.time() < deadline:
            time.sleep(0.02)
        assert late.state == "suspended"
        assert game.state == "running"
    assert late.state == "running"


class _AsideProc(_SuspendProc):
    def __init__(self, *a):
        super().__init__(*a)
        self.cpus, self.prio = list(range(32)), "normal"

    def cpu_affinity(self, cpus):
        self.cpus = list(cpus)

    def nice(self, value=None):
        if value is None:
            return self.prio
        self.prio = value

    def cwd(self):
        return self.info.get("cwd") or ""

    def cmdline(self):
        return self.info.get("cmdline") or [self.info.get("exe") or ""]


class _AsidePsutil(_SuspendPsutil):
    IDLE_PRIORITY_CLASS = "idle"

    def cpu_count(self):
        return 32


def test_loud_runs_move_builds_and_tests_to_the_second_ccd_then_give_cpus_back():
    rustc = _AsideProc(401, "rustc.exe")
    rustc.prio = "below_normal"
    test_exe = _AsideProc(402, "victory_gpu-2.exe", r"E:\Gta6\AnyXboxX-wt\feedcard\third_party\victory\target\debug\deps\victory_gpu-2.exe")
    game = _AsideProc(403, "victory.exe", r"E:\Gta6\AnyXboxX-wt\train\third_party\victory\target\release\victory.exe")
    ps = _AsidePsutil([rustc, test_exe, game], children_of_me=[game])
    with dev_throttle.builds_aside(ps, rescan_s=0) as moved:
        assert moved == 2
        assert rustc.cpus == test_exe.cpus == list(range(16, 32))
        assert rustc.prio == test_exe.prio == "idle"
        assert game.cpus == list(range(32)) and game.prio == "normal"
        assert test_exe.state == "running"
    assert rustc.cpus == test_exe.cpus == list(range(32))
    assert (rustc.prio, test_exe.prio) == ("below_normal", "normal"), "each gets its own priority class back"


def test_quiet_never_suspends_a_process_this_run_started_even_between_scans():
    class _Me:
        pid = 1
    launcher = _SuspendProc(501, "powershell.exe")
    launcher.ancestors = [_Me()]
    game = _SuspendProc(502, "victory.exe", r"E:\Gta6\AnyXboxX-wt\train\third_party\victory\target\release\victory.exe")
    game.ancestors = [launcher, _Me()]
    cargo = _SuspendProc(503, "cargo.exe")
    cargo.ancestors = [launcher, _Me()]
    # Neither shows up in the run's children list (started after it was read), only in the scan.
    ps = _SuspendPsutil([game, cargo], children_of_me=[])
    with dev_throttle.builds_suspended(ps, rescan_s=0) as paused:
        assert paused == 0
        assert game.state == cargo.state == "running"


class _HardenedProc(_SuspendProc):
    def __init__(self, pid, name, exe="", created=100.0, ppid=0, suspend_count=0):
        super().__init__(pid, name, exe)
        self.created = created
        self._ppid = ppid
        self.suspend_count = suspend_count
        self.state = "suspended" if suspend_count > 0 else "running"
        self.alive = True

    def create_time(self):
        return self.created

    def ppid(self):
        return self._ppid

    def is_running(self):
        return self.alive

    def status(self):
        return "stopped" if self.suspend_count > 0 else "running"

    def suspend(self):
        self.suspend_count += 1
        self.state = "suspended"

    def resume(self):
        if self.suspend_count > 0:
            self.suspend_count -= 1
        if self.suspend_count == 0:
            self.state = "running"


class _HardenedPsutil(_SuspendPsutil):
    STATUS_STOPPED = "stopped"

    def __init__(self, procs, children_of_me=(), by_pid=None):
        super().__init__(procs, children_of_me)
        self._by_pid = {p.pid: p for p in procs}
        if by_pid:
            self._by_pid.update(by_pid)

    def Process(self, pid=None):
        if pid is None:
            return super().Process()
        if pid not in self._by_pid or not getattr(self._by_pid[pid], "alive", True):
            raise self.NoSuchProcess(pid)
        return self._by_pid[pid]


def test_builds_suspended_resumes_on_exception_and_clears_state_file(tmp_path):
    cargo = _HardenedProc(601, "cargo.exe")
    rustc = _HardenedProc(602, "rustc.exe")
    ps = _HardenedPsutil([cargo, rustc])
    state_file = tmp_path / dev_throttle.SUSPENDED_STATE
    with pytest.raises(RuntimeError, match="boom"):
        with dev_throttle.builds_suspended(ps, rescan_s=0, state_file=state_file) as paused:
            assert paused == 2
            assert cargo.state == rustc.state == "suspended"
            assert state_file.is_file()
            raise RuntimeError("boom")
    assert cargo.state == rustc.state == "running"
    assert not state_file.exists()


def test_builds_suspended_resumes_on_sigterm_and_sigint_and_restores_handlers(tmp_path):
    import signal

    prev_term = signal.getsignal(signal.SIGTERM)
    prev_int = signal.getsignal(signal.SIGINT)
    cargo = _HardenedProc(611, "cargo.exe")
    ps = _HardenedPsutil([cargo])
    state_file = tmp_path / dev_throttle.SUSPENDED_STATE

    with pytest.raises(SystemExit) as excinfo:
        with dev_throttle.builds_suspended(ps, rescan_s=0, state_file=state_file):
            assert cargo.state == "suspended"
            handler = signal.getsignal(signal.SIGTERM)
            handler(signal.SIGTERM, None)
    assert excinfo.value.code == 128 + signal.SIGTERM
    assert cargo.state == "running"
    assert not state_file.exists()
    assert signal.getsignal(signal.SIGTERM) == prev_term
    assert signal.getsignal(signal.SIGINT) == prev_int

    with pytest.raises(KeyboardInterrupt):
        with dev_throttle.builds_suspended(ps, rescan_s=0, state_file=state_file):
            assert cargo.state == "suspended"
            handler = signal.getsignal(signal.SIGINT)
            handler(signal.SIGINT, None)
    assert cargo.state == "running"
    assert not state_file.exists()
    assert signal.getsignal(signal.SIGINT) == prev_int


def test_builds_suspended_spares_grandchild_after_intermediate_launcher_exits():
    launcher = _HardenedProc(701, "powershell.exe", ppid=1)
    # Launcher was seen in children_of_me, then exited; grandchild has ppid=701 and empty parents() (Windows reparent).
    grandchild = _HardenedProc(
        702, "victory.exe",
        r"E:\Gta6\AnyXboxX-wt\train\third_party\victory\target\release\victory.exe",
        ppid=701,
    )
    grandchild.ancestors = []
    # Another job's victory.exe, started at the same moment: the same rescan must suspend it, which proves the
    # rescan ran and saw both (sleeping a fixed time passed even when no rescan had run).
    other = _HardenedProc(
        703, "victory.exe", r"E:\Gta6\AnyXboxX-wt\other\third_party\victory\target\release\victory.exe", ppid=5)
    other.ancestors = []
    scans = []

    class Counting(_HardenedPsutil):
        def process_iter(self, attrs):
            procs = super().process_iter(attrs)
            scans.append(grandchild in procs)
            return procs

    ps = Counting([], children_of_me=[launcher])
    with dev_throttle.builds_suspended(ps, rescan_s=0.03) as paused:
        assert paused == 0
        ps.children_of_me.clear()
        ps.procs.extend([grandchild, other])
        deadline = time.monotonic() + 30
        while scans.count(True) < 2 and time.monotonic() < deadline:
            time.sleep(0.01)
        assert scans.count(True) >= 2, "a rescan saw the grandchild"
        assert other.state == "suspended", "the rescan suspends what is not ours"
        assert grandchild.state == "running"


def test_stale_suspended_builds_recovery_and_cli_resume_builds(tmp_path, monkeypatch, capsys):
    import json

    dead_owner = _HardenedProc(9999, "python.exe", created=50.0)
    dead_owner.alive = False
    # Suspended twice to verify bounded resume loop decrements suspend count back to 0.
    cargo = _HardenedProc(801, "cargo.exe", created=101.0, suspend_count=2)
    rustc = _HardenedProc(802, "rustc.exe", created=102.0, suspend_count=1)
    ps = _HardenedPsutil([cargo, rustc], by_pid={9999: dead_owner})

    state_file = tmp_path / dev_throttle.SUSPENDED_STATE
    state_file.write_text(json.dumps({
        "owner_pid": 9999,
        "owner_create_time": 50.0,
        "pids": [{"pid": 801, "create_time": 101.0}],
    }), encoding="utf-8")

    # While gpu.lock is held by an active quiet run, automatic recovery does NOT resume builds.
    with dev_throttle.hold_first_free([tmp_path / "gpu.lock"], "operator:quiet", 1.0):
        assert dev_throttle.resume_stale_builds(tmp_path, psutil_module=ps) == []
        assert cargo.state == rustc.state == "suspended"
        assert state_file.is_file()

    # Once gpu.lock is free and owner is dead, recovery resumes both recorded and scanned stopped builds.
    lines = []
    resumed = dev_throttle.resume_stale_builds(tmp_path, psutil_module=ps, out=lines.append)
    assert resumed == [801, 802]
    assert cargo.state == rustc.state == "running"
    assert not state_file.exists()
    assert lines and "resumed 2 stale suspended" in lines[0]

    # CLI `dev.py resume-builds`: refuses while gpu.lock is held unless --force, succeeds when free.
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setattr(dev, "ensure_coord_dirs", lambda: None)
    cargo.suspend()
    real_resume = dev_throttle.resume_suspended_builds
    monkeypatch.setattr(
        dev.dev_throttle, "resume_suspended_builds",
        lambda state_file=None, force=False: real_resume(
            psutil_module=ps, state_file=state_file, force=force,
        ),
    )
    with dev_throttle.hold_first_free([tmp_path / "gpu.lock"], "operator:quiet", 1.0):
        assert dev.main(["resume-builds"]) == 1
        assert "reason=gpu_lock_held" in capsys.readouterr().out
        assert cargo.state == "suspended"
        assert dev.main(["resume-builds", "--force"]) == 0
        assert "DEV resume-builds PASS resumed=1 pids=801" in capsys.readouterr().out
        assert cargo.state == "running"


def test_a_writers_python_goes_to_the_second_ccd_but_kyles_and_the_venvs_stay(monkeypatch):
    """gpud_9 (2026-12-01 00:48): a python at 21-23 cores beside a boot on the V-cache CCD, 150 s to the world."""
    monkeypatch.setenv("LOCALAPPDATA", r"C:\Users\Kyle\AppData\Local")
    job = _AsideProc(601, "python.exe", r"C:\Python312\python.exe")
    job.info["cwd"] = r"E:\Gta6\AnyXboxX-wt\hotswap"
    script = _AsideProc(602, "python3.12.exe", r"C:\Python312\python3.12.exe")
    script.info["cwd"] = r"E:\Gta6\AnyXboxX-coord\rtlight\dev"
    coord = _AsideProc(603, "python.exe", r"E:\Gta6\AnyXboxX-coord\venv\Scripts\python.exe")
    coord.info["cwd"] = "E:\\Gta6\\AnyXboxX-coord"
    kyle = _AsideProc(604, "python.exe", r"C:\Python312\python.exe")
    kyle.info["cwd"] = r"E:\Gta6\AnyXboxX"
    hidden = _AsideProc(605, "python.exe", r"C:\Python312\python.exe")
    gpud = _AsideProc(606, "python.exe", r"C:\Python312\python.exe")
    gpud.info.update(cwd=r"E:\Gta6\AnyXboxX-wt\train", cmdline=["python.exe", "-u", "tools/dev.py", "gpud", "--train"])
    ps = _AsidePsutil([job, script, coord, kyle, hidden, gpud])
    with dev_throttle.builds_aside(ps, rescan_s=0, lower=False) as moved:
        assert moved == 2
        assert job.cpus == script.cpus == list(range(16, 32))
        assert coord.cpus == kyle.cpus == hidden.cpus == gpud.cpus == list(range(32)), "gpud's game inherits its CPUs"
        assert job.prio == "normal" and job.state == "running", "moved, never lowered or suspended"
    assert job.cpus == script.cpus == list(range(32))
