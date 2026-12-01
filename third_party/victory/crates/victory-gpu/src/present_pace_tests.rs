use super::*;

/// 240 Hz.
const P240: Duration = Duration::from_nanos(4_166_667);

/// Frames that take `work_us` each, made one after the other (the next starts when the present
/// before returned); `refreshes`: paced at that many, or not paced. The refresh each frame is
/// shown at (the first blank after its present) and how many were late.
fn run(work_us: &[u64], period: Duration, refreshes: Option<u32>) -> (Vec<u64>, u32) {
    let t0 = Instant::now();
    let blank = |t: Instant| (t - t0).as_nanos() / period.as_nanos();
    let next_blank = |t: Instant| t0 + period * (blank(t) as u32 + 1);
    let mut grid = Grid::new(period, refreshes.unwrap_or(1), Some(t0));
    let mut now = t0;
    let mut shown = Vec::new();
    let mut late = 0;
    for &w in work_us {
        now += Duration::from_micros(w);
        if refreshes.is_some() {
            late += u32::from(grid.late(now));
            let mut waits = 0;
            while grid.waits(now) && waits < grid.refreshes + 2 {
                now = next_blank(now);
                waits += 1;
            }
            grid.shown(now, waits > 0);
        }
        shown.push(blank(next_blank(now)) as u64);
    }
    (shown, late)
}

fn intervals(shown: &[u64]) -> Vec<u64> {
    shown.windows(2).map(|w| w[1] - w[0]).collect()
}

/// PR #2201's case: frames ready 22-31 ms apart at 240 Hz are shown for 6 to 8 refreshes each
/// unpaced; paced at 8 every one is shown for exactly 8 (33.3 ms).
#[test]
fn paced_frames_are_shown_for_the_same_refreshes() {
    let work: Vec<u64> = [
        24_300, 28_200, 31_000, 22_000, 26_500, 30_500, 25_000, 29_000,
    ]
    .repeat(12);
    let (free, _) = run(&work, P240, None);
    let free = intervals(&free);
    let (lo, hi) = (*free.iter().min().unwrap(), *free.iter().max().unwrap());
    assert!(hi - lo >= 2, "unpaced spread {lo}..{hi} refreshes");
    let (paced, late) = run(&work, P240, Some(8));
    assert_eq!(late, 0);
    assert!(
        intervals(&paced).iter().all(|&i| i == 8),
        "{:?}",
        intervals(&paced)
    );
}

/// A frame slower than its refresh goes at once and the grid starts again from it; the frames
/// after it are even again.
#[test]
fn a_late_frame_goes_at_once_and_the_grid_restarts() {
    let mut work = vec![25_000u64; 10];
    work[5] = 40_000;
    let (shown, late) = run(&work, P240, Some(8));
    assert_eq!(late, 1);
    let i = intervals(&shown);
    // 40 ms (9.6 refreshes) from a blank: on the screen from the first blank after it, 9
    // refreshes after the frame before.
    assert_eq!(i[4], 9, "{i:?}");
    assert!(i[5..].iter().all(|&i| i == 8), "{i:?}");
    assert!(i[..4].iter().all(|&i| i == 8), "{i:?}");
}

#[test]
fn the_grid_waits_for_the_due_blank_with_a_quarter_refresh_of_slack() {
    let t0 = Instant::now();
    let mut g = Grid::new(P240, 8, Some(t0));
    assert!(!g.waits(t0) && !g.late(t0), "nothing shown yet: at once");
    // Not waited for: placed on the blank it went after.
    g.shown(t0 + P240 / 3, false);
    let due = t0 + P240 * 8;
    assert_eq!(g.due(), Some(due));
    assert!(g.waits(due - P240));
    assert!(g.waits(due - P240 / 4 - Duration::from_micros(1)));
    assert!(!g.waits(due - P240 / 4 + Duration::from_micros(1)));
    assert!(!g.late(due + P240 * 3 / 4));
    assert!(g.late(due + P240 * 3 / 4 + Duration::from_micros(1)));
    // A wait's blank moves the phase.
    let off = t0 + Duration::from_micros(1_000);
    g.shown(off, true);
    assert_eq!(g.blank_before(off + P240 * 3 + P240 / 2), off + P240 * 3);
    // An old phase is not trusted.
    let late = off + PHASE_KEPT + Duration::from_micros(7);
    assert_eq!(g.blank_before(late), late);
    g.shown(t0, true);
    // A present the driver held past a refresh moves the count on; a quick one does not.
    g.returned(t0 + P240 / 2);
    assert_eq!(g.due(), Some(due));
    g.returned(t0 + P240 * 2);
    assert_eq!(g.due(), Some(t0 + P240 * 10));
    g.unpaced();
    assert_eq!(g.due(), None);
}

