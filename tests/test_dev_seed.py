"""tools/dev_seed.py: a cold cargo target is copied from the warmest one (train, then next) before a build."""

import shutil
import sys
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_seed  # noqa: E402


def target(tree: Path, profile: str, files: dict[str, bytes]) -> Path:
    t = tree / "third_party" / "victory" / "target"
    for name, data in files.items():
        p = t / profile / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(data)
    (t / "CACHEDIR.TAG").write_bytes(b"Signature")
    return t


def fake_copy(calls):
    def copy(src, dest):
        calls.append((src, dest))
        shutil.copytree(src, dest, dirs_exist_ok=True, ignore=shutil.ignore_patterns("incremental"))
        return True
    return copy


def test_a_cold_target_is_copied_from_train_without_incremental(tmp_path):
    wt = tmp_path / "job"
    (wt / "third_party" / "victory").mkdir(parents=True)
    target(tmp_path / "train", "debug", {"deps/libx.rlib": b"x", "incremental/x/big": b"i", ".fingerprint/x/f": b"f"})
    target(tmp_path / "next", "debug", {"deps/liby.rlib": b"y"})
    calls, lines = [], []
    tick = iter([0.0, 75.0])
    done = dev_seed.seed(wt, ["debug"], lambda _p: 500.0, out=lines.append, copy=fake_copy(calls),
                         clock=lambda: next(tick))
    assert done == ["debug"] and calls[0][0] == tmp_path / "train" / "third_party" / "victory" / "target" / "debug"
    t = wt / "third_party" / "victory" / "target"
    assert (t / "debug" / "deps" / "libx.rlib").read_bytes() == b"x"
    assert (t / "debug" / ".fingerprint" / "x" / "f").exists() and not (t / "debug" / "incremental").exists()
    assert (t / "CACHEDIR.TAG").exists()
    assert "cold: copying it from" in lines[0] and lines[1] == "DEV seed: target/debug seeded in 75 s"
    assert dev_seed.seed(wt, ["debug"], lambda _p: 500.0, out=lines.append, copy=fake_copy(calls)) == []
    assert len(calls) == 1, "a warm target is left alone"


def test_next_is_used_when_train_lacks_the_profile_and_nothing_is_copied_without_room(tmp_path):
    wt = tmp_path / "job"
    target(tmp_path / "train", "debug", {"deps/a": b"a"})
    target(tmp_path / "next", "release", {"deps/b": b"b"})
    calls, lines = [], []
    assert dev_seed.seed(wt, ["release"], lambda _p: 50.0, out=lines.append, copy=fake_copy(calls)) == []
    assert calls == [] and "only 50 GB is free" in lines[-1]
    assert dev_seed.seed(wt, ["release"], lambda _p: 500.0, out=lines.append, copy=fake_copy(calls)) == ["release"]
    assert calls[0][0] == tmp_path / "next" / "third_party" / "victory" / "target" / "release"
    assert dev_seed.seed(wt, ["diag"], lambda _p: 500.0, out=lines.append, copy=fake_copy(calls)) == []
    assert "no warm target" in lines[-1]


def test_train_itself_is_not_seeded_from_itself(tmp_path):
    train = tmp_path / "train"
    (train / "third_party" / "victory").mkdir(parents=True)
    target(tmp_path / "next", "debug", {"deps/a": b"a"})
    assert dev_seed.source_for(train, "debug") == tmp_path / "next" / "third_party" / "victory" / "target"


def test_each_command_seeds_the_profiles_it_builds():
    a = type("A", (), {})()
    assert dev_seed.profiles_for("gate", a) == ["debug"] and dev_seed.profiles_for("test", a) == ["debug"]
    assert dev_seed.profiles_for("build", a) == ["release"]
    a.both = True
    assert dev_seed.profiles_for("build", a) == ["release", "diag"]
