//! (El1xr, rtbudget #460) `VICTORY_RT_BUDGET_GUARD=1|2` (restart, off by
//! default): `VICTORY_RAY_TRACING=on` on a card that cannot hold it turns
//! itself off at start.
//!
//! The structure builder's windows get a card side only while the card stays
//! under eight tenths of its budget (`victory_gpu::shadow::builder_windows`);
//! past that they get a CPU side and are snapshotted at every builder
//! submission (#396 r6: 12.6 GB a frame, 0.6 fps on the RTX 5090). A
//! tester's RTX 4070 Ti SUPER (13.6 GB budget) ran `on` at 1.5 fps with white
//! frost on the floors.
//!
//! What `on` needs, from our RTX 5090 runs (`reflectfix/dev`, peak of the
//! commit line's "the card's memory in use"): 13.8 to 15.6 GB with ray
//! tracing off (r1, r8, r12, r13, r19, r25 to r27), 20.7 to 24.0 GB with it
//! on (r7, r9, r14, r15, r18, r20 to r24): about [`BASE_MB`] plus the
//! preset's [`WINDOWS_MB`]. A smaller window budget does not help: the
//! windows stay 6 to 8 GB and what has no card side is snapshotted (r6 with
//! 2,048 MB: 0.6 fps). So `on` fits when that sum stays under eight tenths of
//! the card's budget ([`fits`]): a budget of [`needed_budget_mb`] or more
//! (the 5090's is 30,071 to 31,419 MB).
//!
//! When it does not fit and `VICTORY_RAY_TRACING_FORCE=1` is not set,
//! `settings::init_with` sets `VICTORY_RAY_TRACING=off` in the environment
//! (the settings file keeps `on`) and adds none of `on`'s switches; the log,
//! the menu's Ray tracing row and the overlay say why ([`note`]).

use std::sync::OnceLock;

/// The guard's switch: `1` judges at start and warns once on a snapshot
/// storm while running; `2` also turns the structure builder off then.
pub const GUARD: &str = "VICTORY_RT_BUDGET_GUARD";

/// Keeps `on` on a card the guard judges too small.
pub const FORCE: &str = "VICTORY_RAY_TRACING_FORCE";

/// The card's memory the game holds with ray tracing off, in MB (the
/// 5090's peaks: 13.8 to 15.6 GB, most near 14.6).
pub const BASE_MB: u64 = 14_336;

/// The card's memory the structure builder's windows take with `on`, in MB
/// (`on`'s `VICTORY_BVH_CARD_WINDOWS_MB`).
pub const WINDOWS_MB: u64 = 8_192;

/// What `on` holds on the card, in MB.
pub const fn need_mb() -> u64 {
    BASE_MB + WINDOWS_MB
}

/// The smallest card budget `on` fits in, in MB: [`need_mb`] at eight
/// tenths of it.
pub const fn needed_budget_mb() -> u64 {
    need_mb().div_ceil(8) * 10
}

/// Whether `on` fits a card whose budget is `budget_mb`: what it holds stays
/// under the eight tenths past which the builder's windows get no card side.
pub const fn fits(budget_mb: u64) -> bool {
    need_mb() <= budget_mb / 10 * 8
}

/// What the guard decided at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The card's budget (MB) holds `on`.
    Fits(u64),
    /// It does not: ray tracing is turned off.
    TooSmall(u64),
    /// It does not, and `VICTORY_RAY_TRACING_FORCE=1` keeps it on.
    Forced(u64),
    /// The card's budget could not be read: left on.
    Unknown,
}

/// The guard's verdict, if it judges: only with the guard on and console
/// ray tracing (`on`); `budget_mb` (the card's budget in MB) is asked only
/// then.
pub fn judge(
    guard: bool,
    console: bool,
    force: bool,
    budget_mb: impl FnOnce() -> Option<u64>,
) -> Option<Verdict> {
    if !guard || !console {
        return None;
    }
    Some(match budget_mb() {
        None | Some(0) => Verdict::Unknown,
        Some(mb) if fits(mb) => Verdict::Fits(mb),
        Some(mb) if force => Verdict::Forced(mb),
        Some(mb) => Verdict::TooSmall(mb),
    })
}

fn gb(mb: u64) -> String {
    format!("{:.1}", mb as f64 / 1024.0)
}

/// The words for a card of `budget_mb` that does not hold `on`.
pub fn note(budget_mb: u64) -> String {
    format!(
        "Ray tracing needs about {} GB of video memory; this card has {} GB: ray tracing is off",
        gb(needed_budget_mb()),
        gb(budget_mb)
    )
}

