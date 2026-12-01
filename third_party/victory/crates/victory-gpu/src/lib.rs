//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

#[cfg(all(windows, feature = "diagnostics"))]
mod capture;
#[cfg_attr(not(windows), allow(dead_code))]
mod barrier_skip;
#[cfg_attr(not(windows), allow(dead_code))]
mod card_share;
mod no_card;
mod card_skip_compare;
mod card_sync_upload;
#[cfg_attr(not(windows), allow(dead_code))]
mod close_drop;
mod cold_skip;
pub mod console;
#[cfg(windows)]
mod copykeep;
#[cfg(windows)]
mod commitline;
#[cfg(windows)]
mod commit_rest;
#[cfg(windows)]
mod idle_rings;
#[cfg(windows)]
mod vram_cap;
mod wait_mask;
#[cfg(windows)]
mod heap_pass_cap;
mod host_reads;
#[cfg(windows)]
mod targets_settle;
#[cfg(windows)]
mod heap_trim;
#[cfg(windows)]
mod resalloc;
#[cfg(windows)]
mod inplace_free;
#[cfg(windows)]
mod poolslack;
#[cfg(windows)]
mod staging_hold;
#[cfg(windows)]
mod idle_evict;
#[cfg(all(windows, feature = "diagnostics"))]
mod copystat;
pub(crate) mod gpu_audit;
pub(crate) mod query_real;
#[cfg(windows)]
mod gpucost;
mod gpucost_pass;
mod gpucost_slow;
#[cfg(feature = "mimalloc")]
pub mod heap;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod alloc_backoff;
#[cfg(windows)]
mod refusal_relief;
#[cfg(windows)]
mod upload_survive;
#[cfg(windows)]
mod windowup_floor;
#[cfg(windows)]
mod stack_commit;
#[cfg(windows)]
mod buffer_ahead;
#[cfg(windows)]
mod ambient;
#[cfg(windows)]
mod ambient_cover;
mod ambient_day;
#[cfg(windows)]
mod ambient_miss;
#[cfg(windows)]
mod ambient_places;
#[cfg(windows)]
mod ambient_reflect;
#[cfg(windows)]
mod ambient_sky;
#[cfg(windows)]
mod reflect_fallback;
#[cfg(windows)]
mod pick_own;
#[cfg(windows)]
mod mip_copy;
#[cfg(windows)]
mod heap_order;
mod twin_close;
mod query_guard;
#[cfg_attr(not(windows), allow(dead_code))]
mod bake_ahead;
mod boot_prof;
#[cfg(windows)]
mod bake_check;
#[cfg(windows)]
mod bake_fresh;
#[cfg(windows)]
mod bake_name;
#[cfg(windows)]
mod bake_inputs;
#[cfg(windows)]
mod bake_publish;
#[cfg(windows)]
mod bake_replay;
#[cfg(windows)]
mod bake_reuse;
#[cfg(windows)]
mod bake_spread;
#[cfg(windows)]
mod bake_world_own;
#[cfg(windows)]
mod boot_cpu;
#[cfg(windows)]
mod bg_proc;
#[cfg(windows)]
mod bind_hash;
#[cfg(windows)]
mod root_memo;
mod brlock;
#[cfg(windows)]
mod table_cbv_fast;
mod table_prof;
mod indirect_prof;
mod ready_split;
#[cfg(windows)]
mod table_miss;
#[cfg(windows)]
mod heap_mirror_why;
#[cfg(windows)]
mod heap_mirror;
#[cfg(windows)]
mod heap_mirror_pool;
#[cfg(windows)]
mod bake_watch;
#[cfg(windows)]
mod bake_whole;
#[cfg(windows)]
mod bake_why;
#[cfg(windows)]
mod bake_zero;
#[cfg(windows)]
mod draw;
#[cfg(windows)]
mod dred;
#[cfg(windows)]
mod alloc_count;
#[cfg(windows)]
mod consumer_gate;
#[cfg(windows)]
mod hang_watch;
#[cfg(windows)]
pub mod freeze_guard;
#[cfg(windows)]
mod raw_watch;
#[cfg_attr(not(windows), allow(dead_code))]
mod drop_split;
#[cfg_attr(not(windows), allow(dead_code))]
mod drop_why;
#[cfg_attr(not(windows), allow(dead_code))]
mod pieces_diag;
#[cfg_attr(not(windows), allow(dead_code))]
mod pieces_log;
#[cfg(windows)]
mod read_there;
#[cfg(windows)]
mod pieces_dump;
pub mod dxgi;
#[cfg(windows)]
pub mod external;
pub mod fence;
mod fence_block;
mod dispatch_guard;
mod host_finished;
mod host_list_gone;
#[cfg(windows)]
mod flight_settle;
pub mod frame;
mod frame_times;
pub mod frametime;
pub mod hitch;
mod hitch_bind;
pub mod host_facts;
#[cfg(windows)]
pub mod card_awake;
#[cfg(windows)]
mod card_constants;
#[cfg(windows)]
mod joined_apart;
#[cfg(windows)]
mod port_order;
#[cfg(windows)]
mod heap_rounds;
#[cfg(windows)]
mod heap_warm;
#[cfg(windows)]
mod round_share;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod land_aside;
#[cfg(windows)]
mod list_reap;
#[cfg(windows)]
mod output_views;
pub mod menu;
#[cfg(windows)]
mod menu_shot;
pub mod modmenu;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod overlay_split;
#[cfg(windows)]
mod pace_waits;
mod pacing;
mod present_probe;
mod present_waitable;
#[cfg(windows)]
mod pixels;
#[cfg(windows)]
mod fetch_check;
#[cfg(windows)]
mod relay_runs;
#[cfg(windows)]
pub mod report;
#[cfg(windows)]
mod screenshot;
#[cfg(windows)]
mod snap;
#[cfg(windows)]
pub mod serve;
#[cfg(windows)]
mod scratch_spare;
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod launch;
mod load_rate;
#[cfg(windows)]
mod indirect_fit;
#[cfg(windows)]
mod cores;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod popwatch;
#[cfg(windows)]
mod present_audit;
#[cfg(windows)]
mod hold_frame;
mod flicker_catch;
#[cfg(windows)]
mod present_own;
mod presents_ahead;
#[cfg(windows)]
mod present_pace;
#[cfg(windows)]
mod send_own;
mod raw_except;
#[cfg(windows)]
mod hdr_scrub;
#[cfg(windows)]
mod port;
#[cfg(windows)]
mod port_cbv;
pub mod list;
#[cfg(windows)]
pub mod native_rt;
#[cfg(windows)]
mod rt_bind;
#[cfg(windows)]
mod rt_diag;
#[cfg(windows)]
mod rt_hit_only;
#[cfg(windows)]
mod rt_frost;
pub mod object;
pub mod pipeline;
#[cfg(windows)]
mod primitive;
mod heap_pass;
/// (feedcard, #88) `VICTORY_HEAP_PASS_SPLIT`: the heap-buffers pass's slots looked at on helper threads.
mod heap_pass_split;
/// (heappass, #481; mandy `d367675c`) `VICTORY_HEAP_SPAN_COUNTS`: heap buffer spans worked out again less often.
mod heap_span_counts;
/// (heappass, #481) `VICTORY_HEAP_PASS_CAP_US`: the heap-buffers pass capped by time.
mod heap_pass_time;
/// (heappass, #481) `VICTORY_HEAP_PASS_ASIDE`: the heap-buffers pass at present, on a thread of ours.
mod heap_pass_aside;
/// (heappass, #481) `VICTORY_HEAP_SAME_BESIDE`: the slot-same check on the heap pass's threads.
mod heap_pass_same_beside;
pub mod query;
pub mod queue;
/// (mandy 6e80eb8648) `VICTORY_ALIAS_LATER=1`: page-mapping copies mapped behind the title's call.
pub mod alias_later;
/// (trustno1 #3850) `VICTORY_MAP_ONCE=1`: a page-mapping copy's ranges mapped under locks taken once.
pub mod map_once;
/// (speed audit round 5 #21) `VICTORY_MAP_MERGE=1`: a page-mapping copy's pool ranges that follow on mapped as one.
mod map_merge;
pub mod resource;
pub mod root;
/// (trustno1 #3689) `VICTORY_SHARPEN=0..1`: NIS sharpening after DLSS.
#[cfg(windows)]
mod sharpen;
#[cfg(windows)]
mod stretch;
/// (upscale60) `VICTORY_UPSCALE_MIP_BIAS`: a texture LOD bias for the render scale.
#[cfg(windows)]
mod upscale_bias;
/// (upscale60) `VICTORY_DLSS_EARLY=1`: NGX started on its own thread, not at the first upscale.
#[cfg(windows)]
mod dlss_early;
/// (upscale60) `VICTORY_DLSS_SAFE_RELEASE=1`: replaced DLSS features retired, a refused one stretches its key only.
#[cfg(windows)]
mod dlss_release;
#[cfg(windows)]
mod table_defer;
#[cfg(windows)]
mod table_null;
#[cfg(windows)]
mod readable_once;
#[cfg(windows)]
mod reap_idle;
#[cfg(windows)]
mod dlss;
#[cfg(windows)]
pub mod framegen;
#[cfg(windows)]
mod dlssg;
mod dlssg_aside;
mod fg_capture;
mod fg_hudless_order;
mod fg_mv_dump;
mod dlssg_status;
#[cfg(windows)]
mod streamline;
#[cfg(windows)]
mod ngx;
pub mod upscale;
pub mod upscale_live;
pub mod camera;
pub mod camera_diag;
pub mod camera_raw;
pub mod camera_tag;
mod draw_dump;
#[cfg(windows)]
mod heap_find;
#[cfg(windows)]
pub mod camera_copy;
#[cfg(windows)]
pub mod camera_mv;
#[cfg(windows)]
mod sampler;
#[cfg(windows)]
pub mod shader_cache;
pub mod rt_budget;
pub mod rt_cache;
#[cfg(windows)]
mod shader_pack;
#[cfg(windows)]
mod shader_prefetch;
#[cfg(windows)]
mod wave_more;
mod zero_out;
mod zero_fill;
mod shadow_idle;
mod shadow_under;
#[cfg(windows)]
mod face_watch;
mod exposure_reset_skip;
#[cfg(windows)]
mod exposure_watch;
#[cfg(windows)]
mod record_dump;
#[cfg(windows)]
mod target_reuse;
#[cfg(windows)]
mod skin_watch;
#[cfg_attr(not(windows), allow(dead_code))]
mod mirror_watch;
#[cfg(windows)]
mod pixel_watch;
mod tile_args_watch;
#[cfg(windows)]
mod material_demand;
#[cfg(windows)]
mod char_keep;
#[cfg(windows)]
mod full_card_char;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
pub mod bvh_premap;
#[cfg(windows)]
mod bvh_issue66;
#[cfg(windows)]
mod bvh_declare;
#[cfg(windows)]
mod bvh_refresh_once;
#[cfg(windows)]
mod skin_fill;
#[cfg(windows)]
mod ramline;
#[cfg(windows)]
mod present_beside;
#[cfg(windows)]
mod working_set_floor;
#[cfg(windows)]
mod shadow;
#[cfg(windows)]
mod copy_profile;
#[cfg(windows)]
mod copy_again;
#[cfg(windows)]
mod card_compare_top;
#[cfg(windows)]
mod send_own_copied;
#[cfg(windows)]
mod wide_help;
#[cfg(windows)]
mod refresh_skip;
#[cfg(windows)]
mod staged_prep;
#[cfg(all(windows, feature = "diagnostics"))]
mod trace_va;
#[cfg(windows)]
mod refresh_prof;
#[cfg(windows)]
mod stale_batch;
#[cfg(windows)]
mod host_sweep_async;
#[cfg(windows)]
mod sweep_every;
#[cfg(windows)]
mod card_prof;
#[cfg(windows)]
mod prep_cut;
#[cfg(windows)]
mod result_ring;
#[cfg(windows)]
mod read_back_pool;
#[cfg(windows)]
mod wide_copy;
#[cfg(windows)]
mod compare_apart;
#[cfg(windows)]
mod fresh_open;
#[cfg(windows)]
mod scratch_landing;
#[cfg(windows)]
mod submit_chunk;
mod submit_gap;
mod send_coalesce;
#[cfg(windows)]
mod timeline;
/// (critpath #88) The title's thread placement calls; `VICTORY_OWN_CPUS`, `VICTORY_TITLE_BOOST`.
pub mod title_threads;
/// (critpath #88) `VICTORY_TITLE_WAITS=1`: the title's threads' time in our faults, and their die.
mod title_waits;
/// (racefix #57) `VICTORY_TITLE_PATH=1`: the title's critical path per frame, thread by thread.
#[cfg(windows)]
mod title_path;
#[cfg(windows)]
mod merge_runs;
#[cfg(all(test, windows))]
mod hot_switches_tests;
#[cfg(windows)]
mod hot_shaders;
#[cfg(windows)]
mod hot_code;
#[cfg(windows)]
mod hot_cpu;
#[cfg(windows)]
mod hot_dll;
#[cfg(windows)]
mod live_console;
#[cfg(windows)]
mod hot_menu;
#[cfg(windows)]
mod windowup;
#[cfg(windows)]
mod tiles;
pub mod signature;
#[cfg(windows)]
mod tex_check;
#[cfg(all(windows, test))]
pub(crate) mod test_d3d12_debug;
mod tex_early;
#[cfg(windows)]
mod texback;
#[cfg(windows)]
mod texpool;
#[cfg(windows)]
mod texstore;
#[cfg(windows)]
mod texture;
#[cfg(windows)]
pub mod titlemem;
pub mod gpu_ro;
#[cfg(windows)]
mod scratch_card;
#[cfg(windows)]
mod ccd_place;
/// `VICTORY_CCD_SPLIT`: our threads placed by die, live.
#[cfg(windows)]
mod ccd_split;
/// (cpuhot, #469) `VICTORY_SPLIT_CCD`: the process's threads placed on the two CCDs by name.
mod split_ccd;
#[cfg(windows)]
mod other_die;
#[cfg(windows)]
mod boot_offload;
#[cfg(windows)]
pub mod topology;
#[cfg(windows)]
pub mod priority;
#[cfg(windows)]
#[cfg(windows)]
mod defrag;
#[cfg(windows)]
mod loop_cap;
mod watch;
#[cfg_attr(not(windows), allow(dead_code))]
mod wc_skip;
/// (cpuhot, #469) `VICTORY_SKIP_WC_FLOOR=<bytes>`: the write-combined copy-back floor, live.
mod wc_floor;
/// (cpuhot, #469) `VICTORY_LOCK_WAITS=1`: waits on the list threads' hot locks, counted.
mod lock_waits;
/// (cpuhot, #469) Per-thread sums for counters added to on every bind.
mod local_counts;
/// (cpuhot, #469) Why tables made afresh were not remembered ready; root UAV and SLOT_STRIDES binds.
mod table_unready;
/// (cpuhot, #469) `VICTORY_TABLE_NAMED_READY=1`: tables ready for the slots their shaders name.
mod table_named;
/// (cpuhot, #469) `VICTORY_UAV_TABLE_READY=1`: tables with written buffer slots remembered ready.
#[cfg(windows)]
mod table_uav_ready;
/// (cpuhot, #469) `VICTORY_TABLE_CROSS_LIST=1`: tables made in one list taken by others.
#[cfg(windows)]
mod table_cross;
/// (cpuhot, #469) `VICTORY_TABLE_SHARED_CONSTANTS=1`: table constants in copies every list shares.
#[cfg(windows)]
mod shared_constants;
/// (cpuhot, #469) `VICTORY_THREAD_TOP=1`: every thread by CPU a frame.
#[cfg(windows)]
mod thread_top;
/// (cpuhot, #469) `VICTORY_TABLE_FILL_BESIDE=1`: table views made on a pool beside the recording threads.
#[cfg(windows)]
mod table_fill;
/// (cpuhot, #469) `VICTORY_BUFFER_VIEW_MEMO=1`: table buffer views found again without their look-up.
#[cfg(windows)]
mod buffer_view_memo;
/// (cpuhot, #469) `VICTORY_PLACED_SHARDS=1`: placed textures found again under shared locks (mandy `3472e6e6`).
#[cfg(windows)]
mod placed_shards;
/// (cpuhot, #469) The placed-texture filler-twin count, kept in diagnostics builds only (audit #24).
#[cfg(windows)]
mod placed_twins;
#[cfg_attr(not(windows), allow(dead_code))]
mod default_back;
#[cfg(windows)]
mod machine_load;
mod stall_test;
#[cfg(windows)]
mod ws_trim;
#[cfg(windows)]
mod cache_files;
#[cfg(windows)]
mod driver_quiet;
#[cfg(windows)]
mod residency_priority;
#[cfg(windows)]
mod held_wake;

