"""VIctory copié dans third_party/victory (base Neptune (VIctory Edit.) 2026-11-25c, plus l'oracle XG) et réglages du lanceur."""
import configparser
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest

RACINE = Path(__file__).resolve().parents[1]
VICTORY = RACINE / "third_party" / "victory"
# Table du lanceur : play.ps1 de Neptune (VIctory Edit.) 2026-11-25c, chemin Series X (sans
# VICTORY_WAVE_OWN_LDS_GROUPS, que le code de Neptune ne lit pas), plus les réglages mesurés le 25 novembre
# (passe de tas sur les emplacements marqués, copie regroupée, fenêtres de 1536 Mo, file de listes de 512 Mo, etc.).
REGLAGES = {
    "VICTORY_CARD_WINDOWS_MB": "1536", "VICTORY_BAKE_TEXTURES_MS": "500", "VICTORY_EARLY_TEXTURES_MS": "16",
    "VICTORY_WIDE_MERGE": "1", "VICTORY_RELAY_WIDE_MERGE": "1", "VICTORY_RELAY_OWN_QUEUE": "1",
    "VICTORY_UNDER_WRITES_WORDS": "1", "VICTORY_UNDER_WRITES_RUNS": "100000", "VICTORY_UNDER_WRITES_MASKS": "1",
    "VICTORY_RELAY": "2", "VICTORY_WIDE_REFRESH": "1", "VICTORY_ASK_ONCE": "1", "VICTORY_TEXTURE_NO_WAIT": "1",
    "VICTORY_CARD_REHASH_RUNS": "1", "VICTORY_JOIN_COPIES": "1", "VICTORY_D3D12_BACKGROUND": "0",
    "VICTORY_LATE_WAIT_LISTS": "1024", "VICTORY_WINDOW_TAILS": "1", "VICTORY_TEXTURE_STAGE_MB": "512",
    "VICTORY_CARD_BUFFERS_MIN_KB": "64", "VICTORY_ASK_QUIET": "8", "VICTORY_WATCH_4K": "1",
    "VICTORY_COPY_CHANGED": "1",
    "VICTORY_QUIET_BACK": "1", "VICTORY_LIST_POOL_MOST": "2048", "VICTORY_LIST_POOL_MB": "512",
    "VICTORY_WIDE_THREADS": "16", "VICTORY_UNDER_WRITES_MASKS_LEAST": "1", "VICTORY_INDIRECT_RAW": "2",
    "VICTORY_TEXTURE_HASH_EVERY": "8", "VICTORY_LEVELS_ON_DEMAND": "1", "VICTORY_VIEWS_REMADE_QUIET": "0",
    "VICTORY_BVH_NO_HIT": "1", "VICTORY_HDR_STANDIN": "10", "VICTORY_WAVE_PAIRS": "0",
    "VICTORY_WAVE_LDS_LOOSE": "0",
    "VICTORY_WINDOW_KB": "1024",
    "VICTORY_CARD_BUFFERS_MB": "1536", "VICTORY_CARD_WINDOW_UPLOAD": "1", "VICTORY_DROP_DXIL": "1",
    "VICTORY_VRAM_IDLE_MS": "8000,2000,1000",
    "VICTORY_TEXTURE_ROOM_PERCENT": "93", "VICTORY_HEAP_PASS_DIRTY": "1", "VICTORY_COPY_COALESCE": "1024",
    "VICTORY_REAPER": "1", "VICTORY_GUARD_HOT": "0",
    "VICTORY_AMBIENT": "0.8", "VICTORY_AMBIENT_AIR": "1.5", "VICTORY_AMBIENT_MOST": "1.2",
    "VICTORY_NAN_SCRUB": "1", "VICTORY_SHOW_AFTER": "1", "VICTORY_THREAD_TICKET": "0", "VICTORY_HEAP_SCAN_EVERY": "16",
    "VICTORY_CLAMP_AFTER_WRITER": "1", "VICTORY_WAVE32_NVIDIA": "1", "VICTORY_REUSE_ROOT_CBV": "1",
    "VICTORY_TEXTURE_PREPARE_THREADS": "4", "VICTORY_WATCH_RESERVATION": "1",
    "VICTORY_PORT_CBV": "1", "VICTORY_DIRTY_4K": "1", "VICTORY_PORT_GUARD": "1",
    # Batch 1 (2026-11-27): kept switches, see AnyXboxX-coord/train/b1/batch1.md.
    "VICTORY_STAGING_UNLOCKED": "1", "VICTORY_PREPARE_TAKE_BY_TABLE": "1", "VICTORY_SHADOW_ALLOC_OUTSIDE": "1",
    "VICTORY_LOOSE_ALLOC_OUTSIDE": "1", "VICTORY_SHADOW_READ_LOCKS": "1", "VICTORY_TABLED_ALL": "1",
    "VICTORY_LIST_VIEWS": "1", "VICTORY_BAKE_PARALLEL": "8", "VICTORY_BAKE_STAGE_AHEAD": "1",
    "VICTORY_TRANSLATE_AHEAD": "4", "VICTORY_LIBRARY_NAME_LOCK": "1", "VICTORY_LIBRARY_PREFETCH": "1",
    "VICTORY_MAP_LEAN": "1", "VICTORY_STREAM_PRIORITY": "1", "VICTORY_REMAP_KEEP": "1", "VICTORY_BUFFER_AHEAD": "1",
    "VICTORY_PRELUDE_RECHECK": "1", "VICTORY_SAMPLER_ORDER": "1", "VICTORY_ALIAS_AFTER_UPLOAD": "1",
    "VICTORY_PREFILL_RETRY": "1",
    "VICTORY_CARD_SIDE": "1",
    "VICTORY_SECTION_MB": "2",
    "VICTORY_HELPER_PRIORITY": "1",
    "VICTORY_DSTORAGE_PRIORITY": "-1",
    "VICTORY_JOINED_APART": "1",
    "VICTORY_SCENE_INPUT": "1",
    "VICTORY_ALIAS_PINS": "1",
    "VICTORY_STAGING_BLOCKS": "1",
    "VICTORY_CARD_BUFFER_BLOCKS": "1",
    "VICTORY_SHARED_BUFFER_BLOCKS": "1",
    "VICTORY_UPLOAD_BLOCKS": "1",
    "VICTORY_GUARD_4K": "1",
    "VICTORY_BAKE_INPUTS": "1",
    "VICTORY_LOAD_FPS": "60",
    "VICTORY_LOAD_END": "world",
    "VICTORY_LOAD_UNPACED": "1",
    "VICTORY_RAW_CHECK": "2",
    "VICTORY_WIDE_WAKE_ONE": "1",
    "VICTORY_WAIT_SPIN": "50",
    "VICTORY_AMBIENT_ONCE": "1",
    "VICTORY_SKIP_WC_BACK": "1",
    "VICTORY_HOLD_LAST_FRAME": "1",
    "VICTORY_SEND_THREAD": "1",
    "VICTORY_CARD_RECORD_SEND": "1",
    "VICTORY_COPIED_SHARED": "1",
    "VICTORY_TEXTURE_HASH_BEHIND": "1",
    "VICTORY_RESULT_RING": "1",
    "VICTORY_FLUSH_BESIDE": "1",
    "VICTORY_RESET_ASIDE": "1",
    "VICTORY_CARD_BLOCK_REUSE": "1",
    "VICTORY_HEAP_WARM": "1",
    "VICTORY_TABLE_NULL_ONCE": "1",
    "VICTORY_TEXTURE_HEAPS": "1",
    "VICTORY_TEXTURE_BLOCK_THREAD": "1",
    "VICTORY_DSTORAGE_STAGING_MB": "256",
    "VICTORY_DSTORAGE_POLL_WAIT": "1",
    "VICTORY_BAKE_STAGE_ALL": "1",
    "VICTORY_WIDE_LOCK": "1",
    "VICTORY_BUDGET_ON_CARD": "1",
    "VICTORY_MESH_LINK": "1",
    "VICTORY_TABLE_FAST_ALLOC": "1",
    "VICTORY_TABLE_CBV_FAST": "1",
    "VICTORY_VIEW_REPOINT": "1",
    "VICTORY_STALE_PACKED": "1",
    "VICTORY_SWEEP_FAST": "1",
    "VICTORY_PLACED_FIRST_MIP_ARRAY": "1",
    "VICTORY_POOL_FENCE_REST": "1",
    "VICTORY_BAKE_WORLD_OWN": "1",
    "VICTORY_HEAP_VIEW_ADDRESS": "1",
    "VICTORY_MASK_ELSEWHERE": "1",
    "VICTORY_VOLUMETRICS_WIDE": "2",
    "VICTORY_HEAP_POOL_TRIM": "1",
    "VICTORY_DROP_DXIL_AHEAD": "1",
    "VICTORY_TRIM_IDLE_RINGS": "1",
    "VICTORY_CLEAN_LOCKFREE": "1",
    "VICTORY_DETILE_FIXED_RUNS": "1",
    "VICTORY_MOD_MENU": "1",
    "VICTORY_LAND_BEFORE_REMAP": "1",
    "VICTORY_BUDGET_END_NO_WAIT": "1",
    "VICTORY_SUBPAGES_SKIP": "1",
    "VICTORY_HEAP_KEEP_BATCH": "1",
    "VICTORY_HEAP_NET_SPREAD": "1",
    "VICTORY_AMBIENT_TILED": "1",
    "VICTORY_SCRUB_KEEP_INT": "1",
    "VICTORY_FIXED_TRIPS_CHAIN": "1",
    "VICTORY_HUD_LAYOUT_4K": "1",
    "VICTORY_AMBIENT_ONCE_SUB": "1",
    "VICTORY_AMBIENT_DAY": "0.25",
    "VICTORY_AMBIENT_FLOOR": "0.05",
    "VICTORY_AMBIENT_AIR_LOCAL": "1",
    "VICTORY_AMBIENT_COLOR_BOUND": "1",
    "VICTORY_AMBIENT_REFLECT": "2",
    "VICTORY_AMBIENT_SKY_BOUND": "1",
    "VICTORY_AMBIENT_CHROMA_SCRUB": "1",
    "VICTORY_AMBIENT_DEPTH_CHECK": "1",
    "VICTORY_RAYMISS_LEAVE_OUT": "1",
    "VICTORY_RAW_INDIRECT_BARRIER": "1",
    "VICTORY_WAVE_PAIRS_VT": "1",
    "VICTORY_OCEAN_BACK_TILED": "1",
    "VICTORY_DSP_CONVOLVE": "1",
    "VICTORY_REAL_OCCLUSION_QUERIES": "1",
    "VICTORY_CONST_TABLE_TRIM": "1",
    "VICTORY_CBV_SUBWORD": "1",
    "VICTORY_SWIZZLE_EXEC": "1",
    "VICTORY_QUAD_HELPERS": "1",
    "VICTORY_QUAD_GUARD": "1",
    "VICTORY_D16_INT": "1",
    "VICTORY_LDS_SUBWORD_CAS": "1",
    "VICTORY_SCC_SIGNED_ADD": "1",
    "VICTORY_WAVE_PROVENANCE": "1",
    "VICTORY_WATER_VBUFFER_MISS": "1",
    "VICTORY_SAMPLE_MASK_X": "1",
    "VICTORY_COPY_DEST_KEEP": "1",
    "VICTORY_FILTER_3D": "1",
    "VICTORY_AMBIENT_ALPHA": "1",
    "VICTORY_CLAMP_NO_GLOBAL_UAV": "1",
    "VICTORY_INDIRECT_WIDE": "1",
    "VICTORY_BCPACK_BC7_FIX": "1",
    "VICTORY_PRESENT_SMOOTH_READY": "2",
    "VICTORY_FAULT_TRUST": "1",
    "VICTORY_DS_MARK": "1",
    "VICTORY_REFRESH_GAPS": "1",
    "VICTORY_TABLE_VIEW_CACHE": "1",
    "VICTORY_TABLE_VIEW_CACHE_BUFFERS": "1",
    "VICTORY_TABLE_VIEW_MEMO": "1",
    "VICTORY_TABLE_VIEW_MEMO_KEEP": "1",
    "VICTORY_PRELUDE_SEND": "1",
    "VICTORY_REAP_IDLE": "1",
    "VICTORY_SYNC_SHADOW": "1",
    "VICTORY_TEXTURE_HASH_BACKOFF": "16",
    "VICTORY_STAGING_ZERO_SKIP": "1",
    "VICTORY_ASK_GAP_COST": "1",
    "VICTORY_READ_BACK_POOL": "1",
    "VICTORY_MERGE_SUBMISSIONS": "1",
    "VICTORY_ALIAS_DIRECT": "1",
    "VICTORY_CARD_SKIP_COMPARE": "1",
    "VICTORY_RESIDENT_LINE_SKIP": "1",
    "VICTORY_SIM_MAX_STEP_MS": "100",
    "VICTORY_TRAINER_TELEPORT": "1",
    "VICTORY_TRAINER_VMCALL": "1",
    "VICTORY_HELPERS_ANY_CORE": "1",
    "VICTORY_MEMO_TEXTURE_GEN": "1",
    "VICTORY_PHOTO_SAVE": "1",
    "VICTORY_MEMO_WIDE": "1",
    "VICTORY_SIM_FREE_STEP": "1",
    "VICTORY_SHADER_KEY_NORMAL": "1",
    "VICTORY_PIPELINE_COMPILE_NO_WAIT": "1",
    "VICTORY_PIPELINE_COMPILE_NO_WAIT_BACKLOG": "200",
    "VICTORY_VIEW_CACHE_FAST": "1",
    "VICTORY_WATCHDOG_S": "300",
    "VICTORY_RAMLINE_BESIDE": "1",
    "VICTORY_HEAP_PASS_CAP": "2048",
    "VICTORY_HEAP_PASS_CAP_INDEX": "1",
    "VICTORY_SWEEP_ASYNC": "1",
    "VICTORY_MENU": "1",
    "VICTORY_MENU_PLAYER": "1",
    "VICTORY_TRAINER_DIRECT": "1",
    "VICTORY_TRAINER_EXTRAS": "1",
    "VICTORY_TRAINER_NEVER_FLAG": "1",
    "VICTORY_TRAINER_PLACE": "1",
    "VICTORY_MENU_V2": "1",
    "VICTORY_RT_REFLECT_BOUND": "1",
    "VICTORY_PRIORITY_LIVE": "1",
    "VICTORY_SHADOW_FAST": "1",
    "VICTORY_KEEP_PER_LIST": "1",
    "VICTORY_HOT_SWITCHES": "1",
    "VICTORY_HOT_SHADERS": "1",
    "VICTORY_PC_CONTROLS": "1",
    "VICTORY_PC_MENU_GUARD": "1",
    "VICTORY_DROP_SPLIT": "1",
    "VICTORY_CLOSE_DROP": "1",
    "VICTORY_ASK_OUTSIDE": "1",
    "VICTORY_HEAP_MADE_STRIPES": "64",
    "VICTORY_HEAP_PASS_THREADS": "4",
    "VICTORY_REAL_OCCLUSION_STRICT": "1",
    "VICTORY_REFUSAL_RELIEF": "1",
    "VICTORY_UPLOAD_REFUSAL_SURVIVE": "1",
    "VICTORY_ASYNC_SUBMIT": "1",
}
# -Quality, par-dessus la table (lu dans le bloc `if ($Quality)` du lanceur).
QUALITE = {
    "VICTORY_CARD_WINDOWS_MB": "0", "VICTORY_CARD_BUFFERS_MB": "1024", "VICTORY_LIST_POOL_MOST": "256",
    "VICTORY_LIST_POOL_MB": "256", "VICTORY_TEXTURE_STAGE_MB": "192",
}
# Absentes du code de VIctory (base Neptune) : les poser ne change rien.
ABSENTES = (
    "VICTORY_RT_MISS", "VICTORY_WAVE32_READFIRSTLANE", "VICTORY_WAVE32_CROSSLANE", "VICTORY_SKIP_BVH_BUILDER",
    "VICTORY_CAPPED_DYNAMIC", "VICTORY_DSTORAGE_NOTIFY", "VICTORY_STAGING_POOL_MB",
    "VICTORY_WAVE_OWN_LDS_GROUPS",
)


