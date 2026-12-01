//! (pacing #427) `VICTORY_PACE_WAITS=1` (Live, diag; off by default): what the threads that
//! begin and present a frame sleep or wait on, per frame, in one line with each `frame pacing:`
//! window. Broadside-RT found the Reflex sleep at their frame origin taking 70-82% of the
//! presenting thread; this line says where ours stand, with frame generation off and on:
//! - the title's frame waits on our clock (`crate::frame::wait`): the origin's and the others'
//!   (the flip before a present), the time slept and how many ended on a tick or timed out;
//! - the title's present waiting for the one before it to be sent (`queue.rs`, present turn);
//! - on the presenting thread (`crate::pacing`): the hold before the present (`VICTORY_PRESENT_CAP`,
//!   `_SMOOTH`, `_PACE`), the wait for the send thread's jobs, `Present` itself, and the Reflex
//!   sleep after it with DLSS frame generation (`crate::dlssg`).

use std::sync::atomic::{AtomicU64, Ordering};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_PACE_WAITS");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// What [`COUNTS`] holds, by index.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Part {
    OriginUs,
    OriginTick,
    OriginTimedOut,
    OtherUs,
    OtherTick,
    OtherTimedOut,
    TurnUs,
    HoldUs,
    SendUs,
    PresentUs,
    ReflexUs,
    Reflexes,
}

const PARTS: usize = Part::Reflexes as usize + 1;

static COUNTS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];

fn add(part: Part, n: u64) {
    COUNTS[part as usize].fetch_add(n, Ordering::Relaxed);
}

/// A title frame wait ended (`crate::frame::wait`): the origin's or another's, on a tick or timed
/// out, after `slept_us`.
pub(crate) fn frame_wait(origin: bool, on_tick: bool, slept_us: u64) {
    if !on() {
        return;
    }
    let (us, tick, out) = if origin {
        (Part::OriginUs, Part::OriginTick, Part::OriginTimedOut)
    } else {
        (Part::OtherUs, Part::OtherTick, Part::OtherTimedOut)
    };
    add(us, slept_us);
    add(if on_tick { tick } else { out }, 1);
}

/// The title's present waited `us` for the one before it to be sent.
pub(crate) fn turn(us: u64) {
    if on() {
        add(Part::TurnUs, us);
    }
}

/// The presenting thread's parts of one present: the hold, the send thread's jobs, `Present`.
pub(crate) fn presented(hold_us: u64, send_us: u64, present_us: u64) {
    if on() {
        add(Part::HoldUs, hold_us);
        add(Part::SendUs, send_us);
        add(Part::PresentUs, present_us);
    }
}

/// One `slReflexSleep` of `us` after a present (`crate::dlssg`).
pub(crate) fn reflex_slept(us: u64) {
    if on() {
        add(Part::ReflexUs, us);
        add(Part::Reflexes, 1);
    }
}

/// The window's line, for `frames` presents over `secs`; the counts start again.
pub(crate) fn line(frames: usize, secs: f64) {
    let c: [u64; PARTS] = std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed));
    if !on() || frames == 0 {
        return;
    }
    tracing::info!("{}", format_line(&c, frames, secs));
}

fn format_line(c: &[u64; PARTS], frames: usize, secs: f64) -> String {
    let n = frames as f64;
    let ms = |p: Part| c[p as usize] as f64 / 1000.0 / n;
    let per = |p: Part| c[p as usize] as f64 / n;
    format!(
        "presenting waits per frame (VICTORY_PACE_WAITS=1): {frames} presents, frame {:.1} ms; title: origin waits {:.2} ms ({:.2} on a tick, {:.2} timed out), other frame waits {:.2} ms ({:.2} on a tick, {:.2} timed out), present turn {:.2} ms; presenting thread: hold {:.2} ms, send-thread wait {:.2} ms, Present {:.2} ms, Reflex sleep {:.2} ms ({:.2})",
        secs * 1000.0 / n,
        ms(Part::OriginUs),
        per(Part::OriginTick),
        per(Part::OriginTimedOut),
        ms(Part::OtherUs),
        per(Part::OtherTick),
        per(Part::OtherTimedOut),
        ms(Part::TurnUs),
        ms(Part::HoldUs),
        ms(Part::SendUs),
        ms(Part::PresentUs),
        ms(Part::ReflexUs),
        per(Part::Reflexes),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_PACE_WAITS", "1", on, false, true);
    }

    #[test]
    fn the_line_gives_each_part_per_frame() {
        let mut c = [0u64; PARTS];
        c[Part::OriginUs as usize] = 20_000;
        c[Part::OriginTimedOut as usize] = 10;
        c[Part::OtherTick as usize] = 5;
        c[Part::TurnUs as usize] = 4_000;
        c[Part::HoldUs as usize] = 30_000;
        c[Part::ReflexUs as usize] = 150_000;
        c[Part::Reflexes as usize] = 10;
        let line = format_line(&c, 10, 0.5);
        assert!(
            line.starts_with(
                "presenting waits per frame (VICTORY_PACE_WAITS=1): 10 presents, frame 50.0 ms;"
            ),
            "{line}"
        );
        assert!(
            line.contains("origin waits 2.00 ms (0.00 on a tick, 1.00 timed out)"),
            "{line}"
        );
        assert!(
            line.contains("other frame waits 0.00 ms (0.50 on a tick, 0.00 timed out)"),
            "{line}"
        );
        assert!(line.contains("present turn 0.40 ms"), "{line}");
        assert!(line.contains("hold 3.00 ms"), "{line}");
        assert!(line.ends_with("Reflex sleep 15.00 ms (1.00)"), "{line}");
    }
}
