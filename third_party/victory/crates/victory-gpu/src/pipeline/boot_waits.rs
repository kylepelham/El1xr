//! (bootfast) `VICTORY_BOOT_WAITS=1` (restart, diag, off by default): what a long
//! wait for a pipeline before the world's first frame waits on. Boots of
//! 2026-12-01 had a frame 2 of 2.4-4.0 s in some launches, with one pipeline
//! wait of 4,000.9 ms (make.rs `LOADING_FRAME`) or one bind of 2.0-2.5 s
//! while the presenting thread waited for the title's work.
//!
//! Before the world, with the switch on:
//! - each pipeline made in more than [`LONG`] logs its parts: translation
//!   (its stages' `Shader::translated`, which also waits for a translate-ahead
//!   thread translating the same shader), the DXIL read back from the disk
//!   cache (`Shader::dxil`, under the shader's lock), the wait for the
//!   pipeline library to open (`library()`, the first caller opens it), the
//!   library load, the driver's create;
//! - each wait of a draw for a pipeline over [`LONG`] logs the pipeline, its
//!   queue state when the wait began, and whether the library was open;
//! - the library's opening logs how long it took and on which thread.
//!
//! - (r16) a stall of 8 or more loads stuck 500 ms names the threads in
//!   D3D12 or the driver meanwhile ([`crate::hitch::stall_stacks`]).
//!
//! Lines: `boot waits:`. Nothing a pipeline is changes: not in any cache key.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub(crate) const VAR: &str = "VICTORY_BOOT_WAITS";

/// What counts as long.
pub(crate) const LONG: Duration = Duration::from_millis(400);

pub(crate) const TRANSLATE: usize = 0;
pub(crate) const DXIL: usize = 1;
pub(crate) const OPEN: usize = 2;
pub(crate) const LOAD: usize = 3;
pub(crate) const CREATE: usize = 4;
const PARTS: usize = 5;
const NAMES: [&str; PARTS] = [
    "translate",
    "dxil read-back",
    "library open wait",
    "library load",
    "driver create",
];

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(VAR).is_some_and(|v| v == "1"))
}

fn before_world() -> bool {
    on() && !crate::load_rate::in_world()
}

thread_local! {
    static SPENT: [Cell<u64>; PARTS] = const { [const { Cell::new(0) }; PARTS] };
}

/// Adds the time from [`part`] to its drop to this thread's part.
pub(crate) struct Part(Option<(usize, Instant)>);

impl Drop for Part {
    fn drop(&mut self) {
        if let Some((i, began)) = self.0 {
            #[cfg(windows)]
            if i == LOAD {
                crate::hitch::stall_stacks::load_ended();
            }
            let ns = began.elapsed().as_nanos() as u64;
            SPENT.with(|s| s[i].set(s[i].get() + ns));
        }
    }
}

pub(crate) fn part(i: usize) -> Part {
    let on = before_world();
    #[cfg(windows)]
    if on && i == LOAD {
        crate::hitch::stall_stacks::load_began();
    }
    Part(on.then(|| (i, Instant::now())))
}

/// At the start of a pipeline's making on this thread.
pub(crate) fn make_begins() -> Option<Instant> {
    if !before_world() {
        return None;
    }
    SPENT.with(|s| s.iter().for_each(|c| c.set(0)));
    Some(Instant::now())
}

/// At its end: logged if it took [`LONG`] or more.
pub(crate) fn make_ends(began: Option<Instant>, what: impl std::fmt::Debug, early: bool) {
    let Some(began) = began else {
        return;
    };
    let took = began.elapsed();
    if took < LONG {
        return;
    }
    let spent: [u64; PARTS] = SPENT.with(|s| std::array::from_fn(|i| s[i].get()));
    tracing::info!(
        "boot waits: a pipeline made in {:.1} ms on {} (early list {early}): {}; {what:?}",
        took.as_secs_f64() * 1e3,
        std::thread::current().name().unwrap_or("?"),
        line(&spent, took),
    );
}

fn line(spent: &[u64; PARTS], took: Duration) -> String {
    let mut out: Vec<String> = NAMES
        .iter()
        .zip(spent)
        .map(|(n, ns)| format!("{n} {:.1} ms", *ns as f64 / 1e6))
        .collect();
    let rest = (took.as_nanos() as u64).saturating_sub(spent.iter().sum());
    out.push(format!("the rest {:.1} ms", rest as f64 / 1e6));
    out.join(", ")
}

/// A draw waited `waited` for a pipeline whose queue state was `state` when
/// the wait began.
pub(crate) fn waited(
    waited: Duration,
    state: &str,
    made: bool,
    library_open: bool,
    what: impl std::fmt::Debug,
) {
    if !before_world() || waited < LONG {
        return;
    }
    tracing::info!(
        "boot waits: a draw waited {:.1} ms for a pipeline queued {state} at the wait's start; made by its end: {made}; library open: {library_open}; {what:?}",
        waited.as_secs_f64() * 1e3,
    );
}

/// The library took `took` to open.
pub(crate) fn opened(took: Duration) {
    if on() {
        // (r16) Which call holds a stall of the library's loads.
        #[cfg(windows)]
        crate::hitch::stall_stacks::start(crate::load_rate::in_world);
        tracing::info!(
            "boot waits: the host pipeline library opened in {:.1} ms on {}",
            took.as_secs_f64() * 1e3,
            std::thread::current().name().unwrap_or("?"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_each_part_and_the_rest() {
        let spent = [1_000_000, 0, 2_500_000, 0, 500_000];
        assert_eq!(
            line(&spent, Duration::from_millis(5)),
            "translate 1.0 ms, dxil read-back 0.0 ms, library open wait 2.5 ms, library load 0.0 ms, driver create 0.5 ms, the rest 1.0 ms"
        );
    }

    #[test]
    fn a_part_counts_nothing_with_the_switch_off() {
        if std::env::var_os(VAR).is_some() {
            return;
        }
        drop(part(TRANSLATE));
        assert_eq!(SPENT.with(|s| s[TRANSLATE].get()), 0);
        assert!(make_begins().is_none());
    }
}