#[cfg(windows)]
pub fn place_process() {
    ccd_place::place_process();
    boot_offload::start();
}

#[cfg(windows)]
pub fn ccd_place_active() -> bool {
    ccd_place::is_placed()
}

#[cfg(windows)]
pub fn keep_off_the_frames_cores(what: &str) {
    ccd_place::keep_off_the_frames_cores(what);
}

#[cfg(windows)]
pub fn off_the_frames_cores() -> usize {
    ccd_place::off_the_frames_cores()
}

#[cfg(windows)]
pub use defrag::log_defrag_counters;
#[cfg(windows)]
pub use host::on_failure;
#[cfg(windows)]
pub use screenshot::request_photo;
#[cfg(windows)]
pub use inplace::{before_virtual_free, free_hook_on, free_with_eviction, note_err87, title_memory_freeing, title_memory_section, title_memory_view};
#[cfg(windows)]
pub use wc_skip::title_memory_reserved;
#[cfg(windows)]
pub use shadow::LazyAccessHold;
#[cfg(windows)]
pub use watch::remap_split::line as remap_split_line;
pub use watch::{
    Remapping, notify_view_writes, title_memory_reading, title_memory_reading_longest_wait_us, title_memory_reading_range, title_memory_readers_waiting, title_memory_remapped,
    title_pages_committed,
    title_memory_remapping, title_memory_remapping_range, title_memory_remapping_ranges, title_memory_remapping_try, title_memory_written, writing as kernel_will_write,
    writing_hold as kernel_will_write_hold, written_through_view,
};