def _lanceur():
    return (RACINE / "tools" / "lancer_victory.ps1").read_text(encoding="utf-8")


def _variables_posees(texte):
    """Noms VICTORY_* posés par le lanceur : table des réglages et affectations $env:."""
    table = texte[texte.index("$tuned = [ordered]@{"):texte.index("foreach ($name in $tuned.Keys)")]
    noms = set(re.findall(r"^\s*(VICTORY_[A-Z0-9_]+)\s*=", table, re.MULTILINE))
    return noms | set(re.findall(r"\$env:(VICTORY_[A-Z0-9_]+)\s*=", texte))


def test_gitmodules_no_longer_declares_victory():
    declares = configparser.ConfigParser()
    declares.read(RACINE / ".gitmodules", encoding="utf-8")
    assert all(declares[s]["path"] != "third_party/victory" for s in declares.sections())


def test_victory_source_is_tracked_in_the_repository():
    assert (VICTORY / "Cargo.toml").is_file() and (VICTORY / "LICENSE").is_file()
    sortie = subprocess.run(["git", "ls-files", "-s", "third_party/victory"], cwd=RACINE, capture_output=True,
                            text=True, check=False).stdout
    assert not any(ligne.startswith("160000 ") for ligne in sortie.splitlines())   # aucun gitlink


