//! (racefix, #57) `VICTORY_WORKING_SET_FLOOR=<GB|auto>` (Restart; off by default): a hard
//! minimum working set (`SetProcessWorkingSetSizeEx` with `QUOTA_LIMITS_HARDWS_MIN_ENABLE`),
//! so the system's trimmer cannot take the game's hot pages when the PC runs short of RAM.
//!
//! Run b5aa `03_ff`: other programs took the PC's free RAM down to 4.6 GB, Windows trimmed
//! the game's working set from 21.3 to 19.0 GB, and from then on every guard VirtualProtect /
//! VirtualQuery and page touch faulted (one refresh task 7.6 s, 2 fps for the rest of the run).
//!
//! `<GB>`: that floor at once (capped to leave [`OS_RESERVE`] of physical RAM). `auto`: once the
//! world has run for [`AUTO_SAMPLES`] ram lines (about 20 s), [`AUTO_SHARE`] of the largest working
//! set seen then, with the same cap. `SeIncreaseWorkingSetPrivilege` (held by ordinary users) is
//! enabled first. A floor the system refuses (`ERROR_NO_SYSTEM_RESOURCES` and the like) is asked
//! again three quarters as large, down to [`MIN_FLOOR`]; if no hard floor is had, a soft one
//! (no flags: the trimmer prefers to leave it) is tried at the size asked. Logged as
//! `working set floor: asked=X GB got=Y GB (hard|soft)` or why it was refused; the ram line ends
//! with the floor held and the lowest working set since.
//!
//! Measured unelevated on the RTX 5090 PC (64 GB, 10 GB free): hard floors of 1 to 24 GB were
//! all granted with the privilege enabled (the floor keeps pages once touched; it does not make
//! them resident at once). A minimum equal to the maximum is refused (ERROR_INVALID_PARAMETER), so
//! the soft maximum asked sits above it ([`soft_max`]).
//!
//! Locking hot regions instead (`VirtualLock` of title memory guards, upload and staging,
//! host copies) is not done: locked pages count against this same minimum working set, so where
//! the floor is refused locking is refused too, and where the floor is had it already keeps them.

use std::sync::Mutex;

const GIB: u64 = 1 << 30;
/// Physical RAM always left for the OS and other programs.
pub(crate) const OS_RESERVE: u64 = 6 * GIB;
/// Below this a floor is not worth asking for.
pub(crate) const MIN_FLOOR: u64 = GIB;
/// `auto`: the share of the steady working set kept, in percent.
pub(crate) const AUTO_SHARE: u64 = 90;
/// `auto`: ram lines (one every five seconds) in the world before sizing.
pub(crate) const AUTO_SAMPLES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    Off,
    Bytes(u64),
    Auto,
}

/// The switch's value: empty, `0` or `off` is off.
pub(crate) fn parse(value: Option<&str>) -> Result<Mode, String> {
    let v = value.unwrap_or("").trim();
    if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") {
        return Ok(Mode::Off);
    }
    if v.eq_ignore_ascii_case("auto") {
        return Ok(Mode::Auto);
    }
    match v.parse::<f64>() {
        Ok(gb) if gb.is_finite() && gb > 0.0 => Ok(Mode::Bytes((gb * GIB as f64) as u64)),
        _ => Err(format!(
            "VICTORY_WORKING_SET_FLOOR={v}: not a size in GB or auto"
        )),
    }
}

/// The floor to ask for: `want` capped to leave [`OS_RESERVE`] of `total_phys`; refused under
/// [`MIN_FLOOR`].
pub(crate) fn size(want: u64, total_phys: u64) -> Result<u64, String> {
    let cap = total_phys.saturating_sub(OS_RESERVE);
    let floor = want.min(cap);
    if floor < MIN_FLOOR {
        return Err(format!(
            "{:.1} GB wanted, but {:.1} GB of RAM leaves {:.1} GB after the {:.0} GB kept for the OS",
            gb(want),
            gb(total_phys),
            gb(cap),
            gb(OS_RESERVE)
        ));
    }
    Ok(floor)
}

