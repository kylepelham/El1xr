"""tools/dev_until.py and `dev.py capture|bench --until`: a game run ends once the question is answered (the world
is up, the trainer script's steps reported, the spot streamed in), not after a fixed window. The game never starts."""

import contextlib
import sys
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_early  # noqa: E402
import dev_train  # noqa: E402
import dev_until  # noqa: E402
from test_dev_early import PACING, boot, window  # noqa: E402
from test_dev_train import load_dev, no_game, plan_file  # noqa: E402

LINE = "2026-11-29T13:47:{s:02d}.000000Z  INFO victory_gpu::modmenu::script: {text}\n"
SCRIPT = "time=13:00@3;teleport=-2350.7,-5527.5,7.0@5;state@10;where@every=5;teleport=-2381.6,-5517.2,2.4@45"


def trainer(text):
    return LINE.format(s=0, text=text)


def until(spec, script=None):
    return dev_until.Until(dev_until.parse_spec(spec), script)


def test_specs_parse_and_bad_ones_are_refused():
    assert dev_until.parse_spec("trainer+10") == [dev_until.Cond("trainer", 10.0)]
    assert dev_until.parse_spec("World+20s, steady") == [dev_until.Cond("world", 20.0), dev_until.Cond("steady", 0.0)]
    for bad in ("", "boot+5", "world+", "world-5", "world+5,world+6", "trainer+x"):
        with pytest.raises(dev_until.UntilError):
            dev_until.parse_spec(bad)


def test_trainer_steps_skip_repeats_and_mark_state_reads():
    steps = dev_until.trainer_steps(SCRIPT + ";state@launch+90")
    assert [s.text for s in steps] == [
        "time=13:00", "teleport=-2350.7,-5527.5,7.0", "state", "teleport=-2381.6,-5517.2,2.4", "state",
    ]
    assert [s.state for s in steps] == [False, False, True, False, True]
    assert steps[2].world_s == 10.0 and steps[4].launch_s == 90.0
    with pytest.raises(dev_until.UntilError, match="needs a trainer script"):
        until("trainer+5")
    with pytest.raises(dev_until.UntilError, match="never end"):
        until("trainer", "state@every=5")


def test_world_ends_s_seconds_after_the_first_world_frame():
    m = until("world+20")
    menu = PACING.format(frames=150, fps=30.0, p50=33.0, over=0, draws=6) + "\n"
    assert m.feed("mapped at 0x0\n" + menu, 10.0) is None
    assert m.feed(window(p50=150.0), 25.0) is None
    assert m.world_at == 25.0
    assert m.feed("", 44.0) is None
    assert m.feed("", 45.0) == "until"
    assert m.ended["how"] == "until" and m.ended["world_at"] == 25.0
    assert dev_until.ended_field(m) == " ended=until:45s"


def test_trainer_waits_for_every_action_result_in_order_and_state_due_times():
    m = until("trainer+10", SCRIPT)
    assert m.feed(window(), 20.0) is None
    # The second teleport's line before the first's never counts out of order.
    assert m.feed(trainer("trainer script: teleport=-2381.6,-5517.2,2.4 ok at_s=1.0 (landed)"), 21.0) is None
    assert m.feed(trainer("trainer script: time=13:00 ok at_s=3.0 (reads 13:00, frozen=1)"), 24.0) is None
    assert m.feed(trainer("trainer script: teleport=-2350.7,-5527.5,7.0 failed at_s=5.0 (not found: x)"), 26.0) is None
    assert m.trainer_at is None
    assert m.feed(trainer("trainer script: teleport=-2381.6,-5517.2,2.4 -> teleport to [..]"), 60.0) is None
    assert m.feed(trainer("trainer script: teleport=-2381.6,-5517.2,2.4 ok at_s=45.8 (landed)"), 66.0) is None
    assert m.trainer_at == 66.0
    assert m.feed("", 75.0) is None
    assert m.feed("", 76.0) == "until"
    assert "trainer_at=66s" in m.summary()


