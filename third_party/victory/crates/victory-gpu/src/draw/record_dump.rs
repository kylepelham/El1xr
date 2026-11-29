//! `VICTORY_RECORD_DUMP` (`crate::record_dump`): the material record a
//! bindless textured draw reads and the views its indices name, as the
//! host shows them.

use super::{HostList, State};
use crate::descriptor::View;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

impl State {
    /// (with `VICTORY_HEAP_FIND`) A bind whose root constants point at a
    /// record of the material table holding a found slot
    /// (`crate::record_dump::scan`): `record dump: reader`.
    pub(super) fn record_reader(&self, list: &HostList, p: &HostPipeline, compute: bool) {
        let frame = crate::frame::current();
        if !crate::record_dump::window(frame) {
            return;
        }
        for stage in &p.stages {
            let host = &stage.translated().host;
            let words = crate::exposure_watch::user_data_words(
                &host.user_data,
                host.user_data_dwords(),
                |s, r, d| self.user_value(compute, s, r, d),
            );
            let Some((i, w, start, hit, how)) = crate::record_dump::reader(&words) else {
                continue;
            };
            if !crate::record_dump::first_this_frame(frame, std::ptr::from_ref(p) as u64 ^ 1 << 63) {
                return;
            }
            let rec = hit / crate::record_dump::RECORD_SPAN * crate::record_dump::RECORD_SPAN;
            let rec_words =
                crate::heap_find::entry::read_words(start + rec, crate::record_dump::RECORD_SPAN).unwrap_or_default();
            let rt0 = self.targets.first().filter(|_| !compute).map_or_else(
                || "none".into(),
                |&t| crate::resource::find_facts::object_text(t as This),
            );
            let shaders: Vec<String> = p
                .stages
                .iter()
                .map(|s| {
                    let name = crate::draw_dump::name(std::sync::Arc::as_ptr(&s.shader) as usize, || {
                        s.shader.camera_name()
                    });
                    format!("{}={} ({name})", s.shader.stage, s.shader.hash)
                })
                .collect();
            tracing::warn!(
                frame,
                at_s = format_args!("{:.2}", crate::snap::seconds().unwrap_or(0.0)),
                list = format_args!("{:#x}", std::ptr::from_ref(list) as usize),
                kind = if compute { "dispatch" } else { "draw" },
                shaders = shaders.join(" "),
                stage = stage.shader.stage,
                rt0,
                word = format_args!("b0[{i}] = {w:#x} ({how}) -> hit {start:#x}+{hit:#x}"),
                b0 = format_args!("{words:x?}"),
                record = format_args!("+{rec:#x} {:08x?}", &rec_words[..rec_words.len().min(32)]),
                "record dump: reader"
            );
            return;
        }
    }

    pub(super) fn record_dump(&self, list: &HostList, p: &HostPipeline) {
        use crate::record_dump::{
            RECORD_BYTES, RECORD_DWORD, first_this_frame, indices, table_slot, watched,
        };
        let Some(stage) = p
            .stages
            .iter()
            .find(|s| s.shader.stage == "pixel" && watched(&s.shader.hash))
        else {
            return;
        };
        let host = &stage.translated().host;
        let b0 = crate::exposure_watch::user_data_words(
            &host.user_data,
            host.user_data_dwords(),
            |s, r, d| self.user_value(false, s, r, d),
        );
        let Some(heap) = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())
        else {
            return;
        };
        let record_off = b0.get(RECORD_DWORD).copied().unwrap_or(0);
        let table = table_slot(&b0);
        let table_handle = table.map(|t| heap.start + u64::from(t) * crate::heap_find::SLOT_BYTES);
        let memory = table_handle
            .and_then(crate::descriptor::view)
            .as_ref()
            .and_then(super::heap_find::buffer_memory);
        let frame = crate::frame::current();
        if crate::heap_find::on() && crate::record_dump::window(frame) && crate::record_dump::scan_due(frame) {
            let slots = crate::heap_find::slots_in(heap.start);
            let mut tables: Vec<(u64, u64)> = Vec::new();
            for d in crate::heap_find::entry::BASE_DWORDS {
                let Some(&base) = b0.get(d) else { continue };
                for s in crate::heap_find::entry::base_slots(base, u32::MAX) {
                    let handle = heap.start + u64::from(s) * crate::heap_find::SLOT_BYTES;
                    if heap.index(handle) != Some(s) {
                        break;
                    }
                    if let Some(m) = crate::descriptor::view(handle).as_ref().and_then(super::heap_find::buffer_memory)
                        && m.1 > 0
                        && !tables.contains(&m)
                    {
                        tables.push(m);
                    }
                }
            }
            if !slots.is_empty() {
                crate::record_dump::scan(frame, &tables, &slots);
            }
        }
        let key = memory.map_or(0, |(start, _)| start)
            ^ u64::from(record_off) << 40
            ^ u64::from(table.unwrap_or(0));
        if !first_this_frame(frame, key) {
            return;
        }
        let host_count = heap.host().map_or(0, |h| h.count());
        let slot_text = |s: u32| -> String {
            let handle = heap.start + u64::from(s) * crate::heap_find::SLOT_BYTES;
            if heap.index(handle) != Some(s) {
                return format!("slot {s} past the title heap");
            }
            let state = crate::descriptor::host_slot_state(
                heap.start,
                s,
                crate::descriptor::record_at(handle),
            );
            let past = if s >= host_count {
                " past_host_count"
            } else {
                ""
            };
            let what = match crate::descriptor::view(handle) {
                Some(View::Constant(a, size)) => format!("cbv {a:#x}+{size:#x}"),
                Some(v @ (View::Shader(..) | View::Placed(..))) => crate::heap_find::view_text(&v, &[]),
                Some(_) => "other view".into(),
                None => "no view".into(),
            };
            format!("slot {s} host={state}{past} {what}")
        };
        let mut record = String::from("none");
        let mut slots = Vec::new();
        if let Some((start, len)) = memory
            && u64::from(record_off) < len
        {
            let at = start + u64::from(record_off);
            let words = crate::heap_find::entry::read_words(
                at,
                RECORD_BYTES.min(len - u64::from(record_off)),
            )
            .unwrap_or_default();
            record = format!("{at:#x} {words:08x?}");
            for (o, raw, index) in indices(&words) {
                slots.push(format!("+{o} {raw:#x} -> {}", slot_text(index)));
            }
        }
        let rt0 = self.targets.first().map_or_else(
            || "none".into(),
            |&t| crate::resource::find_facts::object_text(t as This),
        );
        let shaders: Vec<String> = p
            .stages
            .iter()
            .map(|s| format!("{}={}", s.shader.stage, s.shader.hash))
            .collect();
        tracing::warn!(
            frame,
            at_s = format_args!("{:.2}", crate::snap::seconds().unwrap_or(0.0)),
            list = format_args!("{:#x}", std::ptr::from_ref(list) as usize),
            shaders = shaders.join(" "),
            rt0,
            b0 = format_args!("{b0:x?}"),
            table = table.map_or_else(|| "none".into(), slot_text),
            memory = format_args!("{memory:x?}"),
            record_off,
            record,
            indices = slots.join("; "),
            "record dump: draw"
        );
    }
}