/// `auto`: [`AUTO_SHARE`] of the steady working set.
pub(crate) fn auto_want(steady_ws: u64) -> u64 {
    steady_ws / 100 * AUTO_SHARE
}

/// Sizes to try, largest first: three quarters each time, down to [`MIN_FLOOR`].
pub(crate) fn tries(floor: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut at = floor;
    while at >= MIN_FLOOR {
        out.push(at);
        at = at / 4 * 3;
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Got {
    Hard(u64),
    Soft(u64),
    Refused(u32),
}

/// Asks `set(bytes, hard)` (an OS error on failure) for a hard floor at each of [`tries`], then a
/// soft one at `floor`.
pub(crate) fn apply_with(floor: u64, mut set: impl FnMut(u64, bool) -> Result<(), u32>) -> Got {
    let mut last = 0;
    for at in tries(floor) {
        match set(at, true) {
            Ok(()) => return Got::Hard(at),
            Err(e) => last = e,
        }
    }
    match set(floor, false) {
        Ok(()) => Got::Soft(floor),
        Err(e) => Got::Refused(if e != 0 { e } else { last }),
    }
}

/// What a refusal's OS error means, for the log.
pub(crate) fn why(err: u32) -> &'static str {
    match err {
        1450 => "the system cannot keep that much resident (ERROR_NO_SYSTEM_RESOURCES)",
        1453 => "over the working set quota (ERROR_WORKING_SET_QUOTA)",
        1314 => "SeIncreaseWorkingSetPrivilege not held (ERROR_PRIVILEGE_NOT_HELD)",
        5 => "access denied",
        87 => "a size the system does not take (ERROR_INVALID_PARAMETER)",
        _ => "refused by the system",
    }
}

/// What enabling the privilege gave, for the log.
pub(crate) fn privilege_note(result: Result<(), u32>) -> &'static str {
    match result {
        Ok(()) => "privilege enabled",
        Err(1300) => "privilege not held by this account (ERROR_NOT_ALL_ASSIGNED), asking anyway",
        Err(_) => "privilege could not be enabled, asking anyway",
    }
}

/// The floor's state across ram lines.
#[derive(Debug)]
pub(crate) struct Floor {
    mode: Mode,
    seen: Vec<u64>,
    decided: bool,
    pub(crate) held: Option<Got>,
    lowest_after: Option<u64>,
}

impl Floor {
    pub(crate) fn new(mode: Mode) -> Floor {
        Floor {
            mode,
            seen: Vec::new(),
            decided: false,
            held: None,
            lowest_after: None,
        }
    }

    /// One ram line: the floor to ask for now (once), or the reason it is not asked; None while
    /// waiting (or off, or done).
    pub(crate) fn tick(
        &mut self,
        in_world: bool,
        ws: u64,
        total_phys: u64,
    ) -> Option<Result<u64, String>> {
        if self.decided {
            self.lowest_after = Some(self.lowest_after.map_or(ws, |l| l.min(ws)));
            return None;
        }
        let want = match self.mode {
            Mode::Off => return None,
            Mode::Bytes(b) => b,
            Mode::Auto => {
                if !in_world {
                    return None;
                }
                self.seen.push(ws);
                if self.seen.len() < AUTO_SAMPLES {
                    return None;
                }
                auto_want(self.seen.iter().copied().max().unwrap_or(0))
            }
        };
        self.decided = true;
        self.lowest_after = Some(ws);
        Some(size(want, total_phys))
    }

    /// The ram line's part, else nothing.
    pub(crate) fn line(&self) -> String {
        let lowest = self.lowest_after.map_or(String::new(), |l| {
            format!(", working set lowest since {} MB", l >> 20)
        });
        match &self.held {
            None if self.decided => format!("; working set floor refused{lowest}"),
            None => String::new(),
            Some(Got::Hard(b)) => format!("; working set floor {} MB held (hard){lowest}", b >> 20),
            Some(Got::Soft(b)) => format!("; working set floor {} MB held (soft){lowest}", b >> 20),
            Some(Got::Refused(e)) => format!("; working set floor refused (os error {e}){lowest}"),
        }
    }
}

