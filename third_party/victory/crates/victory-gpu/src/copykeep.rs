//! `VICTORY_COPY_DEST_KEEP=1` (off by default): a texture the title fills by a
//! copy on the card keeps what the card wrote.
//!
//! Ported from `Xeltax/VIcky` `3f398f6e` (GPL-3.0-or-later).
//!
//! The title makes some textures (character/clothing/decal BC3 256/512 textures)
//! by `CopyTextureRegion` from a baked texture on the card. Title memory never
//! holds those texels. `crate::texture::upload` refuses a texture a copy wrote
//! (`crate::texture::host_wrote`), but lists are submitted in a different order
//! than recorded, and another texture object may be created over the same title
//! memory.
//!
//! Three parts behind the switch:
//! - (a) At recording: uploads into copy destinations refused and counted.
//! - (a) Submission order ([`Race`]): uploads recorded in lists not yet
//!   submitted are counted per texture; a copy into a texture with one on its
//!   way also keeps its levels in a device buffer right after the title's copy.
//!   If the late upload submits after the copy, the next list copies the kept
//!   levels back ([`restore_due`]).
//! - (b) Another object over the same memory ([`from_card`]): a texture whose
//!   title memory starts inside a copy destination's while title memory there
//!   matches the hash taken at the copy, with the same start and shape, copies
//!   its bytes from the destination's host copy on the card instead of uploading
//!   stale title memory.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;

/// The value of `VICTORY_COPY_DEST_KEEP` that turns it on. Pure, for testing.
pub(crate) fn parse_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// `VICTORY_COPY_DEST_KEEP=1`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_on(std::env::var("VICTORY_COPY_DEST_KEEP").ok().as_deref());
        if on {
            tracing::info!(
                "a texture the title fills by a copy on the card keeps the card's bytes: \
                 late uploads over a copy are undone from kept levels, and same-shape aliases \
                 over unchanged memory copy from the card (VICTORY_COPY_DEST_KEEP=1)"
            );
        }
        on
    })
}

/// Where the uploads and the card's copies of one texture stand. Pure, for
/// testing; every change is made under the table's lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Race {
    /// Uploads recorded in lists not submitted (and not reset) yet.
    pub(crate) pending: u32,
    /// Levels (subresources, a bit each) a kept copy is recorded for.
    pub(crate) saved: u64,
    /// Of them, those whose list was submitted.
    pub(crate) landed: u64,
    /// An upload was submitted after a kept copy: the host copy holds title
    /// memory until the kept levels are copied back.
    pub(crate) clobbered: bool,
}

impl Race {
    /// An upload is about to be recorded: false if it must not be (the card
    /// copied into the texture, `host_wrote`), else it is counted.
    pub(crate) fn upload_recorded(&mut self, host_wrote: bool) -> bool {
        if host_wrote {
            return false;
        }
        self.pending += 1;
        true
    }

    /// The title's copy into the texture is recorded: whether the level it
    /// wrote is also kept.
    pub(crate) fn keep_wanted(&self) -> bool {
        self.pending > 0 || self.saved != 0
    }

    /// The kept copy of `levels` is recorded.
    pub(crate) fn kept(&mut self, levels: u64) {
        self.saved |= levels;
    }

    /// The list that keeps `levels` was submitted.
    pub(crate) fn kept_submitted(&mut self, levels: u64) {
        self.landed |= levels & self.saved;
    }

    /// A list that holds an upload was submitted: whether the upload lands
    /// over a copy (a kept copy's list went before it), which is to be undone.
    pub(crate) fn upload_submitted(&mut self) -> bool {
        self.pending = self.pending.saturating_sub(1);
        if self.landed != 0 {
            self.clobbered = true;
        }
        self.clobbered
    }

    /// A list that holds an upload was reset or its prelude skipped the upload.
    pub(crate) fn upload_dropped(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }

    /// The levels to copy back now (none: nothing to undo).
    pub(crate) fn restore_wanted(&self) -> u64 {
        if self.clobbered { self.landed } else { 0 }
    }

    /// A list that copies `levels` back was submitted: whether that undid
    /// it all (false: levels kept since are still to be copied back).
    pub(crate) fn restored(&mut self, levels: u64) -> bool {
        if levels & self.landed == self.landed {
            self.clobbered = false;
        }
        !self.clobbered
    }

