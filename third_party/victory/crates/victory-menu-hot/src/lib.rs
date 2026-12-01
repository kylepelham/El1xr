//! (hotswap #457) The mod menu's hot layer as a DLL: victory-gpu's `hot_menu` (the shell,
//! `VICTORY_HOT_MENU=1`, `VICTORY_HOT_MENU_DLL=<this DLL>`) copies it aside, loads the copy (never
//! unloaded) and calls [`victory_menu_frame`] each time the menu paints; each rebuild is loaded the
//! same way. The ABI is `victory_menu_abi`'s: input and state in, a draw list, native calls and the
//! new state out. This layer draws a strip at the foot of the menu with its label and how many
//! paints it has seen in total (its state, kept across reloads) in the header row, lays out the
//! menu pages in [`views`] (the menu v2's built-in rows in, their layout out) and moves the
//! cursor ([`keys`]: keys in, an action out).
//!
//! Build: `cargo build --profile hot-dll -p victory-menu-hot` (target/hot-dll/victory_menu_hot.dll).

use victory_menu_abi::{self as abi, Frame, Input, Item, KeyIn, Out, ViewIn};

pub mod keys;

pub mod views;

/// The strip's label: edit it, rebuild, and the running menu shows the new one.
pub const LABEL: &str = "Hot menu layer";

/// The state this layer keeps: paints seen in total (u64), whichever build saw them.
fn paints(state: &[u8]) -> u64 {
    state
        .get(..8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

/// One paint's answer.
pub fn frame(input: &Input, state: &[u8]) -> Frame {
    let seen = paints(state) + 1;
    let line = format!("{LABEL}  \u{b7}  load {}  \u{b7}  {seen} paints", input.loads);
    Frame {
        items: vec![Item::Header {
            font: 6,
            rgb: [0x9a, 0x90, 0xb0],
            text: line,
        }],
        calls: Vec::new(),
        state: seen.to_le_bytes().to_vec(),
    }
}

fn answer(input: &[u8], state: &[u8]) -> (i32, Vec<u8>) {
    match Input::decode(input) {
        Some(input) => (0, frame(&input, state).encode()),
        None => (
            1,
            format!("hot menu: input of another ABI (this DLL: {})", abi::ABI).into_bytes(),
        ),
    }
}

/// # Safety
/// `ptr` names `len` readable bytes (or `len` is 0).
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the caller's.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

#[unsafe(no_mangle)]
pub extern "C" fn victory_menu_abi() -> u32 {
    abi::ABI
}

/// # Safety
/// `input` and `state` name that many bytes; `out` is writable; free it with
/// [`victory_menu_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_menu_frame(
    input: *const u8,
    input_len: usize,
    state: *const u8,
    state_len: usize,
    out: *mut Out,
) -> i32 {
    // SAFETY: the caller's.
    let (input, state) = unsafe { (bytes(input, input_len), bytes(state, state_len)) };
    let (code, bytes) = std::panic::catch_unwind(|| answer(input, state))
        .unwrap_or_else(|_| (1, b"hot menu: the frame panicked".to_vec()));
    // SAFETY: the caller's.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = Out::from_vec(bytes);
    }
    code
}

/// # Safety
/// `input` names `input_len` bytes; `out` is writable; free it with [`victory_menu_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_menu_view(input: *const u8, input_len: usize, out: *mut Out) -> i32 {
    // SAFETY: the caller's.
    let input = unsafe { bytes(input, input_len) };
    let (code, bytes) = std::panic::catch_unwind(|| match ViewIn::decode(input) {
        Some(input) => match views::view(&input) {
            Some(view) => (0, view.encode()),
            None => (abi::VIEW_BUILT_IN, Vec::new()),
        },
        None => (1, format!("hot menu: a view input of another ABI (this DLL: {})", abi::ABI).into_bytes()),
    })
    .unwrap_or_else(|_| (1, b"hot menu: the view panicked".to_vec()));
    // SAFETY: the caller's.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = Out::from_vec(bytes);
    }
    code
}

/// # Safety
/// `input` names `input_len` bytes; `out` is writable; free it with [`victory_menu_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_menu_key(input: *const u8, input_len: usize, out: *mut Out) -> i32 {
    // SAFETY: the caller's.
    let input = unsafe { bytes(input, input_len) };
    let (code, bytes) = std::panic::catch_unwind(|| match KeyIn::decode(input) {
        Some(input) => match keys::key(&input) {
            Some(out) => (0, out.encode()),
            None => (abi::KEY_BUILT_IN, Vec::new()),
        },
        None => (1, format!("hot menu: a key input of another ABI (this DLL: {})", abi::ABI).into_bytes()),
    })
    .unwrap_or_else(|_| (1, b"hot menu: the key panicked".to_vec()));
    // SAFETY: the caller's.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = Out::from_vec(bytes);
    }
    code
}

/// # Safety
/// `out` was filled by [`victory_menu_frame`], [`victory_menu_view`] or [`victory_menu_key`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_menu_free(out: *mut Out) {
    // SAFETY: the caller's.
    unsafe { abi::free(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layer_counts_paints_through_its_state_and_shows_its_label() {
        let input = Input {
            paint: 5,
            loads: 2,
            natives: "6000 found".into(),
            ..Input::default()
        };
        let first = frame(&input, &[]);
        assert_eq!(paints(&first.state), 1);
        let second = frame(&input, &first.state);
        assert_eq!(paints(&second.state), 2);
        let Item::Header { text, .. } = &second.items[0] else {
            panic!("a header item")
        };
        assert!(
            text.starts_with(LABEL) && text.contains("2 paints") && text.contains("load 2"),
            "{text}"
        );
        let (code, bytes) = answer(&input.encode(), &second.state);
        assert_eq!(code, 0);
        assert_eq!(Frame::decode(&bytes).map(|f| paints(&f.state)), Some(3));
        assert_eq!(answer(b"x", &[]).0, 1);
    }
}
