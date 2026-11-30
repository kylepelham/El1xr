# Scripted trainer

`VICTORY_TRAINER_SCRIPT` drives the F8 trainer without anyone pressing keys: teleport (with a heading), time of day, weather, weapons, a vehicle with the player in it, invincibility, the wanted level, and a readback of the game's state. It sets the same trainer rows the menu sets, through the same trainer model and the same game-thread queue, so what it does is what the menu does. It turns the trainer on by itself (no `VICTORY_MOD_MENU=1` needed) and works in the release build.

```powershell
python tools/dev.py bench --trainer "teleport=prison@20;time=22:00@25;weather=CLEAR@25;state@30"
python tools/dev.py capture --trainer "state@every=15" --trainer-from E:/Gta6/AnyXboxX-coord/train/dev/bench.log@120
```

## Script

`<action>@<when>` steps separated by `;`. `<when>` is seconds after the world's first frame (`@20` or `@20s`); `@launch+90` counts from launch instead, but a step never runs before the world's first frame, because the rows need the player. A step without `@` runs at world entry. Steps run in the order written, each once its time has come and the step before it has finished (set, settled, read back), so a later step never overtakes an earlier one.

| Action | What it does | Trainer rows |
| --- | --- | --- |
| `teleport=<x>,<y>,<z>[,<heading>]` | Moves the player there, then reads the position back; ok within 3 m. With a heading, turns the player too and reads the heading back (within 2 degrees). Without Find heading's result the teleport still runs, and the line says the heading was not set. | `MOD_TP_TO`, `MOD_HEADING` |
| `teleport=<place>` | The same, to a named place (table below). A place without coordinates fails and says so. | `MOD_TP_TO` |
| `time=<hh:mm>` | Sets the clock and freezes it there; reads the time back. | `MOD_CLOCK_FREEZE`, `MOD_CLOCK_SET_TIME`, `MOD_CLOCK_FREEZE` |
| `freeze=0` or `freeze=1` | Lets the clock run, or stops it. | `MOD_CLOCK_FREEZE` |
| `weather=<name>` | One of the trainer's weathers (`EXTRASUNNY`, `CLEAR`, `CLOUDS`, `OVERCAST`, `RAIN`, `THUNDER`, `CLEARING`, `SMOG`, `FOGGY`, `NEUTRAL`, `SNOW`, `BLIZZARD`, `SUNNY`, `STORM`, `FOG`, or `next`); reads the weather back. | `MOD_WEATHER` |
| `vehicle=<name, 0x hash or found>` | `found` is the model Find vehicle proved. Seating needs Find seat, a probing finder. Spawns that model 4 m from the player (along x, 0.5 m up), puts the player in the driver's seat and checks that the player is within 2.5 m of it. Without Find seat's result the vehicle still spawns, and the step fails with "not seated". | `MOD_VEHICLE_NAME`, `MOD_VEHICLE_SPAWN`, `MOD_SEAT` |
| `heading=<deg>` | Turns the player; reads the heading back. | `MOD_HEADING` |
| `weapon=<name, 0x hash or all>` | Gives the weapon with 250 rounds, in hand (`pistol` and `WEAPON_PISTOL` both work; `all` is the list in `ped.rs`, GTA V's names, which the title may not all have), then logs the weapon in hand. | `MOD_WEAPON_GIVE` |
| `invincible=0` or `invincible=1` | God mode; reads the flag back. | `MOD_GOD_MODE` |
| `wanted=<0..5>` | Sets the wanted level; reads it back. | `MOD_WANTED_LEVEL` |
| `health=full` | Refills health; reads health/max back. | `MOD_HEALTH_REFILL` |
| `where` | Logs `trainer where: at_s=... pos=x,y,z`, to fill in a named place. `where@every=<s>` repeats. | `MOD_TP_WHERE` |
| `state` | Logs the state line (below). `state@every=<s>` repeats. | none (reads only) |
| `spot` | Saves this spot (section below) to the spots file and logs the line. | `MOD_SPOT_SAVE` |
| `spot=<number, last or a spot line>` | Goes back to a saved spot: a teleport with the spot's heading, or its camera yaw when the heading was not read. The camera itself is not set. A number is a line of the spots file (1 the first, -1 or `last` the latest), read at start. | `MOD_TP_TO`, `MOD_HEADING` |
| `cam=x,y,z,pitch,roll,yaw[,fov]`, `cam=off`, `cam=here` | Camera pin: a scripted camera (CREATE_CAMERA_WITH_PARAMS with a lent script thread) held at exactly that pose until `cam=off`, checked every 30 ticks and made again if the game drops it. Degrees; yaw 0 north, 90 west; fov 50 when not given. Logs `trainer cam: pinned at cam=... (camera N ...; on screen cam=...: <m> m, <deg> deg off)`. `cam=here` logs the camera on screen in the same form, to copy. The Live switch `VICTORY_TRAINER_CAM_PIN=<same pose>` pins too (and wins): `dev.py ask --set` undoes it after the request, so the pin never leaks into another request. | none |
| `camera=<...>` | Parsed, but it fails and says why: no camera native is mapped. A camera getter takes no argument, and calling unknown no-argument natives is not safe. The census (`VICTORY_MOD_MENU_CENSUS=1`) of what the title's own scripts call narrows the candidates first. | none |

Every step logs one line: `trainer script: <action> ok at_s=<s> (<what it read back>)`, or `failed at_s=<s> (<why: what was not found, or what it read instead>)`. A script that does not parse is refused whole at start (`trainer script: VICTORY_TRAINER_SCRIPT refused (<step>: <why>)`), and nothing runs.

## Finders and their cache

The rows need natives that the trainer's finders look for in the running game. The script runs a finder just before the first step that needs it, if the finds cache lacks it, so a finder runs where the script has taken the player (weather and vehicles need the open world: in the prison start of the fast-boot save, the title has no weather types or vehicle models loaded). The first line says what is cached and what will run: `trainer script: finders at_s=...: cached ...; to run ...`. Each finder then logs `finder <name> started at_s=... (for <step>)`, followed by `done in <s> s (found | found nothing)` or `failed (not done after 300 s)`. What a finder found is saved right after it. A step whose finder found nothing fails with `not found: <what>`. Each finder runs at most once per launch.

**Probing finders.** Find stats, Find invincible, Find heading, Find weapon and Find seat call unknown setters, gives or seat natives on the player. In batch 5 part AF box 6, one of the stats setters (`0xcb597bc119fc3bce`) corrupted the game, and the game crashed seconds later on its own thread, where the guard cannot catch it. The script therefore runs these finders only with `VICTORY_TRAINER_PROBE=1`. Without it, a step that needs one fails and says so. One probing launch is enough: what it finds is cached for every later run.

**Crash safety:**
- No row or finder calls a native listed in `candidates::FAULTS`: part T's getter, the four natives that faulted under the guard in part AF box 6, and part AF's corrupting setter.
- A native that faults under the guard is never called again, and it is written to the finds cache's `faults=` part at once.
- Before each setter try, a probing finder writes that candidate's hash to `trainer_found.trying` next to the cache, and removes the file when its pass ends. If the game dies mid-pass, the next start finds the file, adds that native to the faults (`native ... was being tried when the last run ended ...; not called again`) and deletes it. A probing launch that crashes therefore makes the next one skip the culprit. A run stopped mid-pass marks its last candidate the same way.

**Find heading, Find weapon and Find seat** (`crates/victory-gpu/src/modmenu/ped.rs`):
- Find heading sets 137 through each float entity setter on the player and keeps the pairs whose getter reads 137 back. It then sets 400 through each pair and keeps the one that reads 40, because a heading wraps at 360.
- Find weapon gives `WEAPON_PISTOL` through each of 39 candidates picked offline by shape (`candidates::WEAPON_GIVE`), and keeps the first under which an entity getter reads the pistol in hand.
- Find seat spawns a vehicle if the trainer has none. It then calls each of 22 candidates picked offline by shape (`candidates::SEAT`) with the player, the vehicle and the driver's seat, and keeps the first after which the player stands within 2.5 m of the vehicle. After each miss it teleports the player back.

The candidate lists come from a static read of the game's executable (`AnyXboxX-coord/modmenu/dev/offline/handlers.py`).

**Find weather and Find vehicle** read title tables:
- When the weather type table is empty, Find weather waits 150 ticks (about 5 s) and stops. Its stop line gives the raw count and table pointer it read.
- When the vehicle registry is empty, Find vehicle tries only 3 GTA V model guesses, instead of 18 (part AF box 6 spent 135 s on them). Its "registry not read" line also says what the title's primary archetype store holds.

**Cache.** Finds are saved to `%LOCALAPPDATA%\victory\trainer_found.txt` (or `VICTORY_MOD_MENU_FOUND_FILE`), and to the settings file when there is one. At start, the settings file's `VICTORY_MOD_MENU_FOUND` wins; otherwise the file is used. `dev.py`'s runs have no settings file and a fresh save data folder each run, but they share `%LOCALAPPDATA%`. A run whose actions are all cached runs no finder: its first step runs at its own time, and is read back one settle later (10 game ticks for a teleport).

## Named places

| Name | Coordinates | Where they come from |
| --- | --- | --- |
| `prison` | -2755.4, -2914.8, 12.3 | The prison window of the fast-boot save (`MOD_PLAYER_COORDS` probe lines). |
| `diner` | -1293.0, 399.8, 1.9 | The diner of the fast-boot save (probe lines, world +28 to +68 s). |
| `marsh_airboat`, `bridge`, `pier`, `open_sea`, `beach`, `street_night`, `shack` | not yet | Placeholders for the open-world bug spots; fill them in from a `trainer where` line (`crates/victory-gpu/src/modmenu/places.rs`). |

## State readback

`state` logs one line that can be parsed:

```
trainer state: at_s=42.5 launch_s=75.0 pos=-1293.00,399.80,1.90 heading=90.0 time=22:30 paused=1 weather=CLEAR health=130/130 armor=?(needs:find-stats-armour-getter) wanted=0 invincible=?(needs:find-invincible) vehicle=?(needs:ped-vehicle-getter) vehicle_pos=?(needs:ped-vehicle-getter) spawned=none spawned_pos=none weapon=WEAPON_PISTOL weapons=?(needs:has-weapon-getter) interior=?(needs:interior-getter) camera=?(needs:camera-getter)
```

A field the trainer cannot read yet prints `?(needs:<what it needs>)`. Today it reads the player's position, the time, whether the clock is frozen, the weather, health and max health, and the last vehicle the trainer spawned and that vehicle's position. Once their finders have run, it also reads the wanted level, armour, the invincible flag, the heading, and the weapon in hand (`weapon=`).

`vehicle=` and `vehicle_pos=` name the trainer's own spawned vehicle when the player sits in it. There is no getter yet for any other vehicle the player gets into. The full list of weapons carried (`weapons=`), the interior and the camera each still need a native.

- `python tools/dev.py trainer-state <log>` prints the latest state line as JSON; `<log>@<at_s>` or `--at <s>` takes the one nearest that time, `--all` gives every line, and `--script` also prints the script that goes back there.
- `--trainer-from <log>[@<at_s>]` on `bench`, `capture` or `profile` starts the run there: position (and heading once it can be read), time with the clock frozen or running as it was, and weather, then a `state` line to check. Its steps run before those of `--trainer`.
- In a train plan, a set (or `[common]`) takes `trainer = "<script>"`.

## Saved spots

**Save this spot** (Teleport tab of the F8 trainer, or the script's `spot`) appends one line to `%LOCALAPPDATA%\victory\spots.txt` (`VICTORY_TRAINER_SPOTS_FILE` overrides it). The row shows the spot's number and position, and **Saved camera** shows its camera. No log file is needed, so it works in launcher sessions.

```
spot: pos=-1293.50,400.25,1.90 heading=90.0 cam_pos=-1290.10,397.00,3.10 cam_rot=-5.2,87.5 fov=33.4 at=2026-11-29T12:34:56Z build=e8ad5612
```

- `pos`: the coords native on the player ped (confirmed in game).
- `heading`: the heading getter Find heading cached, if it has one; otherwise `?(needs:find-heading)`. No other native is called.
- `cam_rot` (pitch up positive, yaw on the heading's circle: 0 north, 90 west) and `fov` (vertical, degrees): taken from the renderer's own camera, the velocity pass's view record as the GPU reads it. No native is called. This needs `VICTORY_TRAINER_CAMERA=1` (or `VICTORY_CAMERA_CAPTURE=1`), which only reads.
- `cam_pos`: the renderer's matrices are camera-relative. The save searches the same frame's view record and pass constants for the float triple near the player that the camera looks towards. The log line `mod menu: spot camera position <buffer>+<offset>` names where it was found, and `... not found ...` lists the large floats of both buffers so the offset can be pinned.
- `at` (UTC) and `build` (git short hash).

Going back: **Go to saved spot** (a number or `last`), the script's `spot=<n>`, or `python tools/dev.py bench|capture|profile --spot <n|last|line>`. dev.py reads the spots file and passes the line itself, then a `state` line to check: `spot=<line>@5;state@8`. Both teleport and turn the player. The camera is not set, because no camera native is mapped. After the turn, the gameplay camera follows the player, so set the heading to the camera's yaw to look the same way. Pitch is not restored.
