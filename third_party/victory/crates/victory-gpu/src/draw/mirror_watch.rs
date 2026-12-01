//! `VICTORY_MIRROR_WATCH` (`crate::mirror_watch`): the mirror passes' draws, counted with what
//! they were bound with.

use super::*;

impl State {
    /// The watched mirror pass the bound pipeline is part of, if any.
    fn mirror_watch_kind(&self) -> Option<(&'static str, bool)> {
        let p = crate::pipeline::host_pipeline(self.pipeline as This)?;
        let kind = crate::mirror_watch::pick(
            p.stages
                .iter()
                .map(|s| crate::mirror_watch::kind(&s.shader.hash, || s.shader.camera_name())),
        )?;
        Some((kind, p.compute))
    }

    /// What a mirror draw is bound with: its targets, depth target, depth and stencil state,
    /// stencil reference, viewport and scissor.
    fn mirror_watch_bound(&self, how: &str) -> Option<String> {
        let p = crate::pipeline::host_pipeline(self.pipeline as This)?;
        let brief = |t: usize| {
            crate::resource::find_facts::object_brief(t as This).map_or_else(
                || "-".to_owned(),
                |(memory, w, h, f, _)| format!("f{f} {w}x{h} m={memory:#x}"),
            )
        };
        let targets = self
            .targets
            .iter()
            .map(|&t| brief(t))
            .collect::<Vec<_>>()
            .join(",");
        let depth = if self.depth == 0 {
            "-".to_owned()
        } else {
            brief(self.depth)
        };
        let pixel = p
            .stages
            .iter()
            .find(|s| s.shader.stage == "pixel")
            .map_or("-", |s| s.shader.hash.get(..8).unwrap_or(&s.shader.hash));
        let view = self.viewports.first().map_or_else(
            || "-".to_owned(),
            |v| {
                format!(
                    "{},{} {}x{} z{}..{}",
                    v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
                )
            },
        );
        let scissor = self.scissors.first().map_or_else(
            || "-".to_owned(),
            |r| format!("{},{}..{},{}", r.left, r.top, r.right, r.bottom),
        );
        let stencil_ref = self
            .stencil
            .map_or_else(|| "-".to_owned(), |r| format!("{r:#x}"));
        Some(format!(
            "{how} ps={pixel} rt=[{targets}] ds=[{depth}] {} ref={stencil_ref} view={view} scissor={scissor}",
            crate::mirror_watch::depth_stencil(&p.state),
        ))
    }

