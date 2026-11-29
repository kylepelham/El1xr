//! (El1xr #425) `VICTORY_TEXTURE_SAFE_SHOW=1` (off by default, read at start): a host slot is
//! never made from a texture's host copy whose first upload has not run.
//!
//! A host copy cut from a texture block (`VICTORY_TEXTURE_HEAPS=1`) holds what the textures
//! placed there before held until a list uploads the title's bytes into it and that list has
//! run. Shown before, the slot reads those bytes as this texture's: multicoloured blocks after
//! loads and teleports, for as long as the pass over the queue of textures picked by index is
//! behind (seconds in a load burst). Two places made such slots at once:
//! - the title's write of a view of a texture object whose copy a prepare thread or a draw
//!   recorded but not yet submitted had made ([`holds`], `HostHeap::mirror_with_made`);
//! - the slots that waited for a texture's copy, made as soon as the copy exists
//!   (`crate::descriptor::make_waiting`, a copy a prepare thread made for the pass).
//!
//! With the switch those slots go on showing what they showed (the same rules as a slot whose
//! texture has no copy yet: the old texture with `VICTORY_KEEP_OTHER_VIEWS`, else null, or
//! mid-gray with `VICTORY_NULL_NEUTRAL`), and stay in the queue: the pass uploads the texture
//! and shows the slot once the submission with that upload has finished (`VICTORY_SHOW_AFTER`,
//! default on), or a draw that reads the slot through a table shows it, its own list uploading
//! the texture first. With the card full the pass still uploads a held slot whose copy is made
//! ([`copy_there`]): it takes no more of the card. Placed texture views were never made at the
//! title's write here (they wait for the pass), and slots a draw or the pass makes are left as
//! they are.
//!
//! Upload tracking: `HostTexture::note_sent` (the submission whose prelude first copies title
//! memory into it, from `PreludeUpload::finish_refresh`) and `HostTexture::landed` ([`landed`]:
//! that submission has finished).
//!
//! Idea from crbns/victory-tapin r35 (`texture/safe.rs`, `HostTexture::note_sent`/`landed`),
//! GPL-3.0-or-later; redone on this tree, which shows placed views and flips differently.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::View;

#[cfg(test)]
thread_local! {
    /// This thread's switch in place of the environment's (tests).
    static FORCE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the switch is on (`1`).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCE.with(std::cell::Cell::get) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var_os("VICTORY_TEXTURE_SAFE_SHOW").as_deref());
        if on {
            tracing::info!(
                "texture slots are not shown before their host copy's first upload has run (VICTORY_TEXTURE_SAFE_SHOW)"
            );
        }
        on
    })
}

