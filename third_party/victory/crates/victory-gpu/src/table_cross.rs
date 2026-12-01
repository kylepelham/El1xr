//! (cpuhot, #469, round 17) `VICTORY_TABLE_CROSS_LIST=1` (Live; off by default): a descriptor
//! table made in one list's dynamic slots is found again by other lists, which take those slots
//! instead of making the table again.
//!
//! At the canal pier about 10k tables a frame were made (9 us each across the recording
//! threads: view lookups, view making, readiness, the title's slots) and only about 3.3k were a
//! table already made in the same list; the rest were each list's first bind of a table, the
//! made slots being the list's own (`State::fresh_tables`, cleared at its reset).
//!
//! What a list that takes another's table still does is what a list does for a table it made
//! earlier in its own recording (`State::tables`, "found made"): its readiness, per list
//! (`readable_with`: states and transitions, twins, copy-backs, refreshes and write steps,
//! the list's count of changes), and its own ready notes. Only the slots are shared: what a
//! make writes in them follows from the table's key (its contents, as for a list's own
//! tables) and, over time, from what a view memo entry (`view_memo`) checks: the texture and
//! buffer view epochs, `shadow::shape`, and each shown texture's let-go counter. A table is
//! offered only when none of those moved while it was made, and taken only while none moved
//! since.
//!
//! Not offered: tables with a constant buffer slot (made from the list's scratch constants or
//! refreshed by the list's own make), tables a shader writes through, tables with a slot made
//! later (`table_defer`), and tables showing a tiled texture with no level yet (made again
//! once one arrives, as the memo does).
//!
//! Lifetime: a list's dynamic slots are given back when its submission has run
//! (`State::tables_done`). Once a list offered a table, its slots are held by a [`Hold`]
//! instead, which each list that took one of its tables holds too until its own submission
//! has run; the last to let go gives the slots back. With `VICTORY_KEEP_PER_LIST` the
//! resources a table's slots show are held by the list that made it; a list that takes the
//! table holds them too.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use victory_core::settings::Live;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::descriptor::View;
use crate::host::HostList;

static ON: Live = Live::flag("VICTORY_TABLE_CROSS_LIST");

