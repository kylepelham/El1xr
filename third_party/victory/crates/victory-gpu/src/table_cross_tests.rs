//! (`VICTORY_TABLE_CROSS_LIST`) A table one list made is taken by another while what its slots
//! follow from stands and its slots are held; the list that takes it records, readying it, what
//! a list that made it records.

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use victory_shader::ResourceType;

use super::*;
use crate::descriptor::host::HostHeap;
use crate::draw::readable_with;
use crate::object::{S_OK, This, guid};
use crate::table_uav_ready::buffer_tests::{buffer_at, recorded, title_memory, uav};

fn forced() {
    FORCED.set(true);
}

/// A 64x64 title texture of format `format` with resource flags `flags` at `address`.
fn texture_at(address: u64, format: u32, flags: u32) -> This {
    let words: [u32; 14] = [
        3,
        0,
        0,
        0,
        64,
        0,
        64,
        1 | 1 << 16,
        format,
        1,
        0,
        0,
        flags,
        0,
    ];
    let i = ID3D12Resource::IID;
    let iid = guid(i.data1, i.data2, i.data3, i.data4);
    let mut out = std::ptr::null();
    let made = crate::resource::create_at_address(
        std::ptr::null(),
        address,
        words.as_ptr().cast(),
        0,
        std::ptr::null(),
        &iid,
        &mut out,
    );
    assert_eq!(made, S_OK);
    out
}

/// A key no other test uses.
fn key(n: u64) -> Key {
    (
        0x7c05_0000 + n as usize,
        0xc055,
        (0, 4, 0x7c05_c055_0000 + n),
    )
}

fn offered(lists: &mut Lists, key: Key, first: u32, views: &[View]) {
    let mut making = Making::new(false);
    for v in views {
        making.view(v);
    }
    making.offer(lists, key, first);
}

#[test]
fn a_table_is_taken_while_a_list_holds_its_slots() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    let t = texture_at(title_memory(), 28, 0);
    let views = [View::Shader(t as usize, None)];
    let (mut a, mut b, mut c, mut d) = (
        Lists::default(),
        Lists::default(),
        Lists::default(),
        Lists::default(),
    );
    let k = key(1);
    let list = host.new_list().unwrap();
    // The counts can move under tests on other threads: offer again until one stands.
    let mut first = None;
    for _ in 0..1000 {
        offered(&mut a, k, 5, &views);
        first = take(&mut b, &list, k).map(|t| t.0);
        if first.is_some() {
            break;
        }
    }
    assert_eq!(first, Some(5));
    let hold = Arc::downgrade(a.own.as_ref().unwrap());
    assert_eq!(b.taken.len(), 1);
    // The maker has run: its slots stay held by the taker.
    release(&mut a, &[]);
    assert!(hold.upgrade().is_some(), "held by the list that took it");
    let again = take(&mut c, &list, k);
    if again.is_some() {
        release(&mut c, &[]);
    }
    release(&mut b, &[]);
    assert!(
        hold.upgrade().is_none(),
        "given back with the last list that took it"
    );
    assert_eq!(take(&mut d, &list, k), None, "its slots are gone");
    list.close();
    list.reset();
    crate::resource::test_release_texture(t);
}

#[test]
fn a_table_goes_stale_when_what_it_shows_moves() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    let t = texture_at(title_memory(), 28, 0);
    let views = [View::Shader(t as usize, None)];
    let mut a = Lists::default();
    let list = host.new_list().unwrap();
    let k = key(2);
    offered(&mut a, k, 9, &views);
    crate::shadow::bump_view_epoch_for_test();
    assert_eq!(
        take(&mut Lists::default(), &list, k),
        None,
        "a buffer view epoch moved"
    );
    crate::resource::view_gen::force_for_test(Some(true));
    offered(&mut a, k, 9, &views);
    crate::resource::view_gen::let_go(t as usize);
    // Stale whether or not another test moved a count meanwhile.
    assert_eq!(take(&mut Lists::default(), &list, k), None, "its texture was let go");
    crate::resource::view_gen::force_for_test(None);
    release(&mut a, &[]);
    list.close();
    list.reset();
    crate::resource::test_release_texture(t);
}

#[test]
fn tables_with_constants_writes_or_the_switch_off_are_not_offered() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    let list = host.new_list().unwrap();
    let b = buffer_at(title_memory());
    let mut a = Lists::default();
    let cases: [(&str, Vec<View>, bool); 3] = [
        (
            "a constant buffer",
            vec![View::Constant(0x1000, 256)],
            false,
        ),
        (
            "a written buffer",
            vec![View::Unordered(
                b as usize,
                0,
                Some(uav(39, 0, 64, 0, true)),
            )],
            false,
        ),
        ("a shader that writes", vec![], true),
    ];
    for (i, (name, views, has_uav)) in cases.into_iter().enumerate() {
        let k = key(10 + i as u64);
        let mut making = Making::new(has_uav);
        for v in &views {
            making.view(v);
        }
        making.offer(&mut a, k, 3);
        assert_eq!(take(&mut Lists::default(), &list, k), None, "{name}");
    }
    FORCED.set(false);
    if !on() {
        offered(&mut a, key(13), 3, &[]);
        assert_eq!(
            take(&mut Lists::default(), &list, key(13)),
            None,
            "switch off"
        );
    }
    release(&mut a, &[]);
    list.close();
    list.reset();
    crate::resource::test_release_texture(b);
}

