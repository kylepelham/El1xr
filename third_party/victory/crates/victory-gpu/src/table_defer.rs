//! A texture a draw reads through a fresh descriptor table for the first
//! time (no host copy yet) is not made and uploaded on the thread that
//! records the draw (`VICTORY_TABLE_DEFER`, on; `0` turns it off): it is
//! handed to the texture prepare threads (`crate::texture::prepare`, ahead of
//! the texture pass's queue) and the table's slot reads nothing (a null view)
//! until they made it ready. The next draw that binds it finds it ready and
//! records its upload as before, from the staging buffer the thread made.
//!
//! During world streaming the recording threads spent 200-1000 ms a frame
//! (all threads) making fresh tables, much of it making host copies and
//! staging buffers of textures read for the first time.
//!
//! (texflicker, #96) A texture the texture pass uploaded is let go of its
//! staging buffer after (`crate::draw`), so it reads as never staged here
//! though its host copy holds it: its slot was left null for a frame, the
//! diner's far layer dark every ~2 s. `VICTORY_PREPARE_PRUNE_SAFE` (live):
//! such a texture is read as it is, its upload recorded now as before
//! (`crate::texture::prepare::prune_safe`).
//!
//! Never for a draw of the title's decoration bake (what it reads must be
//! there now: shortened bakes left faces black), for dispatches, for views
//! other than shader resource views of textures the title fills, without
//! prepare threads, or while the card has no room for new host copies.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::descriptor::View;
use crate::object::This;

thread_local! {
    /// While a draw binds (`State::bind`): whether its tables' textures
    /// may wait (not a bake draw, not a dispatch).
    static MAY_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Since the last line: table slots left null for a texture being made
/// ready, of them the textures handed out now, and of them the slots whose
/// texture's host copy held an upload already; slots not left null for that
/// (`VICTORY_PREPARE_PRUNE_SAFE`).
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The switch (`VICTORY_TABLE_DEFER`; on unless `0`).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| switch(std::env::var_os("VICTORY_TABLE_DEFER").as_deref()))
}

fn switch(value: Option<&std::ffi::OsStr>) -> bool {
    value.map_or(cfg!(test), |v| v != "0")
}

/// The bytes a frame may hand out, as the texture pass's
/// (`VICTORY_TEXTURE_STAGE_MB`, 192 unless set).
fn budget() -> u64 {
    static MB: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MB.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_STAGE_MB")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(192)
    }) << 20
}

/// A draw starts binding: `bake` a draw of the title's decoration bake,
/// `compute` a dispatch.
pub(crate) fn begin(bake: bool, compute: bool) {
    MAY_WAIT.set(may_wait(
        on(),
        crate::texture::prepare::threads(),
        bake,
        compute,
    ));
}

fn may_wait(on: bool, threads: usize, bake: bool, compute: bool) -> bool {
    on && threads > 0 && !bake && !compute
}

/// What a texture's state says about leaving its table slot null now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Texture {
    /// A shader resource view the draw's shader reads.
    read: bool,
    title_fills: bool,
    host_copy_made: bool,
    /// Its staging buffer holds the mips the view shows: uploaded before.
    staged: bool,
    /// Its host copy holds an upload of the mips the view shows (one the
    /// texture pass let the staging buffer of go after).
    filled: bool,
    host_refused: bool,
    room: bool,
}

/// Whether the texture is one to hand out instead of uploading it now:
/// never staged, and a host copy made or room on the card to make one.
fn candidate(t: Texture) -> bool {
    t.read && t.title_fills && !t.staged && !t.host_refused && (t.host_copy_made || t.room)
}

/// Whether a candidate's slot is read as it is, not left null: its host
/// copy is filled and `VICTORY_PREPARE_PRUNE_SAFE` is on.
fn reads_filled(t: Texture, safe: u64) -> bool {
    safe != 0 && t.filled
}

/// What a table handed out, by resource and first mip: found again with
/// nothing held for it, the prepare threads made nothing of it (or it was
/// taken another way), and the table uploads it itself, as before.
static HANDED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(usize, u32)>>> =
    std::sync::LazyLock::new(Default::default);

/// Past this many, what tables handed out is forgotten (textures the title
/// let go of before a table read them again).
const HANDED_MOST: usize = 1 << 16;

