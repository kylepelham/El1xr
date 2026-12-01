//! (pacing #427) `VICTORY_PRESENT_NO_WINDOW_WATCH=1` (restart; off by default): right after the
//! swap chain is made, `MakeWindowAssociation(hwnd, NO_WINDOW_CHANGES | NO_ALT_ENTER)`, so DXGI
//! stops watching the window's message queue and never answers Alt+Enter with a fullscreen switch
//! of its own (our window modes are `victory-hle`'s `window_mode`, not DXGI's).
//!
//! Why: the swap chain presents to the title's window, whose messages the title's own thread
//! pumps, while `Present` runs on `victory-submit`. With the window watched, DXGI may need that
//! thread to answer before a present goes on; when the title's window thread is busy or waiting
//! (in a long title step, a suspend, or on our own frame), the present waits with it. That fits the
//! prison stalls (1-6 s inside the present, no work of ours behind them) only if the probe's
//! `slow present` line says `Present` and the card fence had reached what was signalled at entry
//! (a card behind on its work shows a fence short of it instead, and this does not help).

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dxgi::*;

/// `DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER`.
const FLAGS: u32 = 0x1 | 0x2;

fn on_for(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// After the swap chain for `hwnd` is made from `factory`.
pub(crate) fn associate(factory: &IDXGIFactory2, hwnd: HWND) {
    if !on_for(
        std::env::var("VICTORY_PRESENT_NO_WINDOW_WATCH")
            .ok()
            .as_deref(),
    ) {
        return;
    }
    // SAFETY: our factory and the window its swap chain presents to.
    let r = unsafe { factory.MakeWindowAssociation(hwnd, DXGI_MWA_FLAGS(FLAGS)) };
    tracing::info!(
        ok = r.is_ok(),
        "DXGI no longer watches the window's messages (VICTORY_PRESENT_NO_WINDOW_WATCH=1)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_turns_it_on() {
        assert!(on_for(Some("1")));
        assert!(on_for(Some(" 1 ")));
        assert!(!on_for(Some("0")));
        assert!(!on_for(None));
    }
}
