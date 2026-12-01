"""Player package of tools/package_release.py and its release workflow (.github/workflows/release.yml)."""
import hashlib
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

import pytest

import test_lanceur_victory as lanceur

RACINE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(RACINE / "tools"))
import package_release as pr  # noqa: E402

WORKFLOW = RACINE / ".github" / "workflows" / "release.yml"
BASE = ["LICENSE", "README.txt", "THIRD_PARTY.md", "VERSION", "play.cmd", "tools/lancer_victory.ps1", "victory.exe"]
LAUNCHER_PARAM = "    [string]$VictoryExe,\r\n"


def _depot(tmp_path, launcher_script=None):
    """A copy of what the package takes from the repository, with a launcher that takes -VictoryExe."""
    depot = tmp_path / "depot"
    (depot / "tools").mkdir(parents=True)
    for name in ("LICENSE", "THIRD_PARTY.md"):
        shutil.copy(RACINE / name, depot / name)
    shutil.copytree(RACINE / "tools" / "release", depot / "tools" / "release")
    if launcher_script is None:
        launcher_script = (RACINE / "tools" / "lancer_victory.ps1").read_bytes().decode("utf-8")
        if not pr.LAUNCHER_EXE_PARAM.search(launcher_script):
            launcher_script = launcher_script.replace("    [string]$DataDir,\r\n", "    [string]$DataDir,\r\n" + LAUNCHER_PARAM)
    (depot / "tools" / "lancer_victory.ps1").write_bytes(launcher_script.encode("utf-8"))
    victory = tmp_path / "victory.exe"
    victory.write_bytes(b"MZ fake victory")
    return depot, victory


def _names(archive):
    with zipfile.ZipFile(archive) as zf:
        return [info.filename for info in zf.infolist()]


@pytest.mark.parametrize("env, describe, expected", [
    ({"EL1XR_VERSION": "0.5.0"}, "v0.4.0", "0.5.0"),
    ({"GITHUB_REF_TYPE": "tag", "GITHUB_REF_NAME": "v1.2.3"}, "", "1.2.3"),
    ({"GITHUB_REF_TYPE": "tag", "GITHUB_REF_NAME": "v1.2.3-rc1"}, "", "1.2.3-rc1"),
    ({"GITHUB_REF_TYPE": "branch", "GITHUB_REF_NAME": "main"}, "v0.4.0-3-gabc1234", "0.4.0-3-gabc1234"),
    ({}, "bbc1ca4f-dirty", "dev-bbc1ca4f-dirty"),
    ({}, "", "dev"),
])
def test_version_comes_from_the_variable_then_the_tag_then_git_describe(env, describe, expected):
    assert pr.resolve_version(env, describe) == expected
    assert pr.package_name(expected) == f"El1xr-{expected}-win64"


def test_a_version_a_file_name_cannot_take_is_refused():
    with pytest.raises(pr.PackageError):
        pr.resolve_version({"EL1XR_VERSION": "1.0/../x"}, "")


def test_git_describe_takes_only_release_tags():
    # The repository also has launcher-v* tags of the old AnyXboxX launcher: never a version of El1xr.
    describe = pr.git_describe(RACINE)
    assert describe and not describe.startswith("launcher-")