    /// Nothing more can go wrong: no upload is on its way and nothing is to
    /// be undone. The kept levels can go.
    pub(crate) fn idle(&self) -> bool {
        self.pending == 0 && !self.clobbered
    }
}

/// What (b) does with a texture whose memory begins inside a copy destination's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Alias {
    /// Title memory changed since the copy: upload title bytes as before.
    Titles,
    /// Same start and shape with unchanged title memory: copy from the card.
    FromCard,
    /// Different shape or start: left as before (uploaded) and counted.
    Left,
}

/// (b)'s decision. Pure, for testing.
pub(crate) fn alias_verdict(unchanged: bool, same_start: bool, same_shape: bool) -> Alias {
    match (unchanged, same_start && same_shape) {
        (false, _) => Alias::Titles,
        (true, true) => Alias::FromCard,
        (true, false) => Alias::Left,
    }
}

/// The most levels times layers kept (a bit each in [`Race::saved`]).
const PARTS_MOST: u32 = 64;

/// Device buffer holding kept subresources of a copy destination.
struct Keep {
    buffer: ID3D12Resource,
    parts: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    texture: usize,
}

// SAFETY: a device-local buffer only lists record copies with.
unsafe impl Send for Keep {}
// SAFETY: as above.
unsafe impl Sync for Keep {}

impl Keep {
    fn make(texture: &ID3D12Resource) -> Option<Arc<Keep>> {
        let host = crate::host::host()?;
        // SAFETY: a live texture.
        let d = unsafe { texture.GetDesc() };
        let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
            1
        } else {
            u32::from(d.DepthOrArraySize)
        };
        let parts = u32::from(d.MipLevels) * layers;
        if parts == 0 || parts > PARTS_MOST {
            return None;
        }
        let mut rows = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); parts as usize];
        let mut bytes = 0u64;
        // SAFETY: plain query; `rows` has `parts` elements.
        unsafe {
            host.device.GetCopyableFootprints(
                &d,
                0,
                parts,
                0,
                Some(rows.as_mut_ptr()),
                None,
                None,
                Some(&mut bytes),
            );
        }
        if bytes == 0 {
            return None;
        }
        let buffer = host.uav_buffer(bytes)?;
        crate::host::name(&buffer, || {
            format!("kept copy {}x{} f{}", d.Width, d.Height, d.Format.0)
        });
        Some(Arc::new(Keep {
            buffer,
            parts: rows,
            texture: texture.as_raw() as usize,
        }))
    }

    fn rows(&self, part: usize) -> D3D12_TEXTURE_COPY_LOCATION {
        D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&self.buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: self.parts[part],
            },
        }
    }

    /// Records the copies of `levels` into the buffer (`keep`) or back from
    /// it; the texture is in the matching copy state already.
    fn record(&self, list: &HostList, texture: &ID3D12Resource, levels: u64, keep: bool) {
        let sub = |part: usize| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: part as u32,
            },
        };
        let (common, used) = (
            D3D12_RESOURCE_STATE_COMMON,
            if keep {
                D3D12_RESOURCE_STATE_COPY_DEST
            } else {
                D3D12_RESOURCE_STATE_COPY_SOURCE
            },
        );
        // SAFETY: an open list and live resources; the buffer covers the
        // footprints and rests in COMMON between lists.
        unsafe {
            list.list
                .ResourceBarrier(&[crate::host::transition(&self.buffer, common, used)]);
            for part in (0..self.parts.len()).filter(|&p| levels & (1u64 << p) != 0) {
                if keep {
                    list.list
                        .CopyTextureRegion(&self.rows(part), 0, 0, 0, &sub(part), None);
                } else {
                    list.list
                        .CopyTextureRegion(&sub(part), 0, 0, 0, &self.rows(part), None);
                }
            }
            list.list
                .ResourceBarrier(&[crate::host::transition(&self.buffer, used, common)]);
        }
        list.keep(&self.buffer);
    }
}

struct Entry {
    id: u64,
    race: Race,
    keep: Option<Arc<Keep>>,
}

