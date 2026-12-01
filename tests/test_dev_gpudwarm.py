"""Tests for `dev.py gpud --prewarm` (tools/dev_gpudwarm.py)."""

import importlib.util
import sys
from pathlib import Path
from types import SimpleNamespace

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_gpudwarm  # noqa: E402

SUMMARY_COLD = (
    "warm cache   1700 from the cache, 24058 translated now\n"
    "warm         25758 translated, 0 refused; 0 compute pipelines, 0 refused; 52 s\n"
)


def load_dev():
    spec = importlib.util.spec_from_file_location("el1xr_dev_gpudwarm", TOOLS / "dev.py")
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_the_signature_follows_the_build_and_switches_but_not_serve_plumbing():
    base = {"VICTORY_DROP_DXIL": "1", "VICTORY_SERVE_DIR": "a", "VICTORY_PAD_SCRIPT": "x"}
    sig = dev_gpudwarm.signature("train-1", base)
    assert sig == dev_gpudwarm.signature("train-1", {**base, "VICTORY_SERVE_DIR": "b", "VICTORY_PAD_SCRIPT": "y",
                                                      "VICTORY_TRAINER_SCRIPT": "z"})
    assert sig != dev_gpudwarm.signature("train-2", base)
    assert sig != dev_gpudwarm.signature("train-1", {**base, "VICTORY_DROP_DXIL": "0"})
    assert sig != dev_gpudwarm.signature("train-1", {**base, "VICTORY_MEET_PRUNE": "1"})


class FakeDev:
    def __init__(self, tmp: Path, output: str, ok: bool = True):
        self.DEV_DIR = tmp
        self.REPO_ROOT = tmp
        self.output, self.ok, self.commands = output, ok, []

    def resolve_game_dir(self, explicit):
        return Path(explicit or "C:/Gta6Game")

    def apply_mute_default(self, overrides, unmute):
        return ({**overrides, "VICTORY_MUTE": "1"}, True) if not unmute else (dict(overrides), False)

    def prewarm_command(self, game_dir, overrides, mute, diag, pipelines, jobs, profile, skip_build, launcher):
        self.commands.append(SimpleNamespace(game_dir=game_dir, overrides=overrides, mute=mute, diag=diag,
                                             pipelines=pipelines, profile=profile, skip_build=skip_build,
                                             launcher=launcher))
        return ["prewarm"]

    def run_logged_steps(self, steps, log):
        return self.ok, {"prewarm": self.output}


def call(dev, warmed, overrides, bin_name="train-1", launch=3):
    lines = []
    ticks = iter([10.0, 62.0])
    got = dev_gpudwarm.before_launch(dev, warmed, launch, bin_name, Path("bin/tools/lancer_victory.ps1"), "release",
                                     overrides, None, False, lines.append, lambda: next(ticks))
    return got, lines


def test_it_warms_once_per_build_and_switch_set_with_the_launch_overrides(tmp_path):
    dev, warmed = FakeDev(tmp_path, SUMMARY_COLD), dev_gpudwarm.Warmed()
    overrides = {"VICTORY_DROP_DXIL": "1", "VICTORY_SERVE_DIR": "inbox"}
    got, lines = call(dev, warmed, overrides)
    assert got["ok"] and got["translated"] == 24058 and got["secs"] == 52.0
    c = dev.commands[0]
    assert c.launcher == Path("bin/tools/lancer_victory.ps1") and c.skip_build and not c.pipelines and not c.diag
    assert c.overrides == {"VICTORY_DROP_DXIL": "1", "VICTORY_MUTE": "1"}
    assert "24058 translated now" in lines[0]
    assert call(dev, warmed, {**overrides, "VICTORY_SERVE_DIR": "other"})[0] is None
    assert len(dev.commands) == 1
    assert call(dev, warmed, overrides, bin_name="train-2")[0]["ok"]
    assert len(dev.commands) == 2


def test_a_failed_or_device_making_warm_up_is_tried_again_next_launch(tmp_path):
    warmed = dev_gpudwarm.Warmed()
    got, lines = call(FakeDev(tmp_path, SUMMARY_COLD, ok=False), warmed, {"VICTORY_X": "1"})
    assert not got["ok"] and "FAILED" in lines[0]
    device = SUMMARY_COLD + "host wave lanes min=32 max=32\n"
    assert not call(FakeDev(tmp_path, device), warmed, {"VICTORY_X": "1"})[0]["ok"]
    assert call(FakeDev(tmp_path, SUMMARY_COLD), warmed, {"VICTORY_X": "1"})[0]["ok"]


def test_a_launch_with_a_cache_folder_of_its_own_is_never_warmed(tmp_path):
    dev, warmed = FakeDev(tmp_path, SUMMARY_COLD), dev_gpudwarm.Warmed()
    cold = {"VICTORY_CACHE_DIR": "C:/Users/Kyle/AppData/Local/victory-cold/r18_wf0"}
    assert call(dev, warmed, cold)[0] is None and not dev.commands


def test_the_prewarm_command_runs_the_given_launcher():
    dev = load_dev()
    cmd = dev.prewarm_command(Path("C:/Gta6Game"), {"VICTORY_X": "1"}, True, False, False, 0, profile="release",
                              skip_build=True, launcher=Path("E:/snap/tools/lancer_victory.ps1"))
    text = " ".join(cmd)
    assert "snap" in text and "lancer_victory.ps1" in text
    assert "-Precompile" in text and "-NoGame" in text and "-WarmNoPipelines" in text and "-SkipBuild" in text


def test_gpud_takes_the_prewarm_switch_off_by_default():
    dev = load_dev()
    parser = dev.build_parser()
    assert parser.parse_args(["gpud"]).prewarm is False
    assert parser.parse_args(["gpud", "--prewarm"]).prewarm is True
