use super::*;
use crate::camera::Derived;

/// The line [`spot`] writes (`tests/test_dev_trainer.py` reads it from here).
pub const SAMPLE_SPOT: &str = "spot: pos=-1293.50,400.25,1.90 heading=90.0 cam_pos=-1290.10,397.00,3.10 cam_rot=-5.2,87.5 fov=33.4 at=2026-11-29T12:34:56Z build=e8ad5612";

fn spot() -> Spot {
    Spot {
        pos: [-1293.5, 400.25, 1.9],
        heading: Some(90.0),
        cam_pos: Some([-1290.1, 397.0, 3.1]),
        cam_rot: Some([-5.2, 87.5]),
        fov: Some(33.4),
        at: Some("2026-11-29T12:34:56Z".into()),
        build: Some("e8ad5612".into()),
        needs: Default::default(),
    }
}

#[test]
fn the_line_is_the_documented_format() {
    assert_eq!(spot().line(), SAMPLE_SPOT);
    let mut s = Spot {
        pos: [1.0, 2.0, 3.0],
        ..Spot::default()
    };
    s.needs = [
        "find-heading".into(),
        "VICTORY_TRAINER_CAMERA=1".into(),
        String::new(),
    ];
    assert_eq!(
        s.line(),
        "spot: pos=1.00,2.00,3.00 heading=?(needs:find-heading) cam_pos=?(needs:VICTORY_TRAINER_CAMERA=1) cam_rot=?(needs:?) fov=?(needs:?)"
    );
}

#[test]
fn lines_parse_back_to_the_same_spot() {
    let s = spot();
    let back = parse(&s.line()).expect("parses");
    assert_eq!(back.line(), s.line());
    assert_eq!(back.pos, s.pos);
    assert_eq!(back.cam_rot, s.cam_rot);
    let partial =
        parse("spot: pos=1,2,3 heading=?(needs:find-heading) cam_rot=0.0,180.0 fov=?(needs:x)")
            .unwrap();
    assert_eq!(partial.heading, None);
    assert_eq!(
        partial.go_heading(),
        Some(180.0),
        "the camera's yaw when no heading"
    );
    assert_eq!(
        parse("pos=1,2,3").unwrap().pos,
        [1.0, 2.0, 3.0],
        "the spot: word is optional"
    );
    assert!(parse("heading=4").is_err(), "pos is required");
    assert!(parse("pos=1,2").is_err());
    assert!(parse("pos=1,2,3 fov=wide").is_err());
    let logged = "2026-11-29T00:00:00Z INFO victory_gpu::modmenu::spot: mod menu: spot 3 saved to C:/x: spot: pos=5,6,7";
    assert_eq!(
        parse(logged).unwrap().pos,
        [5.0, 6.0, 7.0],
        "a log line works too"
    );
}

#[test]
fn spots_resolve_by_number_last_or_line() {
    let text = "spot: pos=1,1,1\nnot a spot\nspot: pos=2,2,2 heading=10\n\nspot: pos=3,3,3\n";
    let file = || Ok(text.to_string());
    assert_eq!(resolve("1", file).unwrap().pos, [1.0; 3]);
    assert_eq!(resolve("2", file).unwrap().heading, Some(10.0));
    assert_eq!(resolve("last", file).unwrap().pos, [3.0; 3]);
    assert_eq!(resolve("-1", file).unwrap().pos, [3.0; 3]);
    assert_eq!(resolve("-3", file).unwrap().pos, [1.0; 3]);
    assert!(resolve("4", file).unwrap_err().contains("holds 3 spots"));
    assert!(resolve("0", file).is_err());
    assert!(resolve("-4", file).is_err());
    let no_file = || Err::<String, String>("missing".into());
    assert_eq!(
        resolve("pos=9,9,9", no_file).unwrap().pos,
        [9.0; 3],
        "a line needs no file"
    );
    assert_eq!(resolve("2", no_file).unwrap_err(), "missing");
}

#[test]
fn the_file_is_appended_and_numbered() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("victory").join("spots.txt");
    assert_eq!(append(&f, &spot().line()).unwrap(), 1);
    assert_eq!(append(&f, "spot: pos=1,2,3").unwrap(), 2);
    let text = std::fs::read_to_string(&f).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert_eq!(spots(&text)[0], parse(&spot().line()).unwrap());
    assert_eq!(
        file_from(|k| (k == "LOCALAPPDATA").then(|| "C:/L".into())),
        Some(
            std::path::PathBuf::from("C:/L")
                .join("victory")
                .join("spots.txt")
        )
    );
    assert_eq!(
        file_from(|k| match k {
            FILE_VAR => Some("D:/s.txt".into()),
            _ => Some("C:/L".into()),
        }),
        Some("D:/s.txt".into())
    );
}