/// What to do with a texture a table handed out before (`was_handed`), by
/// what the prepare threads hold for it now: `Some(true)` leave the slot
/// null (still being made, ahead of the texture pass's queue),
/// `Some(false)` upload it now (made ready, nothing came of it, or the
/// texture pass handed it out at the back of its queue), `None` look as for
/// a new one.
fn again(was_handed: bool, held: crate::texture::prepare::Held) -> Option<bool> {
    use crate::texture::prepare::Held;
    match (was_handed, held) {
        (true, Held::Pending) => Some(true),
        (false, Held::Pending) => Some(false),
        (_, Held::Ready) => Some(false),
        (true, Held::Nothing) => Some(false),
        (false, Held::Nothing) => None,
    }
}

/// Whether table slot `title_slot` (the title's slot of the table entry),
/// read as `kind` through `view`, is left null for this draw because its
/// texture is being made ready on the prepare threads. False: make it and
/// make it readable now, as before.
pub(crate) fn wait(
    view: &View,
    kind: Option<victory_shader::ResourceType>,
    title_slot: Option<u32>,
) -> bool {
    if !MAY_WAIT.get() {
        return false;
    }
    let Some(slot) = title_slot else {
        return false;
    };
    let read = kind == Some(victory_shader::ResourceType::Srv);
    if !read {
        return false;
    }
    let (resource, first) = match view {
        View::Shader(resource, _) => (*resource as This, 0),
        View::Placed(false, _, desc) => match crate::descriptor::host::placed_texture(view) {
            Some(View::Shader(resource, _)) => (resource as This, crate::resource::first_mip(desc)),
            _ => return false,
        },
        _ => return false,
    };
    let uploaded = crate::resource::host_copy_uploaded_from(resource);
    let made = uploaded.is_some();
    let t = Texture {
        read,
        title_fills: crate::resource::title_fills(resource),
        host_copy_made: made,
        staged: made && crate::resource::staged_first(resource) <= first,
        filled: uploaded.is_some_and(|f| f <= first),
        host_refused: crate::resource::host_refused(resource),
        room: crate::resource::room_lately(),
    };
    if !candidate(t) {
        return false;
    }
    // (El1xr) `VICTORY_STAGING_HOLD_MS` let its staging buffer go: never a null slot for it.
    if crate::staging_hold::reads_as_is(resource as usize, t.filled) {
        return false;
    }
    // (El1xr) `VICTORY_IDLE_EVICT_S` let its host copy go: made and uploaded now, never null.
    if crate::idle_evict::reads_now(resource as usize) {
        return false;
    }
    if reads_filled(t, crate::texture::prepare::prune_safe()) {
        STATS[3].fetch_add(1, Relaxed);
        crate::flicker_catch::count(crate::flicker_catch::Kind::TableKeptFilled);
        line();
        return false;
    }
    let key = (resource as usize, first);
    let was_handed = HANDED.lock().unwrap_or_else(|e| e.into_inner()).contains(&key);
    let held = crate::texture::prepare::held(resource, first);
    let waits = match again(was_handed, held) {
        Some(waits) => {
            if !waits {
                HANDED.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            }
            waits
        }
        None => {
            use crate::texture::prepare::Look;
            match crate::texture::prepare::look_urgent(
                slot,
                resource,
                first,
                budget(),
                crate::frame::current(),
            ) {
                Look::Go | Look::Full => false,
                Look::Wait => true,
                Look::Handed(_) => {
                    let mut handed = HANDED.lock().unwrap_or_else(|e| e.into_inner());
                    if handed.len() >= HANDED_MOST {
                        handed.clear();
                    }
                    handed.insert(key);
                    STATS[1].fetch_add(1, Relaxed);
                    true
                }
            }
        }
    };
    // (texflicker) `VICTORY_TABLE_NULL_ONCE`: only the first time.
    if waits && crate::table_null::keeps(resource as usize) {
        HANDED.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        return false;
    }
    if waits {
        crate::table_null::nulled(
            resource as usize,
            crate::table_null::Look {
                slot,
                first,
                host_copy: made,
                uploaded_from: uploaded,
                staged_first: crate::resource::staged_first(resource),
                held: match held {
                    crate::texture::prepare::Held::Pending => "pending",
                    crate::texture::prepare::Held::Ready => "ready",
                    crate::texture::prepare::Held::Nothing => "nothing",
                },
                handed_before: was_handed,
            },
        );
        STATS[0].fetch_add(1, Relaxed);
        crate::flicker_catch::count(crate::flicker_catch::Kind::TableNulled);
        if t.filled {
            STATS[2].fetch_add(1, Relaxed);
            crate::flicker_catch::count(crate::flicker_catch::Kind::TableNulledFilled);
        }
        line();
    }
    waits
}