def test_victory_tree_has_no_dependency_outside_itself():
    # Tout est committé ici : aucune dépendance git ni chemin hors de l'arbre (règle 10 d'AGENTS.md).
    for manifeste in [VICTORY / "Cargo.lock", *VICTORY.rglob("Cargo.toml")]:
        if "target" in manifeste.relative_to(VICTORY).parts:
            continue
        texte = manifeste.read_text(encoding="utf-8")
        assert "git+" not in texte and not re.search(r"^\s*git\s*=|[{,]\s*git\s*=", texte, re.MULTILINE), manifeste
        for chemin in re.findall(r'path\s*=\s*"([^"]+)"', texte):
            assert (manifeste.parent / chemin).resolve().is_relative_to(VICTORY.resolve()), (manifeste, chemin)


def _table(texte):
    return texte[texte.index("$tuned = [ordered]@{"):texte.index("foreach ($name in $tuned.Keys)")]


def test_launcher_sets_the_measured_switch_set_and_can_turn_it_off():
    texte = _lanceur()
    table = dict(re.findall(r"^\s*(VICTORY_[A-Z0-9_]+)\s*=\s*'([^']*)'", _table(texte), re.MULTILINE))
    assert table == REGLAGES
    assert "$NoTunedSettings" in texte and "-not $NoTunedSettings" in texte


def test_launcher_takes_the_series_x_path_and_taps_a_only_when_asked():
    texte = _lanceur()
    poses = _variables_posees(texte)
    assert "VICTORY_FSR_DLL" not in poses and "series-s" not in texte   # pas de DLL FidelityFX PC : chemin Series X
    assert "VICTORY_AUTO_A" not in _table(texte)
    assert "[switch]$AutoA" in texte
    assert re.search(r"if \(\$AutoA\) \{\s*\$env:VICTORY_AUTO_A = '150'", texte)


def test_launcher_keeps_discord_off():
    texte = _lanceur()
    assert "$env:VICTORY_DISCORD = '0'" in texte
    assert texte.index("$env:VICTORY_DISCORD = '0'") < texte.index("if (-not $NoTunedSettings)")
    discord = (VICTORY / "apps" / "victory" / "src" / "discord.rs").read_text(encoding="utf-8")
    assert 'v == "1"' in discord and 'v == "0"' not in discord        # la présence ne s'allume que sur demande


def test_launcher_copies_the_ocean_height_maps_back_even_without_tuned_settings():
    texte = _lanceur()
    assert "$env:VICTORY_OCEAN_READBACK = '1'" in texte
    assert texte.index("$env:VICTORY_OCEAN_READBACK = '1'") < texte.index("if (-not $NoTunedSettings)")
    assert "VICTORY_TEXTURE_BACK_MODES" not in _variables_posees(texte)   # linear layouts only
    texback = (VICTORY / "crates" / "victory-gpu" / "src" / "texback.rs").read_text(encoding="utf-8")
    assert '"VICTORY_OCEAN_READBACK"' in texback and 'v == "1"' in texback   # off unless the launcher asks


def test_launcher_leaves_out_variables_victory_does_not_read():
    poses = _variables_posees(_lanceur())
    assert not poses & set(ABSENTES)


def test_launcher_turns_dred_on_only_when_asked():
    texte = _lanceur()
    assert "[switch]$Dred" in texte
    assert "VICTORY_D3D12_DRED" not in _table(texte)
    assert re.search(r"if \(\$Dred\) \{\s*\$env:VICTORY_D3D12_DRED = '1'", texte)
    assert "$useDiag = $Diag -or $Dred" in texte                           # DRED n'existe que dans la build diagnostics


def test_every_variable_the_launcher_sets_is_read_by_victory():
    code = "\n".join(f.read_text(encoding="utf-8", errors="replace") for f in VICTORY.rglob("*.rs")
                     if "target" not in f.relative_to(VICTORY).parts)
    for nom in sorted(_variables_posees(_lanceur()) - {"VICTORY_GAME_DIR", "VICTORY_SKIP_PIPELINES"}):
        assert f'"{nom}"' in code, nom


def test_launcher_keeps_its_parameters_and_builds_release_or_diag():
    texte = _lanceur()
    assert "$GameDir" in texte and "$SkipPipelines" in texte and "[switch]$Diag" in texte
    assert "@('--release', '-p', 'victory', '-p', 'victory-engine')" in texte
    assert "@('--profile', 'diag', '-p', 'victory', '--features', 'diagnostics')" in texte


def test_launcher_uses_microsofts_xg_library_only_when_given():
    texte = _lanceur()
    assert "[string]$XgDll" in texte
    assert "[ValidateSet('real', 'compare')][string]$XgMode = 'real'" in texte
    assert "VICTORY_XG" not in _table(texte)
    bloc = texte[texte.index("if ($PSBoundParameters.ContainsKey('XgDll') -and $XgDll) {"):texte.index("& $exe run")]
    assert "Test-Path -LiteralPath $XgDll -PathType Leaf" in bloc and "throw" in bloc
    assert "$env:VICTORY_XG_DLL =" in bloc and "$env:VICTORY_XG_MODE = $XgMode" in bloc


# Faux outil console (.NET Framework, compilé par Windows PowerShell) : copié en cargo.exe et en victory.exe, il note
# « nom arguments » dans FAKE_TOOL_LOG, affiche deux réglages lus par victory et rend le code de
# FAKE_TOOL_EXIT_<NOM> (0 par défaut).
FAUX_OUTIL = r"""
using System; using System.IO;
public static class FakeTool {
    public static int Main(string[] args) {
        string name = Path.GetFileNameWithoutExtension(System.Reflection.Assembly.GetEntryAssembly().Location);
        File.AppendAllText(Environment.GetEnvironmentVariable("FAKE_TOOL_LOG"),
                           name + " " + string.Join(" ", args) + Environment.NewLine);
        if (name == "victory") {
            Console.WriteLine("card rehash runs: " + (Environment.GetEnvironmentVariable("VICTORY_CARD_REHASH_RUNS") ?? "unset"));
            Console.WriteLine("discord: " + (Environment.GetEnvironmentVariable("VICTORY_DISCORD") ?? "unset"));
            string echo = Environment.GetEnvironmentVariable("FAKE_TOOL_ECHO");
            if (!string.IsNullOrEmpty(echo)) {
                foreach (string nom in echo.Split(',')) {
                    Console.WriteLine(nom + "=" + (Environment.GetEnvironmentVariable(nom) ?? "unset"));
                }
            }
        }
        string err = Environment.GetEnvironmentVariable("FAKE_TOOL_STDERR_" + name.ToUpperInvariant());
        if (!string.IsNullOrEmpty(err)) {
            Console.Error.WriteLine(err);
        }
        string code = Environment.GetEnvironmentVariable("FAKE_TOOL_EXIT_" + name.ToUpperInvariant());
        return string.IsNullOrEmpty(code) ? 0 : int.Parse(code);
    }
}
"""
CODE_ECHEC_CARGO = 101
CODE_SORTIE_VICTORY = 7
FICHIERS_PRECOMPILATION = ("shaders.rpf", "XboxBvhBuilder.dll", "amd_fidelityfx_upscaler_xbox.dll")


@pytest.fixture(scope="module")
def faux_outil(tmp_path_factory):
    if sys.platform != "win32" or not shutil.which("powershell"):
        pytest.skip("le lanceur est un script Windows PowerShell")
    # Compilé une fois par version du source pour toute la machine : Add-Type lance csc.exe (1 à 2 s de processeur,
    # plus de 45 s quand les cœurs sont pris et que les tests tournent en priorité basse). Les sessions, les worktrees
    # et les workers de pytest-xdist reprennent le même .exe, posé d'un coup (os.replace) une fois compilé.
    empreinte = hashlib.sha256(FAUX_OUTIL.encode("utf-8")).hexdigest()[:16]
    exe = Path(tempfile.gettempdir()) / "anyxboxx-faux-outil" / empreinte / "FakeTool.exe"
    if exe.is_file():
        return exe
    exe.parent.mkdir(parents=True, exist_ok=True)
    source = tmp_path_factory.mktemp("faux-outil") / "FakeTool.cs"
    source.write_text(FAUX_OUTIL, encoding="utf-8")
    neuf = exe.with_name(f"FakeTool-{os.getpid()}.exe")
    subprocess.run(["powershell", "-NoProfile", "-Command",
                    f"Add-Type -Path '{source}' -OutputAssembly '{neuf}' -OutputType ConsoleApplication"],
                   check=True, capture_output=True, timeout=120)
    try:
        os.replace(neuf, exe)
    except OSError:                     # un autre processus l'a posé entre-temps et le lance peut-être
        if not exe.is_file():
            raise
        neuf.unlink(missing_ok=True)
    return exe


def _poser_outil(faux_outil, cible):
    """Le faux outil sous le nom `cible` : un lien physique, pas une copie. Chaque copie est un .exe neuf que
    l'antivirus analyse à son premier lancement (70 ms au calme contre 40, bien plus quand des builds l'occupent)."""
    try:
        os.link(faux_outil, cible)
    except OSError:
        shutil.copy(faux_outil, cible)


