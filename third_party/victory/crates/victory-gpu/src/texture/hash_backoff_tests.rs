use super::super::hash_behind::{self, Behind, Look, Seen};
use super::*;

fn h(n: u64) -> blake3::Hash {
    blake3::hash(&n.to_le_bytes())
}

#[test]
fn the_switches_are_live() {
    use victory_core::settings::check_live;
    if check_live(
        "VICTORY_TEXTURE_HASH_BACKOFF",
        "16",
        backoff,
        None,
        Some((16, DEFAULT_AFTER)),
    ) {
        check_live(
            "VICTORY_TEXTURE_HASH_BACKOFF_AFTER",
            "9",
            after,
            DEFAULT_AFTER,
            9,
        );
    }
}

#[test]
fn values_parse_and_defaults_match_the_table() {
    assert_eq!(parse_every(None), 0);
    assert_eq!(parse_every(Some("x")), 0);
    assert_eq!(parse_every(Some("1")), 0, "one turn in one is off");
    assert_eq!(parse_every(Some(" 16 ")), 16);
    assert_eq!(parse_after(None), DEFAULT_AFTER);
    assert_eq!(parse_after(Some("0")), 1);
    assert_eq!(parse_after(Some("12")), 12);
    let info = |n| victory_core::settings::info(n).unwrap().default;
    assert_eq!(parse_every(Some(info("VICTORY_TEXTURE_HASH_BACKOFF"))), 0);
    assert_eq!(
        parse_after(Some(info("VICTORY_TEXTURE_HASH_BACKOFF_AFTER"))),
        DEFAULT_AFTER
    );
}

/// Off (no backoff in force) is `hash_behind::look` exactly, for every
/// input and every quiet record.
#[test]
fn off_is_the_look_as_it_was() {
    for bits in 0..64u32 {
        let [on, unwritten, turn, exempt, can, hashed] =
            std::array::from_fn(|i| bits >> i & 1 == 1);
        for start in [Behind::Idle, Behind::Pending(h(1)), Behind::Found] {
            for same in [0, 3, 50] {
                let mut quiet = Quiet { same, passed: 2 };
                let (mut a, mut b) = (start, start);
                let hash = hashed.then(|| h(1));
                let got = look(
                    &mut quiet, None, &mut a, on, unwritten, turn, exempt, can, hash, 64,
                );
                let want = hash_behind::look(&mut b, on, unwritten, turn, exempt, can, hash);
                assert_eq!((got, a), (want, b), "{bits:06b} {start:?} {same}");
            }
        }
    }
}

type LookFn = dyn Fn(&mut Quiet, &mut Behind, bool, bool, bool, Option<blake3::Hash>) -> Look;

/// The backoff look under test, with the switch for looks behind on.
fn real(backoff: Option<(u64, u64)>) -> Box<LookFn> {
    Box::new(move |quiet, behind, unwritten, turn, exempt, hash| {
        look(
            quiet,
            backoff,
            behind,
            true,
            unwritten,
            turn,
            exempt,
            true,
            hash,
            1 << 20,
        )
    })
}

/// Broken on purpose: a write the guards saw does not start the texture
/// over (it stays backed off).
fn broken_no_reset(backoff: Option<(u64, u64)>) -> Box<LookFn> {
    Box::new(move |quiet, behind, unwritten, turn, exempt, hash| {
        let kept = *quiet;
        let got = look(
            quiet,
            backoff,
            behind,
            true,
            unwritten,
            turn,
            exempt,
            true,
            hash,
            1 << 20,
        );
        if !unwritten {
            *quiet = kept;
        }
        got
    })
}

/// Broken on purpose: skips every turn once quiet (never looks again).
fn broken_never_looks(backoff: Option<(u64, u64)>) -> Box<LookFn> {
    Box::new(move |quiet, behind, unwritten, turn, exempt, hash| {
        if turn && unwritten && !exempt && quiet.same >= 4 && *behind == Behind::Idle {
            return Look::Skip;
        }
        look(
            quiet,
            backoff,
            behind,
            true,
            unwritten,
            turn,
            exempt,
            true,
            hash,
            1 << 20,
        )
    })
}

const TURN: u64 = 8;

