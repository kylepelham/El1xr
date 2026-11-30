//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content and by the translator
//! that translated it (its source fingerprint and settings, see `build`), so
//! a changed translator never serves an old translation. Entries go through
//! `victory-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use victory_pipeline::{Cache, Converter};
use victory_shader::emit::{HostShader, PixelMask, StaticSampler, UserData};
use victory_shader::resource::RootIndexedView;
use victory_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
            if let Some(cache) = CACHE.get() {
                crate::shader_prefetch::opened(cache);
            }
            // (hotswap) `VICTORY_HOT_SHADERS`: its switches made live before anything sets them.
            #[cfg(windows)]
            crate::hot_shaders::start();
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// The cache [`use_shader_cache`] opened (`crate::shader_pack`).
pub(crate) fn cache() -> Option<&'static Cache> {
    CACHE.get()
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// What identifies the translation, besides the container: the shader
/// crate's fingerprint (its source, every switch it reads, the host facts the
/// device gave it, the loop limit, barrier waits and clean-up passes) and
/// this file's encoding of the result. Not the whole executable any more: a
/// rebuild that leaves the translator alone keeps its translations (each new
/// build used to translate the title's thousands of shaders again, which kept
/// the first minutes of every test run short of pipelines).
/// `VICTORY_SHADER_CACHE_KEY=exe` restores the old key (the executable's hash).
/// Worked out per lookup, so a translation made before the device said its
/// wave size is never filed under the later key.
fn build(wave_wide: bool, wave_pairs: bool, wave_pairs_vt: bool, strict: bool) -> [u8; 32] {
    static WARNED: std::sync::Once = std::sync::Once::new();
    let limit = victory_shader::emit::loop_limit();
    if limit != victory_shader::emit::DEFAULT_LOOP_LIMIT {
        WARNED.call_once(|| {
            tracing::warn!(
                limit,
                "VICTORY_SHADER_LOOP_LIMIT: translated loops stop sooner"
            )
        });
    }
    static EXE: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    let exe = EXE.get_or_init(|| {
        if std::env::var_os("VICTORY_SHADER_CACHE_KEY").is_some_and(|v| v == "exe") {
            match std::env::current_exe().and_then(std::fs::read) {
                Ok(bytes) => Some(*blake3::hash(&bytes).as_bytes()),
                Err(e) => {
                    tracing::warn!(error = %e, "cannot read our executable; keying on the translator");
                    None
                }
            }
        } else {
            None
        }
    });
    // (Neptune) The view heap's null slot is part of the translation (it differs by host
    // GPU): found before it goes into the key, so that no translation is made without it.
    crate::descriptor::host::probe_view_limit();
    let _env_read = WAVE_WIDE_ENV.read().unwrap_or_else(|e| e.into_inner());
    let mut h = blake3::Hasher::new();
    h.update(b"victory shader cache key 2\0");
    if let Some(exe) = exe {
        h.update(exe);
    }
    h.update(&victory_shader::emit::translation_fingerprint());
    if victory_shader::emit::constants_raw() {
        h.update(b"VICTORY_PORT_CBV=1");
    }
    if victory_shader::emit::wave_collapse() {
        h.update(b"VICTORY_WAVE_COLLAPSE=1");
    }
    if victory_shader::emit::meet::enabled() {
        h.update(b"VICTORY_MEET_PRUNE=1");
    }
    if victory_shader::emit::exchange_pairs() {
        h.update(b"VICTORY_EXCHANGE_PAIRS=1");
    }
    if victory_shader::emit::nvidia::enabled() {
        h.update(b"VICTORY_WAVE32_NVIDIA=1");
    }
    if wave_wide && std::env::var_os("VICTORY_WAVE_WIDE").is_none() {
        h.update(b"VICTORY_WAVE_WIDE_ONLY=last");
    }
    if wide_lock() {
        h.update(b"VICTORY_WIDE_LOCK=1");
    }
    if wave_pairs && std::env::var_os("VICTORY_WAVE_PAIRS").is_some_and(|v| v == "0") {
        h.update(b"VICTORY_WAVE_PAIRS_ONLY=1");
    }
    if wave_pairs_vt {
        h.update(b"VICTORY_WAVE_PAIRS_VT=1");
    }
    if strict {
        h.update(b"VICTORY_UNIFORM_STRICT=1");
    }
    if victory_shader::emit::native_glass() {
        h.update(b"VICTORY_NATIVE_GLASS=1");
    }
    if victory_shader::emit::native_shadow() {
        h.update(b"VICTORY_NATIVE_SHADOW=1");
    }
    if victory_shader::emit::native_shadow_auto() {
        h.update(b"VICTORY_NATIVE_SHADOW_AUTO=2");
    }
    if victory_shader::emit::native_vbuffer() {
        h.update(b"VICTORY_NATIVE_VBUFFER=1");
    }
    if victory_shader::emit::ray_guard() {
        h.update(b"VICTORY_NATIVE_RAY_GUARD=1");
    }
    if victory_shader::emit::native_first_hit() {
        h.update(b"VICTORY_NATIVE_FIRST_HIT=1");
    }
    if victory_shader::emit::ray_share() {
        h.update(b"VICTORY_NATIVE_RAY_SHARE=1");
    }
    match victory_shader::emit::native_vbuffer_near_level() {
        0 => {}
        1 => {
            h.update(b"VICTORY_NATIVE_VBUFFER_NEAR=1");
        }
        _ => {
            h.update(b"VICTORY_NATIVE_VBUFFER_NEAR=2");
        }
    }
    if victory_shader::emit::heap_view_address() {
        h.update(b"VICTORY_HEAP_VIEW_ADDRESS=1");
    }
    if victory_shader::emit::mask_elsewhere() {
        h.update(b"VICTORY_MASK_ELSEWHERE=1");
    }
    match victory_shader::emit::half_views_off() {
        victory_shader::emit::HalfViewsOff::No => {}
        victory_shader::emit::HalfViewsOff::All => {
            h.update(b"VICTORY_HALF_VIEWS_OFF=1");
        }
        victory_shader::emit::HalfViewsOff::Loads => {
            h.update(b"VICTORY_HALF_VIEWS_OFF=loads");
        }
    }
    if victory_shader::emit::f16_round_mode() {
        h.update(b"VICTORY_F16_ROUND_MODE=1");
    }
    if victory_shader::emit::div_inf_zero() {
        h.update(b"VICTORY_DIV_INF_ZERO=1");
    }
    if victory_shader::emit::f16_fma_once() {
        h.update(b"VICTORY_F16_FMA_ONCE=1");
    }
    if victory_shader::emit::lds_bounds_exempt() {
        h.update(b"VICTORY_LDS_BOUNDS_EXEMPT=");
        h.update(victory_shader::emit::lds_bounds_exempt_key().as_bytes());
    }
    if victory_shader::emit::interp_f16_opsel() {
        h.update(b"VICTORY_INTERP_F16_OPSEL=1");
    }
    if victory_shader::emit::select_arms() {
        h.update(b"VICTORY_SELECT_ARMS=1");
    }
    if let Some(mode) = victory_shader::emit::fp32_denorm() {
        h.update(format!("VICTORY_FP32_DENORM={mode}").as_bytes());
    }
    if let Some(key) = victory_shader::emit::miss_sky_key() {
        h.update(key.as_bytes());
    }
    if let Some(key) = victory_shader::emit::shadow_raster_key() {
        h.update(key.as_bytes());
    }
    if let Some(key) = victory_shader::emit::shadow_blocked_key() {
        h.update(key.as_bytes());
    }
    if let Some(key) = crate::rt_hit_only::key() {
        h.update(key.as_bytes());
    }
    if victory_shader::emit::dispatchx_mask() {
        h.update(b"VICTORY_DISPATCHX_MASK=1");
    }
    if victory_shader::emit::scrub_keep_int() {
        h.update(b"VICTORY_SCRUB_KEEP_INT=1");
    }
    if victory_shader::emit::filter_3d() {
        h.update(b"VICTORY_FILTER_3D=1");
    }
    h.update(include_bytes!("shader_cache.rs"));
    *h.finalize().as_bytes()
}