pub(crate) fn on() -> bool {
    #[cfg(test)]
    if FORCED.get() {
        return true;
    }
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    /// The switch on for this test thread only.
    static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// `VICTORY_TABLE_CROSS_KINDS` on for this test thread only.
    static FORCED_KINDS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A list's dynamic slots (as `State::dynamic` holds them), given back when the last list that
/// uses its tables has run.
pub(crate) struct Hold(Mutex<Vec<(usize, u64, u32, u32)>>);

impl Drop for Hold {
    fn drop(&mut self) {
        let slots = self.0.get_mut().unwrap_or_else(|e| e.into_inner());
        crate::descriptor::release_dynamic_many(slots);
        #[cfg(test)]
        RELEASED.fetch_add(1, Relaxed);
    }
}

#[cfg(test)]
static RELEASED: AtomicU64 = AtomicU64::new(0);

/// A list's part: the hold of its own slots once it offered a table, and those of the tables
/// it took.
#[derive(Default)]
pub(crate) struct Lists {
    own: Option<Arc<Hold>>,
    taken: Vec<Arc<Hold>>,
}

/// The list's submission has run (or it is reset): its slots `dynamic` go back now, or with
/// the last list that took one of its tables; the tables it took are let go.
pub(crate) fn release(lists: &mut Lists, dynamic: &[(usize, u64, u32, u32)]) {
    lists.taken.clear();
    match lists.own.take() {
        Some(hold) => hold
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(dynamic),
        None => crate::descriptor::release_dynamic_many(dynamic),
    }
}

/// What a table's made slots follow from besides its key.
type Stamp = (u64, u64, u64);

fn stamp() -> Stamp {
    (
        crate::resource::view_epoch(),
        crate::shadow::view_epoch(),
        crate::shadow::shape(),
    )
}

/// The title heap, its host heap, and the table's key (`State::fresh_tables`).
pub(crate) type Key = (usize, u64, (u64, u32, u64));

struct Entry {
    first: u32,
    hold: Weak<Hold>,
    at: Stamp,
    buffers: bool,
    textures: Box<[(usize, u32)]>,
    constants: Box<[(u64, u32, u64)]>,
    kept: Box<[ID3D12Resource]>,
}

/// (`VICTORY_TABLE_CROSS_KINDS=1`, Live, off by default) A table no buffer view of which it
/// shows is not made stale by the buffer counts (`shadow::view_epoch`, `shadow::shape`),
/// which guard buffer views only (`view_memo::Kind`); its textures are checked one by one
/// (`view_gen`) besides the texture view epoch.
pub(crate) static KINDS: Live = Live::flag("VICTORY_TABLE_CROSS_KINDS");

fn stamp_for(buffers: bool) -> Stamp {
    #[cfg(test)]
    let kinds = KINDS.get_bool() || FORCED_KINDS.get();
    #[cfg(not(test))]
    let kinds = KINDS.get_bool();
    if !buffers && kinds {
        (crate::resource::view_epoch(), 0, 0)
    } else {
        stamp()
    }
}

const SHARDS: usize = 32;
/// Entries a shard keeps before it lets go those whose slots are gone, then all.
const SHARD_CAP: usize = 4096;

static CACHE: LazyLock<[Mutex<HashMap<Key, Entry>>; SHARDS]> =
    LazyLock::new(|| std::array::from_fn(|_| Mutex::new(HashMap::new())));

fn shard(key: &Key) -> &'static Mutex<HashMap<Key, Entry>> {
    let h = (key.2.2 ^ key.2.0.rotate_left(17) ^ key.0 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    &CACHE[(h >> 59) as usize % SHARDS]
}

/// Taken, offered, refused (not offered), stale (a count moved), gone (its slots given back).
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

thread_local! {
    /// Resources the table being made on this thread had its list hold
    /// (`keep_per_list::hold`), while a [`Making`] is open.
    static KEPT: std::cell::RefCell<Option<Vec<ID3D12Resource>>> = const { std::cell::RefCell::new(None) };
}

/// (`keep_per_list::hold`) The list making a table holds `resource` for one of its slots.
pub(crate) fn kept(resource: &ID3D12Resource) {
    KEPT.with_borrow_mut(|k| {
        if let Some(k) = k
            && !k.iter().any(|r| r == resource)
        {
            k.push(resource.clone());
        }
    });
}

/// A table being made: whether it may be offered, and what its slots follow from.
pub(crate) struct Making {
    ok: bool,
    at: Stamp,
    buffers: bool,
    textures: Vec<(usize, u32)>,
    cbvs: usize,
    constants: Vec<(u64, u32, u64)>,
}

impl Making {
    /// A table to make for a shader that writes through it (`has_uav`) or not.
    pub(crate) fn new(has_uav: bool) -> Making {
        let ok = on() && !has_uav;
        if ok {
            KEPT.with_borrow_mut(|k| *k = Some(Vec::new()));
        }
        Making {
            ok,
            at: if ok { stamp() } else { (0, 0, 0) },
            buffers: false,
            textures: Vec::new(),
            cbvs: 0,
            constants: Vec::new(),
        }
    }

    /// Slot view `view`, before its descriptor is made.
    pub(crate) fn view(&mut self, view: &View) {
        if !self.ok {
            return;
        }
        match view {
            View::Constant(..) if crate::shared_constants::on() => self.cbvs += 1,
            View::Constant(..) | View::Unordered(..) | View::Placed(true, ..) => self.ok = false,
            View::Shader(..) | View::Placed(false, ..) => {
                if crate::descriptor::host::view_memo::is_empty_tiled(view) {
                    self.ok = false;
                    return;
                }
                let shown = match crate::descriptor::host::placed_texture(view) {
                    Some(View::Shader(r, _)) => r,
                    _ => match view {
                        View::Shader(r, _) => *r,
                        _ => 0,
                    },
                };
                if shown != 0
                    && crate::resource::buffer_bytes(shown as crate::object::This).is_none()
                {
                    self.textures
                        .push((shown, crate::resource::view_gen::of(shown)));
                } else {
                    self.buffers = true;
                }
            }
            _ => self.buffers = true,
        }
    }

    /// A constant buffer slot views the shared copy in `buffer` of the `size` bytes at
    /// `address`, whose hash is `hash` (`shared_constants::place`).
    pub(crate) fn constant(&mut self, address: u64, size: u32, hash: u64, buffer: &ID3D12Resource) {
        if self.ok {
            self.constants.push((address, size, hash));
            kept(buffer);
        }
    }

    /// The table is made at `first` in `lists`' list: offered to other lists if it can be.
    pub(crate) fn offer(mut self, lists: &mut Lists, key: Key, first: u32) {
        if !on() {
            return;
        }
        let kept = KEPT.with_borrow_mut(Option::take).unwrap_or_default();
        if !self.ok || self.cbvs != self.constants.len() || self.at != stamp() {
            COUNTS[2].fetch_add(1, Relaxed);
            return;
        }
        let hold = lists
            .own
            .get_or_insert_with(|| Arc::new(Hold(Mutex::new(Vec::new()))));
        let entry = Entry {
            first,
            hold: Arc::downgrade(hold),
            at: stamp_for(self.buffers),
            buffers: self.buffers,
            textures: std::mem::take(&mut self.textures).into_boxed_slice(),
            constants: std::mem::take(&mut self.constants).into_boxed_slice(),
            kept: kept.into_boxed_slice(),
        };
        let mut map = shard(&key).lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= SHARD_CAP {
            map.retain(|_, e| e.hold.strong_count() > 0);
            if map.len() >= SHARD_CAP {
                map.clear();
            }
        }
        map.insert(key, entry);
        COUNTS[1].fetch_add(1, Relaxed);
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        if self.ok {
            KEPT.with_borrow_mut(|k| *k = None);
        }
    }
}

/// The first slot of table `key` made by another list, if one was offered and what its slots
/// follow from stands: `lists`' list `list` holds its slots and resources until it has run.
pub(crate) fn take(lists: &mut Lists, list: &HostList, key: Key) -> Option<(u32, bool)> {
    let (first, hold, kept, constants) = {
        let mut map = shard(&key).lock().unwrap_or_else(|e| e.into_inner());
        let e = map.get(&key)?;
        let stands = e.at == stamp_for(e.buffers)
            && e.textures
                .iter()
                .all(|&(t, g)| crate::resource::view_gen::of(t) == g)
            && e.constants
                .iter()
                .all(|&(a, n, h)| crate::shared_constants::hash(a, n) == h);
        let hold = stands.then(|| e.hold.upgrade()).flatten();
        match hold {
            Some(hold) => (e.first, hold, e.kept.clone(), !e.constants.is_empty()),
            None => {
                COUNTS[if stands { 4 } else { 3 }].fetch_add(1, Relaxed);
                map.remove(&key);
                return None;
            }
        }
    };
    for r in kept.iter() {
        list.keep(r);
    }
    if !lists
        .own
        .as_ref()
        .is_some_and(|own| Arc::ptr_eq(own, &hold))
        && !lists.taken.iter().any(|h| Arc::ptr_eq(h, &hold))
    {
        lists.taken.push(hold);
    }
    COUNTS[0].fetch_add(1, Relaxed);
    Some((first, constants))
}

pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    tracing::info!(
        "tables per frame (VICTORY_TABLE_CROSS_LIST=1): {:.0} taken from another list instead of made, {:.0} offered, \
         {:.0} made but not offered, {:.0} found stale, {:.0} whose slots were given back",
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        c[2] as f64 / frames,
        c[3] as f64 / frames,
        c[4] as f64 / frames,
    );
}

#[cfg(test)]
#[path = "table_cross_tests.rs"]
mod tests;
