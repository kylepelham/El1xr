//! `VICTORY_EXPOSURE_WATCH` (`crate::exposure_watch`): an exposure or
//! luminance pass's target and the views its heap offsets name, as the
//! host shows them.

use super::{HostList, State};
use crate::descriptor::View;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

impl State {
    pub(super) fn exposure_watch(&self, list: &HostList, p: &HostPipeline, compute: bool) {
        use crate::exposure_watch::{
            OFFSETS, base_dwords, first_this_frame, registers, slot, texel, user_data_words,
            vectors, watched,
        };
        let named: Vec<String> = p
            .stages
            .iter()
            .map(|s| {
                let name =
                    crate::draw_dump::name(std::sync::Arc::as_ptr(&s.shader) as usize, || {
                        s.shader.camera_name()
                    });
                format!("{}={} ({name})", s.shader.stage, s.shader.hash)
            })
            .collect();
        let Some(stage) = p
            .stages
            .iter()
            .zip(&named)
            .find(|(_, n)| watched(n))
            .map(|(s, _)| s)
        else {
            return;
        };
        let frame = crate::frame::current();
        if !first_this_frame(frame, std::ptr::from_ref(p) as u64) {
            return;
        }
        let rt0 = if compute {
            None
        } else {
            self.targets.first().copied()
        };
        let mut rt_text = String::from("none");
        if let Some(t) = rt0 {
            let t = t as This;
            rt_text = crate::resource::find_facts::object_text(t);
            // A 1x1 target goes back to title memory when the copy-back
            // takes its kind (`VICTORY_TEXTURE_BACK=1x1f2`).
            list.texture_written(t);
            if let Some((start, _)) = crate::resource::find_facts::object_span(t)
                && let Some(v) = crate::heap_find::entry::read_words(start, 16)
                    .as_deref()
                    .and_then(texel)
            {
                rt_text.push_str(&format!(" rt0_texel={v:?}"));
            }
        }
        // `b0` in translated shaders is `USER_DATA_SPACE` (space 0) root constants
        // (`host.user_data`), not a title `ResourceType::Cbv` at register 0.
        let host = &stage.translated().host;
        let words = user_data_words(&host.user_data, host.user_data_dwords(), |s, r, d| {
            self.user_value(compute, s, r, d)
        });
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers());
        let mut slots = Vec::new();
        if let Some(heap) = heap {
            let host_count = heap.host().map_or(0, |h| h.count());
            for (d, base) in base_dwords(&host.user_data, &words) {
                for k in OFFSETS {
                    let s = slot(base, k);
                    let handle = heap.start + u64::from(s) * crate::heap_find::SLOT_BYTES;
                    if heap.index(handle) != Some(s) {
                        slots.push(format!("b0[{d}]+{k} slot {s} past the title heap"));
                        continue;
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
                        Some(View::Constant(a, size)) => {
                            let w = crate::heap_find::entry::read_words(
                                a,
                                u64::from(size).min(67 * 16),
                            )
                            .unwrap_or_default();
                            let (xs, zero) = registers(&w);
                            let all = vectors(&w);
                            format!(
                                "cbv {a:#x}+{size:#x} r54-56,r63-66.x={xs:x?} all_zero={zero} regs=[{all}]"
                            )
                        }
                        Some(View::Shader(r, _)) => {
                            let r = r as This;
                            let mut text = format!(
                                "srv {}",
                                crate::resource::find_facts::object_text(r)
                            );
                            // (#337) A small texture's first texel as title memory
                            // holds it (the luminance at +32, the previous exposure
                            // at +64; GPU writes reach it with the copy-back).
                            if let Some((start, size)) = crate::resource::find_facts::object_span(r)
                                && size <= 64 * 1024
                                && let Some(v) = crate::heap_find::entry::read_words(start, 16)
                                    .as_deref()
                                    .and_then(texel)
                            {
                                text.push_str(&format!(" texel={v:?}"));
                            }
                            text
                        }
                        Some(_) => "other view".into(),
                        None => "no view".into(),
                    };
                    slots.push(format!("b0[{d}]+{k} slot {s} host={state}{past} {what}"));
                }
            }
        }
                tracing::warn!(
            frame,
            list = format_args!("{:#x}", std::ptr::from_ref(list) as usize),
            shaders = named.join(" "),
            rt0 = rt_text,
            b0 = format_args!("{words:x?}"),
            slots = slots.join("; "),
            "exposure watch: pass"
        );
    }
}
