//! (bootfast) `VICTORY_TRAINER_TP_CLEAR_TASKS` (live, default 0): a script or menu teleport
//! first ends what the player is doing in place. On the house_spawn save the player often
//! starts in a scenario at -2347.4,-5534.0 or -2349.6,-5528.5 (z 7.0). A teleport sent in the
//! first seconds after the world loads is undone 1-8 s later: the player is put back about
//! 35 m away beside where they started, and gpud teleports and settles again (13 requests a
//! day). A spawn standing at -2353.7,-5527.4 (z 6.4) never put the player back.
//! - 1: when `IS_PED_USING_ANY_SCENARIO` says the player is in one, `CLEAR_PED_TASKS_IMMEDIATELY`
//!   ends it before the move;
//! - 2: clears the player's tasks before every teleport.
//!
//! Both natives are named by openrage's 1.0.2.1 list (MIT, `natives-gta6-merged.json`); a ped
//! is two argument slots, as `PLAYER_PED_ID` returns it.

use super::teleport::Native;

pub const VAR: &str = "VICTORY_TRAINER_TP_CLEAR_TASKS";

/// `IS_PED_USING_ANY_SCENARIO(ped, bool)` -> BOOL.
pub const NATIVE_USING_ANY_SCENARIO: u64 = 0x7f07_aebc_a854_b5cf;
/// `CLEAR_PED_TASKS_IMMEDIATELY(ped, bool, resetCrouch)`.
pub const NATIVE_CLEAR_TASKS_NOW: u64 = 0x834c_df67_555c_b075;

fn mode() -> u64 {
    static MODE: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_TRAINER_TP_CLEAR_TASKS", mode_of);
    MODE.get()
}

fn mode_of(value: Option<&str>) -> u64 {
    match value.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

/// Before a teleport of `ped`: with the switch on, reads whether the player is in a scenario
/// and clears their tasks as the mode says. `None` with the switch off; else whether they were
/// in a scenario (`None` inside when the read failed) and whether the tasks were cleared.
pub fn before_teleport(call: &mut Native, ped: [u64; 2]) -> Option<(Option<bool>, bool)> {
    before_teleport_in(mode(), call, ped)
}

fn before_teleport_in(
    mode: u64,
    call: &mut Native,
    ped: [u64; 2],
) -> Option<(Option<bool>, bool)> {
    if mode == 0 {
        return None;
    }
    let using = call(NATIVE_USING_ANY_SCENARIO, &[ped[0], ped[1], 0]).map(|r| r[0] as u32 != 0);
    let clear = mode == 2 || using == Some(true);
    let cleared = clear && call(NATIVE_CLEAR_TASKS_NOW, &[ped[0], ped[1], 0, 0]).is_some();
    tracing::info!(
        "mod menu: teleport: scenario={} tasks {} ({VAR}={mode})",
        using.map_or("?", |u| if u { "1" } else { "0" }),
        if cleared {
            "cleared"
        } else if clear {
            "not cleared (the call failed)"
        } else {
            "left"
        }
    );
    Some((using, cleared))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_is_off_unless_one_or_two() {
        assert_eq!(mode_of(None), 0);
        assert_eq!(mode_of(Some("1")), 1);
        assert_eq!(mode_of(Some(" 2 ")), 2);
        assert_eq!(mode_of(Some("3")), 0);
        assert_eq!(mode_of(Some("on")), 0);
        victory_core::settings::check_live(VAR, "2", mode, 0, 2);
    }

    #[test]
    fn a_scenario_is_cleared_before_the_move_and_nothing_is_called_when_off() {
        let ped = [0x11, 0x22];
        for (using, mode, called) in [
            (
                1u64,
                1u64,
                vec![NATIVE_USING_ANY_SCENARIO, NATIVE_CLEAR_TASKS_NOW],
            ),
            (0, 1, vec![NATIVE_USING_ANY_SCENARIO]),
            (
                0,
                2,
                vec![NATIVE_USING_ANY_SCENARIO, NATIVE_CLEAR_TASKS_NOW],
            ),
        ] {
            let mut seen = Vec::new();
            let mut call = |h: u64, a: &[u64]| -> Option<[u64; 4]> {
                assert_eq!(&a[..2], &ped, "the ped, two slots");
                seen.push(h);
                Some([
                    if h == NATIVE_USING_ANY_SCENARIO {
                        using
                    } else {
                        0
                    },
                    0,
                    0,
                    0,
                ])
            };
            let got = before_teleport_in(mode, &mut call, ped);
            assert_eq!(got, Some((Some(using == 1), called.len() == 2)));
            assert_eq!(seen, called, "{using} {mode}");
        }
        let mut call = |_: u64, _: &[u64]| -> Option<[u64; 4]> { panic!("off calls nothing") };
        assert_eq!(before_teleport_in(0, &mut call, ped), None);
    }
}
