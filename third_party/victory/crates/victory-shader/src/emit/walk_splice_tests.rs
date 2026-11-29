use super::*;
use crate::native::HwStage;

/// A walk with results: the comparison and skip, a copy of the base and of the direction, the
/// node test (NSA, descriptor s[4:7]: node v31, extent v15, origin v11 v14 v13, direction v28
/// v20 v59, inverse v23 v22 v21), the loop keeping the leaf in v17, the count in v24 and the
/// extent in v15, the backward branch; after it the leaf's bit 2, the count against 0xfffe and
/// the extent read.
fn walk_words(base_copy: bool) -> Vec<u32> {
    let mut w = vec![
        0xbf06_8016, // s_cmp_eq_u32 s22, 0
        0,           // s_cbranch_scc1 past (below)
        0x7e38_0312, // v_mov_b32 v28, v18
        0x7e28_0313, // v_mov_b32 v20, v19
        0x7e76_0335, // v_mov_b32 v59, v53
        0x7e2a_5535, // v_rcp_f32 v21, v53
    ];
    if base_copy {
        w.push(0xbe84_0328); // s_mov_b32 s4, s40
    }
    let head = w.len();
    w.extend([
        0xf198_9f07,
        0x0001_1f1f,
        0x0d0e_0b0f,
        0x173b_141c,
        0x0000_1516,
    ]);
    w.extend([
        0x7e22_031f, // v_mov_b32 v17, v31
        0x4a30_3081, // v_add_nc_u32 v24, 1, v24
        0x1e1e_410f, // v_min_f32 v15, v15, v32
    ]);
    let back = w.len();
    w.push(0xbf84_0000 | (((head as i32 - back as i32 - 1) as u32) & 0xffff)); // s_cbranch_scc0 head
    let past = w.len();
    w[1] = 0xbf85_0000 | ((past - 2) as u32); // s_cbranch_scc1 past
    w.extend([
        0x3616_2284, // v_and_b32 v11, 4, v17
        0x7d82_30ff, // v_cmp_lt_u32 vcc_lo, 0xfffe, v24
        0x0000_fffe,
        0x7e18_030f, // v_mov_b32 v12, v15
        0xbf81_0000, // s_endpgm
    ]);
    w
}

