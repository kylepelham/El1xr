//! (cpuhot, #469) With `VICTORY_TABLE_CBV_APART=1`, which takes a user-data
//! dword per table constant buffer read apart: a root signature past its 64
//! dwords (root constants a dword each, root views two, tables one) has the
//! user data of its stages, the largest first, as root constant buffers
//! (two dwords) until it fits, rather than be refused. The shader reads its
//! user data as a constant buffer either way (register 0 of
//! `USER_DATA_SPACE`); `draw::State::bind` puts the values into upload
//! memory of the list for such a stage ([`super::Stage::user_view`]).
//!
//! Ported from ReZOnGithub/VIctory-lap `e7d820f7` (`fit_user_data`).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_shader::emit::USER_DATA_SPACE;
use windows::Win32::Graphics::Direct3D12::*;

use super::host::Stage;

/// Host pipelines whose user data went into a root constant buffer to fit, since the start.
pub(crate) static USER_DATA_BY_VIEW: AtomicU64 = AtomicU64::new(0);

/// The most dwords a root signature takes.
const MOST: u32 = 64;

/// What a root signature of `params` costs in dwords, the root constants of
/// `stages` by their user data.
fn cost(params: &[D3D12_ROOT_PARAMETER1], stages: &[Stage]) -> u32 {
    params
        .iter()
        .enumerate()
        .map(|(i, p)| match p.ParameterType {
            D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => stages
                .iter()
                .find(|s| s.user_data.is_some_and(|(param, _)| param as usize == i))
                // SAFETY: a constants parameter's union holds `Constants`.
                .map_or_else(
                    || unsafe { p.Anonymous.Constants.Num32BitValues },
                    |s| s.user_data.map_or(0, |(_, dwords)| dwords),
                ),
            D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => 1,
            _ => 2,
        })
        .sum()
}

/// Moves user data into root constant buffers until `params` fit (see the module).
pub(crate) fn fit(params: &mut [D3D12_ROOT_PARAMETER1], stages: &mut [Stage]) {
    if !victory_shader::emit::table_cbvs_apart() {
        return;
    }
    let mut total = cost(params, stages);
    let mut moved = false;
    while total > MOST {
        let dispatch = |s: &Stage| {
            s.translated().host.user_data.iter().any(|u| {
                u.root
                    == victory_shader::RootType::Other(
                        victory_shader::emit::USER_GROUP_BASE,
                    )
            })
        };
        let Some(stage) = stages
            .iter_mut()
            .filter(|s| {
                !s.user_view && s.user_data.is_some_and(|(_, dwords)| dwords > 2) && !dispatch(s)
            })
            .max_by_key(|s| s.user_data.map_or(0, |(_, dwords)| dwords))
        else {
            break;
        };
        let Some((param, dwords)) = stage.user_data else {
            break;
        };
        let p = &mut params[param as usize];
        *p = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 0,
                    RegisterSpace: USER_DATA_SPACE,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                },
            },
            ShaderVisibility: p.ShaderVisibility,
        };
        stage.user_view = true;
        total = total - dwords + 2;
        moved = true;
    }
    if moved {
        USER_DATA_BY_VIEW.fetch_add(1, Relaxed);
    }
}
