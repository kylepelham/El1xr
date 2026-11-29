//! `VICTORY_QUAD_HELPERS=1`: in a pixel program, a read of another lane of the quad (a DPP
//! `quad_perm`, a quad `ds_swizzle`) goes through quad reads, which reach helper lanes, not
//! through `WaveReadLaneAt` and a ballot, which leave them out (ported from Belobug's
//! VIctory-Belobug-AMD, via VItoriaBr 2b3c339ef1). Off by default; part of the shader cache
//! key (every `VICTORY_*` the translator names is).

/// Whether `VICTORY_QUAD_HELPERS=1`.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_QUAD_HELPERS").ok().as_deref()))
}

/// `VICTORY_QUAD_GUARD=1` (trustno1 c4cc5453 + #1860; off by default):
/// in divergent pixel blocks, guard quad reads with `waveActiveBallot` so an
/// inactive source lane falls back to this lane's own value (0 derivative)
/// instead of host leftover garbage that bloom spreads as bright specks.
pub(super) fn guard_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_GUARD.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_QUAD_GUARD").ok().as_deref()))
}

/// `VICTORY_SWIZZLE_EXEC=1` (trustno1 #845; off by default):
/// zero `ds_swizzle_b32` reads whose source lane is inactive under EXEC.
pub(super) fn swizzle_exec_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_SWIZZLE.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_SWIZZLE_EXEC").ok().as_deref()))
}

/// `VICTORY_CBV_SUBWORD=1` (trustno1 #1285; off by default):
/// extract and sign/zero-extend byte and 16-bit loads from CBV buffers instead
/// of returning full dwords.
pub(super) fn cbv_subword_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_CBV_SUBWORD.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_CBV_SUBWORD").ok().as_deref()))
}

/// The switch's value: only `1` turns it on.
fn parse(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

#[cfg(test)]
thread_local! {
    /// A test's choice, for its thread only.
    static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_GUARD: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_SWIZZLE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_CBV_SUBWORD: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
#[allow(dead_code)]
pub(super) fn with_guard<T>(on: bool, f: impl FnOnce() -> T) -> T {
    let before = TEST_GUARD.replace(Some(on));
    let result = f();
    TEST_GUARD.set(before);
    result
}

#[cfg(test)]
#[allow(dead_code)]
pub(super) fn with_swizzle_exec<T>(on: bool, f: impl FnOnce() -> T) -> T {
    let before = TEST_SWIZZLE.replace(Some(on));
    let result = f();
    TEST_SWIZZLE.set(before);
    result
}

#[cfg(test)]
#[allow(dead_code)]
pub(super) fn with_cbv_subword<T>(on: bool, f: impl FnOnce() -> T) -> T {
    let before = TEST_CBV_SUBWORD.replace(Some(on));
    let result = f();
    TEST_CBV_SUBWORD.set(before);
    result
}

/// Runs `f` with the switch set to `on` on this thread.
#[cfg(test)]
pub(super) fn with<T>(on: bool, f: impl FnOnce() -> T) -> T {
    let before = TEST_ON.replace(Some(on));
    let result = f();
    TEST_ON.set(before);
    result
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn thread_overrides_work_for_all_switches() {
        assert!(!super::guard_on());
        assert!(!super::swizzle_exec_on());
        assert!(!super::cbv_subword_on());
        super::with_guard(true, || assert!(super::guard_on()));
        super::with_swizzle_exec(true, || assert!(super::swizzle_exec_on()));
        super::with_cbv_subword(true, || assert!(super::cbv_subword_on()));
        assert!(!super::guard_on());
    }

    #[test]
    fn only_one_turns_it_on() {
        assert!(!parse(None));
        assert!(!parse(Some("")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("2")));
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
    }
}