fn native(words: &[u32]) -> NativeProgram {
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 64,
        layout: Vec::new(),
        used: Vec::new(),
        io: crate::native::StageIo::default(),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

#[test]
fn off_by_default_and_then_no_binding() {
    assert!(!native_shadow_auto());
    assert_eq!(shadow_auto_binding(b"anything"), None);
}

#[test]
fn a_walk_gets_its_resume_results_and_base() {
    let words = walk_words(true);
    let got = derive(&native(&words));
    assert_eq!(got.len(), 1, "{got:#x?}");
    let d = got[0].as_ref().expect("derived");
    let Entry::Skip { past, .. } = d.found.entry else {
        panic!("expected Skip entry: {:?}", d.found.entry);
    };
    assert_eq!(d.resume, past);
    assert_eq!(
        d.outs,
        vec![Out::HitT(15), Out::Hit(17, ONE), Out::Always(24, ZERO)]
    );
    assert_eq!(d.choose, Some(40));
    assert_eq!(d.mask, 0xff);
    assert_eq!(d.tmin, None);
    let w = d.walk();
    assert_eq!(
        (w.skip, w.head, w.resume, w.structure, w.mask, w.body, w.tmin),
        (4, 4 * 7, past, 0, 0xff, None, None)
    );
}

#[test]
fn without_a_copied_base_the_walk_has_no_choice() {
    let d = derive(&native(&walk_words(false)))
        .remove(0)
        .expect("derived");
    assert_eq!(d.choose, None);
}

#[test]
fn a_result_the_arm_cannot_give_refuses_the_walk() {
    let mut words = walk_words(true);
    // After the walk, the leaf is read as an address (v_add_nc_u32 v11, 52, v17).
    let at = words.iter().position(|&w| w == 0x3616_2284).unwrap();
    words[at] = 0x4a16_22b4;
    assert_eq!(derive(&native(&words)), vec![Err((4, Refused::Output(17)))]);
}

#[test]
fn a_ray_written_in_the_loop_refuses_the_walk() {
    let mut words = walk_words(true);
    // The loop writes the register the direction's first component is copied from
    // (v_mov_b32 v18, v31 for the leaf copy).
    let at = words.iter().position(|&w| w == 0x7e22_031f).unwrap();
    words[at] = 0x7e24_031f;
    assert_eq!(derive(&native(&words)), vec![Err((4, Refused::Ray(18)))]);
    // Its copy, the operand itself, may be written (and put back) in the loop.
    let mut words = walk_words(true);
    let at = words.iter().position(|&w| w == 0x1e1e_410f).unwrap();
    words.insert(at, 0x7e38_0312); // v_mov_b32 v28, v18
    let back = words.iter().rposition(|&w| w >> 16 == 0xbf84).unwrap();
    words[back] -= 1; // one word further back to the head
    words[1] += 1; // the skip one word further
    assert!(derive(&native(&words))[0].is_ok(), "{:?}", derive(&native(&words)));
}

#[test]
fn a_loop_leaving_elsewhere_refuses_the_walk() {
    let mut words = walk_words(true);
    // The count's step becomes a branch to the program's end, past the resume.
    let at = words.iter().position(|&w| w == 0x4a30_3081).unwrap();
    let end = words.iter().position(|&w| w == 0xbf81_0000).unwrap();
    words[at] = 0xbf87_0000 | (end - at - 1) as u32; // s_cbranch_vccnz s_endpgm
    let got = derive(&native(&words));
    assert!(matches!(got[..], [Err((4, Refused::Exit(_)))]), "{got:?}");
}

#[test]
fn the_splice_branches_to_a_region_and_widens_the_program() {
    let words = walk_words(true);
    let mut n = native(&words);
    let before = n.code.len();
    assert!(rewrite(&mut n));
    assert!(n.code.len() > before);
    assert_eq!(n.vgprs, 64 + shadow_patch::ARM_VGPRS);
    let skip = u32::from_le_bytes(n.code[4..8].try_into().unwrap());
    assert_eq!(skip >> 16, 0xbf82, "s_branch to the region");
    // A program without a walk is left alone.
    let mut plain = native(&[0x7e18_030f, 0xbf81_0000]);
    assert!(!rewrite(&mut plain));
}

/// Where a hand-found walk's results are only those the derivation knows, it is derived as its
/// row has it.
fn derivable(w: &Walk<'_>) -> bool {
    w.outs
        .iter()
        .all(|o| matches!(o, Out::HitT(_) | Out::Hit(_, ONE) | Out::Always(_, ZERO)))
}

/// The title's own programs (not in the repository: `SHADOW_TRACE_DIR`, a folder of their
/// containers `<name>.<hash>.cdxil`):
/// - every hand-found walk whose results the derivation knows is derived with the row's resume
///   and results; every other hand-found walk is refused;
/// - every program with a derived walk, spliced, translates and its DXIL validates;
/// - each program with a walk is listed with its derivation (a folder of every compute
///   container lists the whole corpus).
#[test]
fn the_title_walks_are_derived_as_the_hand_found_rows() {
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
    let mut spliced = 0;
    for path in &files {
        let bytes = std::fs::read(path).expect("the container");
        let c = crate::dxbc::Container::parse(&bytes).expect("a container");
        let Some(part) = super::super::program_part(&c) else {
            continue;
        };
        let Some(mut native) = crate::native_programs(part.data)
            .ok()
            .and_then(|n| n.into_iter().find(|p| p.stage == HwStage::Cs))
        else {
            continue;
        };
        let got = derive(&native);
        if got.is_empty() {
            continue;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if let Some(trace) = shadow_patch::known(&c.digest, &native) {
            for w in trace.walks {
                let d = got.iter().find(|d| match d {
                    Ok(d) => d.found.skip == w.skip,
                    Err((skip, _)) => *skip == w.skip,
                });
                match (derivable(w), d) {
                    (true, Some(Ok(d))) => {
                        assert_eq!(d.resume, w.resume, "{name} walk at {:#x}", w.skip);
                        let mut want = w.outs.to_vec();
                        let mut have = d.outs.clone();
                        want.sort_by_key(|o| format!("{o:?}"));
                        have.sort_by_key(|o| format!("{o:?}"));
                        assert_eq!(have, want, "{name} walk at {:#x}", w.skip);
                    }
                    (false, Some(Err(_))) => {}
                    other => panic!("{name} walk at {:#x}: {other:#x?}", w.skip),
                }
            }
        } else if got.iter().any(Result::is_ok) {
            assert!(rewrite(&mut native), "{name}");
            let shader = (|| {
                let p = crate::spill::build(&native)?;
                let st = crate::structure::structure(&p)?;
                let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st))?;
                let io = crate::io::raise(&p, &native)?;
                let forced = &super::super::lower::heap_address::FORCED;
                forced.set(true);
                let shader = super::super::emit(&c, &native, &p, &st, &io, &res);
                forced.set(false);
                shader
            })();
            let shader = shader.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            if let Ok(mut v) = super::super::validator::Validator::load(
                super::super::validator::Validator::default_path().as_deref(),
            ) {
                let mut copy = shader.dxil.clone();
                v.validate(&mut copy)
                    .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            }
            assert!(binding_of(&bytes).is_some(), "{name}");
            spliced += 1;
        } else {
            assert!(binding_of(&bytes).is_none(), "{name}");
        }
        let listed: Vec<String> = got
            .iter()
            .map(|d| match d {
                Ok(d) => format!(
                    "{:#x}->{:#x} {} mask={:#x} tmin={:?} {:?}",
                    d.found.skip,
                    d.resume,
                    d.choose.map_or("fixed".into(), |s| format!("s{s}")),
                    d.mask,
                    d.tmin,
                    d.outs
                ),
                Err((skip, r)) => format!("{skip:#x} refused {r:x?}"),
            })
            .collect();
        eprintln!("walk_splice: {name}: {listed:?}");
    }
    eprintln!("walk_splice: {spliced} programs without a row spliced");
}