/// One texture checked once a frame for `frames` frames, its turn every
/// 8th, as `refresh_timed` and `look_behind` drive it: the frames its
/// staging buffer is detiled anew, and the frames a look was taken behind.
fn run(f: &LookFn, frames: u64, seen: &[u64], unseen: &[u64]) -> (Vec<u64>, Vec<u64>) {
    let (mut memory, mut detiled) = (0u64, 0u64);
    let (mut behind, mut quiet, mut unguarded) = (Behind::Idle, Quiet::default(), 0u64);
    let (mut uploads, mut looks) = (Vec::new(), Vec::new());
    for frame in 1..frames {
        let written = seen.contains(&frame);
        if written || unseen.contains(&frame) {
            memory += 1;
        }
        let unwritten = !written;
        let turn = frame.is_multiple_of(TURN);
        match f(
            &mut quiet,
            &mut behind,
            unwritten,
            turn,
            frame < unguarded,
            Some(h(detiled)),
        ) {
            Look::Skip => {}
            Look::Behind(expect) => {
                looks.push(frame);
                let seen = if h(memory) == expect {
                    Seen::Same
                } else {
                    Seen::Changed
                };
                let stood = hash_behind::landed(&mut behind, Some(h(detiled)), expect, seen);
                landed(&mut quiet, stood, seen);
            }
            Look::Read => {
                if memory != detiled {
                    if unwritten {
                        unguarded = frame + 16;
                    }
                    detiled = memory;
                    uploads.push(frame);
                }
            }
        }
    }
    (uploads, looks)
}

/// What the backoff promises, checked on a run of `f`: every seen write
/// uploads at once; the `after` turns after a seen write are all looked
/// at; an unseen write uploads within `every` turns (plus the check after
/// the look); and a quiet texture is looked at no more than one turn in
/// `every` once past its first `after` looks. Returns the first broken
/// promise.
fn promises(f: &LookFn, every: u64, after: u64) -> Result<(), String> {
    let frames = 2000;
    let seen = [400u64, 1203];
    let unseen = [700u64, 1500];
    let (uploads, looks) = run(f, frames, &seen, &unseen);
    for s in seen {
        if !uploads.contains(&s) {
            return Err(format!(
                "seen write at {s} not uploaded at once: {uploads:?}"
            ));
        }
        let turns: Vec<u64> = (s + 1..frames)
            .filter(|t| t.is_multiple_of(TURN))
            .take(after as usize)
            .collect();
        if let Some(t) = turns.iter().find(|t| !looks.contains(t)) {
            return Err(format!("turn {t} after the seen write at {s} skipped"));
        }
    }
    for u in unseen {
        let limit = u + every * TURN + 1;
        if !uploads.iter().any(|&f| f > u && f <= limit) {
            return Err(format!(
                "unseen write at {u} not uploaded by {limit}: {uploads:?}"
            ));
        }
    }
    // Quiet stretch 100..390: past the first `after` looks, one in `every`.
    let quiet: Vec<u64> = looks
        .iter()
        .copied()
        .filter(|&f| f > after * TURN && f < 390)
        .collect();
    let most = (390 / (every * TURN)) as usize + 1;
    if quiet.len() > most {
        return Err(format!(
            "{} looks in the quiet stretch, at most {most}: {quiet:?}",
            quiet.len()
        ));
    }
    Ok(())
}

#[test]
fn the_backoff_keeps_its_promises() {
    for (every, after) in [(2, 1), (4, 4), (16, 4), (16, 1), (64, 8)] {
        promises(&*real(Some((every, after))), every, after)
            .unwrap_or_else(|e| panic!("{every},{after}: {e}"));
    }
}

/// The promise checker catches implementations broken on purpose.
#[test]
fn the_promise_check_catches_broken_backoffs() {
    let e = promises(&*broken_no_reset(Some((16, 4))), 16, 4).unwrap_err();
    assert!(e.contains("after the seen write"), "{e}");
    let e = promises(&*broken_never_looks(Some((16, 4))), 16, 4).unwrap_err();
    assert!(e.contains("not uploaded by"), "{e}");
    // No backoff at all looks at every turn of the quiet stretch.
    let e = promises(&*real(None), 16, 4).unwrap_err();
    assert!(e.contains("looks in the quiet stretch"), "{e}");
}

#[test]
fn off_uploads_as_the_look_behind_did() {
    for (seen, unseen) in [
        (&[][..], &[][..]),
        (&[3, 40][..], &[13][..]),
        (&[][..], &[13, 50, 300][..]),
    ] {
        let plain: Box<LookFn> = Box::new(|_, behind, unwritten, turn, exempt, hash| {
            hash_behind::look(behind, true, unwritten, turn, exempt, true, hash)
        });
        assert_eq!(
            run(&*real(None), 400, seen, unseen),
            run(&*plain, 400, seen, unseen)
        );
    }
}