/// The log line for `verdict`.
pub fn line(verdict: Verdict) -> String {
    let need = format!(
        "needs a budget of {} MB ({} MB held at eight tenths: {BASE_MB} MB of the game and {WINDOWS_MB} MB of the builder's windows)",
        needed_budget_mb(),
        need_mb()
    );
    match verdict {
        Verdict::Fits(mb) => format!(
            "rt budget: ray tracing on fits: the card's budget {mb} MB, it {need} ({GUARD})"
        ),
        Verdict::TooSmall(mb) => format!(
            "rt budget: ray tracing turned off: {}; it {need}, the card's budget is {mb} MB ({GUARD}; {FORCE}=1 keeps it on)",
            note(mb)
        ),
        Verdict::Forced(mb) => format!(
            "rt budget: ray tracing kept on by {FORCE}=1 on a card too small for it: the card's budget {mb} MB, it {need}; expect CPU snapshots of the builder's windows and a few fps"
        ),
        Verdict::Unknown => {
            format!("rt budget: the card's budget could not be read: ray tracing left on ({GUARD})")
        }
    }
}

static FELL_BACK: OnceLock<u64> = OnceLock::new();

/// Keeps the card's budget (MB) for the menu and overlay after the guard
/// turned ray tracing off.
pub fn set_fell_back(budget_mb: u64) {
    let _ = FELL_BACK.set(budget_mb);
}

/// Why the guard turned ray tracing off this run ([`note`]), if it did.
pub fn fell_back() -> Option<String> {
    FELL_BACK.get().map(|&mb| note(mb))
}

/// The overlay's short form of [`fell_back`].
pub fn fell_back_short() -> Option<String> {
    FELL_BACK
        .get()
        .map(|&mb| format!("off: needs {} GB, card {} GB", gb(needed_budget_mb()), gb(mb)))
}

/// `VICTORY_RT_BUDGET_GUARD`'s level in the environment: 0 (off), 1 or 2.
pub fn guard_level() -> u8 {
    level(std::env::var(GUARD).ok().as_deref())
}

fn level(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

/// Whether `VICTORY_RAY_TRACING_FORCE=1`.
pub fn forced() -> bool {
    std::env::var(FORCE).is_ok_and(|v| v.trim() == "1")
}

#[cfg(test)]
mod tests {
    use super::super::{Apply, Kind, info, valid};
    use super::*;

    #[test]
    fn the_5090_fits_and_16_and_24_gb_cards_do_not() {
        assert_eq!(need_mb(), 22_528);
        assert_eq!(needed_budget_mb(), 28_160);
        assert!(fits(30_071) && fits(31_419), "the RTX 5090");
        assert!(fits(28_160));
        assert!(!fits(28_159));
        assert!(!fits(13_926), "the RTX 4070 Ti SUPER (13.6 GB)");
        assert!(!fits(14_400));
        assert!(!fits(22_938), "a 24 GB card");
        assert!(!fits(0));
        assert!(
            super::super::ray_tracing::ON.contains(&("VICTORY_BVH_CARD_WINDOWS_MB", "8192")),
            "WINDOWS_MB follows on's window budget"
        );
    }

    #[test]
    fn it_judges_only_with_the_guard_and_console_ray_tracing() {
        let never = || -> Option<u64> { panic!("the budget is read only when judged") };
        assert_eq!(judge(false, true, false, never), None);
        assert_eq!(judge(true, false, false, never), None);
        assert_eq!(
            judge(true, true, false, || Some(30_071)),
            Some(Verdict::Fits(30_071))
        );
        assert_eq!(
            judge(true, true, true, || Some(30_071)),
            Some(Verdict::Fits(30_071))
        );
        assert_eq!(
            judge(true, true, false, || Some(13_926)),
            Some(Verdict::TooSmall(13_926))
        );
        assert_eq!(
            judge(true, true, true, || Some(13_926)),
            Some(Verdict::Forced(13_926))
        );
        assert_eq!(judge(true, true, false, || None), Some(Verdict::Unknown));
        assert_eq!(judge(true, true, false, || Some(0)), Some(Verdict::Unknown));
    }

    #[test]
    fn the_note_names_both_sizes() {
        assert_eq!(
            note(13_926),
            "Ray tracing needs about 27.5 GB of video memory; this card has 13.6 GB: ray tracing is off"
        );
        let l = line(Verdict::TooSmall(13_926));
        assert!(
            l.starts_with("rt budget: ray tracing turned off: Ray tracing needs about 27.5 GB"),
            "{l}"
        );
        assert!(l.contains("VICTORY_RAY_TRACING_FORCE=1 keeps it on"), "{l}");
        assert!(line(Verdict::Fits(30_071)).starts_with("rt budget: ray tracing on fits"));
    }

    #[test]
    fn levels_and_registration() {
        assert_eq!(level(None), 0);
        assert_eq!(level(Some("0")), 0);
        assert_eq!(level(Some(" 1 ")), 1);
        assert_eq!(level(Some("2")), 2);
        assert_eq!(level(Some("yes")), 0);
        let g = info(GUARD).unwrap();
        assert_eq!((g.default, g.apply, g.expert), ("0", Apply::Restart, false));
        assert!(valid(g.kind, "2") && !valid(g.kind, "3"));
        let f = info(FORCE).unwrap();
        assert_eq!(
            (f.kind, f.default, f.apply, f.expert),
            (Kind::Bool, "0", Apply::Restart, false)
        );
    }
}