/// A 64-bit no-skip-test walk shaped like `CS_RaytraceShadows_Mixed`:
/// base `s8` -> `v38`, shifted left 5 into `v[28:29]`, added into `v28`, instance mask `0x80`
/// (`v_lshrrev_b32 v36, 31, v27`), non-zero `tmin = v7` (`v_cmp_lt_f32 vcc_lo, v7, v36`),
/// live-out hit leaf `v15` tested against 0 after the loop.
fn branch_walk_words(dynamic_mask: bool) -> Vec<u32> {
    let mut w = vec![
        0x7e4c_0208, // 0: v_mov_b32 v38, s8 (TLAS base VA >> 8)
        0x7e4e_0280, // 1: v_mov_b32 v39, 0
        0x7e2a_0304, // 2: v_mov_b32 v21, v4
        0x7e2c_0305, // 3: v_mov_b32 v22, v5
        0x7e2e_0306, // 4: v_mov_b32 v23, v6
        0x7e30_0309, // 5: v_mov_b32 v24, v9
        0x7e32_030a, // 6: v_mov_b32 v25, v10
        0x7e34_030b, // 7: v_mov_b32 v26, v11
        0xbf82_0001, // 8: s_branch body (word 10)
        0x877e_1600, // 9 (head): s_and_b32 exec_lo, s0, s22
    ];
    // 10 (body): shift base v[38:39] << 5 -> v[28:29], add node v27 -> v28
    w.extend([
        0xd6ff_001c, // v_lshlrev_b64 v[28:29], 5, v[38:39]
        0x0002_4c85,
        0xd70f_6a1c, // v_add_co_u32 v28, vcc_lo, v28, v27
        0x0002_371c,
    ]);
    // image_bvh64_intersect_ray v[31:34], [v28, v29, v18, v21..v26, v20, v19, v17], s[12:15]
    w.extend([
        0xf19c_bf07,
        0x0003_1f1c,
        0x1615_121d,
        0x1a19_1817,
        0x0011_1314,
    ]);
    // Instance node check (type == 6) and mask test
    w.push(0x7da4_4686); // v_cmpx_eq_u32 exec_lo, 6, v35
    if dynamic_mask {
        w.push(0x3648_360a); // v_and_b32 v36, s10, v27 (dynamic SGPR mask)
    } else {
        w.push(0x2c48_369f); // v_lshrrev_b32 v36, 31, v27 (mask 0x80)
    }
    // Triangle hit_t = v31 * rcp(v32) compared against tmin = v7 and extent = v18
    w.extend([
        0x7e4c_5520, // v_rcp_f32 v38, v32
        0x0e48_4d1f, // v_mul_legacy_f32 v36, v31, v38
        0x7c02_4907, // v_cmp_lt_f32 vcc_lo, v7, v36 (tmin < hit_t)
        0x7c02_2524, // v_cmp_lt_f32 vcc_lo, v36, v18 (hit_t < extent)
        0x7e1e_031f, // v_mov_b32 v15, v31 (hit leaf)
    ]);
    let back = w.len();
    let rel = 9i32 - back as i32 - 1;
    w.push(0xbf84_0000 | (rel as u32 & 0xffff)); // s_cbranch_scc0 head
    // Resume: leaf v15 tested against 0
    w.extend([
        0x7d8a_1e80, // v_cmp_ne_u32 vcc_lo, 0, v15
        0xbf81_0000, // s_endpgm
    ]);
    w
}