def test_package_holds_exactly_the_player_files(tmp_path):
    depot, victory = _depot(tmp_path)
    archive, sha = pr.build(depot, victory, None, "0.4.0", tmp_path / "dist")
    assert archive.name == "El1xr-0.4.0-win64.zip"
    assert _names(archive) == [f"El1xr-0.4.0-win64/{name}" for name in sorted(BASE)]
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    assert sha.read_text(encoding="ascii") == f"{digest} *El1xr-0.4.0-win64.zip\n"
    with zipfile.ZipFile(archive) as zf:
        read = {name.split("/", 1)[1]: zf.read(name) for name in zf.namelist()}
    assert read["victory.exe"] == b"MZ fake victory"
    assert read["VERSION"] == b"0.4.0\r\n"
    assert read["tools/lancer_victory.ps1"] == (depot / "tools" / "lancer_victory.ps1").read_bytes()
    readme = read["README.txt"].decode("utf-8")
    assert readme.startswith("El1xr 0.4.0\r\n") and "play.cmd" in readme
    assert "El1xr.exe" not in readme and "[launcher]" not in readme and "[no-launcher]" not in readme
    for name in ("README.txt", "play.cmd", "tools/lancer_victory.ps1"):
        assert b"\r\n" in read[name] and b"\n" not in read[name].replace(b"\r\n", b""), name
    # The unzipped folder is the same package.
    folder = tmp_path / "dist" / "El1xr-0.4.0-win64"
    assert sorted(p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file()) == sorted(BASE)


def test_package_ships_the_engine_dll_built_beside_victory_exe(tmp_path):
    """(quickresume #533) VICTORY_QUICKRESUME_ENGINE=1 runs victory_engine.dll beside victory.exe."""
    depot, victory = _depot(tmp_path)
    victory.with_name("victory_engine.dll").write_bytes(b"MZ fake engine")
    archive, _ = pr.build(depot, victory, None, "0.4.0", tmp_path / "dist")
    with zipfile.ZipFile(archive) as zf:
        assert zf.read("El1xr-0.4.0-win64/victory_engine.dll") == b"MZ fake engine"


def test_package_ships_the_launcher_app_and_the_crate_list_when_given(tmp_path):
    depot, victory = _depot(tmp_path)
    app = tmp_path / "El1xr.exe"
    app.write_bytes(b"MZ fake launcher")
    archive, _ = pr.build(depot, victory, app, "0.4.0", tmp_path / "dist", crates="anyhow v1.0.104 | MIT\n")
    names = [name.split("/", 1)[1] for name in _names(archive)]
    assert names == sorted(BASE + ["El1xr.exe", "licenses/rust-crates.txt"])
    with zipfile.ZipFile(archive) as zf:
        readme = zf.read("El1xr-0.4.0-win64/README.txt").decode("utf-8")
    assert "Double-click El1xr.exe" in readme and "[/launcher]" not in readme


