use super::super::{
    hosted, hosted_gen, resource, test_lazy_texture, test_let_go_host_copy, test_release_texture,
};
use super::*;
use crate::object::This;

#[test]
fn host_side_fast_switch_is_live() {
    victory_core::settings::check_live("VICTORY_HOST_SIDE_FAST", "1", on, false, true);
}

/// The cached read lends what `hosted` gives, through every way a texture's host side changes.
fn cached(this: This) -> Option<(usize, Option<usize>)> {
    with(
        this as usize,
        &resource(this).host,
        |copy, twin| {
            (
                Arc::as_ptr(copy) as usize,
                twin.map(|t| Arc::as_ptr(t) as usize),
            )
        },
        || hosted_gen(this),
    )
}

fn plain(this: This) -> Option<(usize, Option<usize>)> {
    hosted(this, true).map(|(c, t)| {
        (
            Arc::as_ptr(&c) as usize,
            t.as_ref().map(|t| Arc::as_ptr(t) as usize),
        )
    })
}

#[test]
fn cached_reads_match_locked_reads_randomized() {
    if crate::host::host().is_none() {
        return;
    }
    let textures: Vec<This> = (0..6).map(|_| test_lazy_texture()).collect();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut hits = 0;
    for step in 0..4_000 {
        let r = next();
        let this = textures[(r % textures.len() as u64) as usize];
        match (r >> 8) % 10 {
            // Let the host copy go (as idle eviction): the next read must not see the old one.
            0 => test_let_go_host_copy(this),
            // A new list on this thread.
            1 => forget(),
            // A read inside a read: the outer lent copy stays valid while the inner replaces it.
            2 => {
                let other = textures[((r >> 16) % textures.len() as u64) as usize];
                let outer = with(
                    this as usize,
                    &resource(this).host,
                    |copy, _| {
                        let before = Arc::as_ptr(copy) as usize;
                        test_let_go_host_copy(other);
                        let inner = cached(other);
                        assert_eq!(inner, plain(other), "step {step}: inner read");
                        forget();
                        // Still the copy lent at the start (alive in `graveyard`).
                        assert_eq!(Arc::as_ptr(copy) as usize, before);
                        assert!(Arc::strong_count(copy) >= 1);
                        before
                    },
                    || hosted_gen(this),
                );
                assert!(outer.is_some());
            }
            _ => {
                let gen_before = resource(this)
                    .host
                    .made_gen
                    .load(std::sync::atomic::Ordering::Acquire);
                let fast = cached(this);
                let slow = plain(this);
                assert_eq!(
                    fast, slow,
                    "step {step}: cached read differs from the locked read"
                );
                if resource(this)
                    .host
                    .made_gen
                    .load(std::sync::atomic::Ordering::Acquire)
                    == gen_before
                {
                    hits += 1;
                }
            }
        }
    }
    assert!(hits > 1_000, "{hits}");
    forget();
    for t in textures {
        test_release_texture(t);
    }
}

#[test]
fn readers_on_threads_never_see_a_let_go_copy() {
    if crate::host::host().is_none() {
        return;
    }
    let this = test_lazy_texture();
    let at = this as usize;
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                let this = at as This;
                let mut reads = 0u64;
                while !stop.load(Relaxed) {
                    // The lent copy is alive and whole for the whole read, whatever the writer
                    // does meanwhile (its `Arc` is the cache's).
                    let width = with(
                        at,
                        &resource(this).host,
                        |copy, _| {
                            assert!(Arc::strong_count(copy) >= 1);
                            // SAFETY: a live texture (held by the lent `Arc`).
                            unsafe { copy.texture.GetDesc().Width }
                        },
                        || hosted_gen(this),
                    )
                    .expect("host copy");
                    assert!(width > 0);
                    reads += 1;
                    if reads % 64 == 0 {
                        forget();
                    }
                }
                forget();
            });
        }
        for _ in 0..300 {
            test_let_go_host_copy(at as This);
            std::thread::yield_now();
        }
        stop.store(true, Relaxed);
    });
    // After the writer: every read on this thread equals the locked read.
    assert_eq!(cached(this), plain(this));
    forget();
    test_release_texture(this);
}