static RACES: LazyLock<Mutex<HashMap<usize, Entry>>> = LazyLock::new(Mutex::default);
static DUE: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
static DUE_COUNT: AtomicU64 = AtomicU64::new(0);
static IDS: AtomicU64 = AtomicU64::new(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy)]
enum N {
    Refused,
    Raced,
    Kept,
    Clobbered,
    Restored,
    Unkept,
    FromCard,
    Left,
    Titles,
    Current,
}

static COUNTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

fn count(n: N) {
    COUNTS[n as usize].fetch_add(1, Relaxed);
}

/// (a) at recording: an upload of title memory into a copy destination was refused.
pub(crate) fn refused() {
    count(N::Refused);
}

fn due(key: usize, id: u64) {
    lock(&DUE).push((key, id));
    DUE_COUNT.fetch_add(1, Relaxed);
}

fn settle(races: &mut HashMap<usize, Entry>, key: usize) {
    if races.get(&key).is_some_and(|e| e.race.idle()) {
        races.remove(&key);
    }
}

/// An upload recorded in a list: told when the prelude records the copy
/// ([`Pending::submitted`]), when the prelude skips it ([`Pending::skipped`]),
/// or when dropped on list reset.
pub(crate) struct Pending {
    key: usize,
    id: u64,
    ran: AtomicBool,
}

impl Pending {
    /// The upload actually recorded into the prelude at submission.
    pub(crate) fn submitted(&self) {
        if self.ran.swap(true, Relaxed) {
            return;
        }
        let mut races = lock(&RACES);
        let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id) else {
            return;
        };
        let was = e.race.clobbered;
        if e.race.upload_submitted() && e.keep.is_some() {
            count(N::Clobbered);
            if !was {
                due(self.key, self.id);
            }
        }
        settle(&mut races, self.key);
    }

    /// The prelude decided not to copy into the host texture (already clean or skipped).
    pub(crate) fn skipped(&self) {
        if self.ran.swap(true, Relaxed) {
            return;
        }
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id) {
            e.race.upload_dropped();
        }
        settle(&mut races, self.key);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if *self.ran.get_mut() {
            return;
        }
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id) {
            e.race.upload_dropped();
        }
        settle(&mut races, self.key);
    }
}

/// (a): `crate::texture::upload_from` is about to defer an upload of title
/// memory into `resource`. `None` if it must not (the card copied into it;
/// counted), else a token to notify when the upload submits or skips.
pub(crate) fn upload_recorded(resource: This) -> Option<Arc<Pending>> {
    let key = resource as usize;
    let mut races = lock(&RACES);
    let wrote = crate::texture::host_wrote(key);
    let e = races.entry(key).or_insert_with(|| Entry {
        id: IDS.fetch_add(1, Relaxed),
        race: Race::default(),
        keep: None,
    });
    let (recorded, id) = (e.race.upload_recorded(wrote), e.id);
    if !recorded {
        settle(&mut races, key);
        drop(races);
        count(N::Refused);
        return None;
    }
    Some(Arc::new(Pending {
        key,
        id,
        ran: AtomicBool::new(false),
    }))
}

/// The title's copy into `resource` (host copy `texture`, a title-written
/// texture) is recorded in `list`, into subresource `part` or all (`None`).
pub(crate) fn copied(list: &HostList, resource: This, texture: &ID3D12Resource, part: Option<u32>) {
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    note_copy(resource);
    let key = resource as usize;
    let (keep, id, levels) = {
        let mut races = lock(&RACES);
        let Some(e) = races.get_mut(&key) else {
            return;
        };
        if !e.race.keep_wanted() {
            return;
        }
        if e.keep
            .as_ref()
            .is_some_and(|k| k.texture != texture.as_raw() as usize)
        {
            e.keep = None;
            e.race.saved = 0;
            e.race.landed = 0;
            e.race.clobbered = false;
        }
        if e.keep.is_none() {
            e.keep = Keep::make(texture);
            count(if e.keep.is_some() {
                N::Raced
            } else {
                N::Unkept
            });
        }
        let Some(keep) = e.keep.clone() else {
            return;
        };
        let all = if keep.parts.len() >= 64 {
            u64::MAX
        } else {
            (1u64 << keep.parts.len()) - 1
        };
        let levels = match part {
            Some(p) if (p as usize) < keep.parts.len() => 1u64 << p,
            Some(_) => return,
            None => all,
        };
        e.race.kept(levels);
        (keep, e.id, levels)
    };
    COUNTS[N::Kept as usize].fetch_add(u64::from(levels.count_ones()), Relaxed);
    crate::list::ensure_state(list, resource, COPY_SOURCE);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("kept copy of {resource:?} levels {levels:#x}"));
    keep.record(list, texture, levels, true);
    crate::list::ensure_state(list, resource, COPY_DEST);
    list.defer_host(move || {
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&key).filter(|e| e.id == id) {
            e.race.kept_submitted(levels);
        }
    });
}

