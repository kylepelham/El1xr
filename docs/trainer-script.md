# Scripted trainer

`VICTORY_TRAINER_SCRIPT` drives the F8 trainer without anyone pressing keys: teleport, time of day, weather, a vehicle, invincibility, the wanted level, and a readback of the game's state. It sets the same trainer rows the menu sets, through the same trainer model and the same game-thread queue, so what it does is what the menu does. It turns the trainer on by itself (no `VICTORY_MOD_MENU=1` needed) and works in the release build.

```powershell
python tools/dev.py bench --trainer "teleport=prison@20;time=22:00@25;weather=CLEAR@25;state@30"
python tools/dev.py capture --trainer "state@every=15" --trainer-from E:/Gta6/AnyXboxX-coord/train/dev/bench.log@120
```

## Script

`<action>@<when>` steps separated by `;`. `<when>` is seconds after the world's first frame (`@20` or `@20s`); `@launch+90` counts from launch instead, but a step never runs before the world's first frame, because the rows need the player. A step without `@` runs at world entry. Steps run in the order written, each once its time has come and the step before it has finished (set, settled, read back), so a later step never overtakes an earlier one.

| Action | What it does | Trainer rows |
| --- | --- | --- |
| `teleport=<x>,<y>,<z>[,<heading>]` | Moves the player there, then reads the position back; ok within 3 m. A heading is parsed, but there is no heading setter yet, so the line says it was not set. | `MOD_TP_TO` |
| `teleport=<place>` | The same, to a named place (table below). A place without coordinates fails and says so. | `MOD_TP_TO` |
| `time=<hh:mm>` | Sets the clock and freezes it there; reads the time back. | `MOD_CLOCK_FREEZE`, `MOD_CLOCK_SET_TIME`, `MOD_CLOCK_FREEZE` |
| `freeze=0` or `freeze=1` | Lets the clock run, or stops it. | `MOD_CLOCK_FREEZE` |
| `weather=<name>` | One of the trainer's weathers (`EXTRASUNNY`, `CLEAR`, `CLOUDS`, `OVERCAST`, `RAIN`, `THUNDER`, `CLEARING`, `SMOG`, `FOGGY`, `NEUTRAL`, `SNOW`, `BLIZZARD`, `SUNNY`, `STORM`, `FOG`, or `next`); reads the weather back. | `MOD_WEATHER` |
| `vehicle=<name, 0x hash or found>` | `found` is the model Find vehicle proved. Spawns that model 4 m from the player (along x, 0.5 m up) and logs where. There is no native yet to seat the player, so the line says "not seated". | `MOD_VEHICLE_NAME`, `MOD_VEHICLE_SPAWN` |
| `invincible=0` or `invincible=1` | God mode; reads the flag back. | `MOD_GOD_MODE` |
| `wanted=<0..5>` | Sets the wanted level; reads it back. | `MOD_WANTED_LEVEL` |
| `health=full` | Refills health; reads health/max back. | `MOD_HEALTH_REFILL` |
| `where` | Logs `trainer where: at_s=... pos=x,y,z`, to fill in a named place. `where@every=<s>` repeats. | `MOD_TP_WHERE` |
| `state` | Logs the state line (below). `state@every=<s>` repeats. | none (reads only) |
| `weapon=<name or all>`, `heading=<deg>`, `camera=<...>` | Parsed, but each fails and names the finder it would need: the trainer has no native mapped for them yet. | none |

Every step logs one line: `trainer script: <action> ok at_s=<s> (<what it read back>)`, or `failed at_s=<s> (<why: what was not found, or what it read instead>)`. A script that does not parse is refused whole at start (`trainer script: VICTORY_TRAINER_SCRIPT refused (<step>: <why>)`), and nothing runs.

## Finders and their cache

The rows need natives that the trainer's finders look for in the running game. At world entry the script runs the finders its actions need and that the finds cache lacks, one after another, before its first step, and logs them: `trainer script: finders at_s=...: cached ...; to run ...`, then `finder <name> started`, `done in <s> s (found | found nothing)`, or `failed (not done after 300 s)`. A step whose finder found nothing fails with `not found: <what>`. Find invincible lifts the player 8 m and then 14 m and lets them fall, to test the flag; because finders run before any step, the first teleport puts the player back.

What the finders found is saved to `%LOCALAPPDATA%\victory\trainer_found.txt` (or `VICTORY_MOD_MENU_FOUND_FILE`), and to the settings file when there is one. At start, the settings file's `VICTORY_MOD_MENU_FOUND` wins; otherwise the file is used. `dev.py`'s runs have no settings file and a fresh save data folder each run, but they share `%LOCALAPPDATA%`, so only the first scripted run pays for the finders. Give that first run more time (`--seconds 500`).

## Named places

| Name | Coordinates | Where they come from |
| --- | --- | --- |
| `prison` | -2755.4, -2914.8, 12.3 | The prison window of the fast-boot save (`MOD_PLAYER_COORDS` probe lines). |
| `diner` | -1293.0, 399.8, 1.9 | The diner of the fast-boot save (probe lines, world +28 to +68 s). |
| `marsh_airboat`, `bridge`, `pier`, `open_sea`, `beach`, `street_night`, `shack` | not yet | Placeholders for the open-world bug spots; fill them in from a `trainer where` line (`crates/victory-gpu/src/modmenu/places.rs`). |

## State readback

`state` logs one line that can be parsed:

```
trainer state: at_s=42.5 launch_s=75.0 pos=-1293.00,399.80,1.90 heading=?(needs:heading-getter) time=22:30 paused=1 weather=CLEAR health=130/130 armor=?(needs:find-stats-armour-getter) wanted=0 invincible=?(needs:find-invincible) vehicle=?(needs:ped-vehicle-getter) vehicle_pos=?(needs:ped-vehicle-getter) spawned=none spawned_pos=none weapons=?(needs:weapon-finder) interior=?(needs:interior-getter) camera=?(needs:camera-getter)
```

A field the trainer cannot read yet prints `?(needs:<what it needs>)`. Today it reads the player's position, the time, whether the clock is frozen, the weather, health and max health, and the last vehicle the trainer spawned and that vehicle's position. Once their finders have run, it also reads the wanted level, armour and the invincible flag. The heading, the vehicle the player sits in, weapons, the interior and the camera each need a native that is not mapped yet.

- `python tools/dev.py trainer-state <log>` prints the latest state line as JSON; `<log>@<at_s>` or `--at <s>` takes the one nearest that time, `--all` gives every line, and `--script` also prints the script that goes back there.
- `--trainer-from <log>[@<at_s>]` on `bench`, `capture` or `profile` starts the run there: position (and heading once it can be read), time with the clock frozen or running as it was, and weather, then a `state` line to check. Its steps run before those of `--trainer`.
- In a train plan, a set (or `[common]`) takes `trainer = "<script>"`.
