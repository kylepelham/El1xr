use super::*;
use crate::native::HwStage;

/// A walk of the shadow traces' shape, as words: the comparison and skip, three copies of the
/// direction, the node test (NSA: node v31, extent v15, origin v11 v14 v13, direction v28 v20
/// v59, inverse v23 v22 v21; from Checkerboard), the backward branch, the end.
fn walk_words() -> Vec<u32> {
    let mut w = vec![
        0xbf06_8016, // s_cmp_eq_u32 s22, 0
        0,           // s_cbranch_scc1 past (below)
        0x7e38_0312, // v_mov_b32 v28, v18
        0x7e28_0313, // v_mov_b32 v20, v19
        0x7e76_0335, // v_mov_b32 v59, v53
        0x7e2a_5535, // v_rcp_f32 v21, v53
    ];
    let head = w.len();
    w.extend([
        0xf198_9f07,
        0x0001_1f1f,
        0x0d0e_0b0f,
        0x173b_141c,
        0x0000_1516,
    ]);
    let back = w.len();
    w.push(0xbf84_0000 | (((head as i32 - back as i32 - 1) as u32) & 0xffff)); // s_cbranch_scc0 head
    let past = w.len();
    w[1] = 0xbf85_0000 | ((past - 2) as u32); // s_cbranch_scc1 past
    w.push(0xbf81_0000); // s_endpgm
    w
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn a_walk_of_the_shape_is_found_with_its_ray_at_the_skip() {
    let words = walk_words();
    let found = walks(&bytes(&words));
    assert_eq!(
        found,
        vec![Found {
            entry: Entry::Skip {
                cmp: 0xbf06_8016,
                past: 4 * 12,
                lanes: 22,
            },
            skip: 4,
            head: 4 * 6,
            end: 4 * 11,
            tests: vec![4 * 6],
            wide: false,
            origin: [11, 14, 13],
            direction: [18, 19, 53],
            extent: 15,
        }]
    );
}

#[test]
fn a_loop_without_the_skip_is_not_a_walk() {
    let mut words = walk_words();
    // The comparison no longer tests a lane mask against 0 (s_cmp_eq_u32 s22, 1).
    words[0] = 0xbf06_8116;
    assert!(walks(&bytes(&words)).is_empty());
    // A skip that lands inside the loop.
    let mut words = walk_words();
    words[1] = 0xbf85_0005;
    assert!(walks(&bytes(&words)).is_empty());
}

/// The title's own programs (not in the repository: set `SHADOW_TRACE_DIR` to a folder of
/// their containers, `<name>.<hash>.cdxil`): every hand-found shadow walk
/// ([`super::super::shadow_patch`]) is found with the same skip, comparison, lanes, merge and
/// ray, its head at or after the hand-chosen one; then every program in the folder is listed
/// with the walks found in it.
#[test]
fn the_hand_found_shadow_walks_are_found() {
    let Some(dir) = std::env::var_os("SHADOW_TRACE_DIR") else {
        eprintln!("SHADOW_TRACE_DIR not set: skipped");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("the folder")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "cdxil"))
        .collect();
    files.sort();
    let code = |path: &std::path::Path| {
        let bytes = std::fs::read(path).expect("the container");
        let c = crate::dxbc::Container::parse(&bytes).expect("a container");
        let part = super::super::program_part(&c).expect("a program part");
        crate::native_programs(part.data)
            .expect("native programs")
            .into_iter()
            .find(|p| p.stage == HwStage::Cs)
            .expect("a compute program")
            .code
    };
    for trace in super::super::shadow_patch::TRACES {
        let Some(path) = files
            .iter()
            .find(|p| p.to_string_lossy().contains(&format!(".{}.", trace.hash)))
        else {
            eprintln!("{}: no container in the folder", trace.hash);
            continue;
        };
        let found = walks(&code(path));
        for w in trace.walks {
            let f = found.iter().find(|f| f.skip == w.skip).unwrap_or_else(|| {
                panic!(
                    "{}: the walk at {:#x} not found: {found:#x?}",
                    trace.hash, w.skip
                )
            });
            assert_eq!(
                (f.entry, f.origin, f.direction, f.extent),
                (
                    Entry::Skip { cmp: w.cmp, past: w.past, lanes: w.lanes },
                    w.origin,
                    w.direction,
                    w.extent
                ),
                "{} walk at {:#x}",
                trace.hash,
                w.skip
            );
            assert!(
                w.skip < w.head && w.head <= f.head,
                "{} walk at {:#x}",
                trace.hash,
                w.skip
            );
        }
    }
    for path in &files {
        let found = walks(&code(path));
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let spliced = super::super::shadow_patch::TRACES
            .iter()
            .any(|t| name.contains(&format!(".{}.", t.hash)));
        eprintln!(
            "walk_find: {name}: {} walks{} {:x?}",
            found.len(),
            if spliced { " (spliced by hand)" } else { "" },
            found
                .iter()
                .map(|f| (f.skip, f.head, f.entry, f.tests.len()))
                .collect::<Vec<_>>()
        );
    }
}