struct Restore {
    key: usize,
    id: u64,
    levels: u64,
    ran: AtomicBool,
}

impl Restore {
    fn submitted(&self) {
        if self.ran.swap(true, Relaxed) {
            return;
        }
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id)
            && !e.race.restored(self.levels)
        {
            due(self.key, self.id);
        }
        settle(&mut races, self.key);
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        if !*self.ran.get_mut()
            && lock(&RACES)
                .get(&self.key)
                .is_some_and(|e| e.id == self.id && e.race.clobbered)
        {
            due(self.key, self.id);
        }
    }
}

/// (a) the order: copies kept levels back into textures an upload landed over.
pub(crate) fn restore_due(list: &HostList) {
    const COPY_DEST: u32 = 0x400;
    const SHADER_RESOURCE: u32 = 0x40 | 0x80;
    if DUE_COUNT.load(Relaxed) == 0 {
        return;
    }
    let due = std::mem::take(&mut *lock(&DUE));
    DUE_COUNT.fetch_sub(due.len() as u64, Relaxed);
    let mut restores = Vec::new();
    for (key, id) in due {
        let mut races = lock(&RACES);
        let found = races.get(&key).filter(|e| e.id == id).and_then(|e| {
            let levels = e.race.restore_wanted();
            e.keep.clone().filter(|_| levels != 0).map(|k| (k, levels))
        });
        let live = found.as_ref().is_some_and(|(k, _)| {
            crate::resource::host_copy_now(key as This)
                .is_some_and(|c| c.texture.as_raw() as usize == k.texture)
        });
        if !live {
            if let Some(e) = races.get_mut(&key).filter(|e| e.id == id) {
                e.race.clobbered = false;
            }
            settle(&mut races, key);
        }
        let Some((keep, levels)) = found.filter(|_| live) else {
            continue;
        };
        let Some(texture) = crate::resource::host_resource(key as This) else {
            continue;
        };
        count(N::Restored);
        crate::list::ensure_state(list, key as This, COPY_DEST);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("kept levels {levels:#x} copied back into {key:#x}"));
        keep.record(list, texture, levels, false);
        crate::list::ensure_state(list, key as This, SHADER_RESOURCE);
        restores.push(Restore {
            key,
            id,
            levels,
            ran: AtomicBool::new(false),
        });
    }
    for restore in restores {
        list.defer_host(move || restore.submitted());
    }
}

#[derive(Clone, Copy)]
struct Copied {
    bytes: u64,
    resource: usize,
    shape: [u32; 4],
    print: u64,
    frame: u64,
    serial: u64,
}

static COPIED: Mutex<BTreeMap<u64, Copied>> = Mutex::new(BTreeMap::new());
static COPIED_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct From {
    source: usize,
    serial: u64,
    from_card: bool,
    frame: u64,
    /// The frame the title's bytes were last found unchanged (`VICTORY_COPY_DEST_REHASH`).
    checked: u64,
}

/// (auditfix #506) `VICTORY_COPY_DEST_REHASH=1` (Live, off: as before): a cached verdict to
/// copy from the card holds only while the title's bytes are unchanged, looked at once a
/// frame. Off, it holds `JUDGED_FRAMES` frames whatever the title writes meanwhile, and the
/// card's stale bytes stand for that long.
fn rehash() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_COPY_DEST_REHASH");
    ON.get_bool()
}

