//! GPU and WARP end-to-end tests for `VICTORY_BVH_NAN_INACTIVE=1` and
//! `VICTORY_BVH_DESC_BOUNDS=1` against the CPU reference in [`crate::bvh`].

use super::*;
use crate::emit::lower::intersect::{TEST_DESC_BOUNDS, TEST_NAN_INACTIVE};

/// Builds a program with explicit descriptor dwords `(word0, word1, word2, word3)`.
fn program_desc(wide: bool, words_desc: [u32; 4]) -> Vec<u32> {
    let mut w = program(wide, Descriptor::Numbers(words_desc[0], words_desc[1]));
    // Replace `s_mov_b32 s26, -1` (word2) with literal `s_mov_b32 s26, word2`.
    let pos2 = w.iter().position(|&x| x == 0xBE9A_03C1).expect("word2 mov");
    w.splice(pos2..=pos2, [0xBE9A_03FF, words_desc[2]]);
    // Replace word3 literal `0x8900_03FF`.
    let pos3 = w.iter().position(|&x| x == 0x8900_03FF).expect("word3 lit");
    w[pos3] = words_desc[3];
    w
}

fn build_words(words: &[u32]) -> Result<(HostShader, resource::Resources), ShaderError> {
    let native = native(words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })?;
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views.clone(),
        half_views: lowered.half_views,
        table_address_srvs: lowered.table_address_srvs,
        table_address_places: lowered.table_address_places,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    Ok((shader, res))
}

