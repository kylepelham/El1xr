//! (`VICTORY_DISPATCH_VIEWS=<names or hashes>`, #465, diag, off unless set) Each dispatch of a
//! compute program whose pipeline name holds one of the comma-separated entries (a program name
//! such as `CS_DeformControlPointsCopyRegion`, or a 16-hex hash) logs what it reads and writes:
//! each range its program uses (kind, root type, slot) and the view or root address bound there
//! now. The first [`FIRST`] dispatches of each program are logged, then every [`EVERY`]th.
//! Nothing else changes. Written to name the resources vehicle deformation goes through (the
//! friend's "double car", #465): a buffer or a texture, title memory or ours.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const FIRST: u64 = 16;
const EVERY: u64 = 1024;

fn entries() -> &'static [String] {
    static E: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    E.get_or_init(|| {
        std::env::var("VICTORY_DISPATCH_VIEWS").map_or_else(|_| Vec::new(), |v| parse(&v))
    })
}

fn parse(v: &str) -> Vec<String> {
    v.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether the pipeline named `name` is watched by `entries`.
fn watched(entries: &[String], name: &str) -> bool {
    entries.iter().any(|e| name.contains(e.as_str()))
}

/// Whether the `n`th dispatch (from 1) of a program is logged.
fn logged(n: u64) -> bool {
    n <= FIRST || n.is_multiple_of(EVERY)
}

static DISPATCHES: AtomicU64 = AtomicU64::new(0);

impl State {
    /// Before a dispatch of `p`: its views, when `VICTORY_DISPATCH_VIEWS` names it.
    pub(super) fn dispatch_views(&self, p: &HostPipeline) {
        let entries = entries();
        if entries.is_empty() || !watched(entries, &p.name) {
            return;
        }
        let n = DISPATCHES.fetch_add(1, Relaxed) + 1;
        if !logged(n) {
            return;
        }
        let Some(stage) = p.stages.first() else {
            return;
        };
        let roots = self.roots_ref(true);
        for u in &stage.translated().used {
            let bound = match roots.get(usize::from(u.slot)) {
                Some(&Root::Table(table)) => {
                    let gpu = table + u64::from(u.table_offset_dwords) * 4;
                    let view = crate::descriptor::view(gpu);
                    format!("table {gpu:#x} {view:?}")
                }
                Some(&Root::View(address)) => format!("root view {address:#x}"),
                Some(Root::Constants(c)) => format!("constants {} dwords", c.len()),
                Some(Root::None) | None => "nothing".to_owned(),
            };
            tracing::info!(
                pipeline = %p.name,
                dispatch = n,
                frame = crate::camera::frame(),
                kind = ?u.kind,
                root = ?u.root,
                slot = u.slot,
                offset = u.table_offset_dwords,
                "dispatch views: {bound}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipeline_is_watched_by_name_or_hash() {
        let e = parse(" CS_DeformControlPointsCopyRegion , ,aa009d380ab56212");
        assert_eq!(e.len(), 2);
        assert!(watched(&e, "compute aa009d380ab56212"));
        assert!(watched(
            &e,
            "compute 1111111111111111 CS_DeformControlPointsCopyRegion_4f8b0160_Wrapped"
        ));
        assert!(!watched(
            &e,
            "compute 2222222222222222 CS_HorizonVehicleLightCulling"
        ));
        assert!(!watched(&[], "anything"));
    }

    #[test]
    fn the_first_dispatches_then_every_1024th_are_logged() {
        assert!(logged(1) && logged(FIRST));
        assert!(!logged(FIRST + 1));
        assert!(logged(EVERY) && logged(3 * EVERY));
    }
}