/// Whether the cached verdict `f` stands at `frame`; `unchanged` hashes the title's bytes.
fn cached_stands(f: &From, frame: u64, rehash: bool, unchanged: impl FnOnce() -> bool) -> bool {
    if frame >= f.frame + JUDGED_FRAMES {
        return false;
    }
    if !(rehash && f.from_card) || f.checked == frame {
        return true;
    }
    unchanged()
}

static FROM: LazyLock<Mutex<HashMap<usize, From>>> = LazyLock::new(Mutex::default);

const JUDGED_FRAMES: u64 = 30;
const PRINT_MOST: u64 = 32 << 20;

/// A print of all of `bytes` (never 0). Pure, for testing.
pub(crate) fn print_of(parts: &[&[u8]]) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"vicky-copy-dest-keep");
    for p in parts {
        hasher.update(p);
    }
    let mut first = [0u8; 8];
    first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
    u64::from_le_bytes(first) | 1
}

fn print(at: u64, len: u64) -> u64 {
    const WINDOW: usize = 64 << 10;
    let mut read = vec![0u8; len as usize];
    let mut from = 0;
    while from < read.len() {
        let bytes = WINDOW.min(read.len() - from);
        crate::host::copy_mapped(
            read[from..].as_mut_ptr(),
            (at as usize + from) as *const u8,
            bytes,
            false,
        );
        from += bytes;
    }
    print_of(&[&read])
}

fn memory_of(resource: This) -> Option<(u64, u64, [u32; 4])> {
    let (at, desc) = crate::resource::texture_memory(resource)?;
    // SAFETY: 56 bytes in the description's layout.
    let words = unsafe {
        std::ptr::from_ref(&desc)
            .cast::<[u32; 14]>()
            .read_unaligned()
    };
    let bytes = crate::resource::placed_bytes(&words)?;
    (!at.is_null() && bytes > 0).then_some((
        at as u64,
        bytes,
        [words[4], words[6], words[7], words[8]],
    ))
}

fn note_copy(resource: This) {
    let Some((at, bytes, shape)) = memory_of(resource) else {
        return;
    };
    if bytes > PRINT_MOST {
        return;
    }
    let frame = crate::frame::current();
    let key = resource as usize;
    {
        let mut copied = lock(&COPIED);
        if let Some(c) = copied
            .get_mut(&at)
            .filter(|c| c.resource == key && c.frame == frame)
        {
            c.serial += 1;
            return;
        }
    }
    let print = print(at, bytes);
    let mut copied = lock(&COPIED);
    let serial = copied
        .get(&at)
        .filter(|c| c.resource == key)
        .map_or(1, |c| c.serial + 1);
    if copied
        .insert(
            at,
            Copied {
                bytes,
                resource: key,
                shape,
                print,
                frame,
                serial,
            },
        )
        .is_none()
    {
        COPIED_COUNT.fetch_add(1, Relaxed);
    }
}

