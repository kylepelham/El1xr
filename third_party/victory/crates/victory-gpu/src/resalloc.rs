//! (El1xr, resalloc #444) `CreateCommittedResource` calls of ours, timed by where they come
//! from and whether a title thread made them. The Nsight trace of perfaudit round 4 saw 361 such
//! calls per 10 s on the title's render threads (222 ms, p99 7.9 ms, max 21 ms), on the frame's
//! critical path; nothing in the log said which of ours they were.
//!
//! A title thread is any thread not named `victory...` (the title's own threads have no Rust
//! name). Every five seconds (commit line) one `resalloc:` line gives, for the title threads,
//! calls, ms, p50/p99/max and the calls and ms by site, and the same totals for our own threads.
//! Only counting: nothing is made differently here.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// Where a committed creation comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Site {
    /// A host copy of a title texture not placed in a block (`resource::host_texture_as`).
    HostTexture,
    /// A colour twin of a depth texture or of its depth plane (`resource::twin_texture`).
    Twin,
    /// `Host::upload_buffer` outside its pool.
    Upload,
    /// `Host::shared_buffer` outside its pool.
    Shared,
    /// `Host::uav_buffer` outside its pool.
    Card,
    /// `Host::read_back_buffer`.
    ReadBack,
    /// `Host::gpu_upload_buffer`.
    GpuUpload,
    /// A castable target (`texture::alias_cast`).
    Castable,
}

const SITES: usize = 8;
const NAMES: [&str; SITES] = [
    "host texture",
    "twin",
    "upload",
    "shared",
    "card",
    "read back",
    "gpu upload",
    "castable",
];

/// Per site: title calls, title ns, our calls, our ns (in the window); since the start: title
/// calls, title ns. And the window's title call lengths, ns.
struct Stats {
    counts: [[AtomicU64; 6]; SITES],
    title_ns: Mutex<Vec<u64>>,
    /// The window's title calls and ns by the caller's tag ([`within`]).
    tags: Mutex<Vec<(&'static str, u64, u64)>>,
}

impl Stats {
    const fn new() -> Stats {
        Stats {
            counts: [const { [const { AtomicU64::new(0) }; 6] }; SITES],
            title_ns: Mutex::new(Vec::new()),
            tags: Mutex::new(Vec::new()),
        }
    }

    fn note(&self, site: Site, title: bool, ns: u64, tag: &'static str) {
        let c = &self.counts[site as usize];
        if title {
            let mut tags = self.tags.lock().unwrap_or_else(|e| e.into_inner());
            match tags.iter_mut().find(|t| t.0 == tag) {
                Some(t) => (t.1, t.2) = (t.1 + 1, t.2 + ns),
                None => tags.push((tag, 1, ns)),
            }
            drop(tags);
            c[0].fetch_add(1, Relaxed);
            c[1].fetch_add(ns, Relaxed);
            c[4].fetch_add(1, Relaxed);
            c[5].fetch_add(ns, Relaxed);
            self.title_ns.lock().unwrap_or_else(|e| e.into_inner()).push(ns);
        } else {
            c[2].fetch_add(1, Relaxed);
            c[3].fetch_add(ns, Relaxed);
        }
    }