/// The table's upload of title slot `slot` is recorded now (`None`: no
/// longer): what was made ready for it is taken as serving that slot, not
/// kept until the prepare threads' prune.
pub(crate) fn serving(slot: Option<u32>) {
    if MAY_WAIT.get() {
        crate::texture::prepare::serving(slot);
    }
}

/// About every five seconds while slots are left null: how many.
fn line() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let next = NEXT.load(Relaxed);
    if now < next
        || NEXT
            .compare_exchange(next, now + 5000, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let [null, handed, null_filled, kept_filled] = [0, 1, 2, 3].map(|i| STATS[i].swap(0, Relaxed));
    tracing::info!(
        null,
        handed,
        null_filled,
        kept_filled,
        "table slots left null while their texture's first upload is made ready on the prepare threads (VICTORY_TABLE_DEFER=0: made on the recording thread)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_zero() {
        assert!(switch(None));
        assert!(switch(Some(std::ffi::OsStr::new("1"))));
        assert!(!switch(Some(std::ffi::OsStr::new("0"))));
    }

    /// Bakes, dispatches, the switch off and no prepare threads: never.
    #[test]
    fn only_plain_draws_with_prepare_threads_may_wait() {
        assert!(may_wait(true, 4, false, false));
        assert!(!may_wait(true, 4, true, false));
        assert!(!may_wait(true, 4, false, true));
        assert!(!may_wait(false, 4, false, false));
        assert!(!may_wait(true, 0, false, false));
    }

    /// Only a read texture the title fills, never staged, not refused,
    /// with a host copy or room on the card for one.
    #[test]
    fn only_never_staged_title_textures_are_handed_out() {
        let t = Texture {
            read: true,
            title_fills: true,
            host_copy_made: false,
            staged: false,
            host_refused: false,
            room: true,
            filled: false,
        };
        assert!(candidate(t));
        assert!(!candidate(Texture { read: false, ..t }));
        assert!(!candidate(Texture { title_fills: false, ..t }));
        assert!(!candidate(Texture { staged: true, ..t }));
        assert!(!candidate(Texture { host_refused: true, ..t }));
        assert!(!candidate(Texture { room: false, ..t }));
        let made = Texture { host_copy_made: true, room: false, ..t };
        assert!(candidate(made));
        assert!(!candidate(Texture { staged: true, ..made }));
    }

    /// (texflicker, #96) A texture whose host copy holds its upload (the
    /// texture pass let its staging buffer go) is still a candidate, as
    /// before; with `VICTORY_PREPARE_PRUNE_SAFE` its slot is read as it is.
    #[test]
    fn a_filled_host_copy_is_read_as_it_is_only_when_safe() {
        let filled = Texture {
            read: true,
            title_fills: true,
            host_copy_made: true,
            staged: false,
            host_refused: false,
            room: true,
            filled: true,
        };
        assert!(candidate(filled));
        assert!(!reads_filled(filled, 0));
        assert!(reads_filled(filled, 1));
        assert!(reads_filled(filled, 2));
        assert!(!reads_filled(Texture { filled: false, ..filled }, 1));
    }

    /// A slot is never left null for good: once handed out, a texture with
    /// nothing held for it any more is uploaded by the table itself.
    #[test]
    fn a_handed_texture_with_nothing_held_is_uploaded_now() {
        use crate::texture::prepare::Held;
        assert_eq!(again(true, Held::Pending), Some(true));
        assert_eq!(again(false, Held::Pending), Some(false));
        assert_eq!(again(true, Held::Ready), Some(false));
        assert_eq!(again(false, Held::Ready), Some(false));
        assert_eq!(again(true, Held::Nothing), Some(false));
        assert_eq!(again(false, Held::Nothing), None);
    }

    /// Outside a draw's binding nothing waits.
    #[test]
    fn nothing_waits_outside_a_binding() {
        MAY_WAIT.set(false);
        let view = View::Shader(1, None);
        assert!(!wait(
            &view,
            Some(victory_shader::ResourceType::Srv),
            Some(3)
        ));
    }
}
