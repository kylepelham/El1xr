//! Dword accesses drop the two low bits of their byte address (`VICTORY_VMEM_ALIGN4=1`).
//!
//! On the console the two low bits of a scalar load's address, and of the final address of a
//! dword or wider untyped buffer access in DWORD alignment mode, are ignored (RDNA2 ISA 7 and
//! 8.1.7). The translation passed them on to a 4-byte-aligned raw load, which D3D12 leaves
//! undefined (a misaligned access under Aftermath, wrong material or bone data at worst).
//! After trustno1-coder/VIctory-NVIDIA PR #3894 (eleboucher, GPL-3.0). Off by default; part of
//! the translation.

use super::{Bin, Lower, V};

/// `VICTORY_VMEM_ALIGN4=1` (off by default).
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = HERE.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_VMEM_ALIGN4").is_ok_and(|v| v.trim() == "1"))
}

#[cfg(test)]
thread_local! {
    /// For a test's thread alone: [`on`].
    pub(crate) static HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

impl Lower<'_> {
    /// `byte` with its two low bits cleared when [`on`] (a constant folded), else `byte`.
    pub(super) fn align4(&mut self, byte: V) -> V {
        if !on() {
            return byte;
        }
        if let Some(k) = self.s.m.int_value(byte) {
            return if k & 3 == 0 { byte } else { self.s.m.i32(k as u32 & !3) };
        }
        let mask = self.s.m.i32(!3);
        self.s.m.bin(self.cur, Bin::And, byte, mask)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::super as emit;

    /// `s_buffer_load_dword` at a byte offset of 4k+2 (from `s0`) and a dword buffer store at
    /// `v0 = 4k+2`, both through raw views: with the switch the console's dword (the one at
    /// 4k) is read and written.
    #[test]
    fn dword_accesses_drop_the_two_low_address_bits() {
        let words: Vec<u32> = vec![
            0xBE85_0380, // s_mov_b32 s5, 0
            0xF408_0202,
            0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0x0 (the constant buffer)
            0xF408_0302,
            0xFA00_0020, // s_load_dwordx4 s[12:15], s[4:5], 0x20 (the UAV)
            0xF420_0504,
            0x0000_0000, // s_buffer_load_dword s20, s[8:11], s0
            0x7E02_0214, // v_mov_b32 v1, s20
            0x7E04_0201, // v_mov_b32 v2, s1
            0xE070_1000,
            0x8003_0102, // buffer_store_dword v1, v2, s[12:15], 0 offen
            0xBF81_0000, // s_endpgm
        ];
        let table = |kind, at| crate::UsedResource {
            kind,
            root: crate::RootType::Table,
            table_offset_dwords: at,
            lower_bound: 0,
            stride: 4,
            dwords: 4,
            user_data: 4,
            slot: 1,
        };
        let native = emit::NativeProgram {
            stage: emit::HwStage::Cs,
            wave64: false,
            vgprs: 4,
            layout: vec![
                crate::RootParam { root: crate::RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
                crate::RootParam { root: crate::RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
            ],
            used: vec![table(crate::ResourceType::Cbv, 0), table(crate::ResourceType::Uav, 8)],
            io: crate::native::StageIo::Cs(crate::native::ComputeIo { rsrc2: 5 << 1, threads: [1, 1, 1] }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let lowered = |on: bool| {
            emit::shader::CONSTANTS_RAW_HERE.set(Some(true));
            super::HERE.set(Some(on));
            let p = crate::ir::build(&native.code, native.wave64, native.vgprs).unwrap();
            let res = crate::resource::track(&p, &native.layout, native.stage, None).unwrap();
            let io = crate::io::raise(&p, &native).unwrap();
            let st = crate::structure::structure(&p).unwrap();
            let l = emit::lower::lower(&emit::lower::Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            })
            .unwrap();
            emit::shader::CONSTANTS_RAW_HERE.set(None);
            super::HERE.set(None);
            l
        };
        let (off, on) = (lowered(false), lowered(true));
        assert_ne!(off.dxil, on.dxil, "the switch changes the translation");
        let data: Vec<u32> = (0..16u32).map(|i| 0x0101_0101u32.wrapping_mul(i + 3) ^ 0x4000_0000).collect();
        // s0 = 10 reads the dword at 8; s1 = 6 stores at 4 (UAV dword 1)
        let (s0, s1) = (10u32, 6u32);
        let _one = emit::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut dxil = on.dxil;
        if let Ok(mut v) = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()) {
            v.validate(&mut dxil).unwrap();
        }
        let Ok(host) = emit::host::Host::new(true) else {
            eprintln!("no software adapter; the dispatch is skipped");
            return;
        };
        let cs = emit::HostShader {
            stage: emit::HwStage::Cs,
            dxil,
            user_data: on.user_data,
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: on.root_cbvs,
            root_srvs: on.root_srvs,
            root_uavs: on.root_uavs,
            root_indexed_views: Vec::new(),
            half_views: on.half_views,
            table_address_srvs: on.table_address_srvs,
            table_address_places: on.table_address_places,
        };
        let (root, pso) = host.compute_pipeline(&cs).unwrap();
        let views = vec![
            emit::host::View::Buffer { data: &data, stride: emit::host::Stride::Raw },
            emit::host::View::RawUav(4),
        ];
        let out = host
            .dispatch(
                &root,
                &pso,
                &emit::host::Dispatch {
                    roots: vec![(0, emit::host::Root::Constants(vec![s0, s1, 0, 0, 0]))],
                    views: &views,
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap();
        let got = out.first().map(|o| o[..4].to_vec());
        assert_eq!(got, Some(vec![0, data[2], 0, 0]), "{out:x?}");
    }
}