#[test]
fn a_branch_walk_derives_base_mask_tmin_and_splices() {
    let words = branch_walk_words(false);
    let mut n = native(&words);
    let got = derive(&n);
    assert_eq!(got.len(), 1, "{got:#x?}");
    let d = got[0].as_ref().expect("derived");
    assert_eq!(d.choose, Some(8));
    assert_eq!(d.mask, 0x80);
    assert_eq!(d.tmin, Some(7));
    assert_eq!(d.outs, vec![Out::Hit(15, ONE)]);
    let w = d.walk();
    assert_eq!(w.body, Some(4 * 10));
    assert_eq!(w.skip, 4 * 8);
    assert!(rewrite(&mut n));
    let skip = u32::from_le_bytes(n.code[4 * 8..4 * 9].try_into().unwrap());
    assert_eq!(skip >> 16, 0xbf82, "s_branch to the spliced region");
}

#[test]
fn a_dynamic_mask_refuses_the_walk() {
    let words = branch_walk_words(true);
    let got = derive(&native(&words));
    assert_eq!(got, vec![Err((4 * 8, Refused::Mask))]);
}

/// [`branch_walk_words`] shaped like the VBuffer traces' far walks: the loop also keeps the
/// nearest non-opaque candidate `v41` (`v_min_f32 v40, v41, v36`, `v_cndmask_b32 v41, v41, v40`)
/// and sets the exhaustion flag `v42` (`v_cndmask_b32 v42, 0, -1, s0`); after the walk `v42` is
/// compared with -1 and `v41` with the extent.
fn far_walk_words() -> Vec<u32> {
    use super::super::glass_patch::{V_CMP_GT_F32, cndmask, v, vop2, vopc};
    let mut w = branch_walk_words(false);
    let back = w.len() - 3;
    let mut add = vec![vop2(0x0f, 40, v(41), 36), vop2(1, 41, v(41), 40)];
    add.extend(cndmask(42, 0x80, 0xc1, 0));
    let rel = 9i32 - (back + add.len()) as i32 - 1;
    w[back] = 0xbf84_0000 | (rel as u32 & 0xffff);
    w.splice(back..back, add);
    let resume = w.len() - 2;
    w.splice(resume..resume, [vopc(0xc2, 0xc1, 42), vopc(V_CMP_GT_F32, v(41), 18)]);
    w
}