fn parse(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// Whether an upload counted at submission `sent` (0: none yet) has run, `finished` being the
/// submissions finished so far (`crate::host::submissions_finished`, in order).
pub(crate) fn landed(sent: u64, finished: u64) -> bool {
    sent != 0 && sent <= finished
}

/// Since the last line: title writes held, waiting slots left to the pass, slots uploaded with
/// the card full as their copy was there.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
const HELD_WRITE: usize = 0;
const HELD_WAITING: usize = 1;
const FULL_UPLOAD: usize = 2;

/// The texture object a shader view shows, if it is one the title fills from its memory and
/// the host never wrote (a target, depth or unordered access texture, a buffer, a copy or
/// resolve destination, an adopted card texture: none).
#[cfg(windows)]
fn title_texture(view: &View) -> Option<crate::object::This> {
    let &View::Shader(r, _) = view else {
        return None;
    };
    let this = r as crate::object::This;
    (r != 0
        && crate::resource::buffer_bytes(this).is_none()
        && crate::resource::title_fills(this)
        && !crate::resource::host_written_mark(this))
    .then_some(this)
}

/// Whether a slot is held for `landed`, the texture's copy's state
/// ([`crate::resource::host_copy_landed`]): no copy yet or one being made, or a copy whose
/// first upload has not run.
fn held(landed: Option<bool>) -> bool {
    landed != Some(true)
}

/// Whether the title's write of `view` into a slot is not shown now (switch on): a texture
/// object whose host copy has not had its first upload run. Counted.
#[cfg(windows)]
pub(super) fn holds(view: &View) -> bool {
    if !on() {
        return false;
    }
    let Some(this) = title_texture(view) else {
        return false;
    };
    let hold = held(crate::resource::host_copy_landed(this));
    if hold {
        COUNTS[HELD_WRITE].fetch_add(1, Relaxed);
    }
    hold
}

/// Whether `make_waiting` leaves a slot that waited for texture `view`'s copy to the pass
/// (switch on): the copy exists now but its first upload has not run. Counted.
#[cfg(windows)]
pub(crate) fn leaves_waiting(view: &View) -> bool {
    if !on() {
        return false;
    }
    let Some(this) = title_texture(view) else {
        return false;
    };
    let leave = held(crate::resource::host_copy_landed(this));
    if leave {
        COUNTS[HELD_WAITING].fetch_add(1, Relaxed);
    }
    leave
}

/// Whether the pass may upload the texture of the title's slot at `handle` with the card full
/// (switch on): a texture object whose host copy is made, so the upload takes none of the
/// card's memory (a slot [`holds`] kept back is not made from its view, which is what lets the
/// pass upload it otherwise). Counted.
#[cfg(windows)]
pub(crate) fn copy_there(handle: Option<u64>) -> bool {
    if !on() {
        return false;
    }
    let there = handle
        .and_then(crate::descriptor::view)
        .as_ref()
        .and_then(title_texture)
        .is_some_and(|this| crate::resource::host_copy_landed(this).is_some());
    if there {
        COUNTS[FULL_UPLOAD].fetch_add(1, Relaxed);
    }
    there
}

/// Logs the counts on the frame-meter cadence while the switch is on, and starts them over.
pub(crate) fn log(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let [write, waiting, full] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if write + waiting + full == 0 {
        return;
    }
    tracing::info!(
        "texture slots not shown before their copy's first upload ran (VICTORY_TEXTURE_SAFE_SHOW), per frame: \
         title writes held {:.1}, waiting slots left to the pass {:.1}, uploaded with the card full as the copy was there {:.1}",
        write as f64 / frames,
        waiting as f64 / frames,
        full as f64 / frames
    );
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_one_turns_it_on() {
        assert!(!parse(None));
        assert!(!parse(Some("0".as_ref())));
        assert!(!parse(Some("".as_ref())));
        assert!(!parse(Some("on".as_ref())));
        assert!(parse(Some("1".as_ref())));
    }

    /// An upload has run once its submission has finished, never before; none sent is never.
    #[test]
    fn an_upload_lands_when_its_submission_finishes() {
        assert!(!landed(0, 0));
        assert!(!landed(0, 1_000));
        assert!(!landed(7, 6));
        assert!(landed(7, 7));
        assert!(landed(7, 8));
    }

    #[test]
    fn a_slot_is_held_unless_its_copy_landed() {
        assert!(held(None), "no copy, or one being made");
        assert!(held(Some(false)), "first upload not run");
        assert!(!held(Some(true)));
    }

    /// A fresh host copy has not landed; its first upload counted at a submission not finished
    /// yet leaves it so. Buffers, targets and views of nothing are not title textures.
    #[test]
    fn a_fresh_copy_has_not_landed() {
        let image = crate::resource::test_lazy_texture();
        let view = View::Shader(image as usize, None);
        assert_eq!(title_texture(&view), Some(image));
        assert_eq!(title_texture(&View::Shader(0, None)), None);
        assert_eq!(title_texture(&View::Constant(0x1000, 256)), None);
        let held_lock = crate::resource::test_hold_texture(image);
        assert_eq!(
            crate::resource::host_copy_landed(image),
            None,
            "being made: held"
        );
        drop(held_lock);
        if crate::host::host().is_some() {
            let copy = crate::resource::host_copy(image).expect("made");
            assert_eq!(crate::resource::host_copy_landed(image), Some(false));
            assert!(!copy.landed());
        } else {
            assert_eq!(crate::resource::host_copy_landed(image), None, "no copy");
        }
        crate::resource::test_release_texture(image);
    }

    /// The title's write of a view of a texture whose fresh copy has not landed leaves the slot
    /// as it was with the switch on (it stays in the queue of textures picked by index), and is
    /// made at once with it off, as before. A draw's read makes it either way.
    #[test]
    fn a_title_write_of_an_unlanded_copy_is_held() {
        if crate::host::host().is_none() {
            return; // no host GPU here
        }
        let Some(heap) = super::super::HostHeap::new(false, 8) else {
            return;
        };
        let image = crate::resource::test_lazy_texture();
        let copy = crate::resource::host_copy(image).expect("made");
        assert!(!copy.landed());
        let mut slots = [[0u32; 8]; 8];
        let view = View::Shader(image as usize, None);
        let handle = slots[2].as_mut_ptr() as u64;
        crate::descriptor::record(handle, view.clone());
        FORCE.with(|f| f.set(Some(true)));
        let _ = heap.mirror(2, handle, false);
        assert!(!heap.made(2), "held: not made from the unlanded copy");
        assert!(heap.slot_may(2, super::super::SLOT_IN_TEXTURES), "left to the pass");
        assert!(leaves_waiting(&view), "make_waiting leaves it too");
        let _ = heap.mirror(2, handle, true);
        assert!(heap.made(2), "a draw's read makes it");
        let other = slots[3].as_mut_ptr() as u64;
        crate::descriptor::record(other, view.clone());
        FORCE.with(|f| f.set(Some(false)));
        let _ = heap.mirror(3, other, false);
        assert!(heap.made(3), "off: made at once, as before");
        assert!(!leaves_waiting(&view));
        FORCE.with(|f| f.set(None));
        drop(copy);
        crate::resource::test_release_texture(image);
    }
}
