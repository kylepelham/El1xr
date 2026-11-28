//! (`VICTORY_FP32_DENORM=ftz|preserve`) The 32-bit denormal mode of every translated program:
//! the entry function's `"fp32-denorm-mode"` attribute, as DXC writes it for `-denorm`.
//! Without the switch the attribute is left out, which DXIL reads as `any`: the host driver
//! picks.
//!
//! The console flushes: the FLOAT_MODE of every program the title ships is 0xC0 (stage record
//! +0x44 in all 26,698 FSSM records of shaders.rpf; the 1,165 RSRC1 words captured at
//! pipeline creation read 0xC0 or 0xCC): FP_DENORM bits 4-5 (32-bit) are 0, flush inputs and
//! results, bits 6-7 (16/64-bit) are 3, keep them. No program writes MODE bits 4-5
//! (`s_denorm_mode` or `s_setreg` over them: none in the corpus). So `ftz` gives every host
//! the console's 32-bit behaviour; `preserve` keeps 32-bit denormals, which the console does
//! not (for A/B only). Retranslates (shader cache key).

#[cfg(test)]
thread_local! {
    /// Tests: the mode for this thread, over the environment.
    pub(super) static FORCED: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// The `"fp32-denorm-mode"` value to write (`ftz` or `preserve`), or `None` to leave it out.
pub fn mode() -> Option<&'static str> {
    #[cfg(test)]
    if let Some(mode) = FORCED.get() {
        return Some(mode);
    }
    static MODE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("VICTORY_FP32_DENORM").ok().as_deref() {
            Some("ftz") => Some("ftz"),
            Some("preserve") => Some("preserve"),
            _ => None,
        },
    )
}
