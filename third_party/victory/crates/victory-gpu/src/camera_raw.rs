//! (El1xr) One frame's camera constants as raw bytes, on request: the trainer's "Save this spot"
//! ([`crate::modmenu::spot`]) asks, and the next finished frame ([`crate::camera::finish`]) copies
//! the velocity pass's view record and pass constants (`b0`) as the renderer saw them, with the
//! camera built from them. Read only, through the same checked title-memory read as the camera
//! record; nothing is copied unless asked.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::camera::Derived;

/// The most bytes copied from each buffer.
pub const MOST: usize = 4096;

/// What one frame's velocity pass bound, as bytes.
#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub frame: u64,
    /// The view record buffer (its element 0 first) and the pass constants.
    pub record: Vec<u8>,
    pub constants: Vec<u8>,
    /// Their title addresses.
    pub sources: [u64; 2],
    pub camera: Option<Derived>,
    /// Every camera self-check passed.
    pub valid: bool,
}

static WANT: AtomicBool = AtomicBool::new(false);
static TAKEN: Mutex<Option<Raw>> = Mutex::new(None);

/// Asks for the next finished frame's bytes (a later [`take`] returns them).
pub fn request() {
    *TAKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    WANT.store(true, Relaxed);
}

/// Whether a frame's bytes are wanted.
pub fn wanted() -> bool {
    WANT.load(Relaxed)
}

/// The asked-for frame's bytes, once.
pub fn take() -> Option<Raw> {
    TAKEN.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Copies the buffers at `view` and `constants` (address, length) with `read`; called by the
/// camera's frame end while [`wanted`]. A buffer that does not read is left empty.
pub fn capture(
    frame: u64,
    view: (u64, u64),
    constants: (u64, u64),
    camera: Option<Derived>,
    valid: bool,
    read: &dyn Fn(u64, &mut [u8]) -> bool,
) {
    if !WANT.swap(false, Relaxed) {
        return;
    }
    let copy = |(at, len): (u64, u64)| {
        let mut b = vec![0u8; (len as usize).min(MOST)];
        if b.is_empty() || !read(at, &mut b) {
            b.clear();
        }
        b
    };
    let raw = Raw {
        frame,
        record: copy(view),
        constants: copy(constants),
        sources: [view.0, constants.0],
        camera,
        valid,
    };
    *TAKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(raw);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_copied_once_and_only_when_asked() {
        let read = |at: u64, out: &mut [u8]| {
            for (i, b) in out.iter_mut().enumerate() {
                *b = (at as usize + i) as u8;
            }
            true
        };
        capture(1, (0x10, 8), (0x20, 4), None, false, &read);
        assert!(take().is_none(), "nothing asked");
        request();
        assert!(wanted());
        capture(2, (0x10, 8), (0x20, 2 * MOST as u64), None, true, &read);
        assert!(!wanted());
        let raw = take().expect("asked");
        assert_eq!(raw.frame, 2);
        assert_eq!(raw.record, (0x10u8..0x18).collect::<Vec<_>>());
        assert_eq!(raw.constants.len(), MOST, "capped");
        assert_eq!(raw.sources, [0x10, 0x20]);
        assert!(take().is_none(), "taken once");
        request();
        capture(3, (0x10, 8), (0x20, 4), None, true, &|_, _| false);
        let raw = take().expect("asked");
        assert!(
            raw.record.is_empty() && raw.constants.is_empty(),
            "unreadable left empty"
        );
    }
}