fn gb(b: u64) -> f64 {
    b as f64 / GIB as f64
}

static STATE: Mutex<Option<Floor>> = Mutex::new(None);

/// From each ram line: `ws` the process's working set, `total_phys` the PC's RAM.
pub(crate) fn tick(ws: u64, total_phys: u64) {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let floor = state.get_or_insert_with(|| {
        let mode = parse(std::env::var("VICTORY_WORKING_SET_FLOOR").ok().as_deref())
            .unwrap_or_else(|e| {
                tracing::warn!("working set floor: {e}; off");
                Mode::Off
            });
        Floor::new(mode)
    });
    let Some(asked) = floor.tick(crate::load_rate::in_world(), ws, total_phys) else {
        return;
    };
    match asked {
        Err(e) => {
            tracing::warn!("working set floor (VICTORY_WORKING_SET_FLOOR): not asked: {e}");
            floor.held = Some(Got::Refused(0));
        }
        Ok(bytes) => {
            let note = privilege_note(enable_privilege());
            let got = apply_with(bytes, set_floor);
            match &got {
                Got::Hard(b) | Got::Soft(b) => tracing::info!(
                    "working set floor: asked={:.1} GB got={:.1} GB ({}; working set {:.1} GB, RAM {:.1} GB; {note})",
                    gb(bytes),
                    gb(*b),
                    if matches!(got, Got::Hard(_)) {
                        "hard"
                    } else {
                        "soft"
                    },
                    gb(ws),
                    gb(total_phys)
                ),
                Got::Refused(e) => tracing::warn!(
                    "working set floor: asked={:.1} GB got=0 GB: {} (os error {e}; {note})",
                    gb(bytes),
                    why(*e)
                ),
            }
            floor.held = Some(got);
        }
    }
}

/// The ram line's part (`VICTORY_WORKING_SET_FLOOR`), else nothing.
pub(crate) fn line() -> String {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(String::new(), Floor::line)
}

/// Enables `SeIncreaseWorkingSetPrivilege` in this process's token; `Err(1300)` when the account
/// does not hold it.
pub(crate) fn enable_privilege() -> Result<(), u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID};
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_INC_WORKING_SET_NAME,
        SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: our own process's pseudo handle and an out handle.
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    } == 0
    {
        // SAFETY: plain call.
        return Err(unsafe { GetLastError() });
    }
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: a constant privilege name and an out LUID.
    let result =
        if unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_INC_WORKING_SET_NAME, &mut luid) }
            == 0
        {
            // SAFETY: plain call.
            Err(unsafe { GetLastError() })
        } else {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            // SAFETY: the token we opened and a filled structure; no previous state asked for.
            let ok = unsafe {
                AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut())
            };
            // SAFETY: plain call; AdjustTokenPrivileges succeeds with ERROR_NOT_ALL_ASSIGNED when the
            // privilege is not held.
            let err = unsafe { GetLastError() };
            if ok == 0 || err != 0 {
                Err(err)
            } else {
                Ok(())
            }
        };
    // SAFETY: the token we opened.
    unsafe { CloseHandle(token) };
    result
}

/// The (soft) maximum asked beside a minimum: the system refuses a minimum equal to the maximum
/// (ERROR_INVALID_PARAMETER, seen with a hard 1 GB floor and an equal maximum).
pub(crate) fn soft_max(min: u64) -> u64 {
    min + (min / 4).max(256 << 20)
}