#[test]
fn a_far_walk_splices_only_with_the_vbuffer_results() {
    let words = far_walk_words();
    let mut n = native(&words);
    assert_eq!(derive(&n), vec![Err((4 * 8, Refused::Output(41)))]);
    let got = derive_with(&n, true);
    let d = got[0].as_ref().expect("derived");
    assert_eq!(d.outs, vec![Out::Hit(15, ONE), Out::Always(42, ZERO)]);
    assert_eq!((d.choose, d.mask, d.tmin), (Some(8), 0x80, Some(7)));
    assert!(!rewrite(&mut n.clone()), "the shadow splice leaves it");
    assert!(!rewrite_vbuffer_with(&super::super::glass_patch::CONTAINER, &mut n.clone(), true, 2), "not the glass trace");
    let vgprs = n.vgprs;
    assert!(rewrite_vbuffer_with(&[0; 16], &mut n, true, 0));
    assert_eq!(n.vgprs, vgprs + shadow_patch::ARM_VGPRS);
    let skip = u32::from_le_bytes(n.code[4 * 8..4 * 9].try_into().unwrap());
    assert_eq!(skip >> 16, 0xbf82, "s_branch to the spliced region");
}

#[test]
fn the_vbuffer_splice_leaves_what_the_shadow_splice_takes() {
    let mut n = native(&branch_walk_words(false));
    assert!(!rewrite_vbuffer_with(&[0; 16], &mut n, true, 2));
    assert!(!native_vbuffer());
}

#[test]
fn a_flag_read_otherwise_or_a_candidate_set_otherwise_refuses_the_walk() {
    use super::super::glass_patch::{v, vopc};
    // The flag compared (unsigned greater) with -1 instead of for equality.
    let mut words = far_walk_words();
    let at = words.len() - 4;
    words[at] = vopc(0xc4, 0xc1, 42);
    assert!(matches!(derive_with(&native(&words), true)[0], Err((_, Refused::Output(42)))));
    // The candidate taken from the hit distance without the minimum.
    let mut words = far_walk_words();
    let min = words.iter().position(|&w| w == super::super::glass_patch::vop2(0x0f, 40, v(41), 36)).unwrap();
    words[min] = super::super::glass_patch::vop2(3, 40, v(41), 36);
    assert!(matches!(derive_with(&native(&words), true)[0], Err((_, Refused::Output(41)))));
}

/// The title's own programs (`SHADOW_TRACE_DIR`, as above): every program the VBuffer splice
/// changes translates and its DXIL validates, and the host binds it; each is listed.
#[test]
fn the_title_vbuffer_walks_splice_translate_and_validate() {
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
    let mut spliced = 0;
    for path in &files {
        let bytes = std::fs::read(path).expect("the container");
        let c = crate::dxbc::Container::parse(&bytes).expect("a container");
        let Some(part) = super::super::program_part(&c) else {
            continue;
        };
        let Some(mut native) = crate::native_programs(part.data)
            .ok()
            .and_then(|n| n.into_iter().find(|p| p.stage == HwStage::Cs))
        else {
            continue;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let walks: Vec<String> = vbuffer_derived(&c.digest, &native)
            .iter()
            .map(|d| format!("{:#x}->{:#x} {:?} mask={:#x} {:?}", d.found.skip, d.resume, d.choose, d.mask, d.outs))
            .collect();
        if !rewrite_vbuffer_with(&c.digest, &mut native, true, 0) {
            continue;
        }
        let shader = (|| {
            let p = crate::spill::build(&native)?;
            let st = crate::structure::structure(&p)?;
            let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st))?;
            let io = crate::io::raise(&p, &native)?;
            super::super::emit(&c, &native, &p, &st, &io, &res)
        })();
        let shader = shader.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
        assert!(vbuffer_binding_of(&bytes, true, 0).is_some(), "{name}");
        spliced += 1;
        eprintln!("walk_splice vbuffer: {name}: {walks:?}");
    }
    eprintln!("walk_splice vbuffer: {spliced} programs spliced");
}

