"""tools/dev_window.py (window fps, machine load) and the window-pair verdict in tools/dev_verdict.py, on synthetic
logs: the #273 noise census measuring protocol (no game, no build slot, no gpu lock)."""

import importlib.util
import json
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_train
import dev_verdict
import dev_window

T0 = datetime(2026, 11, 28, 18, 0, 0, tzinfo=UTC)


def ts(s: float) -> str:
    return (T0 + timedelta(seconds=s)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def frame(s: float, fps: float, draws: int) -> str:
    return (f"{ts(s)}  INFO victory_gpu::host: {fps:.1f} fps, {1000 / fps:.1f} ms/frame (10.0 preparing: copies 0.1 ms "
            f"0.1 MB, textures 1.0 ms 1.0 MB; 20.0 on the GPU; 0.0 copying back 0.0 MB), {draws} draws/frame, "
            f"dropped 0 without a host pipeline (0 being made) and 0 indirect")


def pacing(s: float, frames: int, secs: float, p50: float, p99: float, draws: int) -> str:
    return (f"{ts(s)}  INFO victory_gpu::pacing: frame pacing: {frames} frames in {secs:.1f} s "
            f"({frames / secs:.1f} fps), frame time p50 {p50:.1f} ms p95 {p99:.1f} ms p99 {p99:.1f} ms max {p99:.1f} ms, "
            f"0 over 50 ms, 0 over 100 ms, present interval sd 1.0 ms jitter 1.0 ms; {draws} draws/frame")


def load(s: float, others: float, clock: str = "105%") -> str:
    return (f"{ts(s)}  INFO victory_gpu::machine_load: machine load: cpu 30% of 32 (ours 20% = 6.4 cores, others "
            f"{others * 100 / 32:.0f}% = {others:.1f} cores), clock {clock} of nominal; others by cores: [rustc {others:.1f}]")


def run_log(fps_world: float, entry: float = 30.0, others: float | None = None, clock: str = "105%",
            until: float = 100.0, cell_fps: float | None = None) -> str:
    """Boot (6 draws) until `entry`, then the world (4000 draws) at `fps_world` (from entry + 80 s at `cell_fps` when
    given) until entry + `until` s; 5 s windows."""
    lines = [f"{ts(0)}  INFO victory: start"]
    s = 5.0
    while s <= entry + until:
        world = s >= entry
        draws = 4000 if world else 6
        fps = (cell_fps if cell_fps is not None and s > entry + 80 else fps_world) if world else 5.0
        lines.append(frame(s, fps, draws))
        lines.append(pacing(s, round(fps * 5), 5.0, 1000 / fps, 3000 / fps, draws))
        if others is not None:
            lines.append(load(s, others, clock))
        s += 5.0
    return "\n".join(lines) + "\n"


def test_the_window_is_world_entry_plus_20_to_80_s_and_frame_weighted():
    lines = [f"{ts(0)}  INFO victory: start", frame(10, 5.0, 6), frame(30, 20.0, 4000)]
    # Windows ending at 50 (not in: the window is (50, 110]), 55, 60 ... 110 (in), 115 (out).
    for i, s in enumerate(range(50, 120, 5)):
        frames = 100 if s == 55 else 50
        lines.append(pacing(s, frames, 5.0, 40.0 + i, 90.0 + i, 4000))
    stats = dev_window.from_text("\n".join(lines))
    assert stats["fw_window"] == "50.0-110.0"
    assert stats["fw_windows"] == 12 and stats["fw_frames"] == 100 + 11 * 50
    assert abs(stats["fw_fps"] - 650 / 60) < 1e-9
    assert stats["fw_p50_ms"] == 46.5 and stats["fw_p99_ms"] == 96.5
    assert stats["load_others_cores"] == -1.0 and stats["load_clock_pct"] == -1.0


def test_the_world_starts_at_200_draws_not_100():
    lines = [f"{ts(0)}  INFO victory: start", frame(10, 5.0, 150), pacing(10, 25, 5.0, 200, 400, 150),
             frame(40, 20.0, 250)]
    lines += [pacing(s, 100, 5.0, 50, 100, 250) for s in range(45, 130, 5)]
    stats = dev_window.from_text("\n".join(lines))
    assert stats["fw_window"] == "60.0-120.0" and abs(stats["fw_fps"] - 20.0) < 1e-9


def test_no_world_gives_empty_figures_and_a_none_field():
    stats = dev_window.from_text("\n".join([f"{ts(0)}  INFO victory: start", frame(10, 5.0, 6)]))
    assert stats["fw_window"] == "" and stats["fw_fps"] == 0.0
    assert dev_window.fields(stats) == " fw_fps=0.0 fw_p50=0.0 fw_p99=0.0 fw_window=none"
    assert dev_window.from_text("")["fw_window"] == ""


def test_machine_load_lines_in_the_window_are_averaged():
    text = run_log(20.0, others=1.5, clock="96%")
    text += load(500, 9.0, "50%")  # after the window: left out
    stats = dev_window.from_text(text)
    assert abs(stats["load_others_cores"] - 1.5) < 1e-9 and stats["load_clock_pct"] == 96.0
    assert dev_window.fields(stats).endswith("fw_window=50.0-110.0 load_others=1.50 load_clock=96")
    unknown = dev_window.from_text(run_log(20.0, others=0.2, clock="?"))
    assert abs(unknown["load_others_cores"] - 0.2) < 1e-9 and unknown["load_clock_pct"] == -1.0


def load_dev():
    spec = importlib.util.spec_from_file_location("el1xr_dev_window", TOOLS / "dev.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_parse_victory_log_carries_the_window_figures_beside_the_old_ones():
    dev = load_dev()
    stats = dev.parse_victory_log(run_log(24.0))
    assert abs(stats["fw_fps"] - 24.0) < 0.01 and stats["fw_window"] == "50.0-110.0"
    assert stats["fps"] > 0 and "steady_p99_ms" in stats
    assert dev.bench_fields(stats).endswith(f"worst_frame={int(stats['worst_frame'])}")
    assert "fw_fps=24.0 fw_p50=41.7 fw_p99=125.0 fw_window=50.0-110.0" in dev_window.fields(stats)


def rec(step, name, fw, p99=80.0, ok=True, others=-1.0, clock=-1.0, fps=None):
    stats = {"fps": fps if fps is not None else fw, "prep_ms": 18.0, "steady_p99_ms": p99, "world_over250": 0,
             "boot_s": 27.0, "stream_s": 0.0, "fw_fps": fw, "fw_p50_ms": 1000 / fw, "fw_p99_ms": p99,
             "fw_window": "50.0-110.0", "load_others_cores": others, "load_clock_pct": clock}
    return {"step": step, "set": name, "ok": ok, "kind": "set", "stats": stats}


SETS = {"off": {"VICTORY_FOO": "0"}, "on": {"VICTORY_FOO": "1"}}


def verdict(done, noisy=None):
    rows, _, _ = dev_verdict.set_verdicts(SETS, "off", done, {}, noisy)
    return rows[0]


def test_abba_pairs_are_nearest_in_the_order():
    done = {1: rec(1, "on", 24), 2: rec(2, "off", 20), 3: rec(3, "off", 21), 4: rec(4, "on", 25),
            5: rec(5, "on", 24), 6: rec(6, "off", 20), 7: rec(7, "off", 20), 8: rec(8, "on", 24)}
    assert dev_verdict.window_pairs(done, "on", "off", set()) == [(1, 2), (4, 3), (5, 6), (8, 7)]


def test_agreeing_pairs_over_2_fps_keep_and_under_it_are_inconclusive():
    keep = verdict({1: rec(1, "on", 24, p99=70), 2: rec(2, "off", 21), 3: rec(3, "off", 20), 4: rec(4, "on", 23.5, p99=70)})
    assert keep["verdict"] == "KEEP"
    assert keep["why"][0] == "fw_fps +3.2 (spread 0.5 over 2 pairs: 01-02 +3.0 04-03 +3.5); steady_p99 -10.0 ms"
    assert keep["why"][-1].startswith("median rule: ")
    drop = verdict({1: rec(1, "on", 17), 2: rec(2, "off", 21), 3: rec(3, "off", 20), 4: rec(4, "on", 16)})
    assert drop["verdict"] == "DROP"
    small = verdict({1: rec(1, "on", 22), 2: rec(2, "off", 21), 3: rec(3, "off", 20), 4: rec(4, "on", 21.5)})
    assert small["verdict"] == "INCONCLUSIVE" and "under 2 fps" in small["why"]


def test_disagreeing_pairs_or_one_pair_are_inconclusive():
    split = verdict({1: rec(1, "on", 26), 2: rec(2, "off", 20), 3: rec(3, "off", 22), 4: rec(4, "on", 21)})
    assert split["verdict"] == "INCONCLUSIVE" and "pairs disagree" in split["why"]
    one = verdict({1: rec(1, "on", 30), 2: rec(2, "off", 20)})
    assert one["verdict"] == "INCONCLUSIVE" and "1 pair (ABBA needs 2)" in one["why"]


def test_runs_without_window_figures_keep_the_median_rule():
    old = {s: rec(s, n, 20) for s, n in ((1, "on"), (2, "off"))}
    for r in old.values():
        r["stats"]["fw_window"] = ""
    row = verdict(old)
    assert "window" not in row and not row["why"][0].startswith("fw_fps")


def test_noisy_runs_are_left_out_with_the_reason():
    done = {1: rec(1, "on", 24, others=0.2, clock=104), 2: rec(2, "off", 21, others=0.3, clock=105),
            3: rec(3, "off", 26, others=2.4, clock=105), 4: rec(4, "on", 24, others=0.1, clock=90),
            5: rec(5, "off", 20, others=0.1, clock=103), 6: rec(6, "on", 24, others=0.1, clock=104)}
    noisy = dev_verdict.noisy_runs(done)
    assert set(noisy) == {3, 4}
    assert noisy[3] == "other programs 2.40 cores (over 1.0)"
    assert noisy[4] == "CPU clock 90% under the plan median 104% by over 10%"
    row = verdict(done, noisy)
    assert row["verdict"] == "KEEP" and "01-02 +3.0 06-05 +4.0" in row["why"][0]
    assert row["why"][-1] == ("left out 03 noisy: other programs 2.40 cores (over 1.0), "
                              "04 noisy: CPU clock 90% under the plan median 104% by over 10%")
    assert dev_verdict.noisy_runs({1: rec(1, "on", 24), 2: rec(2, "off", 20)}) == {}


def test_gpu_cost_on_in_one_arm_only_is_a_loud_warning():
    sets = {"off": {"VICTORY_GPU_COST": "1"}, "on": {"VICTORY_FOO": "1"}, "both": {"VICTORY_GPU_COST": "1"}}
    lines = dev_verdict.gpu_cost_warning(sets, ["on", "off", "off", "on"])
    assert lines[1] == "!!! WARNING: VICTORY_GPU_COST differs between arms: on in off; off in on."
    assert lines[0] == lines[-1] == "!" * 100
    assert dev_verdict.gpu_cost_warning(sets, ["both", "off"]) == []
    assert dev_verdict.gpu_cost_warning({"a": {"VICTORY_GPU_COST": "0"}, "b": {}}, ["a", "b"]) == []


PLAN = """
seconds = 140
baseline = "off"
order = ["on", "off", "off", "on"]

[sets.off]
VICTORY_FOO = 0
VICTORY_GPU_COST = 1

[sets.on]
VICTORY_FOO = 1
"""


def test_the_verdict_file_reads_old_runs_window_from_their_logs(tmp_path):
    dev = load_dev()
    plan = dev_train.parse_plan("w", __import__("tomllib").loads(PLAN))
    train_dir = tmp_path / "train_w"
    train_dir.mkdir()
    done = {}
    for step, name, fw in ((1, "on", 25.0), (2, "off", 20.0), (3, "off", 21.0), (4, "on", 25.0)):
        rid = dev_train.run_id(step, name)
        (train_dir / f"{rid}.log").write_text(run_log(fw, others=0.2), encoding="utf-8")
        stats = {k: v for k, v in dev.parse_victory_log(run_log(fw)).items() if not k.startswith(("fw_", "load_"))}
        done[step] = {"step": step, "set": name, "ok": True, "kind": "set", "stats": stats}
        (train_dir / f"{rid}.json").write_text(json.dumps(done[step]), encoding="utf-8")
    text, rows, _ = dev.write_verdict(plan, done, train_dir)
    assert "!!! WARNING: VICTORY_GPU_COST differs between arms: on in off; off in on." in text
    row = next(r for r in rows if r["set"] == "on")
    assert row["verdict"] == "KEEP" and row["why"][0].startswith("fw_fps +4.5 (spread 1.0 over 2 pairs")
    assert (train_dir / "verdict.md").read_text(encoding="utf-8") == text


import dev_live


def test_the_cell_window_needs_a_long_run():
    short = dev_window.from_text(run_log(20.0))
    assert short["cw_window"] == "" and short["cw_fps"] == 0.0
    assert "cw_fps" not in dev_window.fields(short)
    long = dev_window.from_text(run_log(20.0, until=160, cell_fps=25.0))
    assert long["cw_window"] == "110.0-180.0" and long["cw_windows"] == 14
    assert abs(long["cw_fps"] - 25.0) < 1e-9 and abs(long["fw_fps"] - 20.0) < 1e-9
    assert "cw_fps=25.0 cw_p99=120.0 cw_window=110.0-180.0" in dev_window.fields(long)


def test_pairs_are_judged_on_the_cell_window_when_every_run_has_it():
    done = {1: rec(1, "on", 21), 2: rec(2, "off", 20), 3: rec(3, "off", 20), 4: rec(4, "on", 21)}
    for step, cw in ((1, 26.3), (2, 25.0), (3, 25.1), (4, 26.4)):
        done[step]["stats"].update(cw_fps=cw, cw_window="110.0-180.0")
    row = verdict(done)
    assert row["verdict"] == "KEEP" and row["why"][0].startswith("cw_fps +1.3 (spread 0.0 over 2 pairs")
    done[4]["stats"]["cw_window"] = ""
    row = verdict(done)
    assert row["verdict"] == "INCONCLUSIVE" and row["why"][0].startswith("fw_fps +1.0") and "under 2 fps" in row["why"]


def seg(label, fps, start):
    return {"label": label, "start_s": start, "figures": {"fw_fps": fps}}


def test_live_b_segments_are_bracketed_by_the_a_segments_around_them():
    # A scene that climbs 10 % a segment: plain medians would see it, bracketing cancels it.
    segs = [seg("A", 20.0, 90), seg("B", 22.0 * 1.06, 100), seg("A", 24.2, 110), seg("B", 26.62 * 1.06, 120),
            seg("A", 29.28, 130), {"label": "B", "start_s": 140, "skipped": "too short"}]
    p = dev_live.bracketed(segs, T0)
    assert p["n"] == 2 and not p["diner"]
    assert all(abs(d - 100 * __import__("math").log(1.06)) < 0.05 for d in p["diffs"])
    verdict_, why = dev_verdict.paired_verdict(p)
    assert verdict_ == "KEEP" and why[0].startswith("paired fps +5.8% (se 0.0%, 2 B segments")
    early = dev_live.bracketed([seg("A", 20, 40), seg("B", 24, 50), seg("A", 21, 60)], T0)
    assert early["diner"] and dev_verdict.paired_verdict(early)[0] == "INCONCLUSIVE"
    small = dev_live.bracketed([seg("A", 25, 90), seg("B", 25.5, 100), seg("A", 25, 110), seg("B", 25.6, 120),
                                seg("A", 25.1, 130)], T0)
    assert dev_verdict.paired_verdict(small) == ("INCONCLUSIVE", [dev_verdict.paired_verdict(small)[1][0], "within noise"])
    assert dev_live.bracketed([seg("A", 20, 90)], T0) is None


def test_a_live_verdict_takes_the_paired_test_and_keeps_the_median_rule():
    result = {"a": "off", "b": "on", "keys": {"VICTORY_FOO": ["0", "1"]}, "segments": [], "problems": [],
              "delta": {"fps": 1.6, "prep_ms": -1.0, "p50_ms": -2.0, "p99_ms": -3.0, "over100_min": 0.0, "over250_min": 0.0},
              "spread": {}, "paired": {"n": 3, "mean_pct": -7.0, "se_pct": 1.0, "diffs": [-6.0, -7.0, -8.0], "diner": False}}
    row = dev_verdict.live_verdict(result)
    assert row["verdict"] == "DROP" and row["why"][0].startswith("paired fps -7.0%")
    assert row["why"][-1].startswith("median rule: ")


def card(s: float, frame_ms: float, busy: float = 60.0) -> str:
    idle = frame_ms * (1 - busy / 100)
    return (f"{ts(s)}  INFO victory_gpu::host: the card's clock per frame: nothing of ours queued {idle:.1f} ms (the card "
            f"about {busy:.0f}% busy by this count), 1.0 ms of that while the submitting thread was working")


def test_ten_second_cell_segments_are_judged_from_the_card_clock():
    """Protocol v2 schedule (start 112 s, 7 x 10 s, drop 2 s): pacing windows (5 s, misaligned) rarely fit a kept
    segment, the 1 s card-clock lines always do; B runs 8 % faster."""
    arm = dev_live.parse_live({"x": {"a": "off", "b": "on", "start_s": 112, "segment_s": 10, "segments": 7, "drop_s": 2}},
                              {"off": {"VICTORY_FOO": "0"}, "on": {"VICTORY_FOO": "1"}}, None)["x"]
    lines = [f"{ts(0)}  INFO victory: start"]
    entry = 28.0
    label_at = lambda t: "AB"[min(int((t - 112) // 10), 6) % 2] if t >= 112 else "A"
    for i in range(7):
        at = 112 + 10 * i
        lines.append(f"{ts(at)}  INFO victory_core::settings: settings: segment {i + 1} VICTORY_FOO={'01'[i % 2]} at {at}")
    t = 1.0
    while t <= 190:
        world = t >= entry
        ms = 40.0 / (1.08 if label_at(t - 0.5) == "B" else 1.0)
        lines.append(card(t, ms if world else 500.0))
        if t % 5 == 0:
            lines.append(pacing(t, 125 if world else 5, 5.0, 40.0 if world else 300.0, 60.0, 4000 if world else 6))
        t += 1.0
    result = dev_live.analyse(arm, "\n".join(sorted(lines)))
    assert not result["problems"], result["problems"]
    p = result["paired"]
    assert p["n"] == 3 and not p["diner"]
    assert all(abs(d - 100 * __import__("math").log(1.08)) < 0.6 for d in p["diffs"]), p["diffs"]
    assert dev_verdict.paired_verdict(p)[0] == "KEEP"


def test_ten_second_segments_parse_and_a_bracket_in_the_diner_is_left_out_when_the_cell_has_two():
    with __import__("pytest").raises(dev_live.LiveError):
        dev_live.parse_live({"x": {"a": "off", "b": "on", "segment_s": 6, "drop_s": 2}},
                            {"off": {"VICTORY_FOO": "0"}, "on": {"VICTORY_FOO": "1"}}, None)
    segs = [seg("A", 20, 70), seg("B", 30, 78), seg("A", 21, 88), seg("B", 22.7, 98), seg("A", 21, 108),
            seg("B", 22.7, 118), seg("A", 21, 128)]
    p = dev_live.bracketed(segs, T0)
    assert p["n"] == 2 and not p["diner"] and abs(p["mean_pct"] - 100 * __import__("math").log(22.7 / 21)) < 1e-6


def test_live_launches_of_one_arm_are_pooled_and_judged_without_pacing_medians():
    def result(diffs):
        return {"a": "b0", "b": "pb", "keys": {"VICTORY_PRESENT_BESIDE": ["0", "1"]}, "segments": [], "problems": [],
                "delta": {}, "spread": {}, "paired": {"n": len(diffs), "mean_pct": sum(diffs) / len(diffs),
                                                      "se_pct": 3.0, "diffs": diffs, "diner": False}}
    one = dev_verdict.live_verdict(result([4.0, 9.0, 2.0]))
    assert one["verdict"] == "INCONCLUSIVE" and one["why"][-1].startswith("median rule: none")
    rows = dev_verdict.pooled_live_rows([("pb", result([4.0, 9.0, 2.0])), ("pb", result([6.0, 7.0, 5.0])),
                                         ("mk", result([1.0, -1.0]))])
    assert len(rows) == 1 and rows[0]["set"] == "pb (live vs b0, 2 launches pooled)"
    assert rows[0]["verdict"] == "KEEP" and rows[0]["why"][0].startswith("paired fps +5.5% (se 1.0%, 6 B segments")
    assert rows[0]["why"][0].endswith("needs 3.9%)")


def test_a_set_may_give_its_own_seconds_and_snap_rate():
    plan = dev_train.parse_plan("box", {"seconds": 190, "snap_every": 0, "order": ["b0", "face", "cell"],
                                        "sets": {"b0": {}, "face": {"seconds": 110, "snap_every": 1, "VICTORY_FACE_WATCH": 1},
                                                 "cell": {"from": "b0", "seconds": 300}}})
    assert [dev_train.step_seconds(plan, n) for n in plan.order] == [190, 110, 300]
    assert [dev_train.step_snap_every(plan, n) for n in plan.order] == [0.0, 1.0, 0.0]
    assert plan.sets["face"] == {"VICTORY_FACE_WATCH": "1"}
