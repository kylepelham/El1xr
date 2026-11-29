"""tools/dev_trainer.py, `dev.py trainer-state`, `--trainer`/`--trainer-from` and a plan's `trainer` key: the
`trainer state:` line the game logs (taken from the Rust tests, so the two stay in step) read back as JSON, and
turned into a script that goes back there. The game never starts."""

import json
import re
import sys
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_train
import dev_trainer
from test_dev_train import load_dev

RUST_TESTS = (
    Path(__file__).resolve().parents[1]
    / "third_party/victory/crates/victory-gpu/src/modmenu/script/tests.rs"
)


def rust_const(name):
    """A `pub const NAME: &str = "...";` of the Rust tests, its `\\` line joins undone."""
    text = RUST_TESTS.read_text(encoding="utf-8")
    m = re.search(rf'pub const {name}: &str =\s*"(.*?)";', text, re.S)
    assert m, name
    return re.sub(r"\\\r?\n\s*", "", m.group(1))


SAMPLE = rust_const("SAMPLE_STATE")


def test_the_state_line_reads_every_field():
    s = dev_trainer.parse_state("2026-11-28T20:00:00Z  INFO victory_gpu::modmenu::script: " + SAMPLE)
    assert s["at_s"] == 42.5 and s["launch_s"] == 75.0
    assert s["pos"] == [-1293.0, 399.8, 1.9]
    assert s["time"] == "22:30" and s["paused"] is True and s["weather"] == "CLEAR"
    assert s["health"] == [130, 130] and s["wanted"] == 0
    assert s["spawned"] is None and s["spawned_pos"] is None
    assert s["heading"] == 90.0 and s["weapon"] == "WEAPON_PISTOL"
    for field, need in [("armor", "find-stats-armour-getter"),
                        ("invincible", "find-invincible"), ("vehicle", "ped-vehicle-getter"),
                        ("weapons", "has-weapon-getter"), ("interior", "interior-getter"), ("camera", "camera-getter")]:
        assert s[field] is None and s["needs"][field] == need
    assert set(s) >= {"at_s", "pos", "heading", "time", "paused", "weather", "health", "armor", "wanted", "weapon",
                      "invincible", "vehicle", "vehicle_pos", "weapons", "interior", "camera"}
    with pytest.raises(ValueError):
        dev_trainer.parse_state("trainer script: state ok")


def test_a_spawned_car_and_known_heading_read_back():
    line = SAMPLE.replace("heading=90.0", "heading=90.5").replace(
        "spawned=none spawned_pos=none", "spawned=Pegassi_Zentorno spawned_pos=1.00,2.00,3.00")
    s = dev_trainer.parse_state(line)
    assert s["heading"] == 90.5 and "heading" not in s["needs"]
    assert s["spawned"] == "Pegassi_Zentorno" and s["spawned_pos"] == [1.0, 2.0, 3.0]
    assert dev_trainer.script_from_state(s).startswith("teleport=-1293.00,399.80,1.90,90.5@5;")


def log_text():
    early = SAMPLE.replace("at_s=42.5", "at_s=?(needs:world-entry)").replace("time=22:30", "time=06:00")
    late = SAMPLE.replace("at_s=42.5", "at_s=120.0").replace("weather=CLEAR", "weather=RAIN")
    return "\n".join([
        "INFO boot",
        "\x1b[32mINFO\x1b[0m victory_gpu::modmenu::script: " + early,
        "INFO trainer script: time=22:30 ok at_s=40.0 (reads 22:30, frozen=1)",
        "INFO victory_gpu::modmenu::script: " + SAMPLE,
        "INFO victory_gpu::modmenu::script: " + late,
    ])


def test_the_latest_or_nearest_state_is_taken_from_a_log(tmp_path):
    log = tmp_path / "bench.log"
    log.write_text(log_text(), encoding="utf-8")
    assert len(dev_trainer.states(log.read_text(encoding="utf-8"))) == 3
    assert dev_trainer.state_from_log(log)["weather"] == "RAIN"
    assert dev_trainer.state_from_log(log, 50)["at_s"] == 42.5
    assert dev_trainer.split_ref("E:/runs/bench.log@42.5") == (Path("E:/runs/bench.log"), 42.5)
    assert dev_trainer.split_ref("E:/runs/bench.log") == (Path("E:/runs/bench.log"), None)
    with pytest.raises(ValueError, match="no 'trainer state:' line"):
        dev_trainer.pick([])


def test_trainer_state_prints_json_and_the_way_back(tmp_path, capsys):
    dev = load_dev()
    log = tmp_path / "bench.log"
    log.write_text(log_text(), encoding="utf-8")
    assert dev.main(["trainer-state", f"{log}@40", "--script"]) == 0
    out = capsys.readouterr().out
    body, script = out.rsplit("}\n", 1)
    state = json.loads(body + "}")
    assert state["at_s"] == 42.5 and state["pos"] == [-1293.0, 399.8, 1.9]
    assert script.strip() == rust_const("SCRIPT_FROM_SAMPLE")
    assert dev.main(["trainer-state", str(log), "--all"]) == 0
    assert len(json.loads(capsys.readouterr().out)) == 3
    empty = tmp_path / "empty.log"
    empty.write_text("INFO boot\n", encoding="utf-8")
    assert dev.main(["trainer-state", str(empty)]) == 1
    assert "DEV trainer-state FAIL no 'trainer state:' line" in capsys.readouterr().out