    /// Every table SRV and UAV the bound pipeline's pixel or compute stage reads or writes, as the
    /// title's records show them: `t267:f10 2560x1440 m=0x..` (register, title format, size,
    /// title address), `t267:-` for a record that is no view.
    fn mirror_watch_views(&self, compute: bool) -> String {
        use crate::descriptor::View;
        use crate::resource::find_facts::{object_brief, words_brief};
        use victory_shader::{ResourceType, RootType};
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return String::new();
        };
        let roots = self.roots_ref(compute);
        let mut out = Vec::new();
        for stage in p.stages.iter().filter(|s| compute || s.shader.stage != "vertex") {
            for u in stage.translated().used.iter().filter(|u| {
                matches!(u.kind, ResourceType::Srv | ResourceType::Uav) && u.root == RootType::Table
            }) {
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                    continue;
                };
                let kind = if u.kind == ResourceType::Uav { 'u' } else { 't' };
                let handle = table + u64::from(u.table_offset_dwords) * 4;
                let seen = match crate::descriptor::view(handle) {
                    Some(View::Shader(r, _) | View::Unordered(r, _, _)) => object_brief(r as This)
                        .map_or_else(
                            || format!("r={r:#x}"),
                            |(m, w, h, f, _)| format!("f{f} {w}x{h} m={m:#x}"),
                        ),
                    Some(View::Placed(_, res, view)) => {
                        let (w, h, f, _) = words_brief(&res);
                        let m = u64::from(view[10]) | u64::from(view[11]) << 32;
                        format!("f{f} {w}x{h} m={m:#x} placed")
                    }
                    Some(View::Constant(a, n)) => format!("cbv {a:#x}+{n}"),
                    Some(_) => "other".to_owned(),
                    None => "-".to_owned(),
                };
                out.push(format!("{kind}{}:{seen}", u.lower_bound));
            }
        }
        out.join(",")
    }

    /// (`VICTORY_MIRROR_WATCH_ADDRS`) Notes the watched resources the bound pipeline writes
    /// (targets, depth, UAVs) or reads (table SRVs).
    fn mirror_watch_users(&self) {
        use crate::descriptor::View;
        use crate::resource::find_facts::object_brief;
        use victory_shader::{ResourceType, RootType};
        let watched = crate::mirror_watch::addresses();
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return;
        };
        let compute = p.compute;
        let memory = |t: usize| object_brief(t as This).map(|(m, ..)| m);
        let mut hits: Vec<(u64, char)> = Vec::new();
        let mut hit = |m: Option<u64>, role: char| {
            if let Some(m) = m
                && watched.contains(&m)
                && !hits.contains(&(m, role))
            {
                hits.push((m, role));
            }
        };
        if !compute {
            for &t in &self.targets {
                hit(memory(t), 'w');
            }
            if self.depth != 0 {
                hit(memory(self.depth), 'w');
            }
        }
        let roots = self.roots_ref(compute);
        for stage in &p.stages {
            for u in stage.translated().used.iter().filter(|u| {
                matches!(u.kind, ResourceType::Srv | ResourceType::Uav) && u.root == RootType::Table
            }) {
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                    continue;
                };
                let role = if u.kind == ResourceType::Uav { 'w' } else { 'r' };
                let m = match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(View::Shader(r, _) | View::Unordered(r, _, _)) => memory(r),
                    Some(View::Placed(_, _, view)) => {
                        Some(u64::from(view[10]) | u64::from(view[11]) << 32)
                    }
                    _ => None,
                };
                hit(m, role);
            }
        }
        crate::mirror_watch::note_users(
            crate::frame::current(),
            || {
                let s = p
                    .stages
                    .iter()
                    .find(|s| compute || s.shader.stage != "vertex")
                    .or(p.stages.first());
                s.map_or_else(String::new, |s| {
                    let name: String = s.shader.camera_name().chars().take(40).collect();
                    format!("{}({name})", s.shader.hash.get(..8).unwrap_or(&s.shader.hash))
                })
            },
            &hits,
        );
    }

    /// (`VICTORY_MIRROR_FIX`) Whether the bound pipeline is a mirror pass whose descriptor
    /// tables are made afresh for each draw from the title's records.
    pub(super) fn mirror_fix_fresh(&self) -> bool {
        self.mirror_watch_kind()
            .is_some_and(|(kind, _)| crate::mirror_watch::fresh_tables(kind))
    }

    /// After a draw, mesh dispatch, indirect call or dispatch (`how`) that ran (`ran`) or was
    /// dropped: noted if its pipeline is a mirror pass's.
    pub(super) fn mirror_watch(&self, ran: bool, how: &str) {
        if ran && !crate::mirror_watch::addresses().is_empty() {
            self.mirror_watch_users();
        }
        if crate::mirror_watch::ON.get() == 0 {
            return;
        }
        let Some((kind, compute)) = self.mirror_watch_kind() else {
            return;
        };
        let why = crate::drop_why::why_now();
        crate::mirror_watch::note(crate::frame::current(), kind, ran, why, || {
            let bound = if compute {
                Some(how.to_owned())
            } else {
                self.mirror_watch_bound(how)
            };
            if crate::mirror_watch::views_logged(kind) {
                bound.map(|b| format!("{b} views=[{}]", self.mirror_watch_views(compute)))
            } else {
                bound
            }
        });
    }
}