#[test]
fn the_switch_reads_a_count_or_auto() {
    assert_eq!(parse(None), 0);
    assert_eq!(parse(Some("0")), 0);
    assert_eq!(parse(Some("x")), 0);
    assert_eq!(parse(Some("13")), 0);
    assert_eq!(parse(Some(" 8 ")), 8);
    assert_eq!(parse(Some("1")), 1);
    assert_eq!(parse(Some("auto")), AUTO);
}

#[test]
fn refreshes_nearest_the_title_interval() {
    let thirty = Duration::from_micros(33_333);
    assert_eq!(refreshes_for(thirty, Duration::from_nanos(16_666_667)), 2);
    assert_eq!(refreshes_for(thirty, Duration::from_nanos(16_683_350)), 2); // 59.94 Hz
    assert_eq!(refreshes_for(thirty, Duration::from_nanos(8_333_333)), 4);
    assert_eq!(refreshes_for(thirty, Duration::from_nanos(6_944_444)), 5); // 144 Hz: 4.8
    assert_eq!(refreshes_for(thirty, P240), 8);
    assert_eq!(refreshes_for(Duration::from_micros(25_000), P240), 6); // trainer cap 40
    assert_eq!(refreshes_for(Duration::from_micros(1_000), P240), 1); // unlocked
    assert_eq!(refreshes_for(Duration::from_secs(1), P240), MOST);
    assert_eq!(start_refreshes(AUTO, None, P240), 8);
    assert_eq!(start_refreshes(7, None, P240), 7);
}

#[test]
fn the_period_is_the_shortest_real_gap_between_blanks() {
    let t0 = Instant::now();
    let at = |us: u64| t0 + Duration::from_micros(us);
    // A wait that returned at once (100 us) and one that missed a blank (8.4 ms) are not it.
    let blanks = [
        at(0),
        at(4_170),
        at(4_270),
        at(8_440),
        at(16_840),
        at(21_010),
    ];
    assert_eq!(shortest_period(&blanks), Some(Duration::from_micros(4_170)));
    assert_eq!(shortest_period(&[at(0), at(100)]), None);
    assert_eq!(shortest_period(&[at(0)]), None);
}

/// Feeds `auto` frames until its count changes; how many frames that took and the new count.
fn until_change(
    a: &mut Auto,
    refreshes: u32,
    late: bool,
    floor: u32,
    most: u32,
) -> Option<(u32, u32)> {
    (1..=most).find_map(|n| {
        let next = a.frame(refreshes, late, floor);
        (next != refreshes).then_some((n, next))
    })
}

#[test]
fn auto_takes_a_refresh_more_when_a_quarter_are_late() {
    let mut a = Auto::default();
    assert_eq!(until_change(&mut a, 7, true, 7, 10_000), Some((LOOK, 8)));
    // A few late frames (stutters at a change of scene) are not enough.
    let mut a = Auto::default();
    for n in 0..LOOK {
        assert_eq!(a.frame(7, n % 5 == 0, 7), 7);
    }
}

#[test]
fn auto_tries_one_fewer_never_below_the_title_interval_and_backs_off() {
    // At the title's interval: never tries fewer.
    let mut a = Auto::default();
    assert_eq!(until_change(&mut a, 8, false, 8, 20_000), None);
    // Above it: the first try after FIRST_TRY frames, at the next look.
    let mut a = Auto::default();
    let first = FIRST_TRY.div_ceil(LOOK) * LOOK;
    assert_eq!(until_change(&mut a, 8, false, 6, 10_000), Some((first, 7)));
    assert!(a.trying);
    // Every frame late at 7: back to 8 after EARLY_LOOK frames, twice as long until the next.
    assert_eq!(
        until_change(&mut a, 7, true, 6, 10_000),
        Some((EARLY_LOOK, 8))
    );
    assert!(!a.trying);
    assert_eq!(a.hold, BACKOFF_START * 2);
    let next = (BACKOFF_START * 2).div_ceil(LOOK) * LOOK;
    assert_eq!(until_change(&mut a, 8, false, 6, 20_000), Some((next, 7)));
    // 7 holds (no late frames over a look): kept, the next try soon, down to the floor.
    assert_eq!(until_change(&mut a, 7, false, 6, LOOK), None);
    assert!(!a.trying);
    assert_eq!(a.hold, TRY_AGAIN);
    assert_eq!(
        until_change(&mut a, 7, false, 6, 10_000),
        Some((TRY_AGAIN.div_ceil(LOOK) * LOOK, 6))
    );
    assert_eq!(until_change(&mut a, 6, false, 6, 20_000), None);
}

#[test]
fn the_backoff_has_a_ceiling() {
    let mut a = Auto::default();
    for _ in 0..8 {
        a.trying = true;
        assert_eq!(a.back(7), 8);
    }
    assert_eq!(a.hold, BACKOFF_MOST);
    assert_eq!(a.back(MOST), MOST);
}

#[test]
fn the_switch_is_live() {
    victory_core::settings::check_live("VICTORY_PRESENT_PACE", "auto", || PACE.get(), 0, AUTO);
}
