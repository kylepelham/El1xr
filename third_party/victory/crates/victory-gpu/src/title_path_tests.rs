use super::*;

fn taken(tid: u32, closes: u64, presents: u64, cpu_us: u64) -> Taken {
    Taken {
        tid,
        closes,
        presents,
        cpu_us,
        ..Taken::default()
    }
}

#[test]
fn ours_are_the_victory_threads() {
    assert!(ours(Some("victory-submit")));
    assert!(ours(Some("victory-present")));
    assert!(!ours(None));
    assert!(!ours(Some("RenderThread")));
}

/// The four threads that closed frames most often, then every presenter not among them.
#[test]
fn the_closers_and_the_presenter_are_chosen() {
    let all = vec![
        taken(1, 0, 0, 90_000),
        taken(2, 30, 0, 10),
        taken(3, 5, 0, 10),
        taken(4, 50, 0, 10),
        taken(5, 1, 0, 10),
        taken(6, 2, 0, 10),
        taken(7, 0, 60, 10),
    ];
    let tids: Vec<u32> = chosen(all).iter().map(|t| t.tid).collect();
    assert_eq!(tids, [4, 2, 3, 6, 7]);
}

/// The busiest threads by CPU, busiest first, at most six, idle ones left out.
#[test]
fn the_busiest_threads_are_chosen_by_cpu() {
    let mut all: Vec<Taken> = (1..=8).map(|tid| taken(tid, 0, 0, u64::from(tid) * 1_000)).collect();
    all.push(taken(9, 50, 1, 0));
    let tids: Vec<u32> = busiest(&all).iter().map(|t| t.tid).collect();
    assert_eq!(tids, [8, 7, 6, 5, 4, 3]);
}

/// Per frame: CPU, ours by phase, faults, what is left running and not running.
#[test]
fn a_thread_part_splits_its_frame() {
    let mut t = taken(42, 50, 0, 60 * 30_000);
    t.phase_us[Phase::Bind as usize] = 60 * 12_000;
    t.phase_us[Phase::Remap as usize] = 60 * 2_000;
    t.fault_us = 60 * 4_000;
    t.faults = 60 * 800;
    t.submits = 60 * 3;
    let p = part(&t, 60.0, 45_000.0);
    assert!(p.starts_with("thread 42: last submission 83% of frames, presents 0.00, submissions 3.0; ran 30.00 ms (67% of the frame)"), "{p}");
    assert!(
        p.contains("ours 18.00 ms [binding 12.00, memory remap 2.00, write faults 4.00 (800)]"),
        "{p}"
    );
    assert!(
        p.contains("outside ours, running 12.00 ms; not running 15.00 ms"),
        "{p}"
    );
}

/// Real hooks: a title thread's span, submission and faults count on its slot and it closes
/// the frame at the present; a thread of ours gets no slot; a fault on an unknown thread counts
/// apart and makes nothing.
#[test]
fn hooks_count_on_title_threads_only() {
    FORCED.store(true, Relaxed);
    let title = std::thread::spawn(|| {
        credit(Phase::Bind, 700);
        submit();
        fault_end(Some(Instant::now()));
        let mut spin = 0u64;
        let began = Instant::now();
        while began.elapsed().as_millis() < 30 {
            spin = spin.wrapping_add(1);
            std::hint::black_box(spin);
        }
        crate::hitch::thread_id()
    })
    .join()
    .unwrap();
    let presenter = std::thread::spawn(|| {
        present();
        crate::hitch::thread_id()
    })
    .join()
    .unwrap();
    std::thread::Builder::new()
        .name("victory-test".into())
        .spawn(|| {
            credit(Phase::Bind, 5);
            submit();
            assert!(slot().is_none());
        })
        .unwrap()
        .join()
        .unwrap();
    let unknown_before = OTHER_FAULTS[0].load(Relaxed);
    std::thread::spawn(|| fault_end(Some(Instant::now())))
        .join()
        .unwrap();
    assert!(OTHER_FAULTS[0].load(Relaxed) > unknown_before);

    let slots = SLOTS.lock().unwrap().clone();
    let t = slots
        .iter()
        .find(|s| s.tid == title)
        .expect("the title thread has a slot");
    assert_eq!(t.phase_us[Phase::Bind as usize].load(Relaxed), 700);
    assert_eq!(t.submits.load(Relaxed), 1);
    assert_eq!(t.faults.load(Relaxed), 1);
    assert_eq!(
        t.closes.load(Relaxed),
        1,
        "its submission was the last before the present"
    );
    let p = slots
        .iter()
        .find(|s| s.tid == presenter)
        .expect("the presenter has a slot");
    assert_eq!(p.presents.load(Relaxed), 1);
    // Its CPU is read through its handle after it ended.
    assert!(cycles_of(t.handle) > 0);
    FORCED.store(false, Relaxed);
}
