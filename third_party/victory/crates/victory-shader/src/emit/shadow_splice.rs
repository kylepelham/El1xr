//! The shadow splice (`VICTORY_NATIVE_SHADOW=1` with `VICTORY_NATIVE_BVH=1`): the title's
//! shadow traces find their occluders with inline ray queries on the host top level instead of
//! their own walks of console structures, as the glass splice does for the reflection trace
//! ([`super::glass_splice`]).

/// Whether the shadow traces' walks go to the host top level.
pub fn native_shadow() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
        on("VICTORY_NATIVE_SHADOW") && on("VICTORY_NATIVE_BVH")
    })
}

/// Whether a spliced walk whose results read only whether each lane hit (no distance, indices,
/// barycentrics, hit kind or console node: `shadow_patch::first_hit_only`) ends its ray query
/// at the first opaque hit found (`VICTORY_NATIVE_FIRST_HIT=1`, El1xr rtport #476; in the
/// shader key).
pub fn native_first_hit() -> bool {
    if let Some(forced) = FIRST_HIT_FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NATIVE_FIRST_HIT").is_some_and(|v| v == "1"))
}

thread_local! {
    /// Tests: [`native_first_hit`] as set here rather than from the environment.
    static FIRST_HIT_FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with [`native_first_hit`] set to `on` on this thread (tests).
#[cfg(test)]
pub(super) fn with_first_hit<R>(on: bool, f: impl FnOnce() -> R) -> R {
    FIRST_HIT_FORCED.with(|c| c.set(Some(on)));
    let out = f();
    FIRST_HIT_FORCED.with(|c| c.set(None));
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn off_by_default() {
        assert!(!super::native_shadow());
        assert!(std::env::var_os("VICTORY_NATIVE_FIRST_HIT").is_none());
        assert!(!super::native_first_hit());
    }
}