#[test]
fn the_taker_holds_what_the_maker_held() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    let (kept_buffer, _) = host.shared_buffer(256).unwrap();
    let mut a = Lists::default();
    let k = key(20);
    let (maker, taker) = (host.new_list().unwrap(), host.new_list().unwrap());
    let mut taken = None;
    for _ in 0..1000 {
        let making = Making::new(false);
        kept(&kept_buffer);
        kept(&kept_buffer);
        making.offer(&mut a, k, 7);
        let before = taker.kept_len();
        taken = take(&mut Lists::default(), &taker, k).map(|f| (f.0, taker.kept_len() - before));
        if taken.is_some() {
            break;
        }
    }
    assert_eq!(taken, Some((7, 1)), "one hold of the one resource");
    release(&mut a, &[]);
    for l in [maker, taker] {
        l.close();
        l.reset();
    }
}

/// Representative tables (textures read, after a write, a depth texture written through its twin,
/// a buffer read): the list that takes the table and readies it records what a list that makes
/// it records.
#[test]
fn a_taken_table_records_what_a_made_one_records() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    let Some(heap) = HostHeap::new(false, 64) else {
        return;
    };
    const RGBA8: u32 = 28;
    const D32: u32 = 40;
    const UNORDERED: u32 = 4;
    const DEPTH: u32 = 2;
    let plain = texture_at(title_memory(), RGBA8, 0);
    let written = texture_at(title_memory(), RGBA8, UNORDERED);
    let depth = texture_at(title_memory(), D32, DEPTH | UNORDERED);
    let buffer = buffer_at(title_memory());
    let (p, w, d, b) = (
        plain as usize,
        written as usize,
        depth as usize,
        buffer as usize,
    );
    let read_buffer = View::Shader(b, Some([39, 1, 0x1688, 0, 0, 0, (1 << 16) / 4, 0, 1, 0]));
    let cases: [(&str, Option<View>, Vec<View>); 4] = [
        (
            "reads",
            None,
            vec![View::Shader(p, None), read_buffer.clone()],
        ),
        (
            "after a write",
            Some(View::Unordered(w, 0, None)),
            vec![View::Shader(w, None), View::Shader(p, None)],
        ),
        (
            "a depth twin",
            Some(View::Unordered(d, 0, None)),
            vec![View::Shader(d, None)],
        ),
        (
            "after a buffer write",
            Some(View::Unordered(
                b,
                0,
                Some(uav(39, 0, (1 << 16) / 4, 0, true)),
            )),
            vec![read_buffer.clone(), View::Shader(w, None)],
        ),
    ];
    for (i, (name, before, views)) in cases.into_iter().enumerate() {
        let n = views.len() as u32;
        let prefix = |list: &HostList| {
            if let Some(v) = &before {
                readable_with(list, ResourceType::Uav, v, None);
            }
        };
        let make = |list: &HostList, lists: &mut Lists, k: Key| -> u32 {
            let first = heap.dynamic(n).unwrap();
            let mut making = Making::new(false);
            for (j, v) in views.iter().enumerate() {
                making.view(v);
                heap.make_at(first + j as u32, v);
                readable_with(list, ResourceType::Srv, v, None);
            }
            making.offer(lists, k, first);
            first
        };
        let k = key(30 + i as u64);
        let (maker, taker, full) = (
            host.new_list().unwrap(),
            host.new_list().unwrap(),
            host.new_list().unwrap(),
        );
        let (mut a, mut t, mut f) = (Lists::default(), Lists::default(), Lists::default());
        prefix(&maker);
        prefix(&taker);
        prefix(&full);
        // Offered until one stands (other tests may move the counts).
        let mut first = None;
        for _ in 0..1000 {
            let made = make(&maker, &mut a, k);
            first = take(&mut t, &taker, k).map(|f| (f.0, made));
            if first.is_some() {
                break;
            }
        }
        let (taken, made) = first.unwrap_or_else(|| panic!("{name}: taken"));
        assert_eq!(taken, made, "{name}: the maker's slots");
        for v in &views {
            readable_with(&taker, ResourceType::Srv, v, None);
        }
        make(&full, &mut f, key(40 + i as u64));
        let (x, y) = (recorded(&taker), recorded(&full));
        assert!(
            !y.1.0.is_empty() || name == "reads",
            "{name}: the make recorded states"
        );
        assert_eq!(x.0, y.0, "{name}: write steps and ranges");
        assert_eq!(x.1, y.1, "{name}: states, twins, copy-backs, changes");
        assert_eq!(x.2, y.2, "{name}: transitions");
        for l in [&mut a, &mut t, &mut f] {
            release(l, &[]);
        }
        for l in [maker, taker, full] {
            l.close();
            l.reset();
        }
    }
    for r in [plain, written, depth, buffer] {
        crate::resource::test_release_texture(r);
    }
}