#[test]
fn a_quiet_texture_takes_one_turn_in_every() {
    let (_, looks) = run(&*real(Some((16, 4))), 1200, &[], &[]);
    // Four looks at its first turns, then one every 16 turns (128 frames).
    assert_eq!(
        looks,
        vec![8, 16, 24, 32, 160, 288, 416, 544, 672, 800, 928, 1056, 1184]
    );
}

#[test]
fn a_change_or_an_unread_look_starts_over() {
    let mut quiet = Quiet { same: 9, passed: 3 };
    landed(&mut quiet, true, Seen::Changed);
    assert_eq!(quiet, Quiet::default());
    let mut quiet = Quiet { same: 9, passed: 3 };
    landed(&mut quiet, true, Seen::Unread);
    assert_eq!(quiet, Quiet::default());
    let mut quiet = Quiet { same: 9, passed: 3 };
    landed(&mut quiet, false, Seen::Changed);
    assert_eq!(
        quiet,
        Quiet { same: 9, passed: 3 },
        "a dropped look changes nothing"
    );
    landed(&mut quiet, true, Seen::Same);
    assert_eq!(quiet.same, 10);
    // An exempt check (a window after an unseen write) starts over too.
    let mut behind = Behind::Idle;
    look(
        &mut quiet,
        Some((16, 4)),
        &mut behind,
        true,
        true,
        false,
        true,
        true,
        Some(h(1)),
        1,
    );
    assert_eq!(quiet, Quiet::default());
}

#[test]
fn line_is_per_frame_and_only_with_the_switch() {
    assert_eq!(line([5, 5, 1], 10.0, None), None);
    let text = line([160, 120 << 20, 3], 10.0, Some((16, 4))).unwrap();
    assert!(
        text.contains("BACKOFF=16, after 4 quiet looks): 16.0 skipped, 12.0 MB not hashed"),
        "{text}"
    );
    assert!(text.contains("3 textures started over"), "{text}");
}

/// Microbenchmark (`--ignored --nocapture`): the settled scene perfaudit
/// measured (16.5 looks a frame, 11.9 MB, no change found) as 132 guarded
/// textures of 0.72 MB taking turns every 8 frames, 480 frames, each look
/// a real in-place hash (`hash_behind::hash_against`): hashing time a
/// frame with the backoff off and at `16` (after 4).
#[test]
#[ignore]
fn bench_settled_looks() {
    const TEXTURES: usize = 132;
    const BYTES: usize = 737_280;
    const FRAMES: u64 = 480;
    let memory: Vec<Vec<u8>> = (0..TEXTURES)
        .map(|t| (0..BYTES).map(|i| (i * 31 + t) as u8).collect())
        .collect();
    let hashes: Vec<blake3::Hash> = memory.iter().map(|m| blake3::hash(m)).collect();
    for backoff in [None, Some((16, 4)), None, Some((16, 4))] {
        let mut state = vec![(Behind::Idle, Quiet::default()); TEXTURES];
        let (mut looks, mut ns) = (0u64, 0u128);
        for frame in 1..FRAMES {
            for (t, (behind, quiet)) in state.iter_mut().enumerate() {
                let turn = (frame + t as u64).is_multiple_of(TURN);
                let expect = hashes[t];
                if let Look::Behind(expect) = look(
                    quiet,
                    backoff,
                    behind,
                    true,
                    true,
                    turn,
                    false,
                    true,
                    Some(expect),
                    BYTES,
                ) {
                    let began = std::time::Instant::now();
                    let seen = hash_behind::hash_against(&memory[t], expect);
                    ns += began.elapsed().as_nanos();
                    looks += 1;
                    let stood = hash_behind::landed(behind, Some(expect), expect, seen);
                    landed(quiet, stood, seen);
                }
            }
        }
        let frames = (FRAMES - 1) as f64;
        println!(
            "settled looks, backoff {backoff:?}: {:.1} looks, {:.1} MB, {:.3} ms hashing per frame",
            looks as f64 / frames,
            (looks as usize * BYTES) as f64 / (1024.0 * 1024.0) / frames,
            ns as f64 / 1e6 / frames,
        );
    }
}
