//! (El1xr) What the finders found, kept in the settings file as `VICTORY_MOD_MENU_FOUND` so later
//! launches use it without searching: `tp=<hash>:<slots>;health=<hash>:<slots>:<float>;
//! armour=<hash>:<slots>:<float>:<getter>;wanted=<hash>:<slots>:<float>:<getter>;
//! weather=<hash>;vehicle=<create>:<slots>:<model>:<request>:<loaded>;pause=<hash>;god=<hash>:<on>;
//! heading=<setter>:<slots>:<float>:<getter>;weapon=<give>:<getter>;seat=<hash>;ped=<create>:<model>;
//! faults=<hash>,...`
//! (`faults`: natives that faulted under the guard in an earlier run, never called again)
//! (hashes in hex, float and on 0 or 1, absent parts not found). Read at start ([`apply`]); written
//! by Find all and the trainer script ([`save`]).
//!
//! The same line is also kept in a file of its own ([`file`]: `VICTORY_MOD_MENU_FOUND_FILE`, else
//! `%LOCALAPPDATA%\victory\trainer_found.txt`), because `dev.py`'s runs have no settings file
//! (`VICTORY_SETTINGS_FILE=none`) and a fresh save data folder each: the file outlives both, so a
//! bench run finds what an earlier run found. At start the setting wins, else the file.

use super::{clock, god, ped, pedspawn, stats, teleport, vehicle, weather};

pub const SETTING: &str = "VICTORY_MOD_MENU_FOUND";

fn hex(v: &str) -> Option<u64> {
    u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()
}

fn flag(v: &str) -> Option<bool> {
    match v.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn slots(v: &str) -> Option<usize> {
    v.trim()
        .parse()
        .ok()
        .filter(|n| (1..=super::natives::MAX_ARGS).contains(n))
}

/// This run's finds as the setting's value.
pub fn format() -> String {
    let mut parts = Vec::new();
    if let Some((h, n)) = teleport::native() {
        parts.push(format!("tp={h:x}:{n}"));
    }
    if let Some((h, n, f)) = stats::health_found() {
        parts.push(format!("health={h:x}:{n}:{}", u8::from(f)));
    }
    if let Some((h, n, f, g)) = stats::armour_found() {
        parts.push(format!("armour={h:x}:{n}:{}:{g:x}", u8::from(f)));
    }
    if let Some((h, n, f, g)) = stats::wanted_found() {
        parts.push(format!("wanted={h:x}:{n}:{}:{g:x}", u8::from(f)));
    }
    if let Some((h, _)) = weather::found() {
        parts.push(format!("weather={h:x}"));
    }
    if let Some(v) = vehicle::found().filter(|v| !super::pins::pinned_vehicle(v)) {
        parts.push(format!(
            "vehicle={:x}:{}:{:x}:{:x}:{:x}",
            v.create, v.slots, v.model, v.request, v.loaded
        ));
    }
    if let Some(h) = clock::found() {
        parts.push(format!("pause={h:x}"));
    }
    if let Some((h, on)) = god::found() {
        parts.push(format!("god={h:x}:{on}"));
    }
    if let Some((s, n, f, g)) = ped::heading_found() {
        parts.push(format!("heading={s:x}:{n}:{}:{g:x}", u8::from(f)));
    }
    if let Some((h, g)) = ped::weapon_found() {
        parts.push(format!("weapon={h:x}:{g:x}"));
    }
    if let Some(h) = ped::seat_found() {
        parts.push(format!("seat={h:x}"));
    }
    if let Some(p) = pedspawn::found() {
        parts.push(format!("ped={:x}:{:x}", p.create, p.model));
    }
    let faults = super::faulted_list();
    if !faults.is_empty() {
        let f: Vec<String> = faults.iter().map(|h| format!("{h:x}")).collect();
        parts.push(format!("faults={}", f.join(",")));
    }
    parts.join(";")
}

/// Takes the finds in `v`; returns a line per part (taken, or why not).
pub fn apply(v: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for part in v.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let Some((key, rest)) = part.split_once('=') else {
            lines.push(format!("found {part}: ignored (no =)"));
            continue;
        };
        let f: Vec<&str> = rest.split(':').collect();
        let ok = match (key.trim(), f.as_slice()) {
            ("tp", [h, n]) => hex(h).zip(slots(n)).filter(|(_, n)| *n >= 4).map(|(h, n)| {
                teleport::set_native(h, n);
            }),
            ("health", [h, n, fl]) => (|| {
                stats::set_health_found(hex(h)?, slots(n)?, flag(fl)?);
                Some(())
            })(),
            ("armour", [h, n, fl, g]) => (|| {
                stats::set_armour_found(hex(h)?, slots(n)?, flag(fl)?, hex(g)?);
                Some(())
            })(),
            ("wanted", [h, n, fl, g]) => (|| {
                stats::set_wanted_found(hex(h)?, slots(n)?, flag(fl)?, hex(g)?);
                Some(())
            })(),
            ("weather", [h]) => hex(h).filter(|&h| weather::set_found(h)).map(|_| ()),
            ("vehicle", [c, n, m, r, l]) => (|| {
                vehicle::set_found(vehicle::Found {
                    create: hex(c)?,
                    slots: slots(n)?,
                    model: u32::try_from(hex(m)?).ok()?,
                    request: hex(r)?,
                    loaded: hex(l)?,
                });
                Some(())
            })(),
            ("pause", [h]) => hex(h).filter(|&h| clock::set_found(h)).map(|_| ()),
            ("heading", [s, n, fl, g]) => (|| {
                ped::set_heading_found(hex(s)?, slots(n)?, flag(fl)?, hex(g)?);
                Some(())
            })(),
            ("weapon", [h, g]) => (|| {
                ped::set_weapon_found(hex(h)?, hex(g)?);
                Some(())
            })(),
            ("seat", [h]) => hex(h).map(ped::set_seat_found),
            ("ped", [c, m]) => (|| {
                pedspawn::set_found(pedspawn::found_of(hex(c)?, u32::try_from(hex(m)?).ok()?)?);
                Some(())
            })(),
            ("faults", [list]) => list
                .split(',')
                .map(hex)
                .collect::<Option<Vec<u64>>>()
                .map(|v| v.into_iter().for_each(super::add_faulted)),
            ("god", [h, on]) => (|| {
                let on = u8::from(flag(on)?);
                god::set_found(hex(h)?, on).then_some(())
            })(),
            _ => None,
        };
        lines.push(match ok {
            Some(()) => format!("found {part}: taken"),
            None => format!("found {part}: ignored (bad value)"),
        });
    }
    lines
}