/// The title's own programs (`SHADOW_TRACE_DIR`): a program with a near-walk row
/// (`super::super::vbuffer_near`) has the walk the row names where `walk_find` finds it (skip,
/// loop, entry, ray, instance mask, per-wave base), its copied code has no branch, and spliced
/// alone and with its far walks it translates and its DXIL validates.
#[test]
fn the_near_rows_are_the_walks_found_and_validate() {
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
    let mut rows = 0;
    for path in &files {
        let bytes = std::fs::read(path).expect("the container");
        let c = crate::dxbc::Container::parse(&bytes).expect("a container");
        let Some(part) = super::super::program_part(&c) else {
            continue;
        };
        let Some(native) = crate::native_programs(part.data)
            .ok()
            .and_then(|n| n.into_iter().find(|p| p.stage == HwStage::Cs))
        else {
            continue;
        };
        let Some(row) = super::super::vbuffer_near::row(&c.digest, &native) else {
            continue;
        };
        let name = format!("{:#x}", row.code);
        let insts = gfx10::decode(&native.code).expect("decodes");
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("builds");
        let code = ordered(&p);
        let found = walk_find::walks(&native.code);
        for w in row.walks {
            let f = found.iter().find(|f| f.skip == w.skip).unwrap_or_else(|| panic!("{name}: no walk at {:#x}", w.skip));
            let Entry::Branch { body, .. } = f.entry else {
                panic!("{name}: a skip-test walk")
            };
            assert_eq!(
                (Some(body), f.head, f.origin, f.direction, f.extent),
                (w.body, w.head, w.origin, w.direction, w.extent),
                "{name}"
            );
            assert_eq!(instance_mask(&insts, f), Some(w.mask), "{name}");
            let first = insts.iter().find(|i| i.offset == f.tests[0]).expect("the node test");
            assert_eq!(base(&insts, &code, f, first), w.choose, "{name}");
            assert!(w.resume > f.end, "{name}");
            for o in w.outs {
                if let Out::Copy { from, to } | Out::Misses { from, to } = *o {
                    for i in insts.iter().filter(|i| (from..to).contains(&i.offset)) {
                        let n = i.name().unwrap_or("?");
                        assert!(!n.starts_with("s_cbranch") && !n.starts_with("s_branch") && !n.contains("saveexec"), "{name}: {n} at {:#x}", i.offset);
                    }
                    assert!(insts.iter().any(|i| i.offset == from) && insts.iter().any(|i| i.offset == to), "{name}: {from:#x}..{to:#x}");
                }
            }
        }
        for (far, near) in [(false, 1), (true, 1)] {
            let (derived, near_walks) = vbuffer_walks(&c.digest, &native, far, near);
            let walks: Vec<Walk<'_>> = derived.iter().map(Derived::walk).chain(near_walks.iter().copied()).collect();
            let mut spliced = native.clone();
            shadow_patch::apply_walks(&walks, &mut spliced);
            let shader = (|| {
                let p = crate::spill::build(&spliced)?;
                let st = crate::structure::structure(&p)?;
                let res = crate::resource::track(&p, &spliced.layout, spliced.stage, Some(&st))?;
                let fronts = res.bvh.iter().filter(|b| matches!(b.1, crate::resource::BvhNodes::Native(m) if m.front)).count();
                assert!(fronts >= 1, "{name}: a marker asks for the hit kind");
                let io = crate::io::raise(&p, &spliced)?;
                super::super::emit(&c, &spliced, &p, &st, &io, &res)
            })();
            let shader = shader.unwrap_or_else(|e| panic!("{name} far={far}: {e:?}"));
            if let Ok(mut v) = super::super::validator::Validator::load(
                super::super::validator::Validator::default_path().as_deref(),
            ) {
                let mut copy = shader.dxil.clone();
                v.validate(&mut copy).unwrap_or_else(|e| panic!("{name} far={far}: {e:?}"));
            }
            eprintln!("walk_splice near: {name} far={far}: {} walks spliced, validated", walks.len());
        }
        assert_eq!(vbuffer_binding_of(&bytes, false, 1).map(|b| (b.hash, b.per_wave)), Some(("vbuffer_near", true)));
        rows += 1;
    }
    eprintln!("walk_splice near: {rows} programs with a row");
}