#[test]
fn the_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_CROSS_LIST", "1", || ON.get_bool(), false, true);
}

/// A table whose constant buffer slot views a shared copy is offered; it is taken while the
/// title's bytes stand, and goes stale once they change.
#[test]
fn a_table_with_shared_constants_goes_stale_with_its_bytes() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    let mut bytes = vec![7u8; 256];
    let at = bytes.as_ptr() as u64;
    let list = host.new_list().unwrap();
    let mut a = Lists::default();
    let k = key(50);
    let mut taken = None;
    for _ in 0..1000 {
        let (buffer, _, hash) = crate::shared_constants::place(at, 256).unwrap();
        let mut making = Making::new(false);
        making.cbvs = 1;
        making.constant(at, 256, hash, &buffer);
        making.offer(&mut a, k, 11);
        taken = take(&mut Lists::default(), &list, k);
        if taken.is_some() {
            break;
        }
    }
    assert_eq!(taken, Some((11, true)), "taken, with constants");
    bytes[0] = 8;
    assert_eq!(take(&mut Lists::default(), &list, k), None, "the title's bytes changed");
    // A constant slot not given a shared copy: not offered.
    let mut making = Making::new(false);
    making.cbvs = 1;
    making.offer(&mut a, key(51), 12);
    assert_eq!(take(&mut Lists::default(), &list, key(51)), None);
    release(&mut a, &[]);
    list.close();
    list.reset();
}

/// (`VICTORY_TABLE_CROSS_KINDS`) A table of textures only does not go stale on a buffer count;
/// one with a buffer view does.
#[test]
fn a_texture_table_ignores_the_buffer_counts() {
    forced();
    let Some(host) = crate::host::host() else {
        return;
    };
    FORCED_KINDS.set(true);
    let t = texture_at(title_memory(), 28, 0);
    let b = buffer_at(title_memory());
    let tex = [View::Shader(t as usize, None)];
    let buf = [View::Shader(b as usize, Some([39, 1, 0x1688, 0, 0, 0, 64, 0, 1, 0]))];
    let list = host.new_list().unwrap();
    let mut a = Lists::default();
    let mut seen = false;
    for _ in 0..1000 {
        offered(&mut a, key(60), 1, &tex);
        offered(&mut a, key(61), 2, &buf);
        crate::shadow::bump_view_epoch_for_test();
        let (x, y) = (take(&mut Lists::default(), &list, key(60)), take(&mut Lists::default(), &list, key(61)));
        assert!(y.is_none(), "a buffer table goes stale on the buffer count");
        if x.is_some() {
            seen = true;
            break;
        }
    }
    assert!(seen, "a texture table stands across a buffer count");
    FORCED_KINDS.set(false);
    release(&mut a, &[]);
    list.close();
    list.reset();
    crate::resource::test_release_texture(t);
    crate::resource::test_release_texture(b);
}

#[test]
fn the_kinds_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_CROSS_KINDS", "1", || KINDS.get_bool(), false, true);
}

/// (`VICTORY_TABLE_KEEP_FRAMES`) A table made in slots of its own, by keys only this test uses.
struct Kept {
    heap: HostHeap,
}

impl Kept {
    fn new() -> Option<Kept> {
        forced();
        FORCED_KEEP.set(2);
        TEST_FRAME.set(Some(1_000_000));
        Some(Kept {
            heap: HostHeap::new(false, 64)?,
        })
    }

    fn at(frame: u64) {
        TEST_FRAME.set(Some(1_000_000 + frame));
    }

    /// Made and offered by a list that has then run; until `offer` stands (other tests move the
    /// counts), each try made again.
    fn made(&self, k: Key, views: &[View]) -> u32 {
        for _ in 0..1000 {
            let mut a = Lists::default();
            let first = alloc_own(&mut a, 0x7c05_aaaa, &self.heap, 2, false, &k).expect("slots of its own");
            offered(&mut a, k, first, views);
            release(&mut a, &[]);
            let stood = take(&mut Lists::default(), &crate::host::host().unwrap().new_list().unwrap(), k).is_some();
            if stood {
                return first;
            }
        }
        panic!("the counts never stood");
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        FORCED_KEEP.set(0);
        TEST_FRAME.set(None);
    }
}