/// (b): checks whether `resource` begins inside a copy destination's memory with
/// unchanged title bytes and matching shape; if so, copies from the card and
/// returns `Some(...)` so `upload_from` skips uploading title memory.
pub(crate) fn from_card(list: &HostList, resource: This, texture: &ID3D12Resource) -> Option<bool> {
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    if COPIED_COUNT.load(Relaxed) == 0 {
        return None;
    }
    let key = resource as usize;
    let (at, _, shape) = memory_of(resource)?;
    let (start, c) = {
        let copied = lock(&COPIED);
        copied
            .range(..=at)
            .next_back()
            .filter(|(start, c)| c.resource != key && at < (**start).saturating_add(c.bytes))
            .map(|(start, c)| (*start, *c))?
    };
    let frame = crate::frame::current();
    let before = lock(&FROM)
        .get(&key)
        .copied()
        .filter(|f| f.source == c.resource && f.serial == c.serial);
    let rehash = rehash();
    if let Some(f) = before
        && cached_stands(&f, frame, rehash, || print(start, c.bytes) == c.print)
    {
        if rehash
            && f.from_card
            && let Some(kept) = lock(&FROM).get_mut(&key)
        {
            kept.checked = frame;
        }
        if f.from_card {
            count(N::Current);
        }
        return f.from_card.then_some(false);
    }
    let verdict = alias_verdict(
        print(start, c.bytes) == c.print,
        at == start,
        shape == c.shape,
    );
    let judged = |from_card: bool| {
        lock(&FROM).insert(
            key,
            From {
                source: c.resource,
                serial: c.serial,
                from_card,
                frame,
                checked: frame,
            },
        );
    };
    match verdict {
        Alias::Titles => {
            let mut copied = lock(&COPIED);
            if copied
                .get(&start)
                .is_some_and(|now| now.resource == c.resource && now.serial == c.serial)
            {
                copied.remove(&start);
                COPIED_COUNT.fetch_sub(1, Relaxed);
            }
            drop(copied);
            lock(&FROM).remove(&key);
            count(N::Titles);
            None
        }
        Alias::Left => {
            if before.is_none() {
                count(N::Left);
            }
            judged(false);
            None
        }
        Alias::FromCard => {
            if before.is_some_and(|f| f.from_card) {
                judged(true);
                count(N::Current);
                return Some(false);
            }
            let copied = lock(&COPIED);
            let live = copied
                .get(&start)
                .is_some_and(|now| now.resource == c.resource);
            let from = live
                .then(|| crate::resource::host_copy_now(c.resource as This))
                .flatten();
            // SAFETY: live textures.
            let alike = from.as_ref().is_some_and(|from| unsafe {
                let (a, b) = (from.texture.GetDesc(), texture.GetDesc());
                from.texture.as_raw() != texture.as_raw()
                    && (
                        a.Dimension,
                        a.Width,
                        a.Height,
                        a.DepthOrArraySize,
                        a.MipLevels,
                        a.Format,
                        a.SampleDesc.Count,
                    ) == (
                        b.Dimension,
                        b.Width,
                        b.Height,
                        b.DepthOrArraySize,
                        b.MipLevels,
                        b.Format,
                        b.SampleDesc.Count,
                    )
            });
            let Some(from) = from.filter(|_| alike) else {
                drop(copied);
                if before.is_none() {
                    count(N::Left);
                }
                judged(false);
                return None;
            };
            crate::list::ensure_state(list, c.resource as This, COPY_SOURCE);
            crate::list::ensure_state(list, resource, COPY_DEST);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| {
                format!(
                    "copy from the card: {:#x} into {resource:?} over the same memory",
                    c.resource
                )
            });
            // SAFETY: an open list and live textures of identical description.
            unsafe { list.list.CopyResource(texture, &from.texture) };
            drop(copied);
            judged(true);
            count(N::FromCard);
            Some(true)
        }
    }
}

/// The title released `resource`.
pub(crate) fn forget(resource: usize) {
    if !on() {
        return;
    }
    lock(&RACES).remove(&resource);
    {
        let mut copied = lock(&COPIED);
        let before = copied.len();
        copied.retain(|_, c| c.resource != resource);
        COPIED_COUNT.fetch_sub((before - copied.len()) as u64, Relaxed);
    }
    lock(&FROM).retain(|key, f| *key != resource && f.source != resource);
}

