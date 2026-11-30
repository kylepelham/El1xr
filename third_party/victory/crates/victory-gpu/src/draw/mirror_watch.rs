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

    /// (`VICTORY_MIRROR_FIX`) Whether the bound pipeline is a mirror pass whose descriptor
    /// tables are made afresh for each draw from the title's records.
    pub(super) fn mirror_fix_fresh(&self) -> bool {
        self.mirror_watch_kind()
            .is_some_and(|(kind, _)| crate::mirror_watch::fresh_tables(kind))
    }

    /// After a draw, mesh dispatch, indirect call or dispatch (`how`) that ran (`ran`) or was
    /// dropped: noted if its pipeline is a mirror pass's.
    pub(super) fn mirror_watch(&self, ran: bool, how: &str) {
        let Some((kind, compute)) = self.mirror_watch_kind() else {
            return;
        };
        let why = crate::drop_why::why_now();
        crate::mirror_watch::note(crate::frame::current(), kind, ran, why, || {
            if compute {
                Some(how.to_owned())
            } else {
                self.mirror_watch_bound(how)
            }
        });
    }
}