def test_a_trailing_state_read_ends_at_its_due_time_and_a_refused_script_at_once():
    m = until("trainer", "teleport=1,2,3@5;state@40")
    m.feed(window(), 20.0)
    m.feed(trainer("trainer script: teleport=1,2,3 ok at_s=5.0 (landed)"), 26.0)
    assert m.feed("", 50.0) is None, "state@40 is due 40 s after the world (20 s), at 60 s"
    assert m.feed("", 61.0) == "until"
    m = until("trainer+0", "teleport=1,2,3@5")
    assert m.feed(trainer("WARN trainer script: VICTORY_TRAINER_SCRIPT refused (x); nothing runs"), 30.0) == "until"


def test_steady_counts_again_after_a_streaming_window():
    m = until("steady+10")
    assert m.feed(boot(), 30.0) is None
    assert m.feed(window(), 35.0) is None
    assert m.feed(window(over=5), 40.0) is None, "a burst of hitches (a teleport) starts the count again"
    assert m.feed(window(), 45.0) is None
    assert m.feed(window(), 50.0) == "until"
    assert m.ended["steady_at"] == 50.0


def test_every_event_must_have_happened():
    m = until("trainer+0,steady+5", "teleport=1,2,3")
    assert m.feed(boot() + window() + window(), 40.0) is None
    assert m.feed(trainer("trainer script: teleport=1,2,3 ok at_s=1.0 (landed)"), 42.0) == "until"


def test_a_fatal_line_ends_the_run_after_its_grace():
    m = until("world+600")
    m.feed(window(), 20.0)
    assert m.feed("2026-11-29T13:00:00Z ERROR victory_gpu::host: device removed: hung (0x887A0006)\n", 30.0) is None
    assert m.feed("", 41.0) == "fatal"
    assert dev_until.ended_field(m) == " ended=fatal:41s reason=device_removed"
    assert dev_until.ended_field(None) == ""
    assert dev_until.ended_field(until("world")) == " ended=time"


def run_cmd(dev, tmp_path, monkeypatch, argv, log_text):
    game = tmp_path / "game"
    game.mkdir(parents=True, exist_ok=True)
    seen = {}

    def fake_run(cmd, log_path, seconds, monitor=None):
        seen["monitor"] = monitor
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text(log_text, encoding="utf-8")
        if "--tag" in argv:
            (log_path.parent / f"cap_{argv[argv.index('--tag') + 1]}" / "frame-1.png").write_bytes(b"x")
        exits = "exit ok" in log_text
        if monitor is not None:
            monitor.feed(log_text, 30.0)
            if not exits:
                monitor.feed("", 200.0)
        return dev.RunEnd(not exits, 0, 31.0 if exits else 30.0)

    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    no_game(dev, monkeypatch)
    monkeypatch.setattr(dev, "_quiet", lambda args, what: contextlib.nullcontext())
    monkeypatch.setattr(dev, "_room", lambda what: contextlib.nullcontext())
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0: contextlib.nullcontext())
    monkeypatch.setattr(dev, "run_timed_victory", fake_run)
    monkeypatch.setattr(dev, "resolve_game_dir", lambda explicit: game)
    monkeypatch.setattr(dev, "build_launcher_command", lambda **kw: ["victory"])
    monkeypatch.setattr(dev, "resolve_save_dir", lambda *a, **kw: tmp_path)
    monkeypatch.setattr(dev, "isolated_save_data_dir", lambda save, what: contextlib.nullcontext(tmp_path))
    monkeypatch.setattr(dev.dev_driver, "resets_since_boot", lambda: 0)
    return dev.main(argv), seen


def test_capture_until_trainer_hands_the_script_to_the_monitor_and_says_how_it_ended(tmp_path, monkeypatch, capsys):
    log = "mapped at 0x0\n" + boot() + window() + trainer("trainer script: teleport=1,2,3 ok at_s=1.0 (landed)")
    dev = load_dev()
    rc, seen = run_cmd(dev, tmp_path, monkeypatch,
                       ["capture", "--tag", "u", "--trainer", "teleport=1,2,3", "--until", "trainer+5"], log)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert seen["monitor"].script == "teleport=1,2,3"
    assert "DEV capture PASS" in out and " ended=until:200s " in out
    assert "dev.py capture: until stop at 200s" in (tmp_path / "dev" / "capture_u.log").read_text(encoding="utf-8")


