"""tools/dev_longrun.py and `dev.py report` / `bench --longrun`: a long run's figures computed from
a synthetic log (every frame time, the switch set, `dev.py`'s `DEV run:` line), and the README
section that refuses to claim more than the log shows. The game never starts."""

import contextlib
import json
import os
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_longrun
from test_dev_train import load_dev, no_game

T0 = datetime(2026, 11, 28, 10, 0, 0, tzinfo=UTC)
SHA = "0123456789abcdef0123456789abcdef01234567"
NATIVE = {"VICTORY_UPSCALE": "off", "VICTORY_RESOLUTION": "native"}


def ts(t: float) -> str:
    return (T0 + timedelta(seconds=t)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def pacing(t: float, frames: int, draws: float) -> str:
    return (
        f"{ts(t)}  INFO victory_gpu::pacing: frame pacing: {frames} frames in 5.0 s (30.0 fps), frame time p50 33.0 ms "
        "p95 34.0 ms p99 40.0 ms max 120.0 ms, 0 over 50 ms, 0 over 100 ms, present interval sd 1.0 ms "
        f"jitter 1.0 ms; {draws:.0f} draws/frame\n"
    )


def world_us(i: int) -> list[int]:
    """Window `i` of the world: 149 frames of 33 ms and one slow frame: 300 ms every 60th window,
    120 ms every 10th, 60 ms every 5th, else 34 ms."""
    slow = 300_000 if i % 60 == 59 else 120_000 if i % 10 == 9 else 60_000 if i % 5 == 4 else 34_000
    return [33_000] * 149 + [slow]


def synthetic_log(world_s: float = 930.0, switches=None, run=None, gaps=(), refusals=1) -> str:
    """Boot (30 s of menu windows), then world windows of `world_us` until `world_s` seconds; the
    switch set before the first frame times, a refused pipeline, and the `DEV run:` line."""
    switches = {"VICTORY_RELAY": "2", "VICTORY_FRAME_TIMES": "1", **(switches if switches is not None else NATIVE)}
    out = [
        f"{ts(0)}  INFO victory_loader::windows: image mapped at 0x7ffe4d900000\n",
        f"{ts(1)}  INFO victory_gpu::overlay: overlay on (VICTORY_OVERLAY=0 turns it off) gpu=NVIDIA GeForce RTX 5090\n",
        f"{ts(1)}  INFO victory_gpu::host: presenting to a window width=3840 height=2160 format=28\n",
        f"{ts(2)}  INFO victory_gpu::frame_times: frame times: switches: "
        + " ".join(f"{k}={v}" for k, v in sorted(switches.items())) + "\n",
    ]
    t = 0.0
    for _ in range(6):
        t += 5.0
        out.append(f"{ts(t)}  INFO victory_gpu::frame_times: frame times: 150 frames, us: " + " ".join(["33333"] * 150) + "\n")
        out.append(pacing(t, 150, 6))
    for _ in range(refusals):
        out.append(f"{ts(t)}  WARN victory_gpu::pipeline: host pipeline refused hash=deadbeef\n")
    i, world = 0, 0.0
    while world < world_s:
        us = world_us(i)
        world += sum(us) / 1e6
        t += sum(us) / 1e6
        if i not in gaps:
            out.append(f"{ts(t)}  INFO victory_gpu::frame_times: frame times: {len(us)} frames, us: "
                       + " ".join(map(str, us)) + "\n")
        out.append(f"{ts(t)}  INFO victory_gpu::host: 30.0 fps, 33.3 ms/frame (20.0 preparing: copies 1.0 ms "
                   "2.0 MB, textures 1.0 ms 1.0 MB; 10.0 on the GPU; 1.0 copying back 1.0 MB), 1500.0 draws/frame, "
                   "dropped 0.0 without a host pipeline (0 being made) and 0.0 indirect\n")
        out.append(pacing(t, len(us), 1500))
        i += 1
    if run is not False:
        facts = {
            "build": SHA, "dirty": False, "exe_older_than_head": False, "cpu": "AMD Ryzen 9 9950X3D 16-Core Processor",
            "driver_resets_before": 1, "driver_resets_after": 1, "user_overrides": [], "fast_boot": True, "quiet": True,
            **(run or {}),
        }
        out.append(f"\nDEV run: {json.dumps(facts)}\n")
    return "".join(out)


def report_of(text: str, window_s: float = 900.0) -> dict:
    dev = load_dev()
    return dev_longrun.build_report(text, dev.parse_victory_log(text), window_s, "bench.log")


def expected_frames(window_s: float = 900.0) -> list[int]:
    """The world frames the window takes, summed independently of the module."""
    out, total, i = [], 0, 0
    while total < window_s * 1e6:
        for v in world_us(i):
            if total < window_s * 1e6:
                out.append(v)
            total += v
        i += 1
    return out


def test_lows_percentiles_and_minutes_are_computed_from_every_frame():
    us = [10_000] * 990 + [100_000] * 9 + [1_000_000]
    assert dev_longrun.low_fps(us, 0.01) == pytest.approx(1e6 / ((9 * 100_000 + 1_000_000) / 10))
    assert dev_longrun.low_fps(us, 0.001) == pytest.approx(1.0), "the single slowest frame"
    assert dev_longrun.percentile_ms(us, 50) == 10.0
    assert dev_longrun.percentile_ms(us, 99) == 10.0 and dev_longrun.percentile_ms(us, 99.1) == 100.0
    rows = dev_longrun.minutes([30_000_000, 30_000_000, 59_000_000, 2_000_000, 1_000_000])
    assert [(r["minute"], r["frames"], r["over100"]) for r in rows] == [(1, 2, 2), (2, 2, 2), (3, 1, 1)]
    assert dev_longrun.duration_text(900.02) == "15 min 00 s" and dev_longrun.duration_text(61.9) == "1 min 01 s"
    assert dev_longrun.short_gpu("NVIDIA GeForce RTX 5090") == "RTX 5090"
    assert dev_longrun.short_cpu("AMD Ryzen 9 9950X3D 16-Core Processor") == "Ryzen 9 9950X3D"


def test_a_full_run_gives_every_figure_and_the_readme_section():
    r = report_of(synthetic_log())
    frames = expected_frames()
    measured = sum(frames) / 1e6
    assert r["missing"] == [] and r["frame_time_gaps"] == 0
    assert r["frames"] == len(frames) and r["measured_s"] == pytest.approx(measured, abs=1e-3)
    assert 900.0 <= r["measured_s"] < 900.4, "cut at the frame that crosses 900 s"
    assert r["avg_fps"] == pytest.approx(len(frames) / measured, abs=0.01)
    assert r["hitches"] == {
        "50": sum(v > 50_000 for v in frames), "100": sum(v > 100_000 for v in frames),
        "250": sum(v > 250_000 for v in frames),
    }
    assert r["hitches"]["250"] == 3 and r["hitches"]["100"] == 18
    assert r["hitches_per_min"]["100"] == pytest.approx(18 / (measured / 60), abs=0.01)
    assert r["median_ms"] == 33.0 and r["max_ms"] == 300.0
    assert len(r["minutes"]) == 15, "the frame that crosses 900 s starts in the 15th minute"
    assert sum(m["frames"] for m in r["minutes"]) == len(frames)
    assert all(abs(m["fps"] - 30) < 1 for m in r["minutes"][:15])
    assert r["boot_s"] == pytest.approx(35.0, abs=0.1), "first line to the first world window"
    assert r["refused"] == 1 and r["driver_resets_before"] == r["driver_resets_after"] == 1
    assert r["world_s_logged"] >= 930.0, "the run went on past the window"
    assert r["switches"]["VICTORY_RELAY"] == "2"
    assert r["resolution"] == "native 4K" and r["launcher"] == "launcher defaults"
    section = dev_longrun.readme_section(r)
    assert section.splitlines()[2] == (
        "Measured: 15 min 00 s on RTX 5090 + Ryzen 9 9950X3D, native 4K, launcher defaults, build 01234567."
    )
    assert f"| {r['avg_fps']:.1f} fps | {r['low1_fps']:.1f} fps | {r['low01_fps']:.1f} fps |" in section
    assert "| In the run | " in section and "Refused pipelines: 1. Driver resets during the run: 0." in section
    for ornament in ("<span", "border-left", "**", ":---:"):
        assert ornament not in section, "flat: plain text and plain tables (style.md)"
    md = dev_longrun.markdown(r)
    assert "| 15 | " in md and "README section: ready" in md and "- `VICTORY_RELAY=2`" in md


def test_the_title_upscaling_is_not_called_native_4k():
    r = report_of(synthetic_log(switches={}))
    assert r["resolution"] == "3840x2160 output, the title's own upscale"
    dlss = report_of(synthetic_log(switches={"VICTORY_UPSCALE": "dlss", "VICTORY_UPSCALE_QUALITY": "0.667"}))
    assert dlss["resolution"] == "3840x2160 output, NVIDIA DLSS at quality 0.667"
    assert "3840x2160 output, the title's own upscale, launcher defaults" in dev_longrun.readme_section(r)
    over = report_of(synthetic_log(run={"user_overrides": ["VICTORY_RELAY=0"]}))
    assert over["launcher"] == "launcher defaults with overrides"
    assert "- `VICTORY_RELAY=0`" in dev_longrun.markdown(over)


REFUSED = {
    "short": (lambda: synthetic_log(world_s=600.0), "under the 900 s window"),
    "no_run_line": (lambda: synthetic_log(run=False), "missing: driver_resets_before, driver_resets_after, build, dirty"),
    "gap": (lambda: synthetic_log(gaps=(7,)), "1 world windows logged no frame times"),
    "dirty": (lambda: synthetic_log(run={"dirty": True}), "uncommitted changes"),
    "stale_exe": (lambda: synthetic_log(run={"exe_older_than_head": True}), "older than the commit"),
    "no_switches": (
        lambda: synthetic_log(switches={}).replace("frame times: switches:", "other:"), "missing: resolution, switches",
    ),
}


@pytest.mark.parametrize("case", sorted(REFUSED))
def test_the_readme_section_refuses_what_the_log_does_not_show(case):
    make, reason = REFUSED[case]
    r = report_of(make())
    with pytest.raises(ValueError, match=reason):
        dev_longrun.readme_section(r)
    assert reason.split(":")[0] in dev_longrun.markdown(r)


def test_a_run_without_frame_times_measures_nothing():
    text = "".join(line for line in synthetic_log().splitlines(True) if "frame times:" not in line)
    r = report_of(text)
    assert r["frames"] == 0 and r["avg_fps"] is None and "avg_fps" in r["missing"]
    assert r["frame_time_gaps"] > 0
    assert "| Average | missing |" in dev_longrun.markdown(r)


def test_the_world_clock_ends_the_run_once_the_window_of_world_frames_is_logged():
    clock = dev_longrun.WorldClock(window_s=900.0, margin_s=10.0)
    text = synthetic_log(world_s=905.0, run=False)
    assert clock.feed(text, 940.0) is None, "905 s of world frames, short of 910"
    assert not clock.world or clock.us < clock.need_us
    more = pacing(0, 150, 1500).replace("frame pacing", "x")  # an unrelated line
    tail = "".join(
        f"{ts(0)}  INFO victory_gpu::frame_times: frame times: 150 frames, us: " + " ".join(["33333"] * 150) + "\n"
        + pacing(0, 150, 1500) for _ in range(2)
    )
    assert clock.feed(more + tail, 950.0) == "world"
    assert clock.ended["how"] == "world" and clock.ended["world_s"] >= 910.0
    split = dev_longrun.WorldClock(window_s=0.0, margin_s=4.0)
    half = tail[: len(tail) // 3]
    assert split.feed(half, 1.0) is None, "a line cut in two is kept for the next read"
    assert split.feed(tail[len(tail) // 3:], 2.0) == "world"


def test_report_writes_its_files_beside_the_log_and_removes_a_stale_section(tmp_path, capsys):
    dev = load_dev()
    run = tmp_path / "longrun_x"
    run.mkdir()
    (run / "bench.log").write_text(synthetic_log(), encoding="utf-8")
    assert dev.main(["report", str(run)]) == 0
    out = capsys.readouterr().out
    assert out.startswith("DEV report PASS measured_s=900.") and "readme=" in out and "refused (" not in out
    data = json.loads((run / "longrun.json").read_text(encoding="utf-8"))
    assert data["frames"] > 26000 and data["missing"] == []
    assert (run / "readme_section.md").read_text(encoding="utf-8").startswith("## Measured performance")
    (run / "bench.log").write_text(synthetic_log(world_s=300.0), encoding="utf-8")
    assert dev.main(["report", str(run / "bench.log")]) == 1
    out = capsys.readouterr().out
    assert out.startswith("DEV report FAIL") and "readme=refused (measured" in out
    assert not (run / "readme_section.md").exists(), "never a section left from an earlier run"
    assert dev.main(["report", str(tmp_path / "nothing")]) == 1


def test_the_snap_budget_refuses_a_long_run_snapping_too_often():
    dev = load_dev()
    dev.check_snap_budget(1500, 60)
    dev.check_snap_budget(75, 0)
    with pytest.raises(ValueError, match="use --snap-every 13 or more"):
        dev.check_snap_budget(1500, 5)


def test_bench_longrun_refuses_snapping_past_the_budget_before_anything_runs(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "run_bench", lambda *a, **kw: pytest.fail("ran"))
    assert dev.main(["bench", "--longrun", "--snap-every", "5"]) == 1
    assert capsys.readouterr().out.startswith("DEV bench FAIL")
    assert "over the budget of 120" in next((tmp_path / "dev").glob("longrun_*/bench.log")).read_text(encoding="utf-8")


def test_bench_longrun_runs_until_the_window_logs_the_run_line_and_reports(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    game = tmp_path / "game"
    game.mkdir()
    exe = tmp_path / "victory.exe"
    exe.write_bytes(b"MZ")
    seen = {}

    def fake_run(cmd, log_path, seconds, monitor=None):
        seen.update(seconds=seconds, monitor=monitor, cmd_overrides=seen.get("overrides"))
        log_path.write_text(synthetic_log(run=False), encoding="utf-8")
        monitor.feed(log_path.read_text(encoding="utf-8"), 960.0)
        return dev.RunEnd(True, 0, 960.0)

    def fake_command(**kw):
        seen["overrides"] = kw["overrides"]
        return ["victory"]

    git = {"rev-parse": SHA, "log": str(int(os.path.getmtime(exe)) - 60), "status": ""}
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    no_game(dev, monkeypatch)
    monkeypatch.setattr(dev, "_quiet", lambda args, what: contextlib.nullcontext())
    monkeypatch.setattr(dev, "_room", lambda what: contextlib.nullcontext())
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0: contextlib.nullcontext())
    monkeypatch.setattr(dev, "run_timed_victory", fake_run)
    monkeypatch.setattr(dev, "resolve_game_dir", lambda explicit: game)
    monkeypatch.setattr(dev, "build_launcher_command", fake_command)
    monkeypatch.setattr(dev, "resolve_save_dir", lambda *a, **kw: tmp_path)
    monkeypatch.setattr(dev, "isolated_save_data_dir", lambda save, what: contextlib.nullcontext(tmp_path))
    monkeypatch.setattr(dev.dev_driver, "resets_since_boot", lambda: 2)
    monkeypatch.setattr(dev, "_git", lambda *cmd: git[cmd[0]])
    monkeypatch.setattr(dev, "cpu_name", lambda: "AMD Ryzen 9 9950X3D 16-Core Processor")
    monkeypatch.setattr(dev.dev_warm, "victory_exe", lambda *a, **kw: exe)
    assert dev.main(["bench", "--longrun", "--quiet", "--snap-every", "60"]) == 0
    out = capsys.readouterr().out
    assert seen["seconds"] == 1500 and isinstance(seen["monitor"], dev_longrun.WorldClock)
    assert seen["overrides"]["VICTORY_FRAME_TIMES"] == "1"
    run_dir = next((tmp_path / "dev").glob("longrun_*"))
    log = (run_dir / "bench.log").read_text(encoding="utf-8")
    facts = json.loads(log.rsplit("DEV run: ", 1)[1])
    assert facts["driver_resets_before"] == facts["driver_resets_after"] == 2
    assert facts["build"] == SHA and facts["dirty"] is False and facts["exe_older_than_head"] is False
    assert facts["ended"] == "world" and facts["user_overrides"] == [] and facts["quiet"] is True
    assert "DEV report PASS" in out
    section = (run_dir / "readme_section.md").read_text(encoding="utf-8")
    assert "Measured: 15 min 00 s on RTX 5090 + Ryzen 9 9950X3D, native 4K, launcher defaults, build 01234567." in section
