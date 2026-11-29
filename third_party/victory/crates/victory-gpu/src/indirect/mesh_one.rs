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
/// With [`ONE_WORD`] (40): records of x alone that the line before ran as
/// nothing, counted.
const CLAMP_ONE: &str = "        // (VICTORY_MESH_DISPATCH_ONE) The console takes only x.
        if (g.x != 0 && g.x <= 65535u && (g.y == 0 || g.z == 0)) {
            budget.InterlockedAdd(40, 1u, was);
        }
        g = g.x != 0 ? uint3(min(g.x, 65535u), 1u, 1u) : uint3(0, 0, 0);
        cost = g.x * 128u;
";

/// The budget buffer's word the count goes to (words 0-9 are taken).
pub(crate) const ONE_WORD: usize = 10;
/// Budget word 11 (byte 44): plausible indirect mesh records with g.x > 65535.
pub(crate) const OVER_COUNT_WORD: usize = 11;
/// Budget word 12 (byte 48): largest plausible g.x > 65535 seen on mesh records.
pub(crate) const OVER_MAX_WORD: usize = 12;
/// The sanitizer's mesh record as [`super::SANITIZE`] has it.
const SANITIZE_LINES: &str = "        bad = g.x > 65535u || g.y > 65535u || g.z > 65535u;
        if (!bad && g.z != 0) bad = g.x * g.y > (1u << 22) / g.z;
        if (bad) args.Store3(e.x, uint3(0, 0, 0));
";
const SANITIZE_ONE: &str = "        // (VICTORY_MESH_DISPATCH_ONE) The console takes only x.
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

/// Records of x alone the clamp ran (y or z 0: nothing before).
static RAN: AtomicU64 = AtomicU64::new(0);
/// Plausible indirect mesh records asking for g.x > 65535 since start.
static OVER_65535: AtomicU64 = AtomicU64::new(0);
/// Largest plausible g.x > 65535 seen on an indirect mesh record since start.
static OVER_65535_MAX: AtomicU64 = AtomicU64::new(0);

/// Records a plausible CPU-visible raw indirect mesh record with `x > 65535`.
pub(super) fn note_over_65535(x: u32) {
    OVER_65535.fetch_add(1, Ordering::Relaxed);
    OVER_65535_MAX.fetch_max(u64::from(x), Ordering::Relaxed);
}

/// Takes the count from a list's budget words (`words`: the mapped buffer,
/// at least [`OVER_MAX_WORD`] + 1 words) and zeroes them.
///
/// # Safety
/// `words` points at the list's mapped budget buffer, which nothing runs on.
pub(crate) unsafe fn take(words: *mut u32) {
    // SAFETY: as the caller promises.
    let (n, over_n, over_max) = unsafe {
        let take_word = |idx: usize| {
            let at = words.add(idx);
            let v = at.read_volatile();
            at.write_volatile(0);
            v
        };
        (
            take_word(ONE_WORD),
            take_word(OVER_COUNT_WORD),
            take_word(OVER_MAX_WORD),
        )
    };
    RAN.fetch_add(u64::from(n), Ordering::Relaxed);
    if over_n > 0 {
        OVER_65535.fetch_add(u64::from(over_n), Ordering::Relaxed);
    }
    if over_max > 0 {
        OVER_65535_MAX.fetch_max(u64::from(over_max), Ordering::Relaxed);
    }
}

/// Raw mesh executions sent to the clamp for their y or z since the last
/// frame line.
pub(super) static TO_CLAMP: AtomicU64 = AtomicU64::new(0);

/// The frame line, with the switch on.
pub(crate) fn line(frames: f64) {
    let n = TO_CLAMP.swap(0, Ordering::Relaxed);
    let ran = RAN.swap(0, Ordering::Relaxed);
    if on() {
        tracing::info!(
            "mesh dispatch one: {:.1} mesh records a frame of x alone (y or z 0, nothing before) run as (x, 1, 1) by the clamp, {ran} in all; {:.2} raw mesh executions a frame sent to the clamp for y or z other than 1, {n} in all",
            ran as f64 / frames,
            n as f64 / frames
        );
    }
    let over_n = OVER_65535.load(Ordering::Relaxed);
    let over_max = OVER_65535_MAX.load(Ordering::Relaxed);
    let (strided_srv, strided_uav) = crate::descriptor::host::strided_typed_counts();
    tracing::info!(
        "mesh/buffer audit: indirect mesh g.x > 65535 count={over_n} max_x={over_max}; strided_typed buffer views srv={strided_srv} uav={strided_uav}"
    );
}
