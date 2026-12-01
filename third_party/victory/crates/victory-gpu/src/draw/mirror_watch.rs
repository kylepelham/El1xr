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

    /// What the composite's small inputs hold in title memory as the CPU sees it (GPU-written
    /// values are not there): its table constant buffers (up to 1 KiB) and buffers (up to
    /// 2 KiB: its per-view constants and portal record), as floats; its root views (64 bytes)
    /// and its root constants.
    fn mirror_watch_cpu_bytes(&self, compute: bool) -> String {
        use crate::descriptor::View;
        use crate::resource::find_facts::object_brief;
        use victory_shader::{ResourceType, RootType};
        let floats = |at: u64, len: usize| {
            crate::modmenu::vehicle::live_read(at as usize, len).map_or_else(
                || "unreadable".to_owned(),
                |b| {
                    b.chunks_exact(4)
                        .map(|w| {
                            let v = f32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                            let u = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                            if v.is_finite() && (v == 0.0 || v.abs() > 1e-6) {
                                format!("{v}")
                            } else {
                                format!("{u:#x}")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                },
            )
        };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return String::new();
        };
        let roots = self.roots_ref(compute);
        let mut out = Vec::new();
        for stage in &p.stages {
            // The vertex stage's root constants only (the mirror lighting's full-screen
            // triangle takes its depth, the material it lights, from one).
            let vertex = !compute && stage.shader.stage == "vertex";
            for u in &stage.translated().used {
                let root = roots.get(usize::from(u.slot));
                match (u.root, root) {
                    (RootType::Constants, Some(Root::Constants(c))) if vertex => {
                        out.push(format!("vconst{}: {c:x?}", u.slot));
                    }
                    _ if vertex => {}
                    (RootType::Table, Some(&Root::Table(table)))
                        if matches!(u.kind, ResourceType::Srv | ResourceType::Cbv) =>
                    {
                        match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                            Some(View::Constant(a, n)) => out.push(format!(
                                "cb{}@{a:#x}: {}",
                                u.lower_bound,
                                floats(a, (n as usize).min(1024))
                            )),
                            Some(View::Placed(false, res, view)) => {
                                let (w, h, _, _) = crate::resource::find_facts::words_brief(&res);
                                let m = u64::from(view[10]) | u64::from(view[11]) << 32;
                                if h <= 1 && w <= 2048 && m != 0 {
                                    out.push(format!("t{}@{m:#x}: {}", u.lower_bound, floats(m, w as usize)));
                                }
                            }
                            Some(View::Shader(r, _)) => {
                                if let Some((m, w, h, _, _)) = object_brief(r as This)
                                    && h <= 1
                                    && w <= 2048
                                {
                                    out.push(format!("t{}@{m:#x}: {}", u.lower_bound, floats(m, w as usize)));
                                }
                            }
                            _ => {}
                        }
                    }
                    (RootType::Descriptor, Some(&Root::View(a))) => {
                        out.push(format!("root{}@{a:#x}: {}", u.slot, floats(a, 64)));
                    }
                    (RootType::Constants, Some(Root::Constants(c))) => {
                        out.push(format!("const{}: {c:x?}", u.slot));
                    }
                    _ => {}
                }
            }
        }
        out.join("; ")
    }

    /// The composite's buffer views of title memory (its per-view constants and view record) as
    /// the GPU reads them: their host copies' bytes copied into a read-back buffer at this place
    /// in the list, logged once the list has run beside what the CPU held at record time.
    fn mirror_watch_gpu_bytes(&self, list: &HostList, compute: bool, light: bool) {
        use crate::descriptor::View;
        use victory_shader::{ResourceType, RootType};
        const SLOT: u64 = 2048;
        const SLOTS: usize = 4;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return;
        };
        let Some(host) = crate::host::host() else {
            return;
        };
        let roots = self.roots_ref(compute);
        let mut reads: Vec<(u32, u64, u64)> = Vec::new();
        for stage in p.stages.iter().filter(|s| compute || s.shader.stage != "vertex") {
            for u in &stage.translated().used {
                if u.kind != ResourceType::Srv || u.root != RootType::Table || reads.len() == SLOTS {
                    continue;
                }
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                    continue;
                };
                match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(View::Placed(false, res, view)) => {
                        let (w, h, _, _) = crate::resource::find_facts::words_brief(&res);
                        let m = u64::from(view[10]) | u64::from(view[11]) << 32;
                        if h <= 1 && (64..=SLOT).contains(&w) && m != 0 {
                            reads.push((u.lower_bound, m, w));
                        }
                    }
                    // The mirror lighting's small buffers (its exposure, 16 bytes).
                    Some(View::Shader(r, _)) if light => {
                        if let Some((m, w, h, _, _)) = crate::resource::find_facts::object_brief(r as This)
                            && h <= 1
                            && (16..=64).contains(&w)
                            && m != 0
                        {
                            reads.push((u.lower_bound, m, w));
                        }
                    }
                    _ => {}
                }
            }
        }
        if reads.is_empty() {
            return;
        }
        let Some(back) = host.read_back_buffer(SLOT * SLOTS as u64) else {
            return;
        };
        let mut landed: Vec<(u32, u64, u64, u64, Vec<u8>)> = Vec::new();
        for (i, &(reg, m, len)) in reads.iter().enumerate() {
            let Some(copy) = crate::shadow::find_existing(m, len) else {
                tracing::info!(register = reg, address = format_args!("{m:#x}"), "mirror watch gpu bytes: no host copy");
                continue;
            };
            // SAFETY: an open list; the host copy and our read-back buffer are live buffers the
            // list keeps (the read-back buffer by the closure below).
            unsafe {
                list.list
                    .CopyBufferRegion(&back, i as u64 * SLOT, &copy.buffer, copy.offset(m), len);
            }
            let cpu = crate::modmenu::vehicle::live_read(m as usize, len as usize).unwrap_or_default();
            landed.push((reg, m, len, i as u64 * SLOT, cpu));
        }
        let frame = crate::frame::current();
        list.defer_after(move || {
            let mut data = std::ptr::null_mut();
            // SAFETY: our read-back buffer, after the list that wrote it has run.
            let bytes = unsafe {
                if back.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
                    return;
                }
                let b = std::slice::from_raw_parts(data.cast::<u8>(), (SLOT * SLOTS as u64) as usize)
                    .to_vec();
                back.Unmap(0, None);
                b
            };
            for (reg, m, len, at, cpu) in &landed {
                let gpu = &bytes[*at as usize..(*at + *len) as usize];
                tracing::info!(
                    frame,
                    register = reg,
                    address = format_args!("{m:#x}"),
                    same = cpu.as_slice() == gpu,
                    differ = %crate::mirror_watch::differing_words(cpu, gpu),
                    gpu = %crate::mirror_watch::floats_of(gpu),
                    "mirror watch gpu bytes"
                );
            }
        });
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
        let depth_memory = (self.depth != 0).then(|| memory(self.depth)).flatten();
        let stencil = (!compute && depth_memory.is_some_and(|m| watched.contains(&m)))
            .then(|| crate::mirror_watch::stencil_writes(&p.state, self.stencil))
            .flatten();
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
                let program = s.map_or_else(String::new, |s| {
                    let name: String = s.shader.camera_name().chars().take(40).collect();
                    format!("{}({name})", s.shader.hash.get(..8).unwrap_or(&s.shader.hash))
                });
                match stencil {
                    Some(st) => format!("{program}[{st}]"),
                    None => program,
                }
            },
            &hits,
        );
    }

    /// After a draw, mesh dispatch, indirect call or dispatch (`how`) that ran (`ran`) or was
    /// dropped: noted if its pipeline is a mirror pass's.
    pub(super) fn mirror_watch(&self, list: &HostList, ran: bool, how: &str) {
        if ran && !crate::mirror_watch::addresses().is_empty() {
            self.mirror_watch_users();
        }
        if crate::mirror_watch::ON.get() == 0 {
            return;
        }
        let Some((kind, compute)) = self.mirror_watch_kind() else {
            return;
        };
        if ran
            && (kind == "composite" || kind == "light")
            && crate::mirror_watch::gpu_bytes_due(crate::frame::current())
        {
            self.mirror_watch_gpu_bytes(list, compute, kind == "light");
        }
        let why = crate::drop_why::why_now();
        crate::mirror_watch::note(crate::frame::current(), kind, ran, why, || {
            let bound = if compute {
                Some(how.to_owned())
            } else {
                self.mirror_watch_bound(how)
            };
            if kind == "composite" || kind == "light" {
                bound.map(|b| {
                    format!(
                        "{b} views=[{}] cpu=[{}]",
                        self.mirror_watch_views(compute),
                        self.mirror_watch_cpu_bytes(compute)
                    )
                })
            } else if crate::mirror_watch::views_logged(kind) {
                bound.map(|b| format!("{b} views=[{}]", self.mirror_watch_views(compute)))
            } else {
                bound
            }
        });
    }
}