def test_capture_and_bench_without_until_keep_their_fixed_window(tmp_path, monkeypatch, capsys):
    log = "mapped at 0x0\n" + boot() + "".join(window() for _ in range(6))
    dev = load_dev()
    rc, seen = run_cmd(dev, tmp_path / "c", monkeypatch, ["capture", "--tag", "n"], log)
    assert rc == 0 and seen["monitor"] is None and "ended=" not in capsys.readouterr().out
    dev = load_dev()
    rc, seen = run_cmd(dev, tmp_path / "b", monkeypatch, ["bench"], log)
    assert rc == 0 and seen["monitor"] is None and "ended=" not in capsys.readouterr().out


def test_bench_until_steady_and_bad_specs(tmp_path, monkeypatch, capsys):
    log = "mapped at 0x0\n" + boot() + "".join(window() for _ in range(6))
    dev = load_dev()
    rc, seen = run_cmd(dev, tmp_path / "a", monkeypatch, ["bench", "--until", "world+10,steady+20"], log)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert " ended=until:200s" in out
    assert '"ended": "until"' in (tmp_path / "a" / "dev" / "bench.log").read_text(encoding="utf-8")
    dev = load_dev()
    rc, _ = run_cmd(dev, tmp_path / "b", monkeypatch, ["bench", "--until", "trainer+5"], log)
    assert rc == 1, "trainer without a script is refused before the run"
    dev = load_dev()
    rc, _ = run_cmd(dev, tmp_path / "c", monkeypatch, ["bench", "--longrun", "--until", "world"], log)
    assert rc == 1
    dev = load_dev()
    rc, _ = run_cmd(dev, tmp_path / "d", monkeypatch, ["capture", "--tag", "x", "--until", "boot"], log)
    assert rc == 1


TRAIN_PLAN = """
seconds = 300
until = "steady+30"

[sets.on]
VICTORY_FOO = 1

[sets.off]
VICTORY_FOO = 0
until = "world+20"

[sets.long]
VICTORY_FOO = 2
until = ""

[live.ab]
a = "off"
b = "on"
segment_s = 20
segments = 2
start_s = 40
"""


def test_a_plan_until_is_per_set_overridable_and_checked():
    plan = dev_train.parse_plan("p", {"until": "steady+30", "sets": {"on": {"VICTORY_FOO": 1},
                                                                       "off": {"VICTORY_FOO": 0, "until": "world+20"},
                                                                       "long": {"VICTORY_FOO": 2, "until": ""}}})
    assert plan.sets["off"] == {"VICTORY_FOO": "0"}
    assert dev_train.step_until(plan, "on") == "steady+30"
    assert dev_train.step_until(plan, "off") == "world+20"
    assert dev_train.step_until(plan, "long") == ""
    assert dev_train.step_until(plan, "on", "trainer+5") == "trainer+5"
    assert dev_train.step_until(plan, "on", "") == ""
    with pytest.raises(dev_train.PlanError, match="sets.off.until"):
        dev_train.parse_plan("p", {"order": ["off"], "sets": {"off": {"VICTORY_FOO": 0, "until": "settled+5"}}})
    assert dev_train.parse_plan("p", {"order": ["on"], "sets": {"on": {"VICTORY_FOO": 1}}}).until == ""


def test_either_ends_on_whichever_comes_first_and_keeps_its_summary():
    m = dev_until.Either(dev_early.Monitor(early=True, min_s=500), until("steady+10"))
    assert m.feed(boot() + window(), 30.0) is None and m.ended is None
    assert m.feed(window(), 40.0) == "until"
    assert m.ended["how"] == "until" and m.summary().startswith("until stop at 40s")
    m = dev_until.Either(dev_early.Monitor(early=False), until("world+600"))
    m.feed(window(), 20.0)
    m.feed("2026-11-29T13:00:00Z ERROR victory_gpu::host: device removed: hung (0x887A0006)\n", 30.0)
    assert m.feed("", 41.0) == "fatal" and m.ended["how"] == "fatal"


