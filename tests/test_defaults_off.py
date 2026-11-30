"""(defaultsoff #510) Switches that were on in code unless set to 0 are now off unless set.

The launcher's tuned set spells out each one's value of before, so a launch (and a gpud
session, which runs the launcher) behaves as it did: for every switch of the inventory, what
the code before made of the launcher's value before is what the code now makes of the
launcher's value now. The reads are modelled by form (`INVENTORY`), and the Rust tree is
checked for any default-on read of these names left.
"""

import re
from pathlib import Path

RACINE = Path(__file__).resolve().parents[1]
VICTORY = RACINE / "third_party" / "victory"

# Name -> how its code reads it (see `_before` / `_after`).
INVENTORY = {
    "VICTORY_ALIAS_COPY": "alias_copy",
    "VICTORY_ALIAS_RUNS": "nz",
    "VICTORY_AMBIENT_SPECULAR_ALPHA": "nz",
    "VICTORY_ASK_ONCE": "nz",
    "VICTORY_ASK_SPREAD": "nz",
    "VICTORY_ASYNC_HEAP_SYNC": "nz",
    "VICTORY_ASYNC_PRESENT": "nz",
    "VICTORY_BIND_CACHE": "nz",
    "VICTORY_BIND_SPLIT": "nz",
    "VICTORY_CARD_BUFFERS": "nz",
    "VICTORY_CARD_CHANGED_LIST": "nz",
    "VICTORY_CARD_COPIES": "nz",
    "VICTORY_CARD_ROOM_FOR_BUFFERS": "nz",
    "VICTORY_CBV_SNAPSHOT_REUSE": "nz",
    "VICTORY_CLAMP_AHEAD": "nz",
    "VICTORY_CONSOLE_UAV_CLEAR": "nz",
    "VICTORY_COPY_OVER_TITLE": "copy_over",
    "VICTORY_CUT_WAITS": "nz",
    "VICTORY_DEPTH_TWINS": "nz",
    "VICTORY_DIRECT_WRITES": "nz",
    "VICTORY_DLSSG_SLEEP": "nz",
    "VICTORY_DSTORAGE_OWN_HANDLES": "nz",
    "VICTORY_DYNAMIC_WAIT_MS": "int30",
    "VICTORY_EXACT_REUSE": "nz",
    "VICTORY_FAST_COPY": "nz",
    "VICTORY_FIRST_HALF": "nz",
    "VICTORY_FOLD_BUFFERS": "nz",
    "VICTORY_FULL_CARD_PASS": "nz",
    "VICTORY_GUARD_HOLES": "nz",
    "VICTORY_HEAP_EARLY_ROUNDS": "nz",
    "VICTORY_HEAP_RECHECK": "nz",
    "VICTORY_HEAP_SYNC": "nz",
    "VICTORY_HEAP_SYNC_BLOCKS": "nz",
    "VICTORY_HEAP_TEXTURES": "nz",
    "VICTORY_KEEP_OTHER_VIEWS": "nz",
    "VICTORY_KEEP_VIEWS": "nz",
    "VICTORY_LATE_WAIT_WRITES": "nz",
    "VICTORY_LAZY_PRELUDE": "nz",
    "VICTORY_LAZY_TEXTURES": "nz",
    "VICTORY_LIBRARY_HANDLE": "nz",
    "VICTORY_LIBRARY_MAP": "nz",
    "VICTORY_LIBRARY_TRIM": "nz",
    "VICTORY_LIGHT_REFRESH": "nz",
    "VICTORY_LIST_POOL": "nz",
    "VICTORY_LIST_REAP": "nz",
    "VICTORY_LIVE_QUADS": "new",
    "VICTORY_LIVE_TEXTURES": "nz",
    "VICTORY_LOADING_DRAIN": "nz",
    "VICTORY_LOOKUP_CACHE": "nz",
    "VICTORY_MEMORY_MAP": "nz",
    "VICTORY_MESH_PRIM_9BIT": "nz",
    "VICTORY_NAN_GUARD": "nz",
    "VICTORY_NAN_SCRUB": "nz",
    "VICTORY_PACE": "nz",
    "VICTORY_PARALLEL_REFRESH": "alt",
    "VICTORY_PATCH_CLZERO": "nz",
    "VICTORY_PATCH_WAITS": "nz",
    "VICTORY_PORT_CBV_COPY_ORDER": "nz",
    "VICTORY_PORT_CBV_PLACE": "nz",
    "VICTORY_QUEUE_WAIT": "nz",
    "VICTORY_QUIET_BACK_TOGETHER": "nz",
    "VICTORY_READY_TABLES": "nz",
    "VICTORY_READ_BACK": "nz",
    "VICTORY_REAPER": "alt",
    "VICTORY_RELAY_COPY_RUNS": "nz",
    "VICTORY_REMAP_SAME": "int1",
    "VICTORY_RESINFO_D16": "nz",
    "VICTORY_RESINFO_MIP_BOUNDS": "nz",
    "VICTORY_RESINFO_MSAA": "nz",
    "VICTORY_RESINFO_SHAPE": "nz",
    "VICTORY_REUPLOAD_WHEN_FULL": "nz",
    "VICTORY_ROOT_BIND_CACHE": "nz",
    "VICTORY_SCRATCH_ANY_SIZE": "nz",
    "VICTORY_SCRATCH_POOL": "nz",
    "VICTORY_SETTLE_ROOM": "alt",
    "VICTORY_SHOW_AFTER": "nz",
    "VICTORY_SPLIT_WAITS": "nz",
    "VICTORY_STALE_TEXTURES": "nz",
    "VICTORY_STEP_INDEX": "nz",
    "VICTORY_SWEEP": "nz",
    "VICTORY_TABLES_BY_CONTENT": "nz",
    "VICTORY_TABLE_DEFER": "nz",
    "VICTORY_TEXTURE_CATCHUP": "nz",
    "VICTORY_TEXTURE_GUARD": "nz",
    "VICTORY_TEXTURE_SWEEP": "sweep",
    "VICTORY_TITLE_COPY_PLAIN": "nz",
    "VICTORY_TRAIL": "nz",
    "VICTORY_VIEW_EXTENT": "nz",
    "VICTORY_VIEW_GUARD": "nz",
    "VICTORY_VIEW_INLINE": "nz",
    "VICTORY_VIEW_OWN_COPY": "nz",
    "VICTORY_VRAM_IDLE_BY_ROOM": "nz",
    "VICTORY_WAIT_FORCE": "nz",
    "VICTORY_WAIT_RESIDENT": "nz",
    "VICTORY_WATCH_ALIAS_BATCH": "flag",
    "VICTORY_WATCH_COALESCE": "flag",
    "VICTORY_WATCH_SINGLE_LOCK": "flag",
    "VICTORY_WATCH_SKIP_VIEWS": "nz",
    "VICTORY_WAVE_DEEP_SKIPS": "nz",
    "VICTORY_WAVE_LDS_LOOSE": "nz",
    "VICTORY_WAVE_LOCAL": "nz",
    "VICTORY_WAVE_OWN_BITS": "nz",
    "VICTORY_WAVE_ZERO_MASK": "nz",
    "VICTORY_WIDE_BACK": "nz",
    "VICTORY_WINDOW_TAILS": "nz",
    "VICTORY_WRITE_SKIP": "nz",
    "VICTORY_XMEM_PERSISTENT_VIEW": "pview",
}