    /// The window's line, and a new window.
    fn line(&self, seconds: f64) -> String {
        let mut ns = std::mem::take(&mut *self.title_ns.lock().unwrap_or_else(|e| e.into_inner()));
        ns.sort_unstable();
        let ms = |n: u64| n as f64 / 1e6;
        let mut sites = Vec::new();
        let (mut ours, mut ours_ns, mut total, mut total_ns) = (0, 0, 0, 0);
        for (name, c) in NAMES.iter().zip(&self.counts) {
            let (n, t) = (c[0].swap(0, Relaxed), c[1].swap(0, Relaxed));
            ours += c[2].swap(0, Relaxed);
            ours_ns += c[3].swap(0, Relaxed);
            total += c[4].load(Relaxed);
            total_ns += c[5].load(Relaxed);
            if n != 0 {
                sites.push(format!("{name} {n} ({:.1} ms)", ms(t)));
            }
        }
        let mut tags = std::mem::take(&mut *self.tags.lock().unwrap_or_else(|e| e.into_inner()));
        tags.sort_by_key(|t| std::cmp::Reverse(t.2));
        let callers = tags.iter().map(|(tag, n, t)| format!("{tag} {n} ({:.1} ms)", ms(*t))).collect::<Vec<_>>();
        format!(
            "resalloc: committed creations on title threads over {seconds:.1} s: {} calls, {:.1} ms, p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms; by site: {}; by caller: {}; on our threads: {ours} calls, {:.1} ms; title since the start: {total} calls, {:.1} ms",
            ns.len(),
            ms(ns.iter().sum()),
            ms(quantile(&ns, 0.5)),
            ms(quantile(&ns, 0.99)),
            ms(ns.last().copied().unwrap_or(0)),
            if sites.is_empty() { "none".to_owned() } else { sites.join(", ") },
            if callers.is_empty() { "none".to_owned() } else { callers.join(", ") },
            ms(ours_ns),
            ms(total_ns),
        )
    }
}

static STATS: Stats = Stats::new();

thread_local! {
    static TITLE: bool = std::thread::current().name().is_none_or(|n| !n.starts_with("victory"));
    static TAG: std::cell::Cell<&'static str> = const { std::cell::Cell::new("other") };
}

/// Runs `work` with the creations it makes counted under caller `tag`, unless a caller around
/// it named one already (the outermost tag wins).
pub(crate) fn within<T>(tag: &'static str, work: impl FnOnce() -> T) -> T {
    let before = TAG.with(|t| t.replace(if t.get() == "other" { tag } else { t.get() }));
    let out = work();
    TAG.with(|t| t.set(before));
    out
}

/// Whether the calling thread is one of the title's.
pub(crate) fn on_title_thread() -> bool {
    TITLE.with(|t| *t)
}

/// Runs `make` (one committed creation) and counts it under `site`.
pub(crate) fn timed<T>(site: Site, make: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let made = make();
    STATS.note(site, on_title_thread(), start.elapsed().as_nanos() as u64, TAG.with(|t| t.get()));
    made
}

/// Why a host texture is made committed, as a caller tag: a target or depth, unordered access, a
/// clear value or several samples, not [`crate::resource`]'s `blockable`, or a block refused it.
pub(crate) fn texture_why(flags: u32, clear: bool, samples: u32, blockable: bool) -> &'static str {
    const TARGET: u32 = 1;
    const DEPTH: u32 = 2;
    const UNORDERED: u32 = 4;
    if flags & DEPTH != 0 {
        "texture depth"
    } else if flags & TARGET != 0 {
        "texture target"
    } else if flags & UNORDERED != 0 {
        "texture unordered"
    } else if clear || samples > 1 {
        "texture cleared or sampled"
    } else if !blockable {
        "texture not blockable"
    } else {
        "texture block refused"
    }
}

/// The value at fraction `q` of sorted `v` (0 when empty).
fn quantile(v: &[u64], q: f64) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v[((v.len() - 1) as f64 * q).round() as usize]
}

/// From the commit line, every five seconds.
pub(crate) fn tick() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    let seconds = LAST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(now)
        .map_or(5.0, |t| now.duration_since(t).as_secs_f64());
    tracing::info!("{}", STATS.line(seconds));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_our_calls_are_counted_apart_with_their_quantiles() {
        let stats = Stats::new();
        for ms in 1..=100u64 {
            stats.note(Site::Twin, true, ms * 1_000_000, "zeros");
        }
        stats.note(Site::Upload, false, 3_000_000, "other");
        let text = stats.line(5.0);
        assert!(text.contains(": 100 calls, 5050.0 ms, p50 51.00 ms, p99 99.00 ms, max 100.00 ms"), "{text}");
        assert!(text.contains("by site: twin 100 (5050.0 ms);"), "{text}");
        assert!(text.contains("by caller: zeros 100 (5050.0 ms);"), "{text}");
        assert!(text.contains("on our threads: 1 calls, 3.0 ms"), "{text}");
        let next = stats.line(5.0);
        assert!(next.contains(": 0 calls, 0.0 ms") && next.contains("by site: none; by caller: none"), "{next}");
        assert!(next.contains("title since the start: 100 calls, 5050.0 ms"), "{next}");
    }

    #[test]
    fn only_threads_not_named_victory_are_the_titles() {
        let named = std::thread::Builder::new().name("victory test".into()).spawn(on_title_thread).unwrap();
        assert!(!named.join().unwrap());
        assert!(std::thread::spawn(on_title_thread).join().unwrap());
        assert_eq!(within("zeros", || within("list upload", || TAG.with(|t| t.get()))), "zeros");
        assert_eq!(TAG.with(|t| t.get()), "other");
    }

    #[test]
    fn a_host_textures_reason_is_its_first_kind() {
        assert_eq!(texture_why(3, true, 1, true), "texture depth");
        assert_eq!(texture_why(5, false, 1, true), "texture target");
        assert_eq!(texture_why(4, false, 1, true), "texture unordered");
        assert_eq!(texture_why(0, false, 4, true), "texture cleared or sampled");
        assert_eq!(texture_why(0, false, 1, false), "texture not blockable");
        assert_eq!(texture_why(0, false, 1, true), "texture block refused");
    }
}