def test_launcher_app_is_found_beside_its_crate_and_missing_builds_are_errors(tmp_path, monkeypatch):
    monkeypatch.delenv("CARGO_TARGET_DIR", raising=False)
    assert pr.launcher_exe(tmp_path, None, False) is None
    crate = tmp_path / "apps" / "el1xr-launcher"
    crate.mkdir(parents=True)
    (crate / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
    with pytest.raises(pr.PackageError, match="not built"):
        pr.launcher_exe(tmp_path, None, False)
    assert pr.launcher_exe(tmp_path, None, True) is None
    built = crate / "target" / "release" / "El1xr.exe"
    built.parent.mkdir(parents=True)
    built.write_bytes(b"MZ")
    assert pr.launcher_exe(tmp_path, None, False) == built


@pytest.mark.parametrize("name", [
    "game_scarlett_master.exe", "shaders.rpf", "XboxBvhBuilder.dll", "amd_fidelityfx_upscaler_xbox.dll", "xg_xs.dll",
    "sl.interposer.dll", "nvngx_dlssg.dll", "nvngx_dlss.dll", "dxil.dll", "vcruntime140.dll", "msvcp140.dll",
    "victory.pdb", "settings.toml", "licenses/key.pem",
])
def test_game_sdk_and_runtime_files_never_ship(name):
    with pytest.raises(pr.PackageError, match=re.escape(name)):
        pr.check({"victory.exe": b"MZ", name: b"x"})


@pytest.mark.parametrize("secret", [
    b"gh" + b"p_" + b"A" * 36, b"github" + b"_pat_" + b"B" * 50, b"AK" + b"IA" + b"C" * 16,
    b"-----BEGIN RSA " + b"PRIVATE KEY-----",
])
def test_keys_and_tokens_never_ship(secret):
    with pytest.raises(pr.PackageError, match="key or token"):
        pr.check({"README.txt": b"text " + secret + b" text"})


def test_an_oversized_package_is_refused(monkeypatch):
    monkeypatch.setattr(pr, "MAX_PACKAGE_MB", 1)
    with pytest.raises(pr.PackageError, match="over 1 MB"):
        pr.check({"victory.exe": b"\0" * (2 * 1024 * 1024)})


def test_a_launcher_that_cannot_run_a_given_victory_exe_is_refused(tmp_path):
    depot, victory = _depot(tmp_path, launcher_script="param([string]$GameDir)\r\n")
    with pytest.raises(pr.PackageError, match="-VictoryExe"):
        pr.build(depot, victory, None, "0.4.0", tmp_path / "dist")


def test_an_unbuilt_victory_exe_is_an_error(tmp_path):
    depot, _ = _depot(tmp_path)
    with pytest.raises(pr.PackageError, match="not built"):
        pr.build(depot, tmp_path / "missing.exe", None, "0.4.0", tmp_path / "dist")


def test_crate_list_drops_local_paths_and_repeats(monkeypatch):
    sortie = ("victory v0.1.0 (C:\\a\\El1xr\\third_party\\victory\\apps\\victory) | GPL-3.0-or-later\n"
              "anyhow v1.0.104 | MIT OR Apache-2.0\n"
              "anyhow v1.0.104 | MIT OR Apache-2.0 (*)\n"
              "clap_derive v4.6.9 (proc-macro) | MIT OR Apache-2.0\n")
    calls = []

    def run(command, **_):
        calls.append(command)
        return subprocess.CompletedProcess(command, 0, sortie, "")

    monkeypatch.setattr(pr.subprocess, "run", run)
    text = pr.crate_list([(Path("Cargo.toml"), "victory")])
    assert text.splitlines()[1:] == ["anyhow v1.0.104 | MIT OR Apache-2.0",
                                     "clap_derive v4.6.9 (proc-macro) | MIT OR Apache-2.0",
                                     "victory v0.1.0 | GPL-3.0-or-later"]
    assert calls[0][-2:] == ["-p", "victory"] and "--locked" in calls[0]


def test_player_files_keep_crlf_and_the_readme_names_no_game_file():
    play = (RACINE / "tools" / "release" / "play.cmd").read_bytes()
    readme = (RACINE / "tools" / "release" / "README.txt").read_bytes()
    for data in (play, readme):
        assert b"\n" not in data.replace(b"\r\n", b"")
    text = readme.decode("utf-8")
    assert "[launcher]" in text and "[no-launcher]" in text and "{version}" in text
    # Both executables link the C runtime statically: no redistributable to install.
    assert "vc_redist" not in text and "Redistributable" not in text and "does not contain the game" in text
    assert b"-VictoryExe" in play and b"-ExecutionPolicy Bypass" in play


def _workflow():
    yaml = pytest.importorskip("yaml")
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def test_release_workflow_triggers_on_v_tags_and_by_hand():
    flow = _workflow()
    on = flow.get("on", flow.get(True))
    assert on["push"] == {"tags": ["v*"]} and "workflow_dispatch" in on
    assert flow["permissions"] == {"contents": "read"}


def test_release_workflow_pins_every_action_to_a_commit():
    uses = re.findall(r"uses:\s*(\S+)", WORKFLOW.read_text(encoding="utf-8"))
    assert uses
    for action in uses:
        assert re.fullmatch(r"[\w.-]+/[\w.-]+@[0-9a-f]{40}", action), action


def test_release_workflow_builds_packages_and_publishes_only_tags():
    jobs = _workflow()["jobs"]
    package, publish = jobs["package"], jobs["publish"]
    assert package["runs-on"] == "windows-latest" and "permissions" not in package
    runs = "\n".join(step.get("run", "") for step in package["steps"])
    assert "cargo build --release --locked -p victory" in runs
    assert "python tools/package_release.py --print-version" in runs
    assert "python tools/package_release.py --crate-list --notices --out dist" in runs
    assert "--check-imports" in runs
    assert "-p victory-engine" in runs and "victory_engine.dll" in runs
    assert _workflow()["env"]["RUSTFLAGS"] == "-C target-feature=+crt-static"
    assert any("rust-cache" in step.get("uses", "") for step in package["steps"])
    launcher = [step for step in package["steps"] if "el1xr-launcher" in str(step.get("if", ""))]
    assert len(launcher) == 2
    assert publish["if"] == "github.ref_type == 'tag'" and publish["permissions"] == {"contents": "write"}
    publish_run = publish["steps"][-1]["run"]
    assert "gh release create" in publish_run and "--verify-tag" in publish_run
    # A re-run adds only missing files and never replaces a published one.
    assert "--clobber" not in publish_run
    # No expression of the event is expanded into a script: names reach it through env.
    for job in jobs.values():
        for step in job["steps"]:
            assert "${{" not in step.get("run", ""), step


@pytest.fixture(scope="module")
def faux_victory(tmp_path_factory):
    """The launcher tests' fake console tool, compiled once (same cache): logs its arguments, exits 0."""
    if sys.platform != "win32" or not shutil.which("powershell"):
        pytest.skip("play.cmd and the launcher are Windows scripts")
    empreinte = hashlib.sha256(lanceur.FAUX_OUTIL.encode("utf-8")).hexdigest()[:16]
    exe = Path(tempfile.gettempdir()) / "anyxboxx-faux-outil" / empreinte / "FakeTool.exe"
    if not exe.is_file():
        exe.parent.mkdir(parents=True, exist_ok=True)
        source = tmp_path_factory.mktemp("faux-outil") / "FakeTool.cs"
        source.write_text(lanceur.FAUX_OUTIL, encoding="utf-8")
        neuf = exe.with_name(f"FakeTool-{os.getpid()}.exe")
        subprocess.run(["powershell", "-NoProfile", "-Command",
                        f"Add-Type -Path '{source}' -OutputAssembly '{neuf}' -OutputType ConsoleApplication"],
                       check=True, capture_output=True, timeout=120)
        try:
            os.replace(neuf, exe)
        except OSError:
            if not exe.is_file():
                raise
    return exe


def test_play_cmd_warms_once_per_version_then_starts_the_game(tmp_path, faux_victory):
    launcher_script = (RACINE / "tools" / "lancer_victory.ps1").read_bytes().decode("utf-8")
    if not pr.LAUNCHER_EXE_PARAM.search(launcher_script):
        pytest.skip("tools/lancer_victory.ps1 has no -VictoryExe yet (#521)")
    depot, _ = _depot(tmp_path)
    archive, _ = pr.build(depot, faux_victory, None, "0.4.0", tmp_path / "dist")
    with zipfile.ZipFile(archive) as zf:
        zf.extractall(tmp_path / "joueur")
    package = tmp_path / "joueur" / "El1xr-0.4.0-win64"
    jeu = tmp_path / "jeu"
    jeu.mkdir()
    for nom in ("game_scarlett_master.exe", "common.rpf", *lanceur.FICHIERS_PRECOMPILATION):
        (jeu / nom).write_bytes(b"")
    journal = tmp_path / "appels.log"
    env = {**os.environ, "LOCALAPPDATA": str(tmp_path / "local"), "FAKE_TOOL_LOG": str(journal),
           "VICTORY_SETTINGS_FILE": "none"}
    for _ in range(2):
        fini = subprocess.run(["cmd", "/c", str(package / "play.cmd"), str(jeu) + "\\"], env=env,
                              capture_output=True, text=True, timeout=120, stdin=subprocess.DEVNULL)
        assert fini.returncode == 0, (fini.stdout, fini.stderr)
        assert "El1xr 0.4.0 by Bone/Nevaa" in fini.stdout
    appels = [ligne.split()[:2] for ligne in journal.read_text(encoding="utf-8").splitlines()]
    assert appels == [["victory", "warm"], ["victory", "warm"], ["victory", "run"], ["victory", "run"]]
    assert (tmp_path / "local" / "victory" / "el1xr-warmed-0.4.0.txt").is_file()


def _pe(imports):
    """A minimal PE32+ with one section holding an import directory naming `imports`."""
    data = bytearray(0x400)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x80)
    data[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HH", data, 0x84, 0x8664, 1)
    struct.pack_into("<H", data, 0x94, 240)
    opt = 0x98
    struct.pack_into("<H", data, opt, 0x20B)
    struct.pack_into("<I", data, opt + 112 + 8, 0x1000)
    section = opt + 240
    struct.pack_into("<IIII", data, section + 8, 0x200, 0x1000, 0x200, 0x200)
    names_at = 0x200 + 20 * (len(imports) + 1)
    for i, name in enumerate(imports):
        struct.pack_into("<I", data, 0x200 + 20 * i + 12, 0x1000 + names_at - 0x200)
        data[names_at:names_at + len(name) + 1] = name.encode() + b"\0"
        names_at += len(name) + 1
    return bytes(data)


def test_imports_are_read_and_the_vc_runtime_is_refused(tmp_path):
    static = tmp_path / "static.exe"
    static.write_bytes(_pe(["KERNEL32.dll", "d3d12.dll"]))
    dynamic = tmp_path / "dynamic.exe"
    dynamic.write_bytes(_pe(["KERNEL32.dll", "VCRUNTIME140.dll", "api-ms-win-crt-heap-l1-1-0.dll"]))
    assert pr.pe_imports(static.read_bytes()) == ["KERNEL32.dll", "d3d12.dll"]
    assert pr.check_imports([static]) == []
    problems = pr.check_imports([static, dynamic])
    assert len(problems) == 1 and "VCRUNTIME140.dll" in problems[0] and "crt-static" in problems[0]
    assert pr.main(["--check-imports", str(static)]) == 0
    assert pr.main(["--check-imports", str(dynamic)]) == 1


def test_notices_carry_each_crates_licence_files_once_and_standard_texts(tmp_path):
    def crate(name, files):
        root = tmp_path / name
        root.mkdir()
        for file, text in files.items():
            (root / file).write_text(text, encoding="utf-8")
        return root / "Cargo.toml"

    mit = "MIT License\nCopyright (c) A\n"
    pkgs = [
        {"name": "zeta", "version": "1.0.0", "license": "MIT", "manifest_path": str(crate("zeta", {"LICENSE-MIT": mit}))},
        {"name": "alpha", "version": "0.2.0", "license": "MIT OR Apache-2.0",
         "manifest_path": str(crate("alpha", {"LICENSE-MIT": mit, "NOTICE": "alpha notice", "README.md": "no"}))},
        {"name": "bare", "version": "0.1.0", "license": "MIT/Apache-2.0", "authors": ["Someone"],
         "manifest_path": str(crate("bare", {}))},
    ]
    text = pr.render_notices(pkgs, RACINE / "tools" / "release" / "licenses")
    assert text.index("alpha 0.2.0") < text.index("bare 0.1.0") < text.index("zeta 1.0.0")
    assert text.count("Copyright (c) A") == 1 and "the same text as alpha 0.2.0 LICENSE-MIT" in text
    assert "alpha notice" in text and "README" not in text
    assert "Authors: Someone" in text and "Standard Apache-2.0 text" in text and "Standard MIT text" in text


def test_package_ships_the_notices_when_given(tmp_path):
    depot, victory = _depot(tmp_path)
    archive, _ = pr.build(depot, victory, None, "0.4.0", tmp_path / "dist", notices_text="notices\n")
    assert [n.split("/", 1)[1] for n in _names(archive)] == sorted(BASE + ["licenses/THIRD_PARTY_NOTICES.txt"])