# What the launcher set of these before #510 (the rest it left unset).
LAUNCHER_BEFORE = {
    "VICTORY_ASK_ONCE": "1",
    "VICTORY_NAN_SCRUB": "1",
    "VICTORY_REAPER": "1",
    "VICTORY_SHOW_AFTER": "1",
    "VICTORY_WAVE_LDS_LOOSE": "0",
    "VICTORY_WINDOW_TAILS": "1",
}


def _nz(v, unset):
    return unset if v is None else v.strip() != "0"


def _before(form, v):
    if form in ("nz", "new"):
        return _nz(v, True)
    if form == "alt":
        return "off" if v is not None and v.strip() == "0" else "alt" if v is not None and v.strip() == "alt" else "on"
    if form == "flag":
        return {"1": True, "0": False}.get(v, True)
    if form == "copy_over":
        return {"0": 0, "2": 2, "zeros": 2}.get(v, 1)
    if form == "sweep":
        return {"0": 0, "count": 1}.get(v, 2)
    if form == "alias_copy":
        return "none" if v == "0" else "one" if v == "1" else "whole"
    if form in ("int30", "int1"):
        default = 30 if form == "int30" else 1
        try:
            return int(v.strip())
        except (AttributeError, ValueError):
            return default
    if form == "pview":
        return not (v is not None and (v.strip() == "0" or v.strip().lower() == "false"))
    raise AssertionError(form)


def _after(form, v):
    if v is None:
        return {
            "nz": False, "new": False, "alt": "off", "flag": False, "copy_over": 0, "sweep": 0,
            "alias_copy": "none", "int30": 0, "int1": 0, "pview": False,
        }[form]
    return _before(form, v)


def _launcher():
    texte = (RACINE / "tools" / "lancer_victory.ps1").read_text(encoding="utf-8")
    table = texte[texte.index("$tuned = [ordered]@{"):texte.index("foreach ($name in $tuned.Keys)")]
    return dict(re.findall(r"^\s*(VICTORY_[A-Z0-9_]+)\s*=\s*'([^']*)'", table, re.MULTILINE))


def test_the_launcher_keeps_every_switch_where_it_was():
    now = _launcher()
    for name, form in INVENTORY.items():
        assert name in now, f"{name}: the launcher must spell it out"
        assert _after(form, now[name]) == _before(form, LAUNCHER_BEFORE.get(name)), name
        # A run without the launcher now gets it off.
        assert _after(form, None) != _before(form, None), name


def _rust_reads():
    for p in (VICTORY / "crates").rglob("*.rs"):
        if "target" in p.parts or p.name.endswith("tests.rs"):
            continue
        yield p, p.read_text(encoding="utf-8", errors="replace")


def test_no_default_on_read_of_these_names_is_left():
    names = "|".join(n for n in INVENTORY)
    on = re.compile(
        r'"(' + names + r')"\s*\)\s*\.is_none_or\(\s*\|v\|\s*v(?:\.trim\(\))?\s*!=\s*"0"'
        r'|"(' + names + r')",\s*\|v\|\s*u64::from\(v\.is_none_or'
    )
    left = []
    for p, text in _rust_reads():
        cut = text.find("#[cfg(test)]\nmod tests")
        body = text if cut < 0 else text[:cut]
        left += [f"{p.relative_to(VICTORY)}: {m.group(0)}" for m in on.finditer(body)]
    assert not left, left


def test_the_registry_defaults_of_these_names_are_off():
    table = (VICTORY / "crates" / "victory-core" / "src" / "settings" / "table.rs").read_text(encoding="utf-8")
    for name in INVENTORY:
        m = re.search(r'name: "' + name + r'".*?default: "([^"]*)"', table)
        if m:
            assert m.group(1) in ("0", ""), name