# Le garde d'avant le jeu voit un PC libre : aucun victory.exe resté ouvert, de la mémoire libre.
GARDE_LIBRE = {"EL1XR_TEST_RUNNING": "none", "EL1XR_TEST_FREE_COMMIT_MB": "204800"}


def _lancer(tmp_path, faux_outil, code_cargo=0, options=(), code_victory=CODE_SORTIE_VICTORY, echo=(), commande=None,
            reglages=None, memoire=None):
    """Lance une copie du vrai lanceur : faux dépôt, faux jeu, faux cargo sur le PATH, victory.exe déjà compilé.

    echo : noms de variables que victory.exe affiche (valeur ou « unset »). commande : suite PowerShell passée
    après -GameDir (pour une table -Override), lancée par -Command au lieu de -File.
    """
    script = tmp_path / "depot" / "tools" / "lancer_victory.ps1"
    script.parent.mkdir(parents=True)
    shutil.copy(RACINE / "tools" / "lancer_victory.ps1", script)
    manifeste = tmp_path / "depot" / "third_party" / "victory" / "Cargo.toml"
    manifeste.parent.mkdir(parents=True)
    manifeste.write_text("", encoding="utf-8")
    jeu = tmp_path / "jeu"
    (jeu / "outils").mkdir(parents=True)
    for nom in ("game_scarlett_master.exe", "common.rpf", *FICHIERS_PRECOMPILATION):
        (jeu / nom).write_bytes(b"")
    (jeu / "outils" / "autre.rpf").write_bytes(b"")              # un sous-dossier : jamais parcouru par -Warm
    cible, outils = tmp_path / "cible", tmp_path / "outils"
    for profil in ("diag", "release", "release-lto"):
        (cible / profil).mkdir(parents=True)
        _poser_outil(faux_outil, cible / profil / "victory.exe")   # compilation déjà présente (peut-être périmée)
    outils.mkdir()
    _poser_outil(faux_outil, outils / "cargo.exe")
    journal = tmp_path / "appels.log"
    env = {**os.environ, "PATH": f"{outils}{os.pathsep}{os.environ['PATH']}", "CARGO_TARGET_DIR": str(cible),
           "FAKE_TOOL_LOG": str(journal), "FAKE_TOOL_EXIT_CARGO": str(code_cargo),
           "FAKE_TOOL_EXIT_VICTORY": str(code_victory)}
    for nom in ("VICTORY_CARD_REHASH_RUNS", "VICTORY_DISCORD", "VICTORY_LOW_MEMORY", *echo):
        env.pop(nom, None)
    # La mémoire du PC vue par le lanceur : un grand PC (profil mémoire basse éteint), sauf si le test en donne une.
    # Le garde d'avant le jeu : aucun victory.exe resté ouvert et de la mémoire libre, sauf si le test en dit autre chose.
    env.update(GARDE_LIBRE)
    env.update(memoire if memoire is not None else {"EL1XR_TEST_RAM_MB": "131072", "EL1XR_TEST_COMMIT_MB": "262144"})
    # Jamais le fichier de réglages de l'utilisateur : un fichier absent, ou celui du test.
    env["VICTORY_SETTINGS_FILE"] = str(reglages if reglages is not None else tmp_path / "aucun-reglage.toml")
    if echo:
        env["FAKE_TOOL_ECHO"] = ",".join(echo)
    if commande is None:
        appel = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script),
                 "-GameDir", str(jeu), *options]
    else:
        cmd = f"& '{script}' -GameDir '{jeu}' {commande}; exit $LASTEXITCODE"
        appel = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", cmd]
    fini = subprocess.run(appel, env=env, capture_output=True, text=True, timeout=120)
    appels = journal.read_text(encoding="utf-8").splitlines() if journal.is_file() else []
    return fini, appels, manifeste, jeu


def test_launcher_rebuilds_release_and_runs_with_discord_off(tmp_path, faux_outil):
    # Après une mise à jour de third_party/victory, l'ancien victory.exe ignorait les nouveaux réglages : cargo décide.
    fini, appels, manifeste, jeu = _lancer(tmp_path, faux_outil)
    assert [a.split()[0] for a in appels] == ["cargo", "victory"], (appels, fini.stderr)
    assert appels[0] == f"cargo build --release -p victory -p victory-engine --manifest-path {manifeste}"
    assert appels[1] == f"victory run {jeu / 'game_scarlett_master.exe'} --execute"
    assert fini.returncode == CODE_SORTIE_VICTORY
    sortie = fini.stdout.splitlines()
    assert "card rehash runs: 1" in sortie and "discord: 0" in sortie

    fini, _, _, _ = _lancer(tmp_path / "rehash", faux_outil, options=("-BatchCardRehash", "-NoTunedSettings"))
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert "card rehash runs: 1" in fini.stdout.splitlines() and "discord: 0" in fini.stdout.splitlines()

    fini, _, _, _ = _lancer(tmp_path / "nu", faux_outil, options=("-NoTunedSettings",))
    assert "card rehash runs: unset" in fini.stdout.splitlines()


ECHO_DEFAUT = ("VICTORY_CARD_WINDOWS_MB", "VICTORY_CARD_BUFFERS_MB", "VICTORY_LIST_POOL_MOST", "VICTORY_LIST_POOL_MB",
               "VICTORY_TEXTURE_STAGE_MB", "VICTORY_TEXTURE_ROOM_PERCENT", "VICTORY_VRAM_IDLE_MS",
               "VICTORY_HEAP_PASS_DIRTY", "VICTORY_COPY_COALESCE", "VICTORY_ASK_QUIET", "VICTORY_RELAY_WIDE_MERGE",
               "VICTORY_TEXTURE_NO_WAIT", "VICTORY_VIEWS_REMADE_QUIET", "VICTORY_BVH_NO_HIT", "VICTORY_WAVE_WIDE",
               "VICTORY_PORT_CONSTANTS", "VICTORY_PORT_CBV", "VICTORY_REAPER", "VICTORY_GUARD_HOT",
               "VICTORY_CACHE_CORES", "VICTORY_AMBIENT", "VICTORY_AMBIENT_AIR", "VICTORY_AMBIENT_MOST",
               "VICTORY_NAN_SCRUB", "VICTORY_SHOW_AFTER", "VICTORY_THREAD_TICKET")


def _valeurs(sortie):
    """Lignes « NOM=valeur » affichées par le faux victory.exe."""
    return dict(ligne.split("=", 1) for ligne in sortie.splitlines() if "=" in ligne and ligne.startswith("VICTORY_"))


def test_launcher_defaults_are_the_measured_fast_set(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, echo=ECHO_DEFAUT)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert valeurs == {
        "VICTORY_CARD_WINDOWS_MB": "1536", "VICTORY_CARD_BUFFERS_MB": "1536", "VICTORY_LIST_POOL_MOST": "2048",
        "VICTORY_LIST_POOL_MB": "512", "VICTORY_TEXTURE_STAGE_MB": "512", "VICTORY_TEXTURE_ROOM_PERCENT": "93",
        "VICTORY_VRAM_IDLE_MS": "8000,2000,1000", "VICTORY_HEAP_PASS_DIRTY": "1", "VICTORY_COPY_COALESCE": "1024",
        "VICTORY_ASK_QUIET": "8",
        "VICTORY_RELAY_WIDE_MERGE": "1", "VICTORY_TEXTURE_NO_WAIT": "1", "VICTORY_VIEWS_REMADE_QUIET": "0",
        "VICTORY_BVH_NO_HIT": "1", "VICTORY_WAVE_WIDE": "unset",
        "VICTORY_PORT_CONSTANTS": "unset", "VICTORY_PORT_CBV": "1", "VICTORY_REAPER": "1", "VICTORY_GUARD_HOT": "0",
        "VICTORY_CACHE_CORES": "unset",
        "VICTORY_AMBIENT": "0.8", "VICTORY_AMBIENT_AIR": "1.5", "VICTORY_AMBIENT_MOST": "1.2",
        "VICTORY_NAN_SCRUB": "1", "VICTORY_SHOW_AFTER": "1", "VICTORY_THREAD_TICKET": "0",
    }


def test_quality_switch_puts_the_picture_first_set_on_top(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, options=("-Quality",), echo=ECHO_DEFAUT)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert {n: valeurs[n] for n in QUALITE} == QUALITE
    assert valeurs["VICTORY_TEXTURE_ROOM_PERCENT"] == "93" and valeurs["VICTORY_HEAP_PASS_DIRTY"] == "1"
    assert valeurs["VICTORY_COPY_COALESCE"] == "1024" and valeurs["VICTORY_VRAM_IDLE_MS"] == "8000,2000,1000"


