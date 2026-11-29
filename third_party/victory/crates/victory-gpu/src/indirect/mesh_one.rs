//! `VICTORY_MESH_DISPATCH_ONE=1` (off by default): an indirect mesh record
//! runs as `(x, 1, 1)`.
//!
//! The console takes only x of a mesh dispatch record; its terrain
//! tessellation batches write records such as `(1593, 0, 0)`. D3D12 runs
//! `x * y * z` groups, so such a record ran nothing: tessellated terrain
//! (road shoulders, ground under grass, ground beside water) stayed black or
//! showed the layer under it. After trustno1-coder/VIctory-NVIDIA #996.
//!
//! With the switch on:
//! - the clamp ([`super::SOURCE`], in place and ahead) writes `(x, 1, 1)` for
//!   every record it lets run and charges x groups;
//! - the sanitizer after a writer ([`super::SANITIZE`]) rewrites a record
//!   whose x is within 65,535 as `(x, 1, 1)` in place, and empties one over
//!   it, whatever its y and z hold;
//! - a raw record (`VICTORY_INDIRECT_RAW=2`) read in title memory with x
//!   within 65,535 and y or z other than 1 goes to the clamp instead of
//!   running raw ([`super::raw_check`]); counted on [`line`].
//!
//! shortcut: the amplification stage of `VICTORY_MESH_LAUNCH=1`
//! (`launch.hlsl`, compiled ahead) and the `VICTORY_INDIRECT_RAW=1`
//! experiment still take y and z as written.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

/// The clamp's mesh groups as [`super::SOURCE`] has them.
const CLAMP_LINES: &str = "        g = uint3(min(g.x, 65535u), min(g.y, 1u), min(g.z, 1u));
        cost = g.x * g.y * g.z * 128u;
";
const CLAMP_ONE: &str = "        // (VICTORY_MESH_DISPATCH_ONE) The console takes only x.
        g = g.x != 0 ? uint3(min(g.x, 65535u), 1u, 1u) : uint3(0, 0, 0);
        cost = g.x * 128u;
";
/// The sanitizer's mesh record as [`super::SANITIZE`] has it.
const SANITIZE_LINES: &str = "        uint3 g = args.Load3(e.x);
        bad = g.x > 65535u || g.y > 65535u || g.z > 65535u;
        if (!bad && g.z != 0) bad = g.x * g.y > (1u << 22) / g.z;
        if (bad) args.Store3(e.x, uint3(0, 0, 0));
";
const SANITIZE_ONE: &str = "        // (VICTORY_MESH_DISPATCH_ONE) The console takes only x.
        uint3 g = args.Load3(e.x);
        bad = g.x > 65535u;
        if (bad) args.Store3(e.x, uint3(0, 0, 0));
        else if (g.y != 1u || g.z != 1u) args.Store3(e.x, uint3(g.x, 1u, 1u));
";

/// The switch, read once.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_MESH_DISPATCH_ONE").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!("indirect mesh records run as (x, 1, 1) (VICTORY_MESH_DISPATCH_ONE)");
        }
        on
    })
}

/// The clamp's source with `(x, 1, 1)` mesh records when `on`.
pub(super) fn clamp_source(source: &str, on: bool) -> Cow<'_, str> {
    if !on {
        return Cow::Borrowed(source);
    }
    debug_assert!(source.contains(CLAMP_LINES));
    Cow::Owned(source.replace(CLAMP_LINES, CLAMP_ONE))
}

/// The sanitizer's source with `(x, 1, 1)` mesh records when `on`.
pub(super) fn sanitize_source(source: &str, on: bool) -> Cow<'_, str> {
    if !on {
        return Cow::Borrowed(source);
    }
    debug_assert!(source.contains(SANITIZE_LINES));
    Cow::Owned(source.replace(SANITIZE_LINES, SANITIZE_ONE))
}

/// Whether a mesh record whose first words are `w` runs differently as
/// `(x, 1, 1)`: x within what a dispatch runs, y or z not 1.
pub(crate) fn short(w: [u32; 3]) -> bool {
    w[0] <= 65_535 && (w[1] != 1 || w[2] != 1)
}

/// Raw mesh executions sent to the clamp for their y or z since the last
/// frame line.
pub(super) static TO_CLAMP: AtomicU64 = AtomicU64::new(0);

/// The frame line, with the switch on.
pub(crate) fn line(frames: f64) {
    let n = TO_CLAMP.swap(0, Ordering::Relaxed);
    if on() {
        tracing::info!(
            "mesh dispatch one: {:.2} raw mesh executions a frame sent to the clamp for y or z other than 1, {n} in all",
            n as f64 / frames
        );
    }
}