#[test]
fn rotation_is_on_the_heading_circle() {
    let r = |v| {
        let [p, y] = rotation(v);
        [(p * 10.0).round() / 10.0, (y * 10.0).round() / 10.0]
    };
    assert_eq!(r([0.0, 1.0, 0.0]), [0.0, 0.0], "north");
    assert_eq!(
        r([-1.0, 0.0, 0.0]),
        [0.0, 90.0],
        "west is 90 as the heading"
    );
    assert_eq!(r([0.0, -1.0, 0.0]), [0.0, 180.0]);
    assert_eq!(r([1.0, 0.0, 0.0]), [0.0, 270.0]);
    assert_eq!(r([0.0, 1.0, 1.0]), [45.0, 0.0], "up is positive");
    // The camera found in batch 5 (train_b5b_fg): forward -0.353,-0.935,-0.043.
    let [p, y] = rotation([-0.3529639, -0.9346391, -0.043202046]);
    assert!(
        (p + 2.48).abs() < 0.05 && (y - 159.3).abs() < 0.1,
        "{p} {y}"
    );
    for pr in [[-30.0f32, 10.0], [12.5, 200.0], [0.0, 359.0]] {
        let back = rotation(direction(pr));
        assert!(
            (back[0] - pr[0]).abs() < 1e-3 && (back[1] - pr[1]).abs() < 1e-3,
            "{pr:?} {back:?}"
        );
    }
}

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

#[test]
fn the_camera_position_is_the_triple_it_looks_at_the_player_from() {
    let player = [-1293.5f32, 400.25, 1.9];
    let forward = direction([-10.0, 0.0]);
    // 4 m behind the player (south), 0.7 m up: looks north and a little down at the player.
    let cam = [-1293.5f32, 396.25, 2.6];
    let mut record = floats(&[1.0, 0.0, 0.0, 0.5, 0.25]);
    record.extend(floats(&player));
    record.extend(floats(&[7.0, 7.0]));
    record.extend(floats(&cam));
    // A triple ahead of the player (behind it from the camera) does not pass.
    let b0 = floats(&[-1293.5, 404.25, 2.6, 0.0]);
    let found = candidates(&[("record", &record), ("b0", &b0)], player, forward);
    let best = found.first().expect("found");
    assert_eq!((best.src, best.off, best.stride), ("record", 40, 4));
    assert_eq!(best.pos, cam);
    assert!(
        (best.dist - 4.06).abs() < 0.01 && best.angle < 1.0,
        "{best:?}"
    );
    assert!(found.iter().all(|c| c.src == "record"), "{found:?}");
    assert!(
        found.iter().all(|c| c.pos != player),
        "the player's own position is too near"
    );
    // A matrix column (translation at stride 16).
    let mut m = vec![0f32; 16];
    (m[3], m[7], m[11]) = (cam[0], cam[1], cam[2]);
    let column = floats(&m);
    let found = candidates(&[("b0", &column)], player, forward);
    assert_eq!((found[0].off, found[0].stride), (12, 16));
    assert!(candidates(&[("b0", &floats(&[0.0; 32]))], player, forward).is_empty());
}

fn derived(forward: [f32; 3], fov_y: f32) -> Derived {
    Derived {
        forward,
        fov_y,
        ..Derived::default()
    }
}

#[test]
fn a_spot_is_composed_from_the_frame_or_says_what_it_needs() {
    let pos = [10.0, 20.0, 5.0];
    let (s, logs) = compose(pos, None, "find-heading", None, None, false);
    assert_eq!(
        s.line(),
        "spot: pos=10.00,20.00,5.00 heading=?(needs:find-heading) cam_pos=?(needs:VICTORY_TRAINER_CAMERA=1) cam_rot=?(needs:VICTORY_TRAINER_CAMERA=1) fov=?(needs:VICTORY_TRAINER_CAMERA=1)"
    );
    assert!(logs.is_empty());
    let forward = direction([0.0, 90.0]);
    let latest = derived(forward, 0.5829);
    let (s, _) = compose(pos, Some(91.0), "", None, Some(latest), true);
    assert_eq!(s.cam_rot.map(|r| r[1].round()), Some(90.0));
    assert_eq!(s.fov.map(|f| (f * 10.0).round() / 10.0), Some(33.4));
    assert_eq!(s.cam_pos, None, "no frame bytes: no position");
    assert!(s.line().contains("cam_pos=?(needs:camera-position-search)"));
    let cam = [14.0, 20.0, 5.5];
    let raw = Raw {
        frame: 7,
        record: floats(&[0.0, cam[0], cam[1], cam[2]]),
        constants: Vec::new(),
        sources: [0x100, 0x200],
        camera: Some(latest),
        valid: true,
    };
    let (s, logs) = compose(pos, Some(91.0), "", Some(&raw), None, true);
    assert_eq!(s.cam_pos, Some(cam));
    assert!(
        logs[0].starts_with("spot camera position record+0x4 stride 4 at 14.00,20.00,5.50"),
        "{logs:?}"
    );
    let empty = Raw {
        record: floats(&[1234.5, 0.5]),
        ..raw
    };
    let (s, logs) = compose(pos, None, "find-heading", Some(&empty), None, true);
    assert!(
        s.line()
            .contains("cam_pos=?(needs:camera-position-not-in-view-constants)")
    );
    assert!(logs[0].contains("record floats 0x0=1234.50;"), "{logs:?}");
}

#[test]
fn utc_dates() {
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(utc(1_796_041_696), "2026-11-30T12:28:16Z");
}