/// The containers (by the 16-digit hash the log names shaders with) whose
/// wave64 compute program may take the wave-wide form on a host of 32-lane
/// waves (`VICTORY_WAVE_WIDE=last`): `VICTORY_WAVE_WIDE_ONLY`, a list of
/// hashes, or by default the programs of this title that come out of it with
/// 32-lane waves and otherwise do not run at all on such a host (the driver
/// refuses their 64-lane form: water transmission volumetrics, both kinds;
/// particle visibility; the tiling of the screen-space reflection pass; the
/// effects heap's relocations, `CS_DefragHeap_ComputeRelocations`; the
/// meshlets' triangle collection, `CS_CollectTriangles_Meshlets`; and
/// `CS_AlphTransmissionPrefilterMip` as fallback). `VICTORY_WAVE_WIDE_ONLY=none`
/// or `0` allows none.
static WAVE_WIDE: OnceLock<Vec<String>> = OnceLock::new();
const WAVE_WIDE_DEFAULT: [&str; 7] = [
    "5dc3b25986622949",
    "6f225b641c5b0708",
    "369cbe906ea72764",
    "2cc4c197ee29e291",
    "02384a60fda6f2d0",
    "6b82bc7d22016cb5",
    "2da4beb386509b77",
];

/// The containers (by the 16-digit hash the log names shaders with) whose
/// wave64 compute program may take the paired-lanes form (`VICTORY_WAVE_PAIRS=1`)
/// even when `VICTORY_WAVE_PAIRS=0` disables it globally: `VICTORY_WAVE_PAIRS_ONLY`,
/// a list of hashes, or by default the two compute shaders of this title that
/// still require paired lanes on a 32-lane host (`CS_DefragHeap_ComputeRelocations`
/// and `CS_CollectTriangles_Meshlets`). `VICTORY_WAVE_PAIRS_ONLY=none` or `0`
/// allows none.
static WAVE_PAIRS: OnceLock<Vec<String>> = OnceLock::new();
const WAVE_PAIRS_DEFAULT: [&str; 2] = ["02384a60fda6f2d0", "6b82bc7d22016cb5"];

