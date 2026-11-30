//! (inspectview, #337) `VICTORY_PAD_SCRIPT` (diag, off unless set): holds pad
//! inputs for set spans of the run, with or without focus, on the first
//! connected pad or, with none, the keyboard's stand-in pad. Unlike
//! `VICTORY_KEYS` (0.2 s taps of keys, buttons only) it holds a trigger or a
//! stick for as long as asked, so a launch can hold LT at the cell's photo to
//! zoom in. `<input>@<start_s>+<hold_s>[;...]` (`,` separates too), seconds
//! since input started; inputs: `LT`, `RT` (full pull), `A`, `B`, `X`, `Y`,
//! `LB`, `RB`, `LS`, `RS`, `MENU`, `VIEW`, `UP`, `DOWN`, `LEFT`, `RIGHT`, and
//! the sticks pushed full one way: `LX+`, `LX-`, `LY+` (up), `LY-`, `RX+`,
//! `RX-`, `RY+`, `RY-`; or a stick pushed part way, `LX=<v>` .. `RY=<v>` with
//! `v` from -1 to 1 (itspeed #423: `dev.py serve` nudges the camera with
//! `RX=0.35` then `RX=-0.35` so the title's idle camera never starts).
//! Example: `LT@110+6;RT@113+2`. Each span logs `pad script: down` when it
//! starts and `pad script: up` when it ends.

use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use super::PadState;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Buttons(u32),
    LeftTrigger,
    RightTrigger,
    LeftX(f32),
    LeftY(f32),
    RightX(f32),
    RightY(f32),
}

#[derive(Clone, Debug, PartialEq)]
struct Span {
    name: String,
    input: Input,
    start: Duration,
    end: Duration,
}

fn input(name: &str) -> Option<Input> {
    use super::*;
    if let Some((stick, v)) = name.split_once('=') {
        let v: f32 = v.trim().parse().ok().filter(|v: &f32| (-1.0..=1.0).contains(v))?;
        return Some(match stick.trim() {
            "LX" => Input::LeftX(v),
            "LY" => Input::LeftY(v),
            "RX" => Input::RightX(v),
            "RY" => Input::RightY(v),
            _ => return None,
        });
    }
    Some(match name {
        "LT" => Input::LeftTrigger,
        "RT" => Input::RightTrigger,
        "A" => Input::Buttons(A),
        "B" => Input::Buttons(B),
        "X" => Input::Buttons(X),
        "Y" => Input::Buttons(Y),
        "LB" => Input::Buttons(LEFT_SHOULDER),
        "RB" => Input::Buttons(RIGHT_SHOULDER),
        "LS" => Input::Buttons(LEFT_STICK),
        "RS" => Input::Buttons(RIGHT_STICK),
        "MENU" => Input::Buttons(MENU),
        "VIEW" => Input::Buttons(VIEW),
        "UP" => Input::Buttons(UP),
        "DOWN" => Input::Buttons(DOWN),
        "LEFT" => Input::Buttons(LEFT),
        "RIGHT" => Input::Buttons(RIGHT),
        "LX+" => Input::LeftX(1.0),
        "LX-" => Input::LeftX(-1.0),
        "LY+" => Input::LeftY(1.0),
        "LY-" => Input::LeftY(-1.0),
        "RX+" => Input::RightX(1.0),
        "RX-" => Input::RightX(-1.0),
        "RY+" => Input::RightY(1.0),
        "RY-" => Input::RightY(-1.0),
        _ => return None,
    })
}

/// The spans of a script; entries that do not parse are left out (logged).
fn parse(script: &str) -> Vec<Span> {
    script
        .split([';', ','])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let span = (|| {
                let (name, when) = entry.split_once('@')?;
                let (start, hold) = when.split_once('+')?;
                let name = name.trim().to_ascii_uppercase();
                let start = Duration::try_from_secs_f64(start.trim().parse().ok()?).ok()?;
                let hold = Duration::try_from_secs_f64(hold.trim().parse().ok()?).ok()?;
                Some(Span {
                    input: input(&name)?,
                    name,
                    start,
                    // A huge start+hold ("A@1e19+1e19") would overflow and panic on the input path: left out.
                    end: start.checked_add(hold)?,
                })
            })();
            if span.is_none() {
                tracing::warn!(
                    entry,
                    "pad script: an entry that does not parse is left out"
                );
            }
            span
        })
        .collect()
}

/// Puts the inputs of the spans running at `run` onto `pad`.
fn press(spans: &[Span], run: Duration, pad: &mut PadState) {
    for span in spans.iter().filter(|s| (s.start..s.end).contains(&run)) {
        match span.input {
            Input::Buttons(bits) => pad.buttons |= bits,
            Input::LeftTrigger => pad.left_trigger = 1.0,
            Input::RightTrigger => pad.right_trigger = 1.0,
            Input::LeftX(v) => pad.left_x = v,
            Input::LeftY(v) => pad.left_y = v,
            Input::RightX(v) => pad.right_x = v,
            Input::RightY(v) => pad.right_y = v,
        }
    }
}

/// Which spans run at `run`, as a bit per span (the first 64).
fn running(spans: &[Span], run: Duration) -> u64 {
    spans
        .iter()
        .take(64)
        .enumerate()
        .filter(|(_, s)| (s.start..s.end).contains(&run))
        .fold(0, |bits, (i, _)| bits | 1 << i)
}