#[test]
fn a_kept_table_is_taken_in_the_next_frame() {
    let Some(kept) = Kept::new() else {
        return;
    };
    let Some(host) = crate::host::host() else {
        return;
    };
    let t = texture_at(title_memory(), 28, 0);
    let k = key(70);
    let mut first = kept.made(k, &[View::Shader(t as usize, None)]);
    Kept::at(1);
    let list = host.new_list().unwrap();
    let mut b = Lists::default();
    let mut got = None;
    for _ in 0..1000 {
        got = take(&mut b, &list, k);
        if got.is_some() {
            break;
        }
        // Another test moved a count: made again in this frame, then taken in the next.
        Kept::at(0);
        first = kept.made(k, &[View::Shader(t as usize, None)]);
        Kept::at(1);
    }
    assert_eq!(got.map(|g| g.0), Some(first), "the slots made a frame earlier, after their list ran");
    release(&mut b, &[]);
    list.close();
    list.reset();
    crate::resource::test_release_texture(t);
}

#[test]
fn a_kept_tables_slots_go_back_only_after_the_map_and_every_list_let_go() {
    let Some(kept) = Kept::new() else {
        return;
    };
    let Some(host) = crate::host::host() else {
        return;
    };
    let k = key(71);
    let list = host.new_list().unwrap();
    let mut b = Lists::default();
    let mut got = None;
    for _ in 0..1000 {
        Kept::at(0);
        kept.made(k, &[]);
        Kept::at(1);
        // (Another test may move a count between: made again.)
        got = take(&mut b, &list, k);
        if got.is_some() {
            break;
        }
    }
    assert!(got.is_some(), "taken in the next frame");
    let slots = Arc::downgrade(b.taken.last().unwrap());
    // Four frames later the map lets go (kept for 2); list b has not run yet.
    Kept::at(5);
    {
        let i = shard(&k);
        let mut map = CACHE[i].lock().unwrap();
        sweep(i, &mut map, now());
        assert!(map.get(&k).is_none_or(|e| e.strong.is_none()), "the map let go");
    }
    assert!(slots.upgrade().is_some(), "held by the list that took it");
    release(&mut b, &[]);
    assert!(slots.upgrade().is_none(), "given back once that list has run");
    assert_eq!(take(&mut Lists::default(), &list, k), None);
    list.close();
    list.reset();
}

#[test]
fn a_kept_table_goes_stale_when_its_constants_change() {
    let Some(kept) = Kept::new() else {
        return;
    };
    let Some(host) = crate::host::host() else {
        return;
    };
    let mut bytes = vec![5u8; 256];
    let at = bytes.as_ptr() as u64;
    let k = key(72);
    let list = host.new_list().unwrap();
    let mut taken = None;
    for _ in 0..1000 {
        let mut a = Lists::default();
        let first = alloc_own(&mut a, 0x7c05_aaaa, &kept.heap, 2, false, &k).unwrap();
        let (buffer, _, hash) = crate::shared_constants::place(at, 256).unwrap();
        let mut making = Making::new(false);
        making.cbvs = 1;
        making.constant(at, 256, hash, &buffer);
        making.offer(&mut a, k, first);
        release(&mut a, &[]);
        Kept::at(1);
        taken = take(&mut Lists::default(), &list, k);
        Kept::at(0);
        if taken.is_some() {
            break;
        }
    }
    assert!(taken.is_some(), "taken in the next frame");
    bytes[9] = 6;
    Kept::at(2);
    assert_eq!(take(&mut Lists::default(), &list, k), None, "the title's bytes changed");
    list.close();
    list.reset();
}

#[test]
fn the_keep_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_KEEP_FRAMES", "2", || KEEP.get(), 0, 2);
}

/// (`VICTORY_TABLE_KEEP_SEEN`) A key gets slots of its own only once it was made in an earlier
/// frame.
#[test]
fn a_table_is_kept_only_from_its_second_frame() {
    let Some(kept) = Kept::new() else {
        return;
    };
    FORCED_SEEN.set(true);
    let k = key(80);
    let mut a = Lists::default();
    assert!(alloc_own(&mut a, 0x7c05_aaaa, &kept.heap, 2, false, &k).is_none(), "first frame");
    assert!(alloc_own(&mut a, 0x7c05_aaaa, &kept.heap, 2, false, &k).is_none(), "same frame again");
    Kept::at(1);
    assert!(alloc_own(&mut a, 0x7c05_aaaa, &kept.heap, 2, false, &k).is_some(), "a later frame");
    FORCED_SEEN.set(false);
    release(&mut a, &[]);
}

#[test]
fn the_seen_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_KEEP_SEEN", "1", || SEEN_ON.get_bool(), false, true);
}