#[test]
pub(super) fn nan_inactive_lanes_miss_boxes_and_triangles_without_clamping_nan_inverse() {
    let _one = crate::emit::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _memory = Memory::at(BASE);
    let mut ran = 0;
    for warp in [false, true] {
        let Ok(host) = Host::new(warp) else { continue };
        for enabled in [false, true] {
            let prev = TEST_NAN_INACTIVE.replace(Some(enabled));
            let built = build(true, WHOLE);
            TEST_NAN_INACTIVE.set(prev);
            let (shader, _) = built.expect("builds");
            let (root, pso) = host.compute_pipeline(&shader).unwrap();

            // Two nodes at NODES: box32 at offset 0 (size 128B), triangle at offset 128.
            let children = [0x105, 0x20c, 0x304, 0x400];
            let box_node = nodes::box32(
                children,
                [
                    [-2.0, -2.0, 2.0, 2.0, 2.0, 6.0],
                    [f32::NAN; 6],
                    [f32::NAN; 6],
                    [f32::NAN; 6],
                ],
            );
            let tri_node =
                nodes::triangles(&[[0.0, 2.0, 5.0], [2.0, -2.0, 5.0], [-2.0, -2.0, 5.0]], 9);
            let mut buf = vec![0u32; (NODES as usize + 256) / 4];
            let n0 = NODES as usize / 4;
            buf[n0..n0 + 28].copy_from_slice(&box_node);
            buf[n0 + 32..n0 + 48].copy_from_slice(&tri_node[..16]);

            let box_ptr = ((BASE + u64::from(NODES)) >> 3) | 5;
            let tri_ptr = ((BASE + u64::from(NODES) + 128) >> 3) | 0;

            let good = Ray::new([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 100.0);
            // NaN inverse direction on Z: ray originates at (0,0,0), box is z in [2,6].
            // Without NAN_INACTIVE, DXIL FMax(NaN, -FLT_MAX) = -FLT_MAX turns this into
            // low = 2 * -FLT_MAX = -inf, high = 6 * -FLT_MAX = -inf... wait: put origin
            // INSIDE z=4 so (2-4)*(-FLT_MAX)=+inf and (6-4)*(-FLT_MAX)=-inf -> spans [-inf,+inf] -> HIT!
            let nan_inv_box = Ray {
                extent: 100.0,
                origin: [0.0, 0.0, 4.0],
                direction: [0.0, 0.0, 1.0],
                inverse: [f32::INFINITY, f32::INFINITY, f32::NAN],
            };
            // NaN direction on a box: bvh_boxes ignores ray.direction unless NAN_INACTIVE checks it.
            let nan_dir_box = Ray {
                direction: [f32::NAN, 0.0, 1.0],
                ..good
            };
            // NaN extent on a triangle: bvh_triangle ignores extent unless NAN_INACTIVE checks it.
            let nan_ext_tri = Ray {
                extent: f32::NAN,
                ..good
            };
            // Infinite origin on a box with infinite extent.
            let inf_orig_box = Ray {
                extent: f32::INFINITY,
                origin: [0.0, 0.0, f32::NEG_INFINITY],
                direction: [0.0, 0.0, 1.0],
                inverse: [f32::INFINITY, f32::INFINITY, 1.0],
            };
            // Valid axis-aligned ray (inverse has +Inf on X and Y): must still hit!
            let axis_ok = Ray::new([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 100.0);

            let cases: [(u64, Ray, [u32; 4], [u32; 4]); 6] = [
                (
                    box_ptr,
                    good,
                    [0x105, bvh::NONE, bvh::NONE, bvh::NONE],
                    [0x105, bvh::NONE, bvh::NONE, bvh::NONE],
                ),
                (
                    box_ptr,
                    nan_inv_box,
                    [0x105, bvh::NONE, bvh::NONE, bvh::NONE],
                    [bvh::NONE; 4],
                ),
                (
                    box_ptr,
                    nan_dir_box,
                    [0x105, bvh::NONE, bvh::NONE, bvh::NONE],
                    [bvh::NONE; 4],
                ),
                (
                    tri_ptr,
                    nan_ext_tri,
                    bvh::intersect(&tri_node, 0, &good, true),
                    bvh::MISS.map(f32::to_bits),
                ),
                (
                    box_ptr,
                    inf_orig_box,
                    bvh::intersect(&box_node, 5, &inf_orig_box, true),
                    [bvh::NONE; 4],
                ),
                (
                    box_ptr,
                    axis_ok,
                    [0x105, bvh::NONE, bvh::NONE, bvh::NONE],
                    [0x105, bvh::NONE, bvh::NONE, bvh::NONE],
                ),
            ];
            for (lane, (ptr, ray, _, _)) in cases.iter().enumerate() {
                ray_record(&mut buf, lane, *ptr, ray);
            }

            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(
                            0,
                            Root::Constants(vec![0; shader.user_data_dwords() as usize]),
                        )],
                        views: &[
                            View::Buffer {
                                data: &buf,
                                stride: Stride::Raw,
                            },
                            View::RawUav(4 * THREADS),
                        ],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap();

            for (lane, (ptr, ray, want_off, want_on)) in cases.iter().enumerate() {
                let got = &out[0][4 * lane..4 * lane + 4];
                let want = if enabled { *want_on } else { *want_off };
                assert_eq!(got, &want, "warp={warp} enabled={enabled} lane={lane}");
                if enabled {
                    let words_node = if (ptr & 7) == 5 { &box_node } else { &tri_node };
                    assert_eq!(
                        got,
                        &bvh::intersect_with(words_node, (ptr & 7) as u32, ray, true, 0, true),
                        "CPU ref mismatch lane={lane}"
                    );
                }
            }
        }
        ran += 1;
    }
    assert!(ran > 0, "requires a SM 6.6 device");
}

#[test]
pub(super) fn descriptor_box_grow_and_size_bounds_match_reference_on_gpu_and_warp() {
    let _one = crate::emit::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Put a 32-bit BVH structure at BASE + NODES with:
    // - box_grow = 6 ULPs in word1 bits 30:23
    // - size = 2 (3 64-byte slots: indices 0, 1, 2) in word2=2, word3=0x8900_0000
    let structure = BASE + u64::from(NODES);
    let _memory = Memory::at(BASE);
    let grow = 6u32;
    let desc_words = [
        (structure >> 8) as u32,
        (structure >> 40) as u32 | bvh::BOX_SORT | (grow << bvh::BOX_GROW_SHIFT),
        2u32,
        0x8900_0000u32,
    ];
    let prog = program_desc(false, desc_words);

    let mut ran = 0;
    for warp in [false, true] {
        let Ok(host) = Host::new(warp) else { continue };
        for enabled in [false, true] {
            let prev = TEST_DESC_BOUNDS.replace(Some(enabled));
            let built = build_words(&prog);
            TEST_DESC_BOUNDS.set(prev);
            let (shader, _) = built.expect("builds");
            let (root, pso) = host.compute_pipeline(&shader).unwrap();

            // Layout from `structure` (= NODES):
            // slot 0..1 (bytes 0..128): box32 at idx 0 (valid: 0 < 2)
            // slot 2 (bytes 128..192): triangle at idx 2 (valid for 64B: 2 <= 2; invalid as box32: 2 < 2 is false!)
            // slot 3 (bytes 192..256): triangle at idx 3 (OOB: 3 > 2!)
            // slot 2..3 (bytes 128..256): also valid box32 data if OOB weren't checked
            let children = [0x105, bvh::NONE, bvh::NONE, bvh::NONE];
            let box_node = nodes::box32(
                children,
                [
                    [-1.0, -1.0, 2.0, 1.0, 1.0, 6.0],
                    [f32::NAN; 6],
                    [f32::NAN; 6],
                    [f32::NAN; 6],
                ],
            );
            let tri_node =
                nodes::triangles(&[[0.0, 2.0, 5.0], [2.0, -2.0, 5.0], [-2.0, -2.0, 5.0]], 9);
            let mut buf = vec![0u32; (NODES as usize + 512) / 4];
            let n0 = NODES as usize / 4;
            buf[n0..n0 + 28].copy_from_slice(&box_node); // slot 0..1 (box32)
            buf[n0 + 32..n0 + 48].copy_from_slice(&tri_node[..16]); // slot 2 (tri)
            buf[n0 + 48..n0 + 64].copy_from_slice(&tri_node[..16]); // slot 3 (tri, OOB)
            buf[n0 + 64..n0 + 92].copy_from_slice(&box_node); // slot 4..5 (box32, OOB)

            // Ray grazing 3 ULPs above y = +1.0: misses exact box, HITS with grow=6 ULPs!
            let y_graze = f32::from_bits(1.0f32.to_bits() + 3);
            let graze_ray = Ray::new([0.0, y_graze, 0.0], [0.0, 0.0, 1.0], 100.0);
            // Ray 10 ULPs above y = +1.0: misses even with grow=6 ULPs.
            let y_far = f32::from_bits(1.0f32.to_bits() + 10);
            let far_ray = Ray::new([0.0, y_far, 0.0], [0.0, 0.0, 1.0], 100.0);
            let center_ray = Ray::new([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 100.0);

            let tri_hit = bvh::intersect(&tri_node, 0, &center_ray, true);
            let tri_miss = bvh::MISS.map(f32::to_bits);
            let box_hit = [0x105, bvh::NONE, bvh::NONE, bvh::NONE];
            let box_miss = [bvh::NONE; 4];

            // Node pointers relative to `structure`: (slot << 3) | kind
            let cases: [(u64, Ray, [u32; 4], [u32; 4]); 6] = [
                // 0: box32 at slot 0, grazing ray (+3 ULPs): misses OFF, hits ON (grow=6)!
                ((0 << 3) | 5, graze_ray, box_miss, box_hit),
                // 1: box32 at slot 0, +10 ULPs ray: misses both
                ((0 << 3) | 5, far_ray, box_miss, box_miss),
                // 2: triangle at slot 2 (idx == size == 2): hits both
                ((2 << 3) | 0, center_ray, tri_hit, tri_hit),
                // 3: triangle at slot 3 (idx == 3 > size): hits OFF, misses ON
                ((3 << 3) | 0, center_ray, tri_hit, tri_miss),
                // 4: box32 at slot 4 (idx == 4 >= size): hits OFF, misses ON
                ((4 << 3) | 5, center_ray, box_hit, box_miss),
                // 5: box32 at slot 2 (idx == size == 2: 128B straddles past size!): misses ON
                (
                    (2 << 3) | 5,
                    center_ray,
                    bvh::intersect(
                        &nodes::box32(
                            [tri_node[0], tri_node[1], tri_node[2], tri_node[3]],
                            [[0.0; 6]; 4],
                        ),
                        5,
                        &center_ray,
                        true,
                    ),
                    box_miss,
                ),
            ];
            for (lane, (ptr, ray, _, _)) in cases.iter().enumerate() {
                ray_record(&mut buf, lane, *ptr, ray);
            }

            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(
                            0,
                            Root::Constants(vec![0; shader.user_data_dwords() as usize]),
                        )],
                        views: &[
                            View::Buffer {
                                data: &buf,
                                stride: Stride::Raw,
                            },
                            View::RawUav(4 * THREADS),
                        ],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap();

            for (lane, (_, _, want_off, want_on)) in cases.iter().enumerate() {
                let got = &out[0][4 * lane..4 * lane + 4];
                if enabled {
                    assert_eq!(got, want_on, "warp={warp} ON lane={lane}");
                } else if lane != 5 {
                    assert_eq!(got, want_off, "warp={warp} OFF lane={lane}");
                }
            }
        }
        ran += 1;
    }
    assert!(ran > 0, "requires a SM 6.6 device");
}