/// One ask of the system: a hard (or soft) minimum working set of `bytes`.
fn set_floor(bytes: u64, hard: bool) -> Result<(), u32> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Memory::{
        QUOTA_LIMITS_HARDWS_MAX_DISABLE, QUOTA_LIMITS_HARDWS_MIN_ENABLE, SetProcessWorkingSetSizeEx,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let flags = if hard {
        QUOTA_LIMITS_HARDWS_MIN_ENABLE | QUOTA_LIMITS_HARDWS_MAX_DISABLE
    } else {
        0
    };
    let (min, max) = (bytes as usize, soft_max(bytes) as usize);
    // SAFETY: our own process; the maximum is soft (MAX_DISABLE) and above the minimum.
    if unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), min, max, flags) } == 0 {
        // SAFETY: plain call.
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_off_sizes_and_auto() {
        assert_eq!(parse(None), Ok(Mode::Off));
        for off in ["", " ", "0", "off", "OFF"] {
            assert_eq!(parse(Some(off)), Ok(Mode::Off), "{off:?}");
        }
        assert_eq!(parse(Some("auto")), Ok(Mode::Auto));
        assert_eq!(parse(Some(" AUTO ")), Ok(Mode::Auto));
        assert_eq!(parse(Some("16")), Ok(Mode::Bytes(16 * GIB)));
        assert_eq!(parse(Some("1.5")), Ok(Mode::Bytes(3 * GIB / 2)));
        for bad in ["-4", "lots", "nan", "inf"] {
            assert!(parse(Some(bad)).is_err(), "{bad:?}");
        }
    }

    /// The cap leaves 6 GB to the OS; too little RAM is refused, never a floor under 1 GB.
    #[test]
    fn sizing_leaves_the_os_its_share() {
        assert_eq!(size(20 * GIB, 64 * GIB), Ok(20 * GIB));
        assert_eq!(size(40 * GIB, 32 * GIB), Ok(26 * GIB));
        assert_eq!(size(20 * GIB, 16 * GIB), Ok(10 * GIB));
        assert!(
            size(20 * GIB, 6 * GIB)
                .unwrap_err()
                .contains("kept for the OS")
        );
        assert!(size(20 * GIB, 7 * GIB - 1).is_err());
        assert!(size(GIB / 2, 64 * GIB).is_err());
        // auto: 90% of the steady working set (03_ff: 21.3 GB -> 19.2 GB).
        let steady = (21.3 * GIB as f64) as u64;
        let want = auto_want(steady);
        assert!((gb(want) - 19.17).abs() < 0.01, "{}", gb(want));
        // A 32 GB machine with the game at 22 GB: 19.8 GB floor, 12.2 GB left.
        assert_eq!(size(auto_want(22 * GIB), 32 * GIB), Ok(auto_want(22 * GIB)));
    }

    #[test]
    fn the_maximum_sits_above_the_minimum() {
        assert_eq!(soft_max(GIB), GIB + (256 << 20));
        assert_eq!(soft_max(16 * GIB), 20 * GIB);
    }

    #[test]
    fn tries_shrink_by_quarters_down_to_the_minimum() {
        let t = tries(16 * GIB);
        assert_eq!(t[0], 16 * GIB);
        assert_eq!(t[1], 12 * GIB);
        assert_eq!(t[2], 9 * GIB);
        assert!(t.windows(2).all(|w| w[1] < w[0]));
        assert!(*t.last().unwrap() >= MIN_FLOOR);
        assert!(tries(GIB / 2).is_empty());
    }

    /// A hard floor first, smaller each time the system refuses, then a soft one, then the error.
    #[test]
    fn refusals_step_down_then_fall_back_to_soft() {
        let mut asks = Vec::new();
        let got = apply_with(16 * GIB, |b, hard| {
            asks.push((b, hard));
            if hard && b > 10 * GIB {
                Err(1450)
            } else {
                Ok(())
            }
        });
        assert_eq!(got, Got::Hard(9 * GIB));
        assert_eq!(asks, [(16 * GIB, true), (12 * GIB, true), (9 * GIB, true)]);

        let got = apply_with(4 * GIB, |_, hard| if hard { Err(1314) } else { Ok(()) });
        assert_eq!(got, Got::Soft(4 * GIB));

        let got = apply_with(4 * GIB, |_, hard| if hard { Err(1450) } else { Err(1453) });
        assert_eq!(got, Got::Refused(1453));
        assert!(why(1453).contains("QUOTA"));
        assert!(why(1314).contains("SeIncreaseWorkingSetPrivilege"));
        assert!(why(9999).contains("refused"));
    }

    #[test]
    fn privilege_results_read_plainly() {
        assert_eq!(privilege_note(Ok(())), "privilege enabled");
        assert!(privilege_note(Err(1300)).contains("not held"));
        assert!(privilege_note(Err(5)).contains("asking anyway"));
        // The real token: enabled, or not held by this account; never anything else.
        match enable_privilege() {
            Ok(()) | Err(1300) => {}
            Err(e) => panic!("unexpected error enabling SeIncreaseWorkingSetPrivilege: {e}"),
        }
    }

    /// The real call on this test process: a 1 GB floor is had (hard, or soft where the system
    /// will not keep it hard), then let go.
    #[test]
    fn a_small_floor_is_had_by_this_process_and_let_go() {
        let privilege = enable_privilege();
        let got = apply_with(MIN_FLOOR, set_floor);
        eprintln!("working set floor test: {} -> {got:?}", privilege_note(privilege));
        assert!(matches!(got, Got::Hard(MIN_FLOOR) | Got::Soft(MIN_FLOOR)), "{got:?}");
        use windows_sys::Win32::System::Memory::{
            GetProcessWorkingSetSizeEx, QUOTA_LIMITS_HARDWS_MAX_DISABLE, QUOTA_LIMITS_HARDWS_MIN_DISABLE,
            SetProcessWorkingSetSizeEx,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let (mut min, mut max, mut flags) = (0usize, 0usize, 0u32);
        // SAFETY: our own process and out values.
        assert_ne!(unsafe { GetProcessWorkingSetSizeEx(GetCurrentProcess(), &mut min, &mut max, &mut flags) }, 0);
        assert_eq!(min as u64, MIN_FLOOR);
        // SAFETY: our own process; back to a small soft minimum.
        let back = unsafe {
            SetProcessWorkingSetSizeEx(
                GetCurrentProcess(),
                200 << 10,
                1380 << 10,
                QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_DISABLE,
            )
        };
        assert_ne!(back, 0);
    }

    /// `<GB>` is asked at the first ram line; `auto` after four in the world, from the largest
    /// working set seen; off never; each once.
    #[test]
    fn the_floor_is_asked_once_at_the_right_line() {
        let mut off = Floor::new(Mode::Off);
        assert!(off.tick(true, 20 * GIB, 64 * GIB).is_none());
        assert_eq!(off.line(), "");

        let mut fixed = Floor::new(Mode::Bytes(12 * GIB));
        assert_eq!(fixed.tick(false, 2 * GIB, 64 * GIB), Some(Ok(12 * GIB)));
        assert!(fixed.tick(true, 20 * GIB, 64 * GIB).is_none());

        let mut auto = Floor::new(Mode::Auto);
        assert!(
            auto.tick(false, 30 * GIB, 64 * GIB).is_none(),
            "loading lines do not count"
        );
        for ws in [18, 21, 20] {
            assert!(auto.tick(true, ws * GIB, 64 * GIB).is_none());
        }
        assert_eq!(
            auto.tick(true, 19 * GIB, 64 * GIB),
            Some(Ok(auto_want(21 * GIB)))
        );
        assert!(auto.tick(true, 17 * GIB, 64 * GIB).is_none());
        auto.held = Some(Got::Hard(auto_want(21 * GIB)));
        auto.tick(true, 18 * GIB, 64 * GIB);
        assert_eq!(
            auto.line(),
            format!(
                "; working set floor {} MB held (hard), working set lowest since 17408 MB",
                auto_want(21 * GIB) >> 20
            )
        );

        let mut small = Floor::new(Mode::Auto);
        for _ in 0..AUTO_SAMPLES - 1 {
            small.tick(true, 20 * GIB, 8 * GIB);
        }
        assert!(
            small.tick(true, 20 * GIB, 6 * GIB).unwrap().is_err(),
            "a 6 GB PC is refused"
        );
        small.held = Some(Got::Refused(0));
        assert!(small.line().starts_with("; working set floor refused"));
    }
}