/// `VICTORY_WAVE_PAIRS_VT=1` (off by default): the compute programs TaynanGT/Vice-Tay #208
/// pairs by default take the paired wave64 form with that pull request's rules first
/// (`victory_shader::emit::with_wave_pairs_vt`; the other forms if it refuses one). On a host
/// of 32-lane waves their wave-wide sums, first-lane reads and LDS shared within a console wave
/// are exact only in that form; the others left (RTX 4090) whole 16x16 tiles black or lit in
/// the tiled shadow mask, dark blocks on open water and a halo around dark silhouettes against
/// the sky. Only these containers' cache keys change with the switch.
const WAVE_PAIRS_VT: [&str; 29] = [
    // shadow mask, `CS_ShadowRenderTiled*`
    "191ecaed66eea3b1", "1d44a723bdebbf27", "20b78ee12ecdb57d", "240cb516c1af0bc3",
    "31d703207b51549a", "466ec41d3f9d24c0", "56f3bf2d9388e5a7", "65de113e23fa4fdd",
    "804b342cb4b9d1e9", "922e1d0ee1e19a85", "ab5455fc6abb804f", "abd7a22106898c66",
    "b4b0427232707598", "be6ce5d849d51127", "ce79e9eba7ae0348", "d7db57731ada919b",
    "f133e35efed2a48a", "fa0bd10a35bfef3c",
    // water, `CS_TransmissionVolumetrics_Tiled`, `_Tiled_LocalLights`, `_GenerateTiles`,
    // `_Submerged`
    "5dc3b25986622949", "6f225b641c5b0708", "926c46bab3b86bd6", "1aa247ed3653b616",
    // atmospheric diffusion and its depth scan, `CS_GatherDiffusion`, `CS_ScanMip0..3`,
    // `CS_DeferredFallbacksAlpha_SkyProbe`, `CS_TemporalResolve2_Opaque_FrameStatistics`
    "ce2378e5e8711aad", "b7953a05b189dfc1", "71883e40620a567a",
    "3c196d81eca7ff15", "acf14a70f37fb012", "f79824724d8e2daf", "f0aa2b1e79275592",
];

/// `VICTORY_UNIFORM_STRICT=<hash,hash,..>` (none by default): the containers, by the 16-digit
/// hash the log names shaders with, whose first-lane reads take the stricter proof of
/// `VICTORY_UNIFORM_STRICT_ALL=1` (`victory_shader::emit::with_uniform_strict`), so that switch's
/// shaders can be tried apart. Only these containers' cache keys change.
static UNIFORM_STRICT: OnceLock<Vec<String>> = OnceLock::new();

fn allow_uniform_strict(container: &[u8]) -> bool {
    hash_in_list(
        container,
        UNIFORM_STRICT.get_or_init(|| parse_hash_list(std::env::var("VICTORY_UNIFORM_STRICT").ok().as_deref(), &[])),
    )
}

/// Whether `VICTORY_UNIFORM_STRICT` names this container: for the offline translation
/// (`victory translate`), which calls the translator without this cache.
pub fn uniform_strict_listed(container: &[u8]) -> bool {
    allow_uniform_strict(container)
}

fn wave_pairs_vt_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_WAVE_PAIRS_VT").is_ok_and(|v| v.trim() == "1"))
}

