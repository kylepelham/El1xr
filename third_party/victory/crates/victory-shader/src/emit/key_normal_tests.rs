use super::*;
use std::collections::HashMap;
use std::ffi::OsString;

fn bytes(set: &[(&str, &str)], on: bool) -> Vec<u8> {
    let set: HashMap<&str, OsString> = set.iter().map(|&(n, v)| (n, OsString::from(v))).collect();
    let mut out = Vec::new();
    switches(&mut out, |name| set.get(name).cloned(), on);
    out
}

#[test]
fn the_build_script_reads_the_switches_as_the_code_does() {
    assert_eq!(
        kind("VICTORY_MEET_PRUNE"),
        Some('T'),
        "var(..).is_ok_and(|v| v.trim() == \"1\")"
    );
    assert_eq!(kind("VICTORY_WAVE_COLLAPSE"), Some('T'));
    assert_eq!(
        kind("VICTORY_LDS_PRIVATE"),
        Some('1'),
        "var_os(..).is_some_and(|v| v == \"1\")"
    );
    assert_eq!(kind("VICTORY_U32_CLAMP"), Some('T'), "an ISA fix");
    assert_eq!(kind("VICTORY_EMIT_DUMP"), Some('t'), "named only in tests");
    assert_eq!(kind("VICTORY_SHADER_OPT"), None, "a number: kept raw");
    assert_eq!(
        kind("VICTORY_WAVE_WIDE"),
        None,
        "read more than one way: kept raw"
    );
    assert_eq!(kind_in("A=1,B=T", "B"), Some('T'));
    assert_eq!(kind_in("A=1,B=T", "C"), None);
}

#[test]
fn every_diagnostic_switch_is_one_the_translator_names() {
    let names: Vec<&str> = env!("VICTORY_SHADER_SWITCHES").split(',').collect();
    for d in DIAG {
        assert!(names.contains(d), "{d}");
    }
}

/// Unset and spelt-out defaults key alike with the switch on, and only then; a real change
/// keys apart either way; with nothing set the switch changes no byte.
#[test]
fn a_default_keys_as_unset_and_a_change_does_not() {
    let unset = bytes(&[], true);
    assert_eq!(
        unset,
        bytes(&[], false),
        "nothing set: the same key on and off"
    );
    for default in [
        &[("VICTORY_MEET_PRUNE", "0")][..],
        &[("VICTORY_WAVE_COLLAPSE", "0")],
        &[("VICTORY_LDS_PRIVATE", "0")],
        &[("VICTORY_U32_CLAMP", "off")],
        &[("VICTORY_WAVE_WHY", "1"), ("VICTORY_SHADER_CENSUS", "1")],
        &[
            ("VICTORY_EMIT_DUMP", "x"),
            ("VICTORY_SHADER_KEY_NORMAL", "1"),
        ],
    ] {
        assert!(bytes(default, true) == unset, "{default:?} on");
        assert!(bytes(default, false) != unset, "{default:?} off");
    }
    for change in [
        &[("VICTORY_MEET_PRUNE", "1")][..],
        &[("VICTORY_MEET_PRUNE", " 1 ")],
        &[("VICTORY_LDS_PRIVATE", "1")],
        &[("VICTORY_SHADER_OPT", "0")],
        &[("VICTORY_WAVE_WIDE", "0")],
    ] {
        assert!(bytes(change, true) != unset, "{change:?} on");
        assert!(bytes(change, false) != unset, "{change:?} off");
    }
    assert_eq!(
        bytes(&[("VICTORY_MEET_PRUNE", " 1 ")], true),
        bytes(&[("VICTORY_MEET_PRUNE", "1")], true)
    );
    assert_ne!(
        bytes(&[("VICTORY_LDS_PRIVATE", " 1")], true),
        bytes(&[("VICTORY_LDS_PRIVATE", "1")], true),
        "exactly \"1\""
    );
}

/// The programs [`DIAG`]'s switches are checked on, as DXIL hashes (or the error).
#[cfg(windows)]
fn corpus() -> Vec<String> {
    use super::super::descriptor_tests::native_of;
    let mut wave64 = native_of(&[], 8, 0);
    wave64.wave64 = true;
    [native_of(&[], 8, 0), native_of(&[], 4, 16), wave64]
        .iter()
        .map(|n| {
            let run =
                std::panic::catch_unwind(|| super::super::descriptor_tests::translate(n).dxil);
            match run {
                Ok(dxil) => format!("{}", blake3::hash(&dxil)),
                Err(_) => "refused".into(),
            }
        })
        .collect()
}

/// Writes [`corpus`] to `VICTORY_KEY_NORMAL_PROBE` when set (a run of this test binary under
/// one diagnostic switch, from [`diagnostic_switches_leave_the_dxil_as_it_is`]).
#[cfg(windows)]
#[test]
fn dxil_probe() {
    if let Some(out) = std::env::var_os("VICTORY_KEY_NORMAL_PROBE") {
        std::fs::write(out, corpus().join("\n")).unwrap();
    }
}