def test_train_arms_end_on_the_plan_until_and_the_cli_overrides_it(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    seen = []
    log = "mapped at 0x0\n" + boot() + "".join(window() for _ in range(8))

    def fake_bench(args, overrides, log_path, snap_dir, what):
        m = args.monitor
        seen.append(m)
        log_path.write_text(log, encoding="utf-8")
        for i, chunk in enumerate(["mapped at 0x0\n" + boot()] + [window()] * 8):
            if m.feed(chunk, 25.0 + 5 * i):
                break
        s = dev.parse_victory_log(log)
        s.update(world_samples=10, fps=30.0)
        return s, 0, 0, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    monkeypatch.setattr(dev.dev_warm, "apply_kinds", lambda root: {"VICTORY_FOO": "Live"})
    no_game(dev, monkeypatch)
    plan = plan_file(tmp_path, TRAIN_PLAN)
    assert dev.main(["train", "--plan", str(plan), "--run", "on"]) == 0
    out = capsys.readouterr().out
    assert isinstance(seen[-1], dev_until.Either) and " ended=until:55.0s " in out
    assert "dev.py train: until stop at 55s" in (tmp_path / "dev" / "train_batch7" / "01_on.log").read_text(encoding="utf-8")
    assert dev.main(["train", "--plan", str(plan), "--run", "off"]) == 0
    assert " ended=until:45.0s " in capsys.readouterr().out
    assert dev.main(["train", "--plan", str(plan), "--run", "long"]) == 0
    assert isinstance(seen[-1], dev_early.Monitor)
    assert dev.main(["train", "--plan", str(plan), "--run", "ab"]) == 0
    assert isinstance(seen[-1], dev_early.Monitor), "a live arm never ends on until"
    assert dev.main(["train", "--plan", str(plan), "--run", "long", "--until", "world+5"]) == 0
    assert isinstance(seen[-1], dev_until.Either) and " ended=until:30.0s " in capsys.readouterr().out


def test_an_exit_step_is_a_trainer_step_and_a_planned_end_not_a_death(tmp_path):
    m = until("trainer+30", "teleport=1,2,3@5;exit@20")
    m.feed(window(), 20.0)
    m.feed(trainer("trainer script: teleport=1,2,3 ok at_s=5.0 (landed)"), 26.0)
    assert m.feed(trainer("trainer script: exit ok at_s=20.0 (ending the title)"), 40.0) is None
    assert m.trainer_at == 40.0 and m.exit_at == 40.0
    assert dev_until.ended_field(m) == " ended=exit:40s"
    dev = load_dev()
    text = trainer("trainer script: exit ok at_s=20.0 (ending the title)") + "trainer script exit: suspending the title\n"
    assert dev.game_death(dev.RunEnd(False, 0, 41.0), text) is None
    assert dev.game_death(dev.RunEnd(False, 0, 41.0), "no exit step\n") == (41.0, "exit_0")
    dying = text + "2026-11-29T13:00:00Z ERROR victory_gpu::host: host GPU failure: device removed (0x887A0006)\n"
    assert dev.game_death(dev.RunEnd(False, 1, 41.0), dying) is not None, "a death after exit still counts"


def test_capture_whose_script_exits_passes_and_says_so(tmp_path, monkeypatch, capsys):
    log = "mapped at 0x0\n" + boot() + window() + trainer("trainer script: exit ok at_s=1.0 (ending the title)")
    dev = load_dev()
    rc, _ = run_cmd(dev, tmp_path, monkeypatch, ["capture", "--tag", "e", "--trainer", "exit@1", "--until", "trainer+60"], log)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert "DEV capture PASS" in out and " ended=exit" in out