/// The title's depth-of-field compute programs (wave64 on the console): the 8x8 tile
/// classifiers, their 3x3 neighbourhood and boundary passes (with the looking-glass variants),
/// the boundary prefilters, the blurs and the composite. Each reduces a tile's circle of
/// confusion with wave-wide sums, prefix counts, ballots and first-lane reads. #96: the stair-step
/// dark squares over the bright diner window in the opening cutscene (about 44 s) sit only where
/// a strongly out-of-focus foreground silhouette meets the bright background, the halo
/// Vice-Tay #208 saw with the other wave64 forms around dark silhouettes against the sky.
const WAVE_PAIRS_VT_DOF: [&str; 12] = [
    "291822a279c07067", "317f9d22d946ff2e", "6aa0d2e1c65940f3", "2b17036bf3a1d615",
    "f83f0ca30c60c3ac", "f8a6133bfedc5759", "445c61b3089eb8f0", "44fdeb707f882b7d",
    "2d6aa72e59ad512f", "03c01507703d7449", "71a05a51672e23a0", "8bdf68156179f2a0",
];

/// `VICTORY_WAVE_PAIRS_VT_ADD=<hash,hash,..|dof>` (none by default): more containers, by their
/// 16-digit log hash, that take the paired form with Vice-Tay #208's rules first, as
/// `VICTORY_WAVE_PAIRS_VT=1` does for its list (and independently of it). `dof` names
/// [`WAVE_PAIRS_VT_DOF`]. Only these containers' cache keys change.
static WAVE_PAIRS_VT_ADD: OnceLock<Vec<String>> = OnceLock::new();

fn parse_vt_add(value: Option<&str>) -> Vec<String> {
    parse_hash_list(value, &[])
        .into_iter()
        .flat_map(|h| {
            if h == "dof" {
                WAVE_PAIRS_VT_DOF.iter().map(|&d| d.to_owned()).collect()
            } else {
                vec![h]
            }
        })
        .collect()
}

fn allow_wave_pairs_vt(container: &[u8]) -> bool {
    (wave_pairs_vt_on() && WAVE_PAIRS_VT.contains(&&blake3::hash(container).to_hex()[..16]))
        || hash_in_list(
            container,
            WAVE_PAIRS_VT_ADD.get_or_init(|| parse_vt_add(std::env::var("VICTORY_WAVE_PAIRS_VT_ADD").ok().as_deref())),
        )
}

/// Whether `VICTORY_WAVE_PAIRS_VT=1` names this container (its 16-digit log hash): for the
/// offline translation (`victory translate`), which calls the translator without this cache.
pub fn wave_pairs_vt_listed(container: &[u8]) -> bool {
    allow_wave_pairs_vt(container)
}

/// [`translate_container`], for a container [`allow_wave_pairs_vt`] names inside
/// `with_wave_pairs_vt`, with one log line saying what the paired form made of it. A container
/// [`allow_wave_pairs`] names is translated with `VICTORY_LANE_MASK_WIDE` off: the paired form
/// is what keeps those programs from hanging the card, and the switch changed them.
fn translate_vt(container: &[u8], wide: bool, pairs: bool, vt: bool) -> Result<HostShader, String> {
    let translate = || {
        victory_shader::emit::with_rays_missed(crate::rt_hit_only::misses(container), || {
            translate_paired_vt(container, wide, pairs, vt)
        })
    };
    if pairs {
        victory_shader::emit::without_lane_mask_wide(translate)
    } else {
        translate()
    }
}

/// [`translate_vt`] inside `VICTORY_RT_HIT_ONLY`'s choice.
fn translate_paired_vt(container: &[u8], wide: bool, pairs: bool, vt: bool) -> Result<HostShader, String> {
    if !vt {
        return translate_container(container, wide, pairs);
    }
    let r = victory_shader::emit::with_wave_pairs_vt(true, || translate_container(container, wide, pairs));
    let hex = blake3::hash(container).to_hex();
    let shader = &hex[..16];
    match victory_shader::emit::take_wave_pairs_vt() {
        Some(Ok(())) => tracing::info!(shader, "wave pairs vt: paired Wave64"),
        Some(Err(why)) => tracing::warn!(shader, why, "wave pairs vt: refused, other forms"),
        None => tracing::warn!(shader, "wave pairs vt: not tried (not wave64 compute on 32-lane waves)"),
    }
    r
}

