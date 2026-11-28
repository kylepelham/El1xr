use super::*;
use std::sync::Arc;
use std::time::Duration;

fn beside() -> &'static Beside {
    Box::leak(Box::new(Beside::new("victory-present-test")))
}

fn log() -> Arc<Mutex<Vec<String>>> {
    Arc::new(Mutex::new(Vec::new()))
}

fn note(log: &Arc<Mutex<Vec<String>>>, what: &str) {
    log.lock().unwrap().push(what.to_string());
}

/// The present job returns to its caller at once; the next present's recording (rule 2) waits
/// until the last Present has returned.
#[test]
fn the_next_recording_waits_for_the_last_present() {
    let b = beside();
    let l = log();
    let began = Instant::now();
    let job_log = l.clone();
    assert!(
        b.hand(Box::new(move || {
            std::thread::sleep(Duration::from_millis(40));
            note(&job_log, "present 1");
        }))
        .is_ok()
    );
    assert!(began.elapsed() < Duration::from_millis(30), "the hand-over waited for the present");
    note(&l, "prepare 2");
    b.wait();
    note(&l, "record 2");
    assert_eq!(*l.lock().unwrap(), ["prepare 2", "present 1", "record 2"]);
    b.wait();
}

/// At most one present is outstanding: a second hand-over runs after the first has returned.
#[test]
fn presents_run_one_at_a_time_in_order() {
    let b = beside();
    let l = log();
    for i in 1..=4 {
        let l = l.clone();
        assert!(
            b.hand(Box::new(move || {
                note(&l, &format!("begin {i}"));
                std::thread::sleep(Duration::from_millis(10));
                note(&l, &format!("end {i}"));
            }))
            .is_ok()
        );
    }
    b.wait();
    let want: Vec<String> = (1..=4).flat_map(|i| [format!("begin {i}"), format!("end {i}")]).collect();
    assert_eq!(*l.lock().unwrap(), want);
}

/// A present that panics still frees the next one: nothing waits for good.
#[test]
fn a_panicking_present_frees_the_next() {
    let b = beside();
    assert!(b.hand(Box::new(|| panic!("a present failed"))).is_ok());
    b.wait();
    let l = log();
    let job_log = l.clone();
    assert!(b.hand(Box::new(move || note(&job_log, "present 2"))).is_ok());
    b.wait();
    assert_eq!(*l.lock().unwrap(), ["present 2"]);
}

/// The model of the frame: the submitting thread prepares a frame, then presents it with a
/// pacing hold. Inline, preparing waits out the hold; beside, the next frame is prepared during
/// it, and the presents still come one at a time in frame order.
#[test]
fn the_next_frame_is_prepared_during_the_hold() {
    const FRAMES: usize = 8;
    const PREPARE: Duration = Duration::from_millis(15);
    const HOLD: Duration = Duration::from_millis(15);
    let run = |besides: Option<&'static Beside>| {
        let l = log();
        let began = Instant::now();
        for frame in 0..FRAMES {
            note(&l, &format!("prepare {frame}"));
            std::thread::sleep(PREPARE);
            if let Some(b) = besides {
                b.wait();
            }
            note(&l, &format!("record {frame}"));
            let job_log = l.clone();
            let present: Job = Box::new(move || {
                std::thread::sleep(HOLD);
                note(&job_log, &format!("present {frame}"));
            });
            match besides {
                Some(b) => assert!(b.hand(present).is_ok()),
                None => present(),
            }
        }
        if let Some(b) = besides {
            b.wait();
        }
        (began.elapsed(), l.lock().unwrap().clone())
    };
    let (inline, inline_log) = run(None);
    let (beside_time, beside_log) = run(Some(beside()));
    // Wall times are not compared: tests beside this one change the system timer's resolution.
    assert!(inline >= (PREPARE + HOLD) * FRAMES as u32);
    let _ = beside_time;
    // Inline nothing overlaps: each frame is prepared after the last frame's Present.
    let inline_at = |what: String| inline_log.iter().position(|s| *s == what).unwrap();
    for frame in 1..FRAMES {
        assert!(inline_at(format!("present {}", frame - 1)) < inline_at(format!("prepare {frame}")));
    }
    let presents = |log: &[String]| log.iter().filter(|s| s.starts_with("present")).cloned().collect::<Vec<_>>();
    assert_eq!(presents(&beside_log), presents(&inline_log), "presents out of frame order");
    // Rule 2: every frame's recording comes after the last frame's Present, and its preparing
    // began before that Present (the overlap).
    let at = |what: String| beside_log.iter().position(|s| *s == what).unwrap();
    for frame in 1..FRAMES {
        assert!(at(format!("present {}", frame - 1)) < at(format!("record {frame}")), "{beside_log:?}");
        assert!(at(format!("prepare {frame}")) < at(format!("present {}", frame - 1)), "{beside_log:?}");
    }
}

#[test]
fn the_switch_is_off_by_default() {
    assert!(!ON.get_bool());
    assert!(!wanted());
}