/// Periodic meter line, with `VICTORY_COPY_DEST_KEEP=1`.
pub(crate) fn line() {
    if !on() {
        return;
    }
    let [
        refused,
        raced,
        kept,
        clobbered,
        restored,
        unkept,
        from_card,
        left,
        titles,
        current,
    ] = COUNTS.each_ref().map(|c| c.load(Relaxed));
    tracing::info!(
        "copy destinations kept (VICTORY_COPY_DEST_KEEP), since the start: (a) {refused} uploads \
         refused into copy destinations; {raced} raced ({kept} levels kept, {unkept} unkept), \
         {clobbered} clobbered, {restored} restored; (b) {from_card} from_card ({current} current), \
         {left} left, {titles} titles; watching {}, known {}",
        lock(&RACES).len(),
        COPIED_COUNT.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::{Alias, From, Race, alias_verdict, cached_stands, parse_on, print_of, rehash};

    /// (auditfix #506) With the switch a cached copy-from-card verdict falls once the title's
    /// bytes change, looked at once a frame; off, it stands its 30 frames as before.
    #[test]
    fn a_cached_verdict_falls_when_the_title_rewrites() {
        let f = From { source: 1, serial: 1, from_card: true, frame: 100, checked: 100 };
        assert!(cached_stands(&f, 105, false, || false), "off: stands");
        assert!(!cached_stands(&f, 105, true, || false), "on: the rewrite is seen");
        assert!(cached_stands(&f, 105, true, || true));
        assert!(cached_stands(&f, 100, true, || unreachable!("looked at this frame")));
        assert!(!cached_stands(&f, 130, false, || true), "judged again after 30 frames");
        let left = From { from_card: false, ..f };
        assert!(cached_stands(&left, 105, true, || unreachable!("only card verdicts")));
        victory_core::settings::check_live("VICTORY_COPY_DEST_REHASH", "1", rehash, false, true);
    }

    #[test]
    fn the_switch_is_off_by_default() {
        assert!(!parse_on(None));
        assert!(!parse_on(Some("")));
        assert!(!parse_on(Some("0")));
        assert!(!parse_on(Some("on")));
        assert!(parse_on(Some("1")));
        assert!(parse_on(Some(" 1 ")));
    }

    #[test]
    fn an_upload_into_a_copy_destination_is_refused() {
        let mut r = Race::default();
        assert!(!r.upload_recorded(true));
        assert_eq!(r, Race::default());
        assert!(r.idle());
        assert!(r.upload_recorded(false));
        assert_eq!(r.pending, 1);
        assert!(!r.idle());
    }

    #[test]
    fn a_copy_with_no_upload_on_its_way_keeps_nothing() {
        let r = Race::default();
        assert!(!r.keep_wanted());
        assert_eq!(r.restore_wanted(), 0);
    }

    #[test]
    fn an_upload_submitted_after_the_copy_is_undone() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        for level in 0..9 {
            assert!(r.keep_wanted());
            r.kept(1 << level);
        }
        assert_eq!(r.restore_wanted(), 0);
        r.kept_submitted(0x1ff);
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.upload_submitted());
        assert_eq!(r.restore_wanted(), 0x1ff);
        assert!(!r.idle());
        assert!(r.restored(0x1ff));
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.idle());
    }

    #[test]
    fn an_upload_submitted_before_the_copy_is_no_fault() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        assert!(r.keep_wanted());
        r.kept(1);
        assert!(!r.upload_submitted());
        r.kept_submitted(1);
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.idle());
        assert!(r.keep_wanted());
    }

    #[test]
    fn a_dropped_upload_is_no_fault() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        r.kept(3);
        r.kept_submitted(3);
        r.upload_dropped();
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.idle());
    }

    #[test]
    fn every_late_upload_is_undone_and_only_whole_copies_back_settle() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        assert!(r.upload_recorded(false));
        r.kept(1);
        r.kept_submitted(1);
        assert!(r.upload_submitted());
        r.kept(2);
        r.kept_submitted(2);
        assert!(!r.restored(1));
        assert_eq!(r.restore_wanted(), 3);
        assert!(r.restored(3));
        assert!(!r.idle());
        assert!(r.upload_submitted());
        assert_eq!(r.restore_wanted(), 3);
        assert!(r.restored(3));
        assert!(r.idle());
    }

    #[test]
    fn only_kept_levels_land() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        r.kept(0b01);
        r.kept_submitted(0b11);
        assert_eq!(r.landed, 0b01);
    }

    #[test]
    fn another_object_takes_the_cards_bytes_only_in_the_same_shape() {
        assert_eq!(alias_verdict(true, true, true), Alias::FromCard);
        assert_eq!(alias_verdict(true, true, false), Alias::Left);
        assert_eq!(alias_verdict(true, false, true), Alias::Left);
        assert_eq!(alias_verdict(true, false, false), Alias::Left);
        for (start, shape) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(alias_verdict(false, start, shape), Alias::Titles);
        }
    }

    #[test]
    fn the_print_is_of_every_byte() {
        let a = vec![7u8; 200_000];
        let mut b = a.clone();
        b[150_000] = 8;
        assert_ne!(print_of(&[&a]), 0);
        assert_ne!(print_of(&[&a]), print_of(&[&b]));
        assert_eq!(print_of(&[&a[..70_000], &a[70_000..]]), print_of(&[&a]));
        assert_eq!(print_of(&[]) & 1, 1);
    }
}