/// Serializes temporary `VICTORY_WAVE_WIDE=last` and `VICTORY_WAVE_PAIRS=1`
/// overrides for allowlisted containers so concurrent translations and
/// `translation_fingerprint()` never observe the overrides on non-allowlisted
/// shaders.
static WAVE_WIDE_ENV: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn parse_hash_list(value: Option<&str>, default: &[&str]) -> Vec<String> {
    match value {
        None => default.iter().map(|&s| s.to_owned()).collect(),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") || trimmed == "0" {
                Vec::new()
            } else {
                trimmed
                    .split(',')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
        }
    }
}

/// `VICTORY_WATER_WIDE=1` (issue #38): the water transmission programs the list above leaves
/// out, which no other form takes on a 32-lane host: `CS_TransmissionVolumetrics` and
/// `_Submerged` are refused (their dispatches dropped), `_VolumePortalsOnly` comes out with
/// 64-lane waves. The wave-wide form gives each 32-lane waves, as it does their tiled siblings.
const WATER_WIDE: [&str; 3] = ["6871d6e4b3ac9a10", "926c46bab3b86bd6", "a10179ab7eda0dc3"];

fn parse_wave_wide_only(value: Option<&str>, water: bool) -> Vec<String> {
    let mut list = parse_hash_list(value, &WAVE_WIDE_DEFAULT);
    if water {
        for h in WATER_WIDE {
            if !list.iter().any(|s| s == h) {
                list.push(h.to_owned());
            }
        }
    }
    list
}

fn parse_wave_pairs_only(value: Option<&str>) -> Vec<String> {
    parse_hash_list(value, &WAVE_PAIRS_DEFAULT)
}

fn wave_wide_list() -> &'static [String] {
    WAVE_WIDE.get_or_init(|| {
        let list = parse_wave_wide_only(
            std::env::var("VICTORY_WAVE_WIDE_ONLY").ok().as_deref(),
            std::env::var("VICTORY_WATER_WIDE").is_ok_and(|v| v.trim() == "1"),
        );
        let more = crate::wave_more::wide(std::env::var("VICTORY_WAVE_WIDE_MORE").ok().as_deref());
        crate::wave_more::extend(list, &more)
    })
}

fn wave_pairs_list() -> &'static [String] {
    WAVE_PAIRS.get_or_init(|| {
        let list = parse_wave_pairs_only(std::env::var("VICTORY_WAVE_PAIRS_ONLY").ok().as_deref());
        let more = crate::wave_more::pairs(std::env::var("VICTORY_WAVE_PAIRS_MORE").ok().as_deref());
        crate::wave_more::extend(list, &more)
    })
}

fn hash_in_list(container: &[u8], list: &[String]) -> bool {
    if list.is_empty() {
        return false;
    }
    let hex = blake3::hash(container).to_hex();
    let short = &hex[..16];
    list.iter().any(|h| h == short)
}

fn allow_wave_wide(container: &[u8]) -> bool {
    hash_in_list(container, wave_wide_list())
}

fn allow_wave_pairs(container: &[u8]) -> bool {
    hash_in_list(container, wave_pairs_list())
}

fn translate_container(
    container: &[u8],
    wave_wide: bool,
    wave_pairs: bool,
) -> Result<HostShader, String> {
    let take_write = takes_the_override_lock(
        wave_wide,
        wave_pairs,
        std::env::var_os("VICTORY_WAVE_WIDE").is_none(),
        std::env::var_os("VICTORY_WAVE_PAIRS").is_some_and(|v| v == "0"),
        wide_lock(),
    );
    if take_write {
        let _guard = WAVE_WIDE_ENV.write().unwrap_or_else(|e| e.into_inner());
        let set_wide = wave_wide && std::env::var_os("VICTORY_WAVE_WIDE").is_none();
        let set_pairs =
            wave_pairs && std::env::var_os("VICTORY_WAVE_PAIRS").is_some_and(|v| v == "0");
        if set_wide || set_pairs {
            struct ResetEnv {
                restore_wide: bool,
                restore_pairs: bool,
            }
            impl Drop for ResetEnv {
                fn drop(&mut self) {
                    // SAFETY: serialized by `WAVE_WIDE_ENV`; restored before unlocking.
                    if self.restore_wide {
                        unsafe { std::env::remove_var("VICTORY_WAVE_WIDE") };
                    }
                    if self.restore_pairs {
                        unsafe { std::env::set_var("VICTORY_WAVE_PAIRS", "0") };
                    }
                }
            }
            if set_wide {
                // SAFETY: serialized by `WAVE_WIDE_ENV`; restored by `ResetEnv`.
                unsafe { std::env::set_var("VICTORY_WAVE_WIDE", "last") };
            }
            if set_pairs {
                // SAFETY: serialized by `WAVE_WIDE_ENV`; restored by `ResetEnv`.
                unsafe { std::env::set_var("VICTORY_WAVE_PAIRS", "1") };
            }
            let _reset = ResetEnv {
                restore_wide: set_wide,
                restore_pairs: set_pairs,
            };
            return victory_shader::emit::translate(container).map_err(|e| e.to_string());
        }
    }
    let _guard = WAVE_WIDE_ENV.read().unwrap_or_else(|e| e.into_inner());
    victory_shader::emit::translate(container).map_err(|e| e.to_string())
}