/// The title's own programs (`SHADOW_TRACE_DIR`): every near walk the record's shape takes
/// (`VICTORY_NATIVE_VBUFFER_NEAR=2`) is listed; where a row exists, its walk is derived with the
/// row's results (and the candidate's material set to 0 besides); every program with one
/// translates and validates spliced with its near and far walks.
#[test]
fn the_near_walks_are_derived_as_the_rows_and_validate() {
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
    let (mut programs, mut walks_total) = (0, 0);
    for path in &files {
        let bytes = std::fs::read(path).expect("the container");
        let c = crate::dxbc::Container::parse(&bytes).expect("a container");
        let Some(part) = super::super::program_part(&c) else {
            continue;
        };
        let Some(native) = crate::native_programs(part.data)
            .ok()
            .and_then(|n| n.into_iter().find(|p| p.stage == HwStage::Cs))
        else {
            continue;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let insts = gfx10::decode(&native.code).expect("decodes");
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("builds");
        let code = ordered(&p);
        let all: Vec<String> = walk_find::walks(&native.code)
            .into_iter()
            .map(|f| {
                let skip = f.skip;
                match near::near_one(&insts, &p, &code, f) {
                    Ok(d) => format!("{skip:#x}->{:#x} ok", d.resume),
                    Err(e) => format!("{skip:#x} {e:?}"),
                }
            })
            .collect();
        eprintln!("near derive: {name}: {all:?}");
        let near = near::near_derived(&native);
        if let Some(row) = super::super::vbuffer_near::row(&c.digest, &native) {
            for w in row.walks {
                let d = near.iter().find(|d| d.found.skip == w.skip).unwrap_or_else(|| panic!("{name}: row walk {:#x} not derived", w.skip));
                let got = d.walk();
                assert_eq!(
                    (got.head, got.resume, got.body, got.choose, got.mask, got.tmin, got.origin, got.direction, got.extent),
                    (w.head, w.resume, w.body, w.choose, w.mask, w.tmin, w.origin, w.direction, w.extent),
                    "{name}"
                );
                let extra: Vec<&Out> = got.outs.iter().filter(|o| !w.outs.contains(o)).collect();
                // Besides the row's: the leaf 0 on a miss, the candidate's material 0.
                let leaf = w.outs.iter().find_map(|o| match *o {
                    Out::Hit(r, ONE) => Some(r),
                    _ => None,
                });
                assert!(
                    extra.iter().all(|o| matches!(**o, Out::Hit(_, ZERO)) || leaf.is_some_and(|r| **o == Out::Always(r, ZERO))) && extra.len() <= 2,
                    "{name}: {extra:?}"
                );
                let kept: Vec<&Out> = got.outs.iter().filter(|o| w.outs.contains(o)).collect();
                assert_eq!(kept, w.outs.iter().collect::<Vec<_>>(), "{name}: the row's results in its order");
            }
        }
        if near.is_empty() {
            continue;
        }
        let (derived, rows) = vbuffer_walks(&c.digest, &native, true, 2);
        assert!(rows.is_empty());
        let walks: Vec<Walk<'_>> = derived.iter().map(Derived::walk).collect();
        let mut spliced = native.clone();
        shadow_patch::apply_walks(&walks, &mut spliced);
        let shader = (|| {
            let p = crate::spill::build(&spliced)?;
            let st = crate::structure::structure(&p)?;
            let res = crate::resource::track(&p, &spliced.layout, spliced.stage, Some(&st))?;
            let io = crate::io::raise(&p, &spliced)?;
            super::super::emit(&c, &spliced, &p, &st, &io, &res)
        })();
        if shader.is_err() {
            for d in &derived {
                let mut one = native.clone();
                shadow_patch::apply_walks(&[d.walk()], &mut one);
                let r = (|| {
                    let p = crate::spill::build(&one)?;
                    let st = crate::structure::structure(&p)?;
                    let res = crate::resource::track(&p, &one.layout, one.stage, Some(&st))?;
                    let io = crate::io::raise(&p, &one)?;
                    super::super::emit(&c, &one, &p, &st, &io, &res)
                })();
                eprintln!("near derive: {name}: alone {:#x}: {:?}", d.found.skip, r.err());
            }
        }
        let shader = shader.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
        assert_eq!(vbuffer_binding_of(&bytes, true, 2).map(|b| b.hash), Some("vbuffer_near"), "{name}");
        programs += 1;
        walks_total += near.len();
        eprintln!("near derive: {name}: {} near + {} far walks spliced, validated", near.len(), derived.len() - near.len());
    }
    eprintln!("near derive: {walks_total} near walks in {programs} programs");
}