/// Each of [`DIAG`] set (the translator reads them once a run, so in a run of its own) gives
/// the same DXIL as none.
#[cfg(windows)]
#[test]
fn diagnostic_switches_leave_the_dxil_as_it_is() {
    let exe = std::env::current_exe().unwrap();
    let dir = std::env::temp_dir().join(format!("victory_key_normal_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let probe = |switch: Option<&str>| {
        let out = dir.join(switch.unwrap_or("none"));
        let mut cmd = std::process::Command::new(&exe);
        cmd.args([
            "--exact",
            "emit::key_normal::tests::dxil_probe",
            "--test-threads",
            "1",
        ]);
        cmd.env("VICTORY_KEY_NORMAL_PROBE", &out);
        for d in DIAG {
            cmd.env_remove(d);
        }
        if let Some(s) = switch {
            cmd.env(s, "1");
        }
        let status = cmd.output().unwrap();
        assert!(
            status.status.success(),
            "{switch:?}: {}",
            String::from_utf8_lossy(&status.stdout)
        );
        std::fs::read_to_string(&out).unwrap()
    };
    let base = probe(None);
    assert!(
        base.lines().any(|l| l != "refused"),
        "the corpus translates: {base}"
    );
    for d in DIAG {
        assert_eq!(probe(Some(d)), base, "{d} changed the DXIL");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// (defaultsoff #510) The switches' part of the key for the launcher's tuned set: with the
/// translator switches that were on unless `0` now spelt out (`=1`), it is byte for byte what
/// the build before keyed for the set that left them unset; `0` keys as it did, and unset
/// (now off) keys as `0` did.
#[test]
fn the_launchers_set_keys_as_before_the_defaults_went_off() {
    // The build before: each switch read as `build.rs` found it then; LIVE_QUADS had no name.
    let old = |set: &HashMap<&str, OsString>, on: bool| {
        let mut out = Vec::new();
        for name in env!("VICTORY_SHADER_SWITCHES").split(',').filter(|n| !n.is_empty()) {
            if crate::emit::was_on::NEW.contains(&name) {
                continue;
            }
            out.extend_from_slice(name.as_bytes());
            out.push(b'=');
            let kind = crate::emit::was_on::before(name).unwrap_or_else(|| kind(name));
            let value = set.get(name).cloned();
            let value = if on { normal(DIAG.contains(&name), kind, value) } else { value };
            if let Some(value) = value {
                out.extend_from_slice(value.as_encoded_bytes());
            }
            out.push(0);
        }
        out
    };
    let names: Vec<&str> = env!("VICTORY_SHADER_SWITCHES").split(',').collect();
    for (n, _) in crate::emit::was_on::WAS_ON {
        assert!(names.contains(n), "{n} is a switch the translator names");
    }
    assert!(names.contains(&"VICTORY_LIVE_QUADS"));
    // The launcher before (lancer_victory.ps1): of these it set only two.
    let before: HashMap<&str, OsString> =
        [("VICTORY_WAVE_LDS_LOOSE", "0"), ("VICTORY_NAN_SCRUB", "1"), ("VICTORY_SHADER_KEY_NORMAL", "1")]
            .into_iter()
            .map(|(n, v)| (n, OsString::from(v)))
            .collect();
    let mut after = before.clone();
    for (n, _) in crate::emit::was_on::WAS_ON {
        after.entry(*n).or_insert_with(|| OsString::from("1"));
    }
    after.insert("VICTORY_LIVE_QUADS", OsString::from("1"));
    let new = |set: &HashMap<&str, OsString>, on: bool| {
        let mut out = Vec::new();
        switches(&mut out, |name| set.get(name).cloned(), on);
        out
    };
    assert_eq!(new(&after, true), old(&before, true), "the launcher's set, key normal on");
    // Key normal off (not the launcher's way): `=1` keys as unset did before, which is what a
    // run that left it unset made (the old launcher's NAN_SCRUB=1 keyed apart then too).
    let mut unset_before = before.clone();
    unset_before.remove("VICTORY_NAN_SCRUB");
    let (a, b) = (new(&after, false), old(&unset_before, false));
    let diff: Vec<_> = a.split(|&c| c == 0).zip(b.split(|&c| c == 0)).filter(|(x, y)| x != y).map(|(x, y)| (String::from_utf8_lossy(x).into_owned(), String::from_utf8_lossy(y).into_owned())).take(3).collect();
    assert_eq!(a, b, "the launcher's set, key normal off: {diff:?}");
    // Each switch turned off (`0`) keys as `0` did, and unset now keys as `0` did.
    for (n, _) in crate::emit::was_on::WAS_ON.iter().copied().chain([("VICTORY_LIVE_QUADS", None)]) {
        let mut off = after.clone();
        off.insert(n, OsString::from("0"));
        let mut unset = after.clone();
        unset.remove(n);
        let mut was_off = before.clone();
        was_off.insert(n, OsString::from("0"));
        if n == "VICTORY_LIVE_QUADS" {
            // It had no switch: off is a translation the build before never made.
            assert_ne!(new(&off, true), old(&before, true));
            assert_eq!(new(&off, true), new(&unset, true), "{n}");
            continue;
        }
        assert_eq!(new(&off, true), old(&was_off, true), "{n}=0");
        assert_eq!(new(&unset, true), old(&was_off, true), "{n} unset");
        if after[n] != "0" {
            assert_ne!(new(&unset, true), new(&after, true), "{n} off keys apart from on");
        }
    }
}