def test_a_state_round_trips_through_its_script():
    """state line -> script -> (the Rust test runs it and reads the same pos, time, paused and weather back)."""
    s = dev_trainer.parse_state(SAMPLE)
    assert dev_trainer.script_from_state(s) == rust_const("SCRIPT_FROM_SAMPLE")
    running = dict(s, paused=False)
    assert dev_trainer.script_from_state(running, at=20) == (
        "teleport=-1293.00,399.80,1.90,90@20;time=22:30@20;freeze=0@20;weather=CLEAR@20;state@20")
    no_heading = dict(s, heading=None)
    assert dev_trainer.script_from_state(no_heading).startswith("teleport=-1293.00,399.80,1.90@5;")
    with pytest.raises(ValueError, match="no position"):
        dev_trainer.script_from_state(dev_trainer.parse_state(SAMPLE.replace("pos=-1293.00,399.80,1.90",
                                                                             "pos=?(needs:player)")))


def test_trainer_flags_become_one_override(tmp_path):
    dev = load_dev()
    log = tmp_path / "bench.log"
    log.write_text(log_text(), encoding="utf-8")
    args = dev.build_parser().parse_args(
        ["bench", "--trainer", "state@every=30;teleport=diner@60", "--trainer-from", f"{log}@40"])
    dev.apply_trainer(args)
    assert args.override == [
        "VICTORY_TRAINER_SCRIPT=" + rust_const("SCRIPT_FROM_SAMPLE") + ";state@every=30;teleport=diner@60"]
    cap = dev.build_parser().parse_args(["capture", "--trainer", "where@every=10"])
    dev.apply_trainer(cap)
    assert cap.override == ["VICTORY_TRAINER_SCRIPT=where@every=10"]
    both = dev.build_parser().parse_args(
        ["bench", "--trainer", "state", "--override", "VICTORY_TRAINER_SCRIPT=where"])
    with pytest.raises(SystemExit, match="give one"):
        dev.apply_trainer(both)
    missing = dev.build_parser().parse_args(["bench", "--trainer-from", str(tmp_path / "none.log")])
    with pytest.raises(SystemExit, match="--trainer-from"):
        dev.apply_trainer(missing)


def test_a_plan_set_carries_its_trainer_script():
    plan = dev_train.parse_plan("p", {
        "common": {"trainer": "state@every=30"},
        "sets": {"on": {"trainer": "teleport=prison@20;state@25"}, "off": {}},
    })
    assert plan.sets["on"]["VICTORY_TRAINER_SCRIPT"] == "teleport=prison@20;state@25"
    assert plan.sets["off"]["VICTORY_TRAINER_SCRIPT"] == "state@every=30"


def test_spots_go_back_by_number_or_line(tmp_path, monkeypatch):
    sample = re.search(r'pub const SAMPLE_SPOT: &str = "(.*?)";',
                       (RUST_TESTS.parents[1] / "spot_tests.rs").read_text(encoding="utf-8")).group(1)
    text = "spot: pos=1,1,1\nnoise\n" + sample + "\n"
    body = sample.split("spot: ", 1)[1]
    assert dev_trainer.pick_spot("2", text) == body
    assert dev_trainer.pick_spot("last", text) == body
    assert dev_trainer.pick_spot("-2", text) == "pos=1,1,1"
    assert dev_trainer.pick_spot(sample, None) == body
    assert dev_trainer.pick_spot("pos=4,5,6 heading=10", None) == "pos=4,5,6 heading=10"
    for bad in ("0", "3", "-3"):
        with pytest.raises(ValueError, match="holds 2 spots"):
            dev_trainer.pick_spot(bad, text)
    with pytest.raises(ValueError, match="no ';'"):
        dev_trainer.pick_spot("pos=1,2,3;teleport=diner", None)
    assert dev_trainer.spot_script("1", text) == "spot=pos=1,1,1@5;state@8"

    spots = tmp_path / "spots.txt"
    spots.write_text(text, encoding="utf-8")
    monkeypatch.setenv("VICTORY_TRAINER_SPOTS_FILE", str(spots))
    assert dev_trainer.spots_file() == spots
    dev = load_dev()
    args = dev.build_parser().parse_args(["bench", "--spot", "last", "--trainer", "state@every=30"])
    dev.apply_trainer(args)
    assert args.override == [f"VICTORY_TRAINER_SCRIPT=spot={body}@5;state@8;state@every=30"]
    missing = dev.build_parser().parse_args(["capture", "--spot", "9"])
    with pytest.raises(SystemExit, match="--spot 9"):
        dev.apply_trainer(missing)
    monkeypatch.setenv("VICTORY_TRAINER_SPOTS_FILE", str(tmp_path / "none.txt"))
    gone = dev.build_parser().parse_args(["bench", "--spot", "1"])
    with pytest.raises(SystemExit, match="--spot 1"):
        dev.apply_trainer(gone)