/// A 64-bit (`image_bvh64_intersect_ray`) walk with no skip test, shaped like
/// `CS_RaytraceShadows_Mixed`: straight set-up, `s_branch body`, `head: s_and_b32 exec_lo, ...`,
/// `body:`, `image_bvh64_intersect_ray` (NSA: addr v28 v29, extent v18, origin v21 v22 v23,
/// dir v24 v25 v26, inv v20 v19 v17), backward branch to `head`, `s_endpgm`.
fn branch_walk_words() -> Vec<u32> {
    let mut w = vec![
        0x7e2a_0304, // 0: v_mov_b32 v21, v4 (origin x)
        0x7e2c_0305, // 1: v_mov_b32 v22, v5 (origin y)
        0x7e2e_0306, // 2: v_mov_b32 v23, v6 (origin z)
        0x7e30_0309, // 3: v_mov_b32 v24, v9 (dir x)
        0x7e32_030a, // 4: v_mov_b32 v25, v10 (dir y)
        0x7e34_030b, // 5: v_mov_b32 v26, v11 (dir z)
        0xbf82_0001, // 6: s_branch body (word 8)
        0x877e_1600, // 7 (head): s_and_b32 exec_lo, s0, s22
    ];
    // 8 (body): image_bvh64_intersect_ray v[31:34], [v28, v29, v18, v21..v26, v20, v19, v17], s[12:15]
    w.extend([
        0xf19c_bf07,
        0x0003_1f1c,
        0x1615_121d,
        0x1a19_1817,
        0x0011_1314,
    ]);
    // 13: s_cbranch_scc0 head (7 - 13 - 1 = -7)
    w.push(0xbf84_0000 | ((-7i32) as u32 & 0xffff));
    w.push(0xbf81_0000); // 14: s_endpgm
    w
}

#[test]
fn a_branch_walk_without_skip_test_is_found() {
    let words = branch_walk_words();
    let found = walks(&bytes(&words));
    assert_eq!(
        found,
        vec![Found {
            entry: Entry::Branch {
                body: 4 * 8,
                setup_start: 0,
            },
            skip: 4 * 6,
            head: 4 * 7,
            end: 4 * 13,
            tests: vec![4 * 8],
            wide: true,
            origin: [4, 5, 6],
            direction: [9, 10, 11],
            extent: 18,
        }]
    );
}

#[test]
fn a_branch_walk_with_fallthrough_into_head_is_not_found() {
    let mut words = branch_walk_words();
    // Replace `s_branch body` with `s_nop 0` so execution falls through into `head`.
    words[6] = 0xbf80_0000;
    assert!(walks(&bytes(&words)).is_empty());
}

#[test]
fn a_skip_walk_with_waitcnt_and_vop1_between_cmp_and_branch_is_found() {
    let mut words = walk_words();
    // Insert `s_waitcnt vmcnt(0)` and `v_cvt_f32_f16 v4, v4` between cmp (word 0) and skip (word 1).
    words.insert(1, 0xbf8c_3f70);
    words.insert(2, 0x7e08_1704);
    let found = walks(&bytes(&words));
    assert_eq!(found.len(), 1, "{found:#x?}");
    assert_eq!(found[0].skip, 4 * 3);
    assert_eq!(
        found[0].entry,
        Entry::Skip {
            cmp: 0xbf06_8016,
            past: 4 * 14,
            lanes: 22,
        }
    );
}