def test_quality_switch_applies_without_the_tuned_set(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, options=("-Quality", "-NoTunedSettings"), echo=ECHO_DEFAUT)
    valeurs = _valeurs(fini.stdout)
    assert {n: valeurs[n] for n in QUALITE} == QUALITE
    assert valeurs["VICTORY_HEAP_PASS_DIRTY"] == "unset" and valeurs["VICTORY_COPY_COALESCE"] == "unset"


def test_override_wins_over_quality_and_the_tuned_set(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(
        tmp_path, faux_outil, echo=("VICTORY_CARD_BUFFERS_MB", "VICTORY_RELAY", "VICTORY_CARD_WINDOWS_MB"),
        commande="-Quality -Override @{ VICTORY_CARD_BUFFERS_MB = '2048'; VICTORY_RELAY = '0' }",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_CARD_BUFFERS_MB"] == "2048" and valeurs["VICTORY_RELAY"] == "0"
    assert valeurs["VICTORY_CARD_WINDOWS_MB"] == "0"           # le -Quality reste pour le reste


def test_override_rejects_names_that_are_not_victory_variables(tmp_path, faux_outil):
    fini, appels, _, _ = _lancer(tmp_path, faux_outil, commande="-Override @{ PATH = 'x' }")
    assert fini.returncode != 0 and "-Override takes VICTORY_* names only" in fini.stderr
    assert not any(a.startswith("victory") for a in appels), appels   # rien n'est lancé


def test_launcher_builds_and_runs_the_release_lto_profile_when_asked(tmp_path, faux_outil):
    fini, appels, manifeste, jeu = _lancer(tmp_path, faux_outil, options=("-CargoProfile", "release-lto"))
    assert appels[0] == f"cargo build --profile release-lto -p victory --manifest-path {manifeste}", (appels, fini.stderr)
    assert appels[1] == f"victory run {jeu / 'game_scarlett_master.exe'} --execute"
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    fini, appels, manifeste, _ = _lancer(tmp_path / "diag", faux_outil, options=("-CargoProfile", "release-lto", "-Diag"))
    assert appels[0] == f"cargo build --profile diag -p victory --features diagnostics --manifest-path {manifeste}"
    fini, appels, _, _ = _lancer(tmp_path / "faux", faux_outil, options=("-CargoProfile", "lto"))
    assert fini.returncode != 0 and appels == [], "ValidateSet refuses a profile it does not know"


def test_launcher_builds_the_diag_profile_for_dred(tmp_path, faux_outil):
    fini, appels, manifeste, _ = _lancer(tmp_path, faux_outil, options=("-Dred",))
    assert appels[0] == f"cargo build --profile diag -p victory --features diagnostics --manifest-path {manifeste}"
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr


def test_warm_reads_only_the_game_folders_rpf_files_before_the_game(tmp_path, faux_outil):
    fini, appels, _, jeu = _lancer(tmp_path, faux_outil, options=("-Warm",), code_victory=0)
    assert fini.returncode == 0, fini.stderr
    assert [a.split()[:2] for a in appels] == [["cargo", "build"], ["victory", "warm"], ["victory", "run"]]
    assert appels[1] == f"victory warm {jeu / 'common.rpf'} {jeu / 'shaders.rpf'}"   # ni le dossier, ni ses sous-dossiers


def test_warm_failure_stops_before_the_game(tmp_path, faux_outil):
    fini, appels, _, _ = _lancer(tmp_path, faux_outil, options=("-Warm",))
    assert [a.split()[:2] for a in appels] == [["cargo", "build"], ["victory", "warm"]]
    assert fini.returncode != 0 and "victory warm failed" in fini.stderr


def test_launcher_stops_when_the_build_fails(tmp_path, faux_outil):
    fini, appels, _, _ = _lancer(tmp_path, faux_outil, code_cargo=CODE_ECHEC_CARGO)
    assert [a.split()[0] for a in appels] == ["cargo"], appels         # l'ancien victory.exe n'est pas lancé
    assert fini.returncode != 0
    assert f"cargo build failed (exit code {CODE_ECHEC_CARGO})" in fini.stderr


def test_launcher_survives_stderr_redirection_in_windows_powershell_51(tmp_path, faux_outil):
    """Issue #233: sous Windows PowerShell 5.1 avec 2> victory.log, les warnings stderr ne doivent pas avorter."""
    def run_redirected(sub, options, code_victory):
        base = tmp_path / sub
        script = base / "depot" / "tools" / "lancer_victory.ps1"
        script.parent.mkdir(parents=True)
        shutil.copy(RACINE / "tools" / "lancer_victory.ps1", script)
        manifeste = base / "depot" / "third_party" / "victory" / "Cargo.toml"
        manifeste.parent.mkdir(parents=True)
        manifeste.write_text("", encoding="utf-8")
        jeu = base / "jeu"
        jeu.mkdir()
        for nom in ("game_scarlett_master.exe", "common.rpf", *FICHIERS_PRECOMPILATION):
            (jeu / nom).write_bytes(b"")
        cible, outils = base / "cible", base / "outils"
        for profil in ("diag", "release"):
            (cible / profil).mkdir(parents=True)
            _poser_outil(faux_outil, cible / profil / "victory.exe")
        outils.mkdir()
        _poser_outil(faux_outil, outils / "cargo.exe")
        journal, errlog = base / "appels.log", base / "victory.log"
        env = {
            **os.environ,
            "PATH": f"{outils}{os.pathsep}{os.environ['PATH']}",
            "CARGO_TARGET_DIR": str(cible),
            "FAKE_TOOL_LOG": str(journal),
            "FAKE_TOOL_EXIT_CARGO": "0",
            "FAKE_TOOL_EXIT_VICTORY": str(code_victory),
            "FAKE_TOOL_STDERR_CARGO": "warning: use of deprecated method fetch_update",
            "FAKE_TOOL_STDERR_VICTORY": "victory diagnostic stderr line",
            **GARDE_LIBRE,
        }
        opts = (" " + " ".join(options)) if options else ""
        cmd = f"& '{script}' -GameDir '{jeu}'{opts} 2> '{errlog}'; exit $LASTEXITCODE"
        fini = subprocess.run(
            ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", cmd],
            env=env, capture_output=True, text=True, timeout=120,
        )
        appels = journal.read_text(encoding="utf-8").splitlines() if journal.is_file() else []
        raw_err = errlog.read_bytes() if errlog.is_file() else b""
        contenu_err = (
            raw_err.decode("utf-16")
            if raw_err.startswith((b"\xff\xfe", b"\xfe\xff"))
            else raw_err.decode("utf-8", errors="replace")
        )
        return fini, appels, contenu_err

    fini, appels, err = run_redirected("run", (), CODE_SORTIE_VICTORY)
    assert [a.split()[:2] for a in appels] == [["cargo", "build"], ["victory", "run"]], (appels, fini.stderr, err)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert "warning: use of deprecated method fetch_update" in err
    assert "victory diagnostic stderr line" in err

    fini, appels, err = run_redirected("warm", ("-Warm", "-Precompile"), 0)
    assert [a.split()[:2] for a in appels] == [
        ["cargo", "build"], ["victory", "warm"], ["victory", "warm"], ["victory", "run"]
    ], (appels, fini.stderr, err)
    assert fini.returncode == 0, fini.stderr
    assert "warning: use of deprecated method fetch_update" in err
    assert "victory diagnostic stderr line" in err


def test_no_xg_library_in_the_repository():
    # Règle 1 d'AGENTS.md : la xg_xs.dll du GDK vient de la copie de l'utilisateur, jamais du dépôt.
    sortie = subprocess.run(["git", "ls-files", "*.dll"], cwd=RACINE, capture_output=True, text=True,
                            check=False).stdout
    assert "xg_xs" not in sortie.lower()


def test_precompile_warms_shaders_the_game_and_its_dlls_before_the_game(tmp_path, faux_outil):
    texte = _lanceur()
    assert "[switch]$Precompile" in texte and "Precompile = $true" not in texte
    # Les variables du jeu (clé du cache) sont posées avant la précompilation, pas après.
    assert texte.index("$env:VICTORY_GAME_DIR =") < texte.index("if ($Precompile) {") < texte.index("& $exe run")
    fini, appels, _, jeu = _lancer(tmp_path, faux_outil, options=("-Precompile",), code_victory=0)
    assert fini.returncode == 0, fini.stderr
    attendu = " ".join(str(jeu / n) for n in ("shaders.rpf", "game_scarlett_master.exe", *FICHIERS_PRECOMPILATION[1:]))
    assert appels[1] == f"victory warm {attendu}"
    assert appels[2].startswith("victory run ")


def test_precompile_ray_tracing_also_warms_the_other_variant(tmp_path, faux_outil):
    nom = "VICTORY_RAY_TRACING"
    fini, appels, _, jeu = _lancer(tmp_path / "off", faux_outil, options=("-Precompile", "-PrecompileRayTracing"),
                                   code_victory=0, echo=(nom,))
    assert fini.returncode == 0, fini.stderr
    assert [a.split()[1] for a in appels[1:]] == ["warm", "warm", "run"], appels
    assert appels[1] == appels[2]
    vus = [l.split("=", 1)[1] for l in fini.stdout.splitlines() if l.startswith(nom + "=")]
    assert vus == ["unset", "on", "unset"]

    fini, appels, _, _ = _lancer(tmp_path / "on", faux_outil, echo=(nom,), code_victory=0,
                                 commande=f"-Precompile -PrecompileRayTracing -Override @{{ {nom} = 'on' }}")
    assert fini.returncode == 0, fini.stderr
    vus = [l.split("=", 1)[1] for l in fini.stdout.splitlines() if l.startswith(nom + "=")]
    assert vus == ["on", "off", "on"]

    fini, appels, _, _ = _lancer(tmp_path / "seul", faux_outil, options=("-Precompile",), code_victory=0)
    assert [a.split()[1] for a in appels[1:]] == ["warm", "run"], appels

    fini, appels, _, _ = _lancer(
        tmp_path / "native",
        faux_outil,
        echo=(nom,),
        code_victory=0,
        commande="-Precompile -PrecompileRayTracing -Override @{ VICTORY_RAY_TRACING_NATIVE = '1' }",
    )
    assert fini.returncode == 0, fini.stderr
    assert [a.split()[1] for a in appels[1:]] == ["warm", "warm", "warm", "run"], appels
    vus = [l.split("=", 1)[1] for l in fini.stdout.splitlines() if l.startswith(nom + "=")]
    assert vus == ["unset", "on", "native", "unset"]


def test_mute_switch_sets_victory_mute_and_allows_override(tmp_path, faux_outil):
    texte = _lanceur()
    assert "[switch]$Mute" in texte
    assert "VICTORY_MUTE" not in _table(texte)

    fini, _, _, _ = _lancer(tmp_path / "default", faux_outil, echo=("VICTORY_MUTE",))
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_MUTE"] == "unset"

    fini, _, _, _ = _lancer(tmp_path / "muted", faux_outil, options=("-Mute",), echo=("VICTORY_MUTE",))
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_MUTE"] == "1"

    fini, _, _, _ = _lancer(
        tmp_path / "override", faux_outil, echo=("VICTORY_MUTE",),
        commande="-Mute -Override @{ VICTORY_MUTE = '0' }",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_MUTE"] == "0"


def test_fps60_preset_lowers_the_render_scale_under_dlss_and_allows_override(tmp_path, faux_outil):
    texte = _lanceur()
    assert "[switch]$Fps60" in texte
    noms = ("VICTORY_UPSCALE", "VICTORY_UPSCALE_QUALITY", "VICTORY_DLSS_PRESET", "VICTORY_SHARPEN", "VICTORY_SIM_TARGET_FPS")
    assert all(n not in _table(texte) for n in noms)

    fini, _, _, _ = _lancer(tmp_path / "default", faux_outil, echo=noms)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert all(_valeurs(fini.stdout)[n] == "unset" for n in noms)

    fini, _, _, _ = _lancer(tmp_path / "fps60", faux_outil, options=("-Fps60",), echo=noms)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert [valeurs[n] for n in noms] == ["dlss", "performance", "k", "0.3", "60"]

    fini, _, _, _ = _lancer(
        tmp_path / "override", faux_outil, echo=noms,
        commande="-Fps60 -Override @{ VICTORY_UPSCALE_QUALITY = 'ultra_performance' }",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_UPSCALE_QUALITY"] == "ultra_performance"


def test_window_mode_sets_victory_window_mode_and_allows_override(tmp_path, faux_outil):
    texte = _lanceur()
    assert "[ValidateSet('windowed', 'borderless')][string]$WindowMode" in texte

    fini, _, _, _ = _lancer(tmp_path / "default", faux_outil, echo=("VICTORY_WINDOW_MODE",))
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_WINDOW_MODE"] == "unset"

    fini, _, _, _ = _lancer(
        tmp_path / "borderless", faux_outil, echo=("VICTORY_WINDOW_MODE",), commande="-WindowMode borderless"
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_WINDOW_MODE"] == "borderless"

    fini, _, _, _ = _lancer(
        tmp_path / "override", faux_outil, echo=("VICTORY_WINDOW_MODE",),
        commande="-WindowMode borderless -Override @{ VICTORY_WINDOW_MODE = 'windowed' }",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_WINDOW_MODE"] == "windowed"


def test_frame_gen_switch_adds_what_dlss_g_needs(tmp_path, faux_outil):
    noms = ("VICTORY_FRAME_GEN", "VICTORY_CAMERA_CAPTURE", "VICTORY_DLSSG_EVERY_FRAME", "VICTORY_STREAMLINE_DIR")
    fini, _, _, _ = _lancer(tmp_path / "default", faux_outil, echo=noms)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert all(_valeurs(fini.stdout)[n] == "unset" for n in noms)

    sl = tmp_path / "sl"
    sl.mkdir()
    fini, _, _, _ = _lancer(tmp_path / "fg", faux_outil, echo=noms, commande=f"-FrameGen -StreamlineDir '{sl}'")
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_FRAME_GEN"] == "dlss"
    assert valeurs["VICTORY_CAMERA_CAPTURE"] == "1" and valeurs["VICTORY_DLSSG_EVERY_FRAME"] == "1"
    assert valeurs["VICTORY_STREAMLINE_DIR"] == str(sl)

    fini, _, _, _ = _lancer(
        tmp_path / "override", faux_outil, echo=noms,
        commande=f"-FrameGen -StreamlineDir '{sl}' -Override @{{ VICTORY_DLSSG_EVERY_FRAME = '0' }}",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_DLSSG_EVERY_FRAME"] == "0"


def test_frame_gen_mult_implies_frame_gen(tmp_path, faux_outil):
    noms = ("VICTORY_FRAME_GEN", "VICTORY_FRAME_GEN_MULT", "VICTORY_CAMERA_CAPTURE", "VICTORY_STREAMLINE_DIR")
    sl = tmp_path / "sl"
    sl.mkdir()
    fini, _, _, _ = _lancer(tmp_path / "fg", faux_outil, echo=noms, commande=f"-FrameGenMult 4 -StreamlineDir '{sl}'")
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_FRAME_GEN"] == "dlss" and valeurs["VICTORY_FRAME_GEN_MULT"] == "4"
    assert valeurs["VICTORY_CAMERA_CAPTURE"] == "1" and valeurs["VICTORY_STREAMLINE_DIR"] == str(sl)

    fini, _, _, _ = _lancer(
        tmp_path / "override", faux_outil, echo=noms,
        commande=f"-FrameGenMult auto -StreamlineDir '{sl}' -Override @{{ VICTORY_FRAME_GEN_MULT = '2' }}",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(fini.stdout)["VICTORY_FRAME_GEN_MULT"] == "2"

    fini, _, _, _ = _lancer(tmp_path / "bad", faux_outil, echo=noms, commande="-FrameGenMult 8")
    assert fini.returncode != CODE_SORTIE_VICTORY


def test_skip_intro_data_dir_and_title_args(tmp_path, faux_outil):
    texte = _lanceur()
    assert "[switch]$SkipIntro" in texte
    assert "[string]$DataDir" in texte
    assert "[string[]]$TitleArgs" in texte
    assert "VICTORY_SKIP_INTRO" not in _table(texte)

    data_dir = tmp_path / "isolated_data"
    fini, appels, _, jeu = _lancer(
        tmp_path / "fast",
        faux_outil,
        echo=("VICTORY_SKIP_INTRO", "VICTORY_DATA_DIR"),
        commande=f"-SkipIntro -DataDir '{data_dir}' -TitleArgs @('-skipToIIS', '-flag=1')",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    vals = _valeurs(fini.stdout)
    assert vals["VICTORY_SKIP_INTRO"] == "1"
    assert vals["VICTORY_DATA_DIR"] == str(data_dir)
    assert appels[-1] == f"victory run {jeu / 'game_scarlett_master.exe'} --execute -- -skipToIIS -flag=1"

    fini_ov, _, _, _ = _lancer(
        tmp_path / "override",
        faux_outil,
        echo=("VICTORY_SKIP_INTRO", "VICTORY_DATA_DIR"),
        commande=f"-SkipIntro -DataDir '{data_dir}' -Override @{{ VICTORY_SKIP_INTRO = '0'; VICTORY_DATA_DIR = 'custom' }}",
    )
    assert fini_ov.returncode == CODE_SORTIE_VICTORY, fini_ov.stderr
    vals_ov = _valeurs(fini_ov.stdout)
    assert vals_ov["VICTORY_SKIP_INTRO"] == "0"
    assert vals_ov["VICTORY_DATA_DIR"] == "custom"


def test_the_users_settings_file_wins_over_the_tuned_set_and_override_wins_over_it(tmp_path, faux_outil):
    reglages = tmp_path / "settings.toml"
    reglages.write_text(
        "# El1xr settings\n"
        'VICTORY_COPY_COALESCE = "4096"\n'
        "VICTORY_PRESENT_CAP = 60   # un nombre nu\n"
        "VICTORY_OVERLAY = false\n"
        "VICTORY_POP_FOLDER = 'C:\\pop'\n"
        'VICTORY_DATA_DIR = "C:\\\\saves \\"x\\""\n'
        'VICTORY_RELAY = "1"\n'
        "PATH = 'jamais'\n",
        encoding="utf-8",
    )
    noms = ("VICTORY_COPY_COALESCE", "VICTORY_PRESENT_CAP", "VICTORY_OVERLAY", "VICTORY_POP_FOLDER", "VICTORY_DATA_DIR",
            "VICTORY_RELAY", "VICTORY_CARD_WINDOWS_MB", "VICTORY_SETTINGS_FILE")
    fini, _, _, _ = _lancer(tmp_path, faux_outil, echo=noms, reglages=reglages,
                            commande="-Override @{ VICTORY_RELAY = '0' }")
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_COPY_COALESCE"] == "4096"            # le fichier gagne sur la table (1024)
    assert valeurs["VICTORY_PRESENT_CAP"] == "60" and valeurs["VICTORY_OVERLAY"] == "0"
    assert valeurs["VICTORY_POP_FOLDER"] == "C:\\pop" and valeurs["VICTORY_DATA_DIR"] == 'C:\\saves "x"'
    assert valeurs["VICTORY_RELAY"] == "0"                         # -Override gagne sur le fichier
    assert valeurs["VICTORY_CARD_WINDOWS_MB"] == "1536"            # le reste de la table ne bouge pas
    assert valeurs["VICTORY_SETTINGS_FILE"] == str(reglages)


def test_no_settings_file_or_none_leaves_the_tuned_set_as_it_is(tmp_path, faux_outil):
    sans, _, _, _ = _lancer(tmp_path / "sans", faux_outil, echo=ECHO_DEFAUT)
    aucun, _, _, _ = _lancer(tmp_path / "none", faux_outil, echo=ECHO_DEFAUT, reglages="none")
    assert sans.returncode == aucun.returncode == CODE_SORTIE_VICTORY, (sans.stderr, aucun.stderr)
    assert _valeurs(sans.stdout) == _valeurs(aucun.stdout)
    assert _valeurs(sans.stdout)["VICTORY_COPY_COALESCE"] == "1024"


def test_play_launches_default_to_the_monitors_resolution_and_dev_runs_do_not(tmp_path, faux_outil):
    nom = ("VICTORY_NATIVE_DEFAULT",)
    sans, _, _, _ = _lancer(tmp_path / "sans", faux_outil, echo=nom)
    aucun, _, _, _ = _lancer(tmp_path / "none", faux_outil, echo=nom, reglages="none")
    reglages = tmp_path / "settings.toml"
    reglages.write_text('VICTORY_NATIVE_DEFAULT = "0"\n', encoding="utf-8")
    choisi, _, _, _ = _lancer(tmp_path / "fichier", faux_outil, echo=nom, reglages=reglages)
    for fini in (sans, aucun, choisi):
        assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert _valeurs(sans.stdout)["VICTORY_NATIVE_DEFAULT"] == "1"      # pas encore de fichier : l'écran
    assert _valeurs(aucun.stdout)["VICTORY_NATIVE_DEFAULT"] == "unset"  # dev.py : la 3840x2160 du titre
    assert _valeurs(choisi.stdout)["VICTORY_NATIVE_DEFAULT"] == "0"     # le choix du menu gagne


def test_dev_runs_ignore_the_users_settings_file():
    sys.path.insert(0, str(RACINE / "tools"))
    import dev
    cmd = dev.build_launcher_command(game_dir=Path("G:/jeu"), diag=False, overrides={})
    assert cmd[-1].startswith("$env:VICTORY_SETTINGS_FILE = 'none'; $env:VICTORY_AUTO_A_PADS = '1'; $env:EL1XR_GUARD = 'off'; & ")


def test_skip_build_runs_existing_victory_without_invoking_cargo(tmp_path, faux_outil):
    # Even if cargo would fail, -SkipBuild must never invoke it (prevents deadlock under dev.py --quiet).
    fini, appels, _, jeu = _lancer(
        tmp_path / "rel", faux_outil, code_cargo=CODE_ECHEC_CARGO, options=("-SkipBuild",),
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert appels == [f"victory run {jeu / 'game_scarlett_master.exe'} --execute"]
    assert "discord: 0" in fini.stdout.splitlines()

    fini, appels, _, jeu = _lancer(
        tmp_path / "lto", faux_outil, code_cargo=CODE_ECHEC_CARGO,
        options=("-SkipBuild", "-CargoProfile", "release-lto"),
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert appels == [f"victory run {jeu / 'game_scarlett_master.exe'} --execute"]

    fini, appels, _, jeu = _lancer(
        tmp_path / "pre", faux_outil, code_cargo=CODE_ECHEC_CARGO,
        options=("-SkipBuild", "-Precompile", "-NoGame"), code_victory=0,
    )
    assert fini.returncode == 0, fini.stderr
    assert len(appels) == 1 and appels[0].startswith("victory warm ")


def test_skip_build_fails_clearly_when_victory_exe_is_missing(tmp_path, faux_outil):
    base = tmp_path / "missing"
    script = base / "depot" / "tools" / "lancer_victory.ps1"
    script.parent.mkdir(parents=True)
    shutil.copy(RACINE / "tools" / "lancer_victory.ps1", script)
    manifeste = base / "depot" / "third_party" / "victory" / "Cargo.toml"
    manifeste.parent.mkdir(parents=True)
    manifeste.write_text("", encoding="utf-8")
    jeu = base / "jeu"
    jeu.mkdir()
    (jeu / "game_scarlett_master.exe").write_bytes(b"")
    cible, outils = base / "cible", base / "outils"
    cible.mkdir()
    outils.mkdir()
    _poser_outil(faux_outil, outils / "cargo.exe")
    journal = base / "appels.log"
    env = {
        **os.environ,
        "PATH": f"{outils}{os.pathsep}{os.environ['PATH']}",
        "CARGO_TARGET_DIR": str(cible),
        "FAKE_TOOL_LOG": str(journal),
        "VICTORY_SETTINGS_FILE": "none",
        **GARDE_LIBRE,
    }
    fini = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script),
         "-GameDir", str(jeu), "-SkipBuild"],
        env=env, capture_output=True, text=True, timeout=120,
    )
    assert fini.returncode != 0
    assert "-SkipBuild requested" in fini.stderr and "does not exist" in fini.stderr
    assert not journal.exists() or journal.read_text(encoding="utf-8").strip() == ""


def test_freeze_guard_starts_the_watcher_and_keeps_the_game_log(tmp_path, faux_outil):
    # freezeguard #514: -FreezeGuard turns its three switches on, starts `victory guard` beside the game and writes
    # the game's log into the guard's folder too; the exit code still passes through. Off by default.
    assert "[switch]$FreezeGuard" in _lanceur()
    dossier = tmp_path / "guard"
    noms = ("VICTORY_FREEZE_GUARD", "VICTORY_FREEZE_GUARD_KEY", "VICTORY_FREEZE_GUARD_RESUME")
    fini, appels, _, jeu = _lancer(
        tmp_path / "on",
        faux_outil,
        echo=noms,
        commande=f"-FreezeGuard -Override @{{ VICTORY_FREEZE_GUARD_DIR = '{dossier}' }}",
    )
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    vals = _valeurs(fini.stdout)
    assert [vals[n] for n in noms] == ["1", "ctrl+alt+end", "1"]
    assert f"victory run {jeu / 'game_scarlett_master.exe'} --execute" in appels
    # The watcher is started with Start-Process and stopped when the game ends: it may not have logged its call yet.
    assert f"Freeze guard: watching (window 'victory guard', folder {dossier})" in fini.stdout, fini.stdout
    assert "VICTORY_FREEZE_GUARD=1" in (dossier / "game.log").read_text(encoding="utf-8")

    fini, appels, _, _ = _lancer(tmp_path / "off", faux_outil)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert not any(a.startswith("victory guard") for a in appels), appels


def test_a_run_leaves_the_calling_powershell_environment_as_it_found_it(tmp_path, faux_outil):
    # Kyle runs the launcher twice in one console: -Dred, the game folder and the tuned set must not stay behind.
    apres = ("; Write-Output ('after: dred=[' + $env:VICTORY_D3D12_DRED + '] game=[' + $env:VICTORY_GAME_DIR + "
             "'] discord=[' + $env:VICTORY_DISCORD + '] target=[' + ($env:CARGO_TARGET_DIR -ne $null) + ']')")
    fini, appels, _, _ = _lancer(tmp_path, faux_outil, commande="-Dred" + apres)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert appels[-1].startswith("victory run"), appels
    assert "after: dred=[] game=[] discord=[] target=[True]" in fini.stdout, fini.stdout


PROFIL_MEMOIRE_BASSE = {
    "VICTORY_LIBRARY_CAP_MB": "1024", "VICTORY_POOL_SLACK_MB": "8192", "VICTORY_REFUSAL_RELIEF": "1",
    "VICTORY_WINDOW_OVERFLOW_FLOOR_MB": "4096",
}
ECHO_MEMOIRE = (*PROFIL_MEMOIRE_BASSE, "VICTORY_LOW_MEMORY_PROFILE")


def test_low_memory_profile_turns_on_under_48_gb_of_ram(tmp_path, faux_outil):
    # Le PC de Joe : 31 GB de RAM, 62 GB de commit.
    fini, _, _, _ = _lancer(tmp_path, faux_outil, echo=ECHO_MEMOIRE,
                            memoire={"EL1XR_TEST_RAM_MB": "31744", "EL1XR_TEST_COMMIT_MB": "62690"})
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    valeurs = _valeurs(fini.stdout)
    assert {n: valeurs[n] for n in PROFIL_MEMOIRE_BASSE} == PROFIL_MEMOIRE_BASSE
    assert valeurs["VICTORY_LOW_MEMORY_PROFILE"].startswith("RAM 31744 MB is under 48 GB")
    assert "Low-memory profile on: RAM 31744 MB is under 48 GB" in fini.stdout


def test_low_memory_profile_turns_on_under_96_gb_of_commit(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, echo=ECHO_MEMOIRE,
                            memoire={"EL1XR_TEST_RAM_MB": "65536", "EL1XR_TEST_COMMIT_MB": "81920"})
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_POOL_SLACK_MB"] == "8192"
    assert valeurs["VICTORY_LOW_MEMORY_PROFILE"].startswith("commit limit 81920 MB")


def test_low_memory_profile_stays_off_on_a_big_pc_and_can_be_forced(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path / "grand", faux_outil, echo=ECHO_MEMOIRE)
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_POOL_SLACK_MB"] == "unset" and valeurs["VICTORY_LOW_MEMORY_PROFILE"] == "unset"
    assert "Low-memory profile" not in fini.stdout

    fini, _, _, _ = _lancer(tmp_path / "force", faux_outil, echo=ECHO_MEMOIRE,
                            memoire={"VICTORY_LOW_MEMORY": "1", "EL1XR_TEST_RAM_MB": "131072"})
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_LIBRARY_CAP_MB"] == "1024"
    assert valeurs["VICTORY_LOW_MEMORY_PROFILE"] == "forced on (VICTORY_LOW_MEMORY=1)"

    fini, _, _, _ = _lancer(tmp_path / "eteint", faux_outil, echo=ECHO_MEMOIRE,
                            memoire={"VICTORY_LOW_MEMORY": "0", "EL1XR_TEST_RAM_MB": "16384"})
    assert _valeurs(fini.stdout)["VICTORY_POOL_SLACK_MB"] == "unset"


def test_override_wins_over_the_low_memory_profile(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, echo=("VICTORY_POOL_SLACK_MB", "VICTORY_LIBRARY_CAP_MB"),
                            commande="-Override @{ VICTORY_POOL_SLACK_MB = '0' }",
                            memoire={"EL1XR_TEST_RAM_MB": "31744", "EL1XR_TEST_COMMIT_MB": "62690"})
    valeurs = _valeurs(fini.stdout)
    assert valeurs == {"VICTORY_POOL_SLACK_MB": "0", "VICTORY_LIBRARY_CAP_MB": "1024"}


def test_launcher_keeps_crlf_line_endings():
    octets = (RACINE / "tools" / "lancer_victory.ps1").read_bytes()
    assert octets.count(b"\n") == octets.count(b"\r\n")


def test_victory_exe_runs_a_given_build_without_cargo_or_a_checkout(tmp_path, faux_outil):
    # The El1xr launcher app passes a release package's victory.exe: no cargo, no third_party/victory needed.
    fini, appels, manifeste, jeu = _lancer(tmp_path, faux_outil, code_cargo=CODE_ECHEC_CARGO,
                                           options=("-VictoryExe", str(tmp_path / "cible" / "release" / "victory.exe")))
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stderr
    assert appels == [f"victory run {jeu / 'game_scarlett_master.exe'} --execute"]
    manifeste.unlink()
    fini, appels, _, _ = _lancer(tmp_path / "manquant", faux_outil, options=("-VictoryExe", str(tmp_path / "nope.exe")))
    assert fini.returncode != 0 and "does not exist" in fini.stderr


def test_print_env_lists_the_games_variables_and_runs_nothing(tmp_path, faux_outil):
    fini, appels, _, _ = _lancer(tmp_path, faux_outil, code_cargo=CODE_ECHEC_CARGO,
                                 commande="-PrintEnv -Quality -Override @{ VICTORY_RAY_TRACING = 'on' }")
    assert fini.returncode == 0, fini.stderr
    assert appels == []
    lignes = [ligne for ligne in fini.stdout.splitlines() if ligne.startswith("VICTORY_")]
    assert len(lignes) == len({ligne.split('=', 1)[0] for ligne in lignes}) > 100
    valeurs = _valeurs(fini.stdout)
    assert valeurs["VICTORY_CARD_WINDOWS_MB"] == "0"
    assert valeurs["VICTORY_RAY_TRACING"] == "on"
    assert valeurs["VICTORY_WAVE_PAIRS"] == "0" and valeurs["VICTORY_THREAD_TICKET"] == "0"


# Le garde d'avant le jeu (lowmem #463, le crash de Joe : 33 GB tenus par autre chose au départ).
JOE = {"EL1XR_TEST_RAM_MB": "31744", "EL1XR_TEST_COMMIT_MB": "49664"}


def test_a_victory_exe_left_running_stops_the_launch_unless_kill_old(tmp_path, faux_outil):
    fini, appels, _, _ = _lancer(tmp_path / "arret", faux_outil, memoire={"EL1XR_TEST_RUNNING": "4242"})
    assert fini.returncode == 20, fini.stdout
    assert "victory.exe is still running (pid 4242" in fini.stdout and "-KillOld" in fini.stdout
    assert appels == [], "nothing built, nothing run"
    fini, appels, _, _ = _lancer(tmp_path / "tue", faux_outil, options=("-KillOld",),
                                 memoire={"EL1XR_TEST_RUNNING": "4242"})
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stdout
    assert "Ended the victory.exe left running (pid 4242" in fini.stdout


def test_print_env_is_never_stopped_by_the_guard(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, options=("-PrintEnv",),
                            memoire={"EL1XR_TEST_RUNNING": "4242", "EL1XR_TEST_FREE_COMMIT_MB": "1024"})
    assert fini.returncode == 0, fini.stdout


def test_too_little_free_memory_stops_with_the_top_programs_unless_ignore_memory(tmp_path, faux_outil):
    memoire = {**JOE, "EL1XR_TEST_FREE_COMMIT_MB": "3174", "EL1XR_TEST_TOP": "victory=33280;chrome=2100;Discord=900"}
    fini, appels, _, _ = _lancer(tmp_path / "arret", faux_outil, memoire=memoire)
    assert fini.returncode == 21, fini.stdout
    assert "Not enough free memory: 3.1 GB free" in fini.stdout
    assert "victory" in fini.stdout and "32.5 GB" in fini.stdout and "chrome" in fini.stdout
    assert "-IgnoreMemory" in fini.stdout
    assert "Initial 49152, Maximum 49152" in fini.stdout, "the page file steps come with it"
    assert not any(a.startswith("victory run") for a in appels)
    fini, appels, _, _ = _lancer(tmp_path / "quand-meme", faux_outil, options=("-IgnoreMemory",), memoire=memoire)
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stdout


def test_a_small_page_file_gets_the_steps_but_still_plays(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, memoire={**JOE, "EL1XR_TEST_FREE_COMMIT_MB": "40960"})
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stdout
    assert fini.stdout.count("Initial 49152, Maximum 49152") == 1
    fini, _, _, _ = _lancer(tmp_path / "grand", faux_outil)
    assert "page file" not in fini.stdout and "free memory" not in fini.stdout


def test_the_guard_is_off_for_the_dev_tools(tmp_path, faux_outil):
    fini, _, _, _ = _lancer(tmp_path, faux_outil, memoire={**JOE, "EL1XR_TEST_RUNNING": "4242",
                                                          "EL1XR_TEST_FREE_COMMIT_MB": "1024", "EL1XR_GUARD": "off"})
    assert fini.returncode == CODE_SORTIE_VICTORY, fini.stdout
    assert "still running" not in fini.stdout and "page file" not in fini.stdout
