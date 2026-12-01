"""Builds the El1xr player package from a release build: a folder, its zip and the zip's SHA-256.

    python tools/package_release.py                    # victory.exe of third_party/victory/target/release
    python tools/package_release.py --version 0.4.0 --out dist
    python tools/package_release.py --print-version    # the version the release workflow builds with

The package holds only what El1xr builds and writes: victory.exe, the El1xr launcher app (El1xr.exe) when
its crate is in the tree, tools/lancer_victory.ps1, play.cmd, the player README, LICENSE, THIRD_PARTY.md,
VERSION, the list of Rust crates linked in and their licence texts. Every file is checked against that list, and the package
against names, types and contents that must never ship: game files, console, GDK or NVIDIA SDK binaries,
Microsoft runtimes, keys and tokens. The release workflow (.github/workflows/release.yml) runs this script.
"""
import argparse
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
VICTORY_WORKSPACE = Path("third_party/victory")
LAUNCHER_CRATE = Path("apps/el1xr-launcher")
LAUNCHER_EXE_NAME = "El1xr.exe"
RELEASE_DIR = Path("tools/release")
# The launcher must run a victory.exe it is given: a package has no third_party/victory to build.
LAUNCHER_EXE_PARAM = re.compile(r"\[string\]\$VictoryExe\b")
PACKAGE_PREFIX = "El1xr"
PLATFORM = "win64"
MAX_PACKAGE_MB = 150
VERSION_CHARS = re.compile(r"^[0-9A-Za-z][0-9A-Za-z.+-]*$")

# (quickresume #533) The engine DLL victory.exe runs with VICTORY_QUICKRESUME_ENGINE=1: shipped when built beside it.
ENGINE_FILE = "victory_engine.dll"

# Destination in the package -> where it comes from (None: written by this script).
BASE_FILES = {
    "victory.exe": None,
    "tools/lancer_victory.ps1": Path("tools/lancer_victory.ps1"),
    "play.cmd": RELEASE_DIR / "play.cmd",
    "README.txt": None,
    "LICENSE": Path("LICENSE"),
    "THIRD_PARTY.md": Path("THIRD_PARTY.md"),
    "VERSION": None,
}
LAUNCHER_FILE = LAUNCHER_EXE_NAME
CRATES_FILE = "licenses/rust-crates.txt"
NOTICES_FILE = "licenses/THIRD_PARTY_NOTICES.txt"
# A crate's licence and notice files, as crates name them.
LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT)([-_.].*)?$", re.I)
# DLLs a shipped executable must not import: the Visual C++ runtime (release builds link it statically).
CRT_DLLS = re.compile(r"^(vcruntime\d+(_\d+)?|msvcp\d+(_\w+)?|concrt\d+|vccorlib\d+)\.dll$", re.I)

# Never in a package, whatever the allowlist says: the game and its DLLs, console and GDK libraries, NVIDIA's
# DLSS and Streamline binaries, the shader compiler, Microsoft's C++ runtime, debug symbols, keys and saves.
FORBIDDEN_NAMES = {
    "game_scarlett_master.exe", "xboxbvhbuilder.dll", "amd_fidelityfx_upscaler_xbox.dll", "xg_xs.dll",
    "sl.interposer.dll", "sl.common.dll", "sl.dlss_g.dll", "sl.reflex.dll", "sl.pcl.dll", "nvngx_dlss.dll",
    "nvngx_dlssg.dll", "_nvngx.dll", "dxil.dll", "dxcompiler.dll", "vcruntime140.dll", "vcruntime140_1.dll",
    "msvcp140.dll", "ucrtbase.dll", "d3d12core.dll", "victory.toml", "settings.toml", ".env",
}
FORBIDDEN_SUFFIXES = {
    ".rpf", ".xvd", ".xvc", ".msixvc", ".appx", ".msix", ".pkg", ".ecdata", ".pdb", ".sav", ".dmp", ".pem", ".key",
    ".pfx", ".p12", ".dds", ".ytd", ".ydr", ".yft", ".bik", ".awc",
}
SECRETS = re.compile(
    rb"gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{40,}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9-]{10,}"
    rb"|-----BEGIN [A-Z ]*PRIVATE KEY-----")