/// The finds file: `VICTORY_MOD_MENU_FOUND_FILE`, else `%LOCALAPPDATA%\victory\trainer_found.txt`.
pub fn file() -> Option<std::path::PathBuf> {
    file_from(|k| std::env::var_os(k))
}

fn file_from(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    match env("VICTORY_MOD_MENU_FOUND_FILE") {
        Some(p) if !p.is_empty() => Some(p.into()),
        _ => env("LOCALAPPDATA").map(|b| {
            std::path::PathBuf::from(b)
                .join("victory")
                .join("trainer_found.txt")
        }),
    }
}

/// The marker of the candidate a probing finder is trying (`<finds file>.trying`): written before
/// each setter try and removed when the pass ends, so a crash the guard cannot catch (a native that
/// corrupts game state and the title faults later on its own thread, part AF box 6) leaves the
/// culprit's hash behind; the next start adds it to the faults ([`take_trying`]).
pub fn trying_file() -> Option<std::path::PathBuf> {
    file().map(|f| f.with_extension("trying"))
}

/// Sets (`Some`) or clears (`None`) the marker; best effort.
pub fn trying(hash: Option<u64>) {
    static LAST: std::sync::Mutex<Option<u64>> = std::sync::Mutex::new(None);
    // Unit tests never touch the real marker: a stale one would fault a native in the next launch.
    if cfg!(test) {
        return;
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == hash {
        return;
    }
    *last = hash;
    let Some(p) = trying_file() else { return };
    let _ = match hash {
        Some(h) => std::fs::write(&p, format!("{h:x}")),
        None => std::fs::remove_file(&p),
    };
}

/// The hash a marker holds.
pub fn parse_trying(v: &str) -> Option<u64> {
    u64::from_str_radix(v.trim(), 16).ok().filter(|&h| h != 0)
}

/// At start: the candidate the last run was trying when it ended, removed from the disk and added
/// to the faults (a crash, or a run stopped mid-pass: either way it is not tried again).
pub fn take_trying() -> Option<u64> {
    let p = trying_file()?;
    let v = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    let h = parse_trying(&v)?;
    super::add_faulted(h);
    Some(h)
}

/// What start takes: the setting, else the finds file; with where it came from.
pub fn load() -> Option<(String, String)> {
    if let Some(v) = victory_core::settings::get(SETTING).filter(|v| !v.trim().is_empty()) {
        return Some((v, SETTING.into()));
    }
    let path = file()?;
    let v = std::fs::read_to_string(&path).ok()?;
    let v = v.trim().to_string();
    (!v.is_empty()).then(|| (v, path.display().to_string()))
}

/// Writes `line` to the finds file and, when there is one, the settings file. Fails only when
/// neither took it.
pub fn save(line: &str) -> Result<(), String> {
    let to_file = file()
        .ok_or_else(|| "no finds file (no LOCALAPPDATA)".to_string())
        .and_then(|p| {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, line).map_err(|e| format!("{}: {e}", p.display()))
        });
    let to_settings = victory_core::settings::set(SETTING, line)
        .map_err(|e| format!("{e:?}"))
        .and_then(|_| victory_core::settings::save().map_err(|e| e.to_string()));
    match (to_file, to_settings) {
        (Err(f), Err(s)) => Err(format!("file: {f}; settings: {s}")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_round_trip_through_the_setting() {
        let v = "tp=4a6560c618a11572:7;health=51:4:0;armour=52:3:1:62;wanted=99f1dcca3222b48b:3:0:b649eb465f68c63d;\
                 weather=5e2192a205c1c357;vehicle=c22a05a7045f73af:12:39da2754:b07552fe99d2dbbd:915253d05ec4541";
        let lines = apply(v);
        assert_eq!(lines.len(), 6);
        assert!(lines.iter().all(|l| l.ends_with(": taken")), "{lines:?}");
        // Other tests set the teleport native and the stats setters too (the same values for the
        // stats), so only the parts no other test touches are compared whole.
        let out = format();
        for part in [
            "armour=52:3:1:62",
            "wanted=99f1dcca3222b48b:3:0:b649eb465f68c63d",
            "weather=5e2192a205c1c357",
            "vehicle=c22a05a7045f73af:12:39da2754:b07552fe99d2dbbd:915253d05ec4541",
        ] {
            assert!(out.split(';').any(|p| p == part), "{part} in {out}");
        }
        assert_eq!(vehicle::found().unwrap().model, 0x39da_2754);
    }

    #[test]
    fn the_finds_file_is_named_by_its_variable_else_under_localappdata() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|p| p.0 == k)
                    .map(|p| std::ffi::OsString::from(p.1))
            }
        };
        assert_eq!(
            file_from(env(&[
                ("VICTORY_MOD_MENU_FOUND_FILE", "D:/f.txt"),
                ("LOCALAPPDATA", "C:/L")
            ])),
            Some("D:/f.txt".into())
        );
        assert_eq!(
            file_from(env(&[("LOCALAPPDATA", "C:/L")])),
            Some(
                std::path::PathBuf::from("C:/L")
                    .join("victory")
                    .join("trainer_found.txt")
            )
        );
        assert_eq!(file_from(env(&[])), None);
    }

    #[test]
    fn a_trying_marker_names_one_native() {
        assert_eq!(
            parse_trying("cb597bc119fc3bce\n"),
            Some(0xcb59_7bc1_19fc_3bce)
        );
        assert_eq!(parse_trying("0"), None);
        assert_eq!(parse_trying("not hex"), None);
        trying(Some(1));
        assert!(
            trying_file().is_none_or(|p| !p.exists() || std::fs::read_to_string(p).unwrap() != "1"),
            "tests never write the marker"
        );
    }

    #[test]
    fn bad_parts_are_ignored_one_by_one() {
        let lines = apply("tp=zz:7; weather=1234 ;health=51:4:2;nonsense;tp=4a6560c618a11572:2");
        assert_eq!(
            lines,
            vec![
                "found tp=zz:7: ignored (bad value)",
                "found weather=1234: ignored (bad value)",
                "found health=51:4:2: ignored (bad value)",
                "found nonsense: ignored (no =)",
                "found tp=4a6560c618a11572:2: ignored (bad value)",
            ]
        );
    }
}