/// `VICTORY_WIDE_LOCK=1`: whether a container gets its override is decided under
/// [`WAVE_WIDE_ENV`]'s write lock. Without it, the environment is read before the lock: while
/// another listed container's translation has `VICTORY_WAVE_WIDE=last` (or
/// `VICTORY_WAVE_PAIRS=1`) set, a listed container reads the override as the user's own, skips
/// it, and is translated after it is undone, in the plain form, and cached under its listed key.
/// Offline (`translate --warm` of the three water hashes, `VICTORY_WATER_WIDE=1`, 4 threads),
/// five runs gave four different sets.
fn wide_lock() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WIDE_LOCK").is_some_and(|v| v == "1"))
}

/// Whether [`translate_container`] takes the write lock to set an override (it checks the
/// environment again under it). `wide_unset`/`pairs_zero`: the environment as read before
/// the lock; `lock_first` ([`wide_lock`]): a listed container always takes it.
fn takes_the_override_lock(
    wave_wide: bool,
    wave_pairs: bool,
    wide_unset: bool,
    pairs_zero: bool,
    lock_first: bool,
) -> bool {
    wave_wide && (lock_first || wide_unset) || wave_pairs && (lock_first || pairs_zero)
}

/// What names a container that did not translate, for the list of them pipelines from pieces
/// keep between runs (`pipeline::pieces`): its BLAKE3 under the translator's identity (the
/// build key [`host_shader`] files it under).
#[cfg(windows)]
pub(crate) fn untranslated_key(container: &[u8]) -> [u8; 32] {
    let build = build(
        allow_wave_wide(container),
        allow_wave_pairs(container),
        allow_wave_pairs_vt(container),
        allow_uniform_strict(container),
    );
    let mut hash = blake3::Hasher::new();
    hash.update(&build);
    hash.update(blake3::hash(container).as_bytes());
    *hash.finalize().as_bytes()
}

/// The offline warm-up (`victory translate --warm`): `container` is
/// translated into the cache unless it is there already. `Ok(true)`: it
/// was translated now. Needs [`use_shader_cache`] and the same host facts
/// the run will have (`victory_shader::emit::translation_fingerprint`).
pub fn warm(container: &[u8]) -> Result<bool, String> {
    let cache = CACHE.get().ok_or("no shader cache")?;
    let wide = allow_wave_wide(container);
    let pairs = allow_wave_pairs(container);
    let vt = allow_wave_pairs_vt(container);
    let strict = allow_uniform_strict(container);
    let ran = AtomicBool::new(false);
    let translate = |c: &[u8]| {
        ran.store(true, Ordering::Relaxed);
        victory_shader::emit::with_uniform_strict(strict, || translate_vt(c, wide, pairs, vt))
    };
    cached(cache, &build(wide, pairs, vt, strict), container, translate).map(|_| ran.load(Ordering::Relaxed))
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    host_shader_as(container, None)
}

/// The translation of a pixel shader container for draws under the console's sample mask
/// (`OMSetSampleMaskX`, `victory_shader::emit::with_pixel_mask`), cached apart from its plain
/// entry ([`mask_key`]).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn host_shader_masked(container: &[u8], mask: PixelMask) -> Result<HostShader, String> {
    host_shader_as(container, Some(mask))
}

fn host_shader_as(container: &[u8], mask: Option<PixelMask>) -> Result<HostShader, String> {
    let wide = allow_wave_wide(container);
    let pairs = allow_wave_pairs(container);
    let vt = allow_wave_pairs_vt(container);
    let strict = allow_uniform_strict(container);
    let translate = |c: &[u8]| {
        // Not in the translations on disk: a compile for what waits for it.
        #[cfg(windows)]
        crate::pipeline::translation_fresh();
        let run = || victory_shader::emit::with_uniform_strict(strict, || translate_vt(c, wide, pairs, vt));
        match mask {
            Some(mask) => victory_shader::emit::with_pixel_mask(mask, run),
            None => run(),
        }
    };
    match CACHE.get() {
        Some(cache) => cached(cache, &mask_key(build(wide, pairs, vt, strict), mask), container, translate),
        None => translate(container),
    }
}