LAUNCHER_BLOCK = re.compile(r"\[launcher\]\r?\n(.*?)\[/launcher\]\r?\n", re.S)
NO_LAUNCHER_BLOCK = re.compile(r"\[no-launcher\]\r?\n(.*?)\[/no-launcher\]\r?\n", re.S)


class PackageError(Exception):
    pass


def git_describe(repo: Path) -> str:
    """`git describe` of the tree, release tags only (v1.2.3), else the short commit; '' without git."""
    try:
        done = subprocess.run(["git", "-C", str(repo), "describe", "--tags", "--match", "v[0-9]*", "--always",
                               "--dirty"], capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return ""
    return done.stdout.strip() if done.returncode == 0 else ""


def resolve_version(env, describe: str) -> str:
    """EL1XR_VERSION, else the pushed tag (v1.2.3 -> 1.2.3), else git describe (dev-<commit> off a tag)."""
    version = env.get("EL1XR_VERSION", "").strip()
    if not version and env.get("GITHUB_REF_TYPE") == "tag":
        version = env.get("GITHUB_REF_NAME", "").strip()
    if not version:
        version = describe.strip()
        if version and not re.match(r"^v\d", version):
            version = f"dev-{version}"
    version = re.sub(r"^v(?=\d)", "", version) or "dev"
    if not VERSION_CHARS.match(version):
        raise PackageError(f"version {version!r} has characters a file name cannot take")
    return version


def package_name(version: str) -> str:
    return f"{PACKAGE_PREFIX}-{version}-{PLATFORM}"


def target_dir(workspace: Path) -> Path:
    """Cargo's target folder for a workspace: CARGO_TARGET_DIR when set, as cargo does."""
    return Path(os.environ["CARGO_TARGET_DIR"]) if os.environ.get("CARGO_TARGET_DIR") else workspace / "target"


def launcher_exe(repo: Path, given: Path | None, without: bool) -> Path | None:
    """The El1xr launcher app to ship: --launcher-exe, else its crate's release build when the crate exists."""
    if without:
        return None
    if given is not None:
        if not given.is_file():
            raise PackageError(f"--launcher-exe {given} does not exist")
        return given
    crate = repo / LAUNCHER_CRATE
    if not (crate / "Cargo.toml").is_file():
        return None
    built = target_dir(crate) / "release" / LAUNCHER_EXE_NAME
    if not built.is_file():
        raise PackageError(f"{LAUNCHER_CRATE} exists but {built} is not built (build it, or pass --no-launcher)")
    return built


def tree_lines(manifests: list) -> set:
    """`name vversion | licence` of every crate linked into the shipped executables (cargo tree), paths dropped."""
    lines = set()
    for manifest, package in manifests:
        command = ["cargo", "tree", "--locked", "--edges", "normal", "--prefix", "none", "--format", "{p} | {l}",
                   "--target", "x86_64-pc-windows-msvc", "--manifest-path", str(manifest)]
        if package:
            command += ["-p", package]
        done = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
        if done.returncode != 0:
            raise PackageError(f"cargo tree failed for {manifest}: {done.stderr.strip()[-400:]}")
        for line in done.stdout.splitlines():
            line = re.sub(r" \(\*\)$", "", line.strip())
            # Path crates show where they were built: keep the name and version only.
            line = re.sub(r" \((?:[A-Za-z]:)?[\\/][^)]*\)", "", line)
            if line:
                lines.add(line)
    return lines


def crate_list(manifests: list) -> str:
    """The Rust crates linked into the shipped executables, one `name version licence` line each (cargo tree)."""
    lines = tree_lines(manifests)
    head = "Rust crates linked into the executables of this package: name, version | licence (from cargo tree).\n"
    return head + "".join(f"{line}\n" for line in sorted(lines, key=str.lower))


def notices(manifests: list) -> str:
    """Every licence and notice file of the crates.io crates linked in, by crate (cargo tree, cargo metadata).
    Identical texts are written once and referred to after that."""
    linked = set()
    for line in tree_lines(manifests):
        m = re.match(r"^(\S+) v(\S+)", line)
        if m:
            linked.add((m.group(1), m.group(2)))
    packages = {}
    for manifest, _ in manifests:
        done = subprocess.run(["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform",
                               "x86_64-pc-windows-msvc", "--manifest-path", str(manifest)],
                              capture_output=True, text=True, encoding="utf-8")
        if done.returncode != 0:
            raise PackageError(f"cargo metadata failed for {manifest}: {done.stderr.strip()[-400:]}")
        for pkg in json.loads(done.stdout)["packages"]:
            if pkg.get("source") and (pkg["name"], pkg["version"]) in linked:
                packages[(pkg["name"], pkg["version"])] = pkg
    return render_notices(packages.values(), REPO / RELEASE_DIR / "licenses")


def render_notices(packages, standard_dir: Path) -> str:
    """Crates without a licence file of their own point to the standard texts (standard_dir/<SPDX id>.txt),
    written once at the end; CC0 needs no notice."""
    out = ["Third-party notices for the Rust crates linked into El1xr.exe and victory.exe.",
           "Each crate's licence expression, then the licence and notice files it ships.", ""]
    seen = {}
    standard = set()
    for pkg in sorted(packages, key=lambda p: (p["name"].lower(), p["version"])):
        root = Path(pkg["manifest_path"]).parent
        names = sorted({f.name for f in root.iterdir() if f.is_file() and LICENSE_FILE.match(f.name)})
        if pkg.get("license_file") and (root / pkg["license_file"]).is_file():
            names = sorted(set(names) | {pkg["license_file"]})
        out.append("=" * 78)
        out.append(f"{pkg['name']} {pkg['version']}: {pkg.get('license') or 'see the files below'}")
        if pkg.get("repository"):
            out.append(pkg["repository"])
        if not names:
            ids = sorted(set(re.findall(r"[A-Za-z0-9.-]+", (pkg.get("license") or "").replace("/", " OR ")))
                         - {"OR", "AND", "WITH"})
            texts = [i for i in ids if (standard_dir / f"{i}.txt").is_file()]
            standard.update(texts)
            if pkg.get("authors"):
                out.append("Authors: " + ", ".join(pkg["authors"]))
            if texts:
                out.append("No licence file in the crate: the standard " + ", ".join(texts)
                           + " text at the end of this file applies, with these authors.")
            else:
                out.append("No licence file in the crate; its licence is the expression above.")
        for name in names:
            text = (root / name).read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            key = hashlib.sha256(text.encode("utf-8")).hexdigest()
            out.append("-" * 78)
            if key in seen:
                out.append(f"{name}: the same text as {seen[key]} above.")
            else:
                seen[key] = f"{pkg['name']} {pkg['version']} {name}"
                out.append(f"{name}:")
                out.append("")
                out.append(text)
        out.append("")
    for spdx in sorted(standard):
        out.append("=" * 78)
        out.append(f"Standard {spdx} text")
        out.append("-" * 78)
        out.append((standard_dir / f"{spdx}.txt").read_text(encoding="utf-8").replace("\r\n", "\n").strip())
        out.append("")
    return "\n".join(out) + "\n"


def pe_imports(data: bytes) -> list:
    """The DLL names a PE executable imports (its import directory)."""
    if data[:2] != b"MZ":
        raise PackageError("not a PE executable")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise PackageError("not a PE executable")
    sections_count, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    dirs = opt + (112 if magic == 0x20B else 96)
    import_rva = struct.unpack_from("<I", data, dirs + 8)[0]
    sections = []
    for i in range(sections_count):
        at = opt + opt_size + 40 * i
        vsize, va, rsize, raw = struct.unpack_from("<IIII", data, at + 8)
        sections.append((va, max(vsize, rsize), raw))

    def offset(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        raise PackageError(f"rva {rva:#x} outside every section")

    names = []
    if not import_rva:
        return names
    at = offset(import_rva)
    while True:
        name_rva = struct.unpack_from("<I", data, at + 12)[0]
        if name_rva == 0:
            break
        start = offset(name_rva)
        names.append(data[start:data.index(b"\0", start)].decode("ascii", "replace"))
        at += 20
    return names


def check_imports(paths: list) -> list:
    """Problems: an executable that imports the Visual C++ runtime DLLs."""
    problems = []
    for path in paths:
        crt = [name for name in pe_imports(Path(path).read_bytes()) if CRT_DLLS.match(name)]
        if crt:
            problems.append(f"{path} imports {', '.join(crt)}: build it with -C target-feature=+crt-static")
    return problems


def render_readme(template: str, version: str, with_launcher: bool) -> str:
    keep, drop = (LAUNCHER_BLOCK, NO_LAUNCHER_BLOCK) if with_launcher else (NO_LAUNCHER_BLOCK, LAUNCHER_BLOCK)
    text = drop.sub("", template)
    text = keep.sub(lambda m: m.group(1), text)
    return text.replace("{version}", version)


def plan(repo: Path, victory: Path, launcher: Path | None, version: str, crates: str | None,
         notices_text: str | None = None) -> dict:
    """Destination -> bytes of every file of the package."""
    if not victory.is_file():
        raise PackageError(f"{victory} is not built (python tools/dev.py build)")
    files = {}
    for dest, source in BASE_FILES.items():
        if source is not None:
            files[dest] = (repo / source).read_bytes()
    files["victory.exe"] = victory.read_bytes()
    if victory.with_name(ENGINE_FILE).is_file():
        files[ENGINE_FILE] = victory.with_name(ENGINE_FILE).read_bytes()
    template = (repo / RELEASE_DIR / "README.txt").read_bytes().decode("utf-8")
    files["README.txt"] = render_readme(template, version, launcher is not None).encode("utf-8")
    files["VERSION"] = f"{version}\r\n".encode("ascii")
    if launcher is not None:
        files[LAUNCHER_FILE] = launcher.read_bytes()
    if crates is not None:
        files[CRATES_FILE] = crates.replace("\n", "\r\n").encode("utf-8")
    if notices_text is not None:
        files[NOTICES_FILE] = notices_text.replace("\n", "\r\n").encode("utf-8")
    launcher_script = files["tools/lancer_victory.ps1"].decode("utf-8", "replace")
    if not LAUNCHER_EXE_PARAM.search(launcher_script):
        raise PackageError("tools/lancer_victory.ps1 has no -VictoryExe parameter: a package cannot run it "
                           "(merge the launcher change of #521 first)")
    return files


def check(files: dict) -> None:
    """Refuses any file outside the allowlist, any forbidden name or type, any key or token, an oversized package."""
    allowed = set(BASE_FILES) | {LAUNCHER_FILE, CRATES_FILE, NOTICES_FILE, ENGINE_FILE}
    problems = []
    for dest, data in sorted(files.items()):
        name = dest.rsplit("/", 1)[-1].lower()
        if dest not in allowed:
            problems.append(f"{dest}: not in the package's file list")
        if name in FORBIDDEN_NAMES or Path(name).suffix in FORBIDDEN_SUFFIXES:
            problems.append(f"{dest}: must never ship")
        if SECRETS.search(data):
            problems.append(f"{dest}: holds what looks like a key or token")
    total = sum(len(data) for data in files.values())
    if total > MAX_PACKAGE_MB * 1024 * 1024:
        problems.append(f"package is {total / 2**20:.1f} MB, over {MAX_PACKAGE_MB} MB")
    if problems:
        raise PackageError("; ".join(problems))


def write(files: dict, out: Path, name: str) -> tuple[Path, Path]:
    """The package folder, its zip (one top folder, files in a fixed order) and the zip's .sha256."""
    out.mkdir(parents=True, exist_ok=True)
    folder = out / name
    if folder.exists():
        shutil.rmtree(folder)
    for dest, data in files.items():
        path = folder / dest
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    archive = out / f"{name}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for dest in sorted(files):
            info = zipfile.ZipInfo(f"{name}/{dest}", date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            zf.writestr(info, files[dest])
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    sha = out / f"{name}.zip.sha256"
    sha.write_text(f"{digest} *{archive.name}\n", encoding="ascii", newline="\n")
    return archive, sha


def build(repo: Path, victory: Path, launcher: Path | None, version: str, out: Path,
          crates: str | None = None, notices_text: str | None = None) -> tuple[Path, Path]:
    files = plan(repo, victory, launcher, version, crates, notices_text)
    check(files)
    return write(files, out, package_name(version))


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", help="package version (default: EL1XR_VERSION, the pushed tag, git describe)")
    parser.add_argument("--print-version", action="store_true", help="print the version and stop")
    parser.add_argument("--victory-exe", type=Path, help="default: third_party/victory/target/release/victory.exe")
    parser.add_argument("--launcher-exe", type=Path, help=f"default: {LAUNCHER_CRATE}/target/release/El1xr.exe")
    parser.add_argument("--no-launcher", action="store_true", help="package without the El1xr launcher app")
    parser.add_argument("--crate-list", action="store_true", help=f"ship {CRATES_FILE} (runs cargo tree)")
    parser.add_argument("--notices", action="store_true", help=f"ship {NOTICES_FILE} (runs cargo metadata)")
    parser.add_argument("--check-imports", type=Path, nargs="+", metavar="EXE",
                        help="only check that these executables import no Visual C++ runtime DLL, then stop")
    parser.add_argument("--repo", type=Path, default=REPO, help=argparse.SUPPRESS)
    parser.add_argument("--out", type=Path, default=REPO / "dist")
    args = parser.parse_args(argv)
    try:
        if args.check_imports:
            problems = check_imports(args.check_imports)
            for problem in problems:
                print(f"package_release: {problem}", file=sys.stderr)
            if not problems:
                print("no Visual C++ runtime import: " + ", ".join(str(p) for p in args.check_imports))
            return 1 if problems else 0
        version = args.version or resolve_version(os.environ, git_describe(args.repo))
        version = resolve_version({"EL1XR_VERSION": version}, "")
        if args.print_version:
            print(version)
            return 0
        victory = args.victory_exe or target_dir(args.repo / VICTORY_WORKSPACE) / "release" / "victory.exe"
        launcher = launcher_exe(args.repo, args.launcher_exe, args.no_launcher)
        crates = notices_text = None
        manifests = [(args.repo / VICTORY_WORKSPACE / "Cargo.toml", "victory")]
        if launcher is not None and (args.repo / LAUNCHER_CRATE / "Cargo.toml").is_file():
            manifests.append((args.repo / LAUNCHER_CRATE / "Cargo.toml", None))
        if args.crate_list:
            crates = crate_list(manifests)
        if args.notices:
            notices_text = notices(manifests)
        archive, sha = build(args.repo, victory, launcher, version, args.out, crates, notices_text)
    except PackageError as exc:
        print(f"package_release: {exc}", file=sys.stderr)
        return 1
    with zipfile.ZipFile(archive) as zf:
        for info in zf.infolist():
            print(f"{info.file_size:>12,}  {info.filename}")
    print(f"{archive} ({archive.stat().st_size / 2**20:.1f} MB)")
    print(sha.read_text(encoding="ascii").strip())
    return 0


if __name__ == "__main__":
    sys.exit(main())