static SPANS: LazyLock<Vec<Span>> = LazyLock::new(|| {
    let spans = std::env::var("VICTORY_PAD_SCRIPT")
        .map(|s| parse(&s))
        .unwrap_or_default();
    if !spans.is_empty() {
        tracing::info!(
            spans = spans.len(),
            "pad script: VICTORY_PAD_SCRIPT holds pad inputs (diag)"
        );
    }
    spans
});

/// A script from a serve `pad` command (victory-gpu `serve`, `VICTORY_SERVE_PAD=1`): its spans
/// and the `run` it started at; it replaces `VICTORY_PAD_SCRIPT`'s from then on.
static RESTARTED: Mutex<Option<(Vec<Span>, Duration)>> = Mutex::new(None);
static LAST: Mutex<u64> = Mutex::new(0);

/// Takes a serve `pad` command's script, if one came: it runs from `run` on.
fn restart(run: Duration) {
    let Some(text) = victory_gpu::serve::take_pad() else {
        return;
    };
    let spans = parse(&text);
    tracing::info!(
        spans = spans.len(),
        at_s = run.as_secs_f64(),
        "pad script: started again (serve pad)"
    );
    *RESTARTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((spans, run));
    *LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
}

/// The script's inputs on `pad` at `run` (nothing without the switch), with
/// a line when a span starts or ends.
pub(super) fn apply(run: Duration, pad: &mut PadState) {
    restart(run);
    let restarted = RESTARTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (spans, run) = match &*restarted {
        Some((spans, origin)) => (spans.as_slice(), run.saturating_sub(*origin)),
        None => (SPANS.as_slice(), run),
    };
    if spans.is_empty() {
        return;
    }
    let now = running(spans, run);
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if now != *last {
        for (i, span) in spans.iter().take(64).enumerate() {
            let (was, is) = (*last >> i & 1 != 0, now >> i & 1 != 0);
            if was != is {
                let state = if is { "down" } else { "up" };
                tracing::info!(
                    input = span.name.as_str(),
                    at_s = run.as_secs_f64(),
                    "pad script: {state}"
                );
            }
        }
        *last = now;
    }
    press(spans, run, pad);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(secs: f64) -> Duration {
        Duration::from_secs_f64(secs)
    }

    #[test]
    fn a_start_and_hold_past_the_duration_range_is_left_out_not_a_panic() {
        let spans = parse("A@1e19+1e19;B@1+2");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].name, "B");
        assert!(parse(&format!("A@{}+1", u64::MAX as f64)).is_empty());
    }

    #[test]
    fn a_stick_may_be_pushed_part_way() {
        let spans = parse("RX=0.35@20+0.1;rx=-0.35@20.1+0.1;LY=-1@0+1;RX=1.5@0+1;RT=0.5@0+1");
        assert_eq!(spans.len(), 3);
        let at = |secs| {
            let mut pad = PadState::default();
            press(&spans, s(secs), &mut pad);
            pad
        };
        assert_eq!(at(20.05).right_x, 0.35);
        assert_eq!(at(20.15).right_x, -0.35);
        assert_eq!(at(20.25), PadState::default());
        assert_eq!(at(0.5).left_y, -1.0);
    }

    #[test]
    fn a_held_trigger_is_down_for_its_whole_span_only() {
        let spans = parse("LT@110+5; rt@112.5+1,LY+@1+2");
        assert_eq!(spans.len(), 3);
        let at = |secs| {
            let mut pad = PadState::default();
            press(&spans, s(secs), &mut pad);
            pad
        };
        assert_eq!(at(109.9), PadState::default());
        assert_eq!(at(110.0).left_trigger, 1.0);
        assert_eq!(at(114.9).left_trigger, 1.0);
        assert_eq!(at(115.0), PadState::default());
        let both = at(113.0);
        assert_eq!((both.left_trigger, both.right_trigger), (1.0, 1.0));
        assert_eq!(at(2.0).left_y, 1.0);
        assert_eq!(running(&spans, s(113.0)), 0b011);
    }

    #[test]
    fn buttons_add_to_what_the_pad_holds_and_bad_entries_are_left_out() {
        let spans = parse("A@0+1;ZZ@0+1;B@x+1;LB@0;MENU@0+1");
        assert_eq!(spans.len(), 2);
        let mut pad = PadState {
            buttons: super::super::X,
            ..Default::default()
        };
        press(&spans, s(0.5), &mut pad);
        assert_eq!(
            pad.buttons,
            super::super::X | super::super::A | super::super::MENU
        );
    }

    #[test]
    fn no_script_is_no_spans() {
        assert!(parse("").is_empty());
        assert_eq!(running(&[], s(1.0)), 0);
    }

    #[test]
    fn a_restarted_script_counts_its_times_from_when_it_was_taken() {
        *RESTARTED.lock().unwrap() = Some((parse("A@1+2"), s(100.0)));
        let at = |secs| {
            let mut pad = PadState::default();
            apply(s(secs), &mut pad);
            pad
        };
        assert_eq!(at(100.5), PadState::default());
        assert_ne!(
            at(101.5),
            PadState::default(),
            "A is down 1 s after the restart"
        );
        assert_eq!(at(103.5), PadState::default());
        *RESTARTED.lock().unwrap() = None;
    }
}