/// The cache key for a masked pixel shader (`host_shader_masked`): `key` itself for the plain
/// form (every plain entry stays valid), else a distinct key per `SV_Position` row.
fn mask_key(key: [u8; 32], mask: Option<PixelMask>) -> [u8; 32] {
    let Some(mask) = mask else {
        return key;
    };
    let mut hash = blake3::Hasher::new();
    hash.update(&key);
    hash.update(b"pixel program under the console's sample mask");
    hash.update(&mask.position_row.map_or(u64::MAX, u64::from).to_le_bytes());
    *hash.finalize().as_bytes()
}

/// The cache entry's converter: the build and the container in, the
/// encoded translation out. `ran` tells a miss from a hit.
struct Translate<F> {
    translate: F,
    ran: AtomicBool,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<F> {
    fn id(&self) -> &'static str {
        "shader.dxil"
    }
    fn version(&self) -> u32 {
        // The build fingerprint in the input does the versioning.
        1
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let shader = (self.translate)(&input[32..]).map_err(anyhow::Error::msg)?;
        Ok(encode(&shader))
    }
}

pub(crate) fn cached(
    cache: &Cache,
    build: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    let input = [&build[..], container].concat();
    let converter = Translate {
        translate,
        ran: AtomicBool::new(false),
    };
    let key = victory_pipeline::CacheKey::new(&converter, &input);
    crate::shader_prefetch::noted(key.bytes());
    // `VICTORY_SHADER_PACK=1`: the pack first; what the loose files serve
    // (or a translation stores there) goes into it (`crate::shader_pack`).
    let pack = crate::shader_pack::pack(cache);
    if let Some(shader) = pack.and_then(|p| p.get(key.bytes())).and_then(|b| decode(&b)) {
        HITS.fetch_add(1, Ordering::Relaxed);
        return Ok(shader);
    }
    for _ in 0..2 {
        let path = cache
            .get_or_convert_keyed(&key, &converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        let bytes = std::fs::read(&path).ok();
        if let Some(shader) = bytes.as_deref().and_then(decode) {
            let (counter, what) = if converter.ran.load(Ordering::Relaxed) {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader {what}");
            if let (Some(pack), Some(bytes)) = (pack, bytes) {
                pack.put(key.bytes(), bytes);
            }
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "unreadable shader cache entry; translating again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container)
}

const MAGIC: &[u8; 4] = b"VSH1";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
pub(crate) fn encode(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.table_address_srvs.len() as u32);
    for &(slot, dword) in &s.table_address_srvs {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.table_address_places.len() as u32);
    for &(slot, dword) in &s.table_address_places {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut table_address_srvs = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        table_address_srvs.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut table_address_places = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        table_address_places.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        table_address_srvs,
        table_address_places,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn vt_add_names_hashes_and_the_dof_programs() {
        assert!(parse_vt_add(None).is_empty());
        assert!(parse_vt_add(Some("0")).is_empty());
        assert_eq!(parse_vt_add(Some(" 0123456789ABCDEF ")), ["0123456789abcdef"]);
        let dof = parse_vt_add(Some("dof,0123456789abcdef"));
        assert_eq!(dof.len(), WAVE_PAIRS_VT_DOF.len() + 1);
        assert!(WAVE_PAIRS_VT_DOF.iter().all(|h| dof.iter().any(|d| d == h)));
        // None of them is already on Vice-Tay's list: the switch adds programs.
        assert!(WAVE_PAIRS_VT_DOF.iter().all(|h| !WAVE_PAIRS_VT.contains(h)));
    }

    pub(crate) fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
            half_views: vec![(0, 8), (4, 0)],
            table_address_srvs: vec![(1, 16)],
            table_address_places: vec![(1, 16), (1, 24)],
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, &[8; 32], container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH1 broken").unwrap();
        }
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, &build, container, translate), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored.
        let fail = |_: &[u8]| Err::<HostShader, _>("unsupported".to_owned());
        assert!(cached(&cache, &build, b"other", fail).is_err());
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&shader());
        assert_eq!(decode(&bytes), Some(shader()));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
    }

    /// `VICTORY_WIDE_LOCK=1`: a listed container that reads another translation's override
    /// before the lock still takes the lock (off: it skips its own override).
    #[test]
    fn a_listed_container_takes_the_override_lock_whatever_it_read_before() {
        // (wide listed, pairs listed, wide unset, pairs 0) as read while another thread
        // has VICTORY_WAVE_WIDE=last and VICTORY_WAVE_PAIRS=1 set
        assert!(!takes_the_override_lock(true, false, false, false, false));
        assert!(!takes_the_override_lock(false, true, false, false, false));
        assert!(takes_the_override_lock(true, false, false, false, true));
        assert!(takes_the_override_lock(false, true, false, false, true));
        // not listed: no lock either way
        assert!(!takes_the_override_lock(false, false, true, true, true));
        // nothing set by anyone: as before
        assert!(takes_the_override_lock(true, false, true, true, false));
        assert!(takes_the_override_lock(false, true, true, true, false));
    }

    #[test]
    fn wave_wide_only_parses_defaults_disable_and_lists() {
        let default = parse_wave_wide_only(None, false);
        assert!(default.contains(&"02384a60fda6f2d0".to_owned()));
        assert!(default.contains(&"6b82bc7d22016cb5".to_owned()));
        assert!(default.contains(&"2da4beb386509b77".to_owned()));
        assert_eq!(default.len(), WAVE_WIDE_DEFAULT.len());

        for off in ["0", "none", "NONE", "", "   "] {
            assert!(parse_wave_wide_only(Some(off), false).is_empty(), "{off:?}");
        }
        assert_eq!(
            parse_wave_wide_only(Some("02384a60fda6f2d0, 6B82BC7D22016CB5,"), false),
            vec!["02384a60fda6f2d0", "6b82bc7d22016cb5"]
        );
    }

    #[test]
    fn water_wide_adds_the_three_water_programs_once() {
        let off = parse_wave_wide_only(None, false);
        for h in WATER_WIDE {
            assert!(!off.contains(&h.to_owned()), "{h} is in the default list");
        }
        let on = parse_wave_wide_only(None, true);
        assert_eq!(on[..WAVE_WIDE_DEFAULT.len()], off[..]);
        assert_eq!(on[WAVE_WIDE_DEFAULT.len()..], WATER_WIDE.map(str::to_owned));
        let named = parse_wave_wide_only(Some("926c46bab3b86bd6"), true);
        assert_eq!(named, vec!["926c46bab3b86bd6", "6871d6e4b3ac9a10", "a10179ab7eda0dc3"]);
        assert_eq!(parse_wave_wide_only(Some("none"), true), WATER_WIDE.map(str::to_owned));
    }

    #[test]
    fn wave_pairs_only_parses_defaults_disable_and_lists() {
        let default = parse_wave_pairs_only(None);
        assert!(default.contains(&"02384a60fda6f2d0".to_owned()));
        assert!(default.contains(&"6b82bc7d22016cb5".to_owned()));
        assert_eq!(default.len(), WAVE_PAIRS_DEFAULT.len());

        for off in ["0", "none", "NONE", "", "   "] {
            assert!(parse_wave_pairs_only(Some(off)).is_empty(), "{off:?}");
        }
        assert_eq!(
            parse_wave_pairs_only(Some("02384a60fda6f2d0, 6B82BC7D22016CB5,")),
            vec!["02384a60fda6f2d0", "6b82bc7d22016cb5"]
        );
    }

    /// `VICTORY_UNIFORM_STRICT` names no container unless set, and a named one is filed
    /// under a key of its own.
    #[test]
    fn uniform_strict_names_none_by_default_and_keys_its_own() {
        assert!(parse_hash_list(None, &[]).is_empty());
        assert!(!hash_in_list(b"container", &parse_hash_list(None, &[])));
        let h = blake3::hash(b"container").to_hex()[..16].to_owned();
        assert!(hash_in_list(b"container", &parse_hash_list(Some(&h.to_uppercase()), &[])));
        assert_ne!(build(false, false, false, true), build(false, false, false, false));
    }

    /// The masked form of a pixel program (`host_shader_masked`) has keys of its own per
    /// `SV_Position` row; the plain form keeps its key unchanged.
    #[test]
    fn the_masked_form_never_shares_a_key_with_the_plain_one() {
        let rows = [None, Some(0), Some(1), Some(2)];
        let mut seen = Vec::new();
        for plain in [[7u8; 32], [8u8; 32]] {
            assert_eq!(mask_key(plain, None), plain);
            seen.push(plain);
            for position_row in rows {
                seen.push(mask_key(plain, Some(PixelMask { position_row })));
            }
        }
        for (i, k) in seen.iter().enumerate() {
            assert!(seen[..i].iter().all(|other| other != k), "key {i} collided");
        }
    }
}
