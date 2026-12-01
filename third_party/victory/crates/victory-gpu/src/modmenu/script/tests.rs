use super::*;
use crate::menu::model::{Applied, Apply, Info, SetError};
use crate::modmenu::model::{
    Effect, NATIVE_CLOCK_HOURS, NATIVE_CLOCK_MINUTES, NATIVE_GET_ENTITY_COORDS,
    NATIVE_PLAYER_PED_ID, OPTIONS,
};
use crate::modmenu::teleport::pack;

/// The model the script sets: takes a value only for a shipped trainer row that accepts it, and
/// records the sets in order.
#[derive(Default)]
struct Rows {
    sets: Vec<(String, String)>,
}

impl MenuModel for Rows {
    fn infos(&self) -> &[Info] {
        &[]
    }
    fn get(&self, _: &str) -> Option<String> {
        None
    }
    fn launched(&self, _: &str) -> Option<String> {
        None
    }
    fn apply_of(&self, _: &str) -> Apply {
        Apply::Live
    }
    fn set(&mut self, name: &str, value: &str) -> Result<Applied, SetError> {
        let o = OPTIONS
            .iter()
            .find(|o| o.info.name == name)
            .ok_or_else(|| SetError::Unknown(name.into()))?;
        if !victory_core::settings::valid(o.info.kind, value)
            || matches!(o.effect, Effect::Status(_) | Effect::Read { .. })
        {
            return Err(SetError::Invalid {
                name: name.into(),
                value: value.into(),
            });
        }
        self.sets.push((name.into(), value.into()));
        Ok(Applied::Now)
    }
    fn pending_restart(&self) -> Vec<&'static str> {
        Vec::new()
    }
    fn save(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A game world: the player at `pos`, a clock, a weather, and the finds the test gives.
struct Fake {
    has: [bool; 9],
    started: Vec<usize>,
    pos: [f32; 3],
    landed: Option<([f32; 3], [f32; 3])>,
    paused: bool,
    saved: usize,
    /// Minutes into the day, and the weather's hash.
    time: u64,
    weather: u32,
    heading: Option<f32>,
    weapon: Option<u32>,
    seated: bool,
    ped_line: Option<String>,
    spawn_line: Option<String>,
    /// Finder stages that run but find nothing.
    nothing: Vec<usize>,
    spot: Option<Result<String, String>>,
    /// `cam=` steps handed to the pin, and the pin's answer.
    cams: Vec<super::super::campin::Step>,
    cam_line: Option<Result<String, String>>,
    /// The spawn reports its outcome once seated (`vehicle_settled`).
    early: bool,
}

impl Fake {
    fn new(has: [bool; 9]) -> Self {
        Fake {
            has,
            started: Vec::new(),
            pos: [10.0, 20.0, 30.0],
            landed: None,
            paused: false,
            saved: 0,
            time: 22 * 60,
            weather: weather::joaat("CLEAR"),
            heading: None,
            weapon: None,
            seated: false,
            ped_line: None,
            spawn_line: None,
            nothing: Vec::new(),
            spot: None,
            cams: Vec::new(),
            cam_line: None,
            early: false,
        }
    }

    fn call(&self, h: u64, _: &[u64]) -> Option<[u64; 4]> {
        match h {
            NATIVE_PLAYER_PED_ID => Some([5, 6, 0, 0]),
            NATIVE_GET_ENTITY_COORDS => {
                let [a, b] = pack(self.pos);
                Some([a, b, 0, 0])
            }
            NATIVE_CLOCK_HOURS => Some([self.time / 60, 0, 0, 0]),
            NATIVE_CLOCK_MINUTES => Some([self.time % 60, 0, 0, 0]),
            weather::NATIVE_WEATHER_NEXT => Some([u64::from(self.weather), 0, 0, 0]),
            NATIVE_HEALTH | NATIVE_MAX_HEALTH => Some([130, 0, 0, 0]),
            _ => None,
        }
    }

    /// What the rows would have done this tick.
    fn apply(&mut self, set: &(String, String)) {
        match set.0.as_str() {
            "MOD_TP_TO" => {
                let to = parse_xyz(&set.1).unwrap();
                self.pos = to;
                self.landed = Some((to, to));
            }
            "MOD_CLOCK_FREEZE" => self.paused = set.1 == "on",
            "MOD_CLOCK_SET_TIME" => {
                let (h, m) = parse_hhmm(&set.1).unwrap();
                self.time = u64::from(h) * 60 + u64::from(m);
            }
            "MOD_WEATHER" => self.weather = weather::joaat(&set.1),
            "MOD_HEADING" if self.has[6] => {
                self.heading = Some(set.1.parse::<f32>().unwrap().rem_euclid(360.0));
                self.ped_line = Some("heading set".into());
            }
            "MOD_WEAPON_GIVE" if self.has[7] => {
                let all = set.1 == "all";
                self.weapon = if all {
                    Some(weather::joaat("WEAPON_BAT"))
                } else {
                    ped::weapon_hash(&set.1)
                };
                self.ped_line = Some(format!("weapons given {}", set.1));
            }
            "MOD_WEAPON_GIVE" => self.ped_line = Some("weapons not given: run Find weapon".into()),
            "MOD_VEHICLE_SPAWN" => {
                self.spawn_line = Some("vehicle spawned Test Car at 0,0,0".into())
            }
            "MOD_SEAT" if self.has[8] => {
                self.seated = true;
                self.ped_line = Some("seated in Test Car".into());
            }
            "MOD_SEAT" => self.ped_line = Some("not seated: run Find seat".into()),
            "MOD_SPOT_SAVE" => {
                let [x, y, z] = self.pos;
                self.spot = Some(Ok(format!("#1 spot: pos={x:.2},{y:.2},{z:.2}")));
            }
            r => {
                if let Some(i) = STAGE_ROWS.iter().position(|s| *s == r) {
                    self.started.push(i);
                    self.has[i] = !self.nothing.contains(&i);
                }
            }
        }
    }
}

impl World for Fake {
    fn has(&self, stage: usize) -> bool {
        self.has[stage]
    }
    fn stage_done(&self, stage: usize) -> bool {
        self.started.contains(&stage)
    }
    fn save_finds(&mut self) -> String {
        self.saved += 1;
        "saved".into()
    }
    fn landed(&mut self) -> Option<([f32; 3], [f32; 3])> {
        self.landed.take()
    }
    fn spawn_line(&mut self) -> Option<String> {
        self.spawn_line.take()
    }
    fn ped_line(&mut self) -> Option<String> {
        self.ped_line.take()
    }
    fn heading(&self, _: &mut Native) -> Option<f32> {
        self.heading
    }
    fn weapon(&self, _: &mut Native) -> Option<u32> {
        self.weapon
    }
    fn in_vehicle(&self, _: &mut Native) -> Option<(String, [f32; 3])> {
        self.seated.then(|| ("Test Car".into(), self.pos))
    }
    fn wanted(&self, _: &mut Native) -> Option<i32> {
        None
    }
    fn armour(&self, _: &mut Native) -> Option<i32> {
        None
    }
    fn paused(&self) -> bool {
        self.paused
    }
    fn invincible(&self) -> Option<bool> {
        None
    }
    fn spawned(&self) -> Option<(u32, [u64; 2])> {
        None
    }
    fn spot_written(&mut self) -> Option<Result<String, String>> {
        self.spot.take()
    }
    fn cam(&mut self, step: &super::super::campin::Step) {
        self.cams.push(step.clone());
        self.cam_line = match step {
            super::super::campin::Step::Off => None,
            _ => Some(Ok("pinned at cam=1".into())),
        };
    }
    fn cam_line(&mut self) -> Option<Result<String, String>> {
        self.cam_line.take()
    }
    fn vehicle_settled(&self, _: &Action) -> bool {
        self.early && self.seated
    }
}

/// Runs `script` for `ticks` game ticks of 0.1 s from world entry; the log and the rows set.
fn run(script: &str, fake: &mut Fake, ticks: usize) -> (Vec<String>, Vec<(String, String)>) {
    run_with(script, fake, ticks, true)
}

/// [`run`], with the probing finders allowed or not.
fn run_with(
    script: &str,
    fake: &mut Fake,
    ticks: usize,
    probe: bool,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut runner = Runner::new(parse(script).unwrap());
    runner.probe = probe;
    let mut rows = Rows::default();
    let mut log = Vec::new();
    for t in 0..ticks {
        let now = Now {
            world: Some(t as f64 * 0.1),
            launch: 30.0 + t as f64 * 0.1,
        };
        let before = rows.sets.len();
        let snapshot = Fake {
            has: fake.has,
            started: fake.started.clone(),
            pos: fake.pos,
            landed: None,
            paused: fake.paused,
            saved: 0,
            time: fake.time,
            weather: fake.weather,
            ..Fake::new(fake.has)
        };
        let mut call = |h: u64, a: &[u64]| snapshot.call(h, a);
        runner.tick(now, &mut rows, &mut call, fake, &mut |l| log.push(l));
        for s in rows.sets[before..].to_vec() {
            fake.apply(&s);
        }
    }
    (log, rows.sets)
}

#[test]
fn scripts_parse_into_steps_with_their_times() {
    let s = parse(
        "teleport=-1293.0,399.8,1.9,90@5; time=22:30@6s;weather=clear@launch+90;state@every=30;\
         vehicle=0x39da2754@7;invincible=1;wanted=0;health=full;where;weapon=all;teleport=diner",
    )
    .unwrap();
    assert_eq!(s.len(), 11);
    assert_eq!(
        s[0].action,
        Action::Teleport {
            to: [-1293.0, 399.8, 1.9],
            heading: Some(90.0)
        }
    );
    assert_eq!(s[0].when, When::World(5.0));
    assert_eq!(
        (s[1].action.clone(), s[1].when),
        (Action::Time(22, 30), When::World(6.0))
    );
    assert_eq!(s[2].action, Action::Weather("CLEAR".into()));
    assert_eq!(s[2].when, When::Launch(90.0));
    assert_eq!(
        (s[3].action.clone(), s[3].when),
        (Action::State, When::Every(30.0))
    );
    assert_eq!(s[4].action, Action::Vehicle("0x39da2754".into()));
    assert_eq!(s[5].when, When::World(0.0), "no @ is world entry");
    assert_eq!(s[6].action, Action::Wanted(0));
    assert_eq!(s[9].action, Action::Weapon("all".into()));
    assert_eq!(
        s[10].action,
        Action::Teleport {
            to: [-1293.0, 399.8, 1.9],
            heading: None
        },
        "a named place"
    );
    assert_eq!(
        parse("teleport=shack").unwrap()[0].action,
        Action::Placeholder("shack")
    );
    assert_eq!(parse(" ; ;").unwrap(), Vec::new());
    for (bad, says) in [
        ("fly=1", "no such action"),
        ("time=25:00", "want hh:mm"),
        ("teleport=1,2", "want x,y,z"),
        ("teleport=atlantis", "no such place"),
        ("weather=sunshine", "not a weather"),
        ("wanted=6", "want 0 to 5"),
        ("teleport=1,2,3@every=5", "only state and where repeat"),
        ("state@-3", "want seconds"),
        ("state=1", "takes no value"),
        ("health=half", "want full"),
        ("exit@every=5", "only state and where repeat"),
        ("exit=1", "takes no value"),
    ] {
        let e = parse(bad).unwrap_err();
        assert!(e.contains(says), "{bad}: {e}");
    }
}

#[test]
fn every_action_sets_shipped_rows_or_says_what_is_missing() {
    let actions = [
        "teleport=1,2,3",
        "teleport=prison",
        "time=06:05",
        "freeze=0",
        "weather=EXTRASUNNY",
        "weather=next",
        "vehicle=adder",
        "vehicle=found",
        "invincible=1",
        "invincible=0",
        "wanted=3",
        "health=full",
        "where",
        "state",
        "weapon=all",
        "weapon=pistol",
        "heading=90",
        "teleport=1,2,3,180",
        "waypoint",
        "place=dock",
        "lastvehicle",
        "gospot=2",
        "savespot=1",
        "marker=1,2,3",
        "direct=god:on",
        "direct=heal",
        "direct=wanted:0",
        "direct=never:off",
    ];
    for a in actions {
        let step = &parse(a).unwrap()[0];
        let mut model = Rows::default();
        for (row, value) in rows(&step.action).unwrap() {
            assert!(model.set(row, &value).is_ok(), "{a}: {row}={value}");
        }
    }
    for (a, says) in [
        ("camera=behind", "camera finder"),
        ("teleport=bridge", "placeholder"),
    ] {
        let e = rows(&parse(a).unwrap()[0].action).unwrap_err();
        assert!(e.contains(says), "{a}: {e}");
    }
    for a in ["direct=god", "direct=wanted:6", "direct=fly", "place=bridge", "gospot=4"] {
        assert!(parse(a).is_err(), "{a}");
    }
    for (i, row) in STAGE_ROWS.iter().enumerate() {
        assert!(
            Rows::default().set(row, "run").is_ok(),
            "{}",
            STAGE_NAMES[i]
        );
    }
    assert_eq!(finder::STAGES, &STAGE_NAMES[..6]);
}

#[test]
fn steps_run_in_order_and_failures_say_why() {
    let mut fake = Fake::new([true; 9]);
    let (log, sets) = run(
        "state@0;teleport=1,2,3@1;weapon=all@1;teleport=marsh_airboat@1;time=22:00@2;weather=clear@2;where@3",
        &mut fake,
        80,
    );
    let script: Vec<&String> = log.iter().filter(|l| !l.contains("finders at_s")).collect();
    assert!(
        script[0].starts_with("trainer state: at_s=0.0 "),
        "{}",
        script[0]
    );
    assert!(
        script[1].starts_with("trainer script: teleport=1,2,3 ok at_s=")
            && script[1].contains("landed 1.00,2.00,3.00, 0.00 m off"),
        "{}",
        script[1]
    );
    assert!(
        script[2].starts_with("trainer script: weapon=all ok at_s=")
            && script[2].contains("weapons given all"),
        "{}",
        script[2]
    );
    assert!(
        script[3].contains("teleport=marsh_airboat failed")
            && script[3].contains("no coordinates yet")
    );
    assert!(
        script[4].starts_with("trainer script: time=22:00 ok")
            && script[4].contains("reads 22:00, frozen=1"),
        "{}",
        script[4]
    );
    assert!(
        script[5].starts_with("trainer script: weather=clear ok")
            && script[5].contains("reads CLEAR")
    );
    assert!(
        script[6].starts_with("trainer where: at_s="),
        "{}",
        script[6]
    );
    assert!(
        script[7].contains("trainer script: where ok") && script[7].contains("pos=1.00,2.00,3.00")
    );
    assert_eq!(script.len(), 8);
    let sets: Vec<String> = sets.iter().map(|(r, v)| format!("{r}={v}")).collect();
    assert_eq!(
        sets,
        [
            "MOD_TP_TO=1,2,3",
            "MOD_WEAPON_GIVE=all",
            "MOD_CLOCK_FREEZE=off",
            "MOD_CLOCK_SET_TIME=22:00",
            "MOD_CLOCK_FREEZE=on",
            "MOD_WEATHER=CLEAR",
            "MOD_TP_WHERE=log",
        ]
    );
    assert_eq!(fake.saved, 0, "nothing to find, nothing saved");
}

#[test]
fn missing_finds_run_their_finders_first_and_are_saved() {
    let mut fake = Fake::new([false, true, false, true, true, true, true, true, true]);
    let (log, sets) = run("teleport=prison@0;weather=foggy@0", &mut fake, 60);
    assert!(
        log[0].contains("cached none; to run teleport,weather"),
        "{}",
        log[0]
    );
    assert_eq!(sets[0], ("MOD_TP_FIND".into(), "run".into()));
    assert_eq!(sets[1].0, "MOD_TP_TO", "each finder just before its step");
    assert_eq!(sets[2], ("MOD_WEATHER_FIND".into(), "run".into()));
    let i = |s: &str| {
        log.iter()
            .position(|l| l.contains(s))
            .unwrap_or_else(|| panic!("{s} in {log:?}"))
    };
    assert!(i("finder teleport started") < i("finder teleport done"));
    assert!(i("finder teleport done") < i("finder weather started"));
    assert!(i("finds saved") < i("teleport=prison ok"));
    assert!(
        log[i("script: weather=foggy")].contains("ok")
            && log[i("script: weather=foggy")].contains("reads FOGGY")
    );
    assert_eq!(fake.saved, 2, "saved after each finder");
}

#[test]
fn a_finder_that_finds_nothing_fails_the_steps_that_need_it() {
    struct Empty(Fake);
    let mut fake = Fake::new([false; 9]);
    fake.has = [false; 9];
    let mut runner = Runner::new(parse("wanted=0@0").unwrap());
    runner.probe = true;
    let mut rows = Rows::default();
    let mut log = Vec::new();
    let mut e = Empty(fake);
    for t in 0..40 {
        let now = Now {
            world: Some(t as f64 * 0.1),
            launch: t as f64,
        };
        let before = rows.sets.len();
        let mut call = |_: u64, _: &[u64]| None;
        runner.tick(now, &mut rows, &mut call, &mut e.0, &mut |l| log.push(l));
        for s in rows.sets[before..].to_vec() {
            if let Some(i) = STAGE_ROWS.iter().position(|r| *r == s.0) {
                e.0.started.push(i);
            }
        }
    }
    assert!(
        log.iter()
            .any(|l| l.contains("finder stats done") && l.contains("found nothing")),
        "{log:?}"
    );
    let last = log.last().unwrap();
    assert!(
        last.starts_with("trainer script: wanted=0 failed")
            && last.contains("not found: health, armour and wanted setters (Find stats)"),
        "{last}"
    );
}

/// The line `tests/test_dev_trainer.py` parses: keep the two in step.
pub const SAMPLE_STATE: &str = "trainer state: at_s=42.5 launch_s=75.0 pos=-1293.00,399.80,1.90 \
heading=90.0 time=22:30 paused=1 weather=CLEAR health=130/130 \
armor=?(needs:find-stats-armour-getter) wanted=0 invincible=?(needs:find-invincible) \
vehicle=?(needs:ped-vehicle-getter) vehicle_pos=?(needs:ped-vehicle-getter) spawned=none \
spawned_pos=none weapon=WEAPON_PISTOL weapons=?(needs:has-weapon-getter) interior=?(needs:interior-getter) \
camera=?(needs:camera-getter)";

#[test]
fn the_state_line_has_every_field_and_names_what_it_cannot_read() {
    let s = State {
        at_s: Some(42.5),
        launch_s: 75.0,
        pos: Some([-1293.0, 399.8, 1.9]),
        time: Some((22, 30)),
        paused: true,
        weather: Some("CLEAR".into()),
        health: Some((130, 130)),
        armor: None,
        wanted: Some(0),
        invincible: None,
        spawned: None,
        heading: Some(90.0),
        weapon: Some(weather::joaat("WEAPON_PISTOL")),
        vehicle: None,
    };
    assert_eq!(s.line(), SAMPLE_STATE);
    let before = State {
        at_s: None,
        ..State::default()
    };
    assert!(
        before.line().starts_with(
            "trainer state: at_s=?(needs:world-entry) launch_s=0.0 pos=?(needs:player)"
        )
    );
    let car = State {
        spawned: Some(("Pegassi Zentorno".into(), Some([1.0, 2.0, 3.0]))),
        ..s
    };
    assert!(
        car.line()
            .contains(" spawned=Pegassi_Zentorno spawned_pos=1.00,2.00,3.00 ")
    );
}

#[test]
fn a_state_read_live_fills_what_the_natives_give() {
    let mut fake = Fake::new([true; 9]);
    fake.paused = true;
    let snapshot = Fake::new([true; 9]);
    let mut call = |h: u64, a: &[u64]| snapshot.call(h, a);
    let s = State::read(Some(1.0), 2.0, &mut call, &fake);
    assert_eq!(s.pos, Some([10.0, 20.0, 30.0]));
    assert_eq!(s.time, Some((22, 0)));
    assert_eq!(s.weather.as_deref(), Some("CLEAR"));
    assert_eq!(s.health, Some((130, 130)));
    assert!(s.paused);
}

/// What `dev.py trainer-state --script` and `--trainer-from` make of [`SAMPLE_STATE`]
/// (`tests/test_dev_trainer.py` checks it): keep the two in step.
pub const SCRIPT_FROM_SAMPLE: &str =
    "teleport=-1293.00,399.80,1.90,90@5;time=22:30@5;weather=CLEAR@5;state@5";

#[test]
fn a_state_line_round_trips_through_a_script() {
    let mut fake = Fake::new([true; 9]);
    let (log, _) = run(SCRIPT_FROM_SAMPLE, &mut fake, 120);
    let line = log
        .iter()
        .find(|l| l.starts_with("trainer state: "))
        .unwrap_or_else(|| panic!("{log:?}"));
    let words = |l: &str| -> Vec<String> {
        l.split(' ')
            .filter(|w| {
                ["pos=", "heading=", "time=", "paused=", "weather="]
                    .iter()
                    .any(|k| w.starts_with(k))
            })
            .map(String::from)
            .collect()
    };
    assert_eq!(words(line), words(SAMPLE_STATE), "{line}");
    assert_eq!(words(line).len(), 5);
}

#[test]
fn the_operators_first_script_parses() {
    // AnyXboxX-coord/modmenu/plans/trainer_script_b1.toml.
    let s = parse(B1).unwrap();
    assert_eq!(s.len(), 31);
    let runner = Runner::new(s);
    assert_eq!((runner.steps.len(), runner.every.len()), (30, 1));
    for step in &runner.steps {
        if !matches!(step.action, Action::Camera(_)) {
            rows(&step.action).unwrap_or_else(|e| panic!("{}: {e}", step.text));
        }
    }
}

/// The operator's first open-world check (keep `trainer_script_b1.toml` in step).
pub const B1: &str = "state@3;teleport=prison@5;state@8;where@8;\
heading=90@10;state@11;teleport=diner@12;state@15;teleport=-1293.0,399.8,1.9,180@16;state@18;\
time=22:00@18;state@21;weather=CLEAR@22;state@25;health=full@26;wanted=0@27;invincible=1@28;\
state@30;weapon=pistol@31;state@32;weapon=all@33;state@34;vehicle=found@35;state@40;\
vehicle=adder@42;state@50;camera=behind@51;teleport=prison@52;state@55;where@56;state@every=60";

#[test]
fn heading_weapons_and_the_seat_run_and_read_back() {
    let mut fake = Fake::new([true; 9]);
    let (log, sets) = run(
        "teleport=1,2,3,370@0;heading=45@1;weapon=pistol@1;vehicle=found@1;state@2",
        &mut fake,
        600,
    );
    let line = |s: &str| {
        log.iter()
            .find(|l| l.contains(s))
            .unwrap_or_else(|| panic!("{s} in {log:?}"))
            .clone()
    };
    assert!(
        line("teleport=1,2,3,370 ").contains(" ok ")
            && line("teleport=1,2,3,370 ").contains("heading reads 10.0")
    );
    assert!(line("heading=45 ").contains(" ok ") && line("heading=45 ").contains("reads 45.0"));
    assert!(line("weapon=pistol ").contains(" ok "));
    let car = line("vehicle=found ");
    assert!(
        car.contains(" ok ") && car.contains("in Test Car: seated in Test Car"),
        "{car}"
    );
    let state = line("trainer state: ");
    assert!(
        state.contains(" heading=45.0 ") && state.contains(" weapon=WEAPON_PISTOL "),
        "{state}"
    );
    assert!(
        state.contains(" vehicle=Test_Car vehicle_pos=1.00,2.00,3.00 "),
        "{state}"
    );
    let rows: Vec<&str> = sets.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(
        rows,
        [
            "MOD_TP_TO",
            "MOD_HEADING",
            "MOD_HEADING",
            "MOD_WEAPON_GIVE",
            "MOD_VEHICLE_NAME",
            "MOD_VEHICLE_SPAWN",
            "MOD_SEAT"
        ]
    );
}

#[test]
fn without_a_seat_native_the_vehicle_still_spawns_and_says_why_it_is_empty() {
    let mut has = [true; 9];
    has[8] = false;
    let mut fake = Fake::new(has);
    fake.nothing.push(8);
    let (log, _) = run("vehicle=found@0", &mut fake, 600);
    let car = log.iter().find(|l| l.contains("vehicle=found ")).unwrap();
    assert!(
        car.contains(" failed ")
            && car.contains("vehicle spawned Test Car")
            && car.contains("not seated: run Find seat"),
        "{car}"
    );
}

#[test]
fn a_vehicle_step_ends_once_seated_with_vehicle_early_and_waits_its_settle_without() {
    let ok_by = |early: bool, ticks: usize| {
        let mut fake = Fake::new([true; 9]);
        fake.early = early;
        let (log, _) = run("vehicle=found@0;state@0", &mut fake, ticks);
        log.iter()
            .any(|l| l.contains("vehicle=found ok") && l.contains("seated in Test Car"))
            && log.iter().any(|l| l.starts_with("trainer state:"))
    };
    assert!(
        ok_by(true, 30),
        "made and seated: the step and the next end within a few ticks"
    );
    assert!(
        !ok_by(false, 300),
        "the fixed settle (LOAD_TICKS * 6) still holds without it"
    );
    assert!(ok_by(false, 400));
}

#[test]
fn probing_finders_run_only_when_allowed() {
    let mut has = [true; 9];
    has[1] = false;
    let (log, sets) = run_with("wanted=0@0", &mut Fake::new(has), 40, false);
    assert!(sets.is_empty(), "{sets:?}");
    assert!(
        log[0].contains("probing, not run without VICTORY_TRAINER_PROBE=1: stats"),
        "{}",
        log[0]
    );
    assert!(
        log[1].starts_with("trainer script: wanted=0 failed")
            && log[1].contains("runs only with VICTORY_TRAINER_PROBE=1"),
        "{}",
        log[1]
    );
    let (_, sets) = run_with("wanted=0@0", &mut Fake::new(has), 40, true);
    assert_eq!(sets[0], ("MOD_FIND_STATS".into(), "run".into()));
    assert_eq!(
        PROBING.map(|i| STAGE_NAMES[i]),
        ["stats", "vehicle", "god", "heading", "weapon", "seat"]
    );
}

#[test]
fn a_fully_cached_script_starts_its_first_step_on_time() {
    let mut fake = Fake::new([true; 9]);
    let (log, sets) = run("teleport=diner@2;weather=CLEAR@2", &mut fake, 60);
    assert!(
        log[0].contains("cached teleport,weather; to run none"),
        "{}",
        log[0]
    );
    assert!(!log.iter().any(|l| l.contains("finder ")), "{log:?}");
    let tp = log
        .iter()
        .find(|l| l.contains("teleport=diner ok"))
        .unwrap();
    assert!(
        tp.contains("at_s=3.2"),
        "set at 2.0, read back after the settle: {tp}"
    );
    assert_eq!(sets[0].0, "MOD_TP_TO");
}

#[test]
fn the_round_18_operator_scripts_parse_and_map_to_rows() {
    // AnyXboxX-coord/modmenu/plans/trainer_script_b2.toml and trainer_probe_b2.toml.
    for script in [
        "state@3;teleport=diner@5;state@8;where@8;weather=CLEAR@10;state@12;time=22:00@14;state@16;\
         vehicle=found@18;state@24;teleport=prison@40;state@44;where@45;state@every=60",
        "teleport=diner@5;state@8;heading=90@10;state@12;teleport=-1293.0,399.8,1.9,180@14;state@16;\
         weapon=pistol@18;state@20;health=full@22;wanted=0@23;state@25;vehicle=found@27;state@35;\
         teleport=prison@50;state@54",
    ] {
        for step in parse(script).unwrap() {
            rows(&step.action).unwrap_or_else(|e| panic!("{}: {e}", step.text));
        }
    }
}

#[test]
fn spot_saves_and_spot_lines_go_back_with_the_heading_or_the_camera_yaw() {
    let mut fake = Fake::new([true; 9]);
    let (log, sets) = run(
        "spot@0;spot=spot: pos=1,2,3 heading=?(needs:find-heading) cam_pos=?(needs:x) cam_rot=-5.0,200.0 fov=33.4 at=2026-11-29T12:00:00Z build=abc@1;\
         spot=pos=4,5,6 heading=10 cam_rot=0,90@2;state@3",
        &mut fake,
        300,
    );
    let line = |s: &str| {
        log.iter()
            .find(|l| l.starts_with(s))
            .unwrap_or_else(|| panic!("{s} in {log:?}"))
            .clone()
    };
    let saved = line("trainer script: spot ok");
    assert!(saved.contains("(#1 spot: pos=10.00,20.00,30.00)"), "{saved}");
    let back = line("trainer script: spot=spot: pos=1,2,3");
    assert!(back.contains(" ok ") && back.contains("heading reads 200.0"), "{back}");
    let back = line("trainer script: spot=pos=4,5,6");
    assert!(back.contains(" ok ") && back.contains("heading reads 10.0"), "{back}");
    assert!(line("trainer state: ").contains(" pos=4.00,5.00,6.00 heading=10.0 "));
    let rows: Vec<(&str, &str)> = sets.iter().map(|s| (s.0.as_str(), s.1.as_str())).collect();
    assert_eq!(
        rows,
        [
            ("MOD_SPOT_SAVE", "save"),
            ("MOD_TP_TO", "1,2,3"),
            ("MOD_HEADING", "200"),
            ("MOD_TP_TO", "4,5,6"),
            ("MOD_HEADING", "10")
        ]
    );
    let mut fake = Fake::new([true; 9]);
    let (log, _) = run("spot@0", &mut fake, 2);
    assert!(
        !log.iter().any(|l| l.starts_with("trainer script: spot")),
        "the save waits for the renderer's frame: {log:?}"
    );
    assert!(parse("spot=pos=1,2").is_err(), "a bad line is refused at start");
    assert!(parse("spot=").is_err());
}

#[test]
fn exit_runs_after_the_steps_before_it_and_asks_the_title_to_end() {
    let mut fake = Fake::new([true; 9]);
    let mut runner = Runner::new(parse("where@1;exit@2").unwrap());
    let mut rows = Rows::default();
    let mut log = Vec::new();
    for t in 0..40 {
        let now = Now {
            world: Some(t as f64 * 0.1),
            launch: 30.0 + t as f64 * 0.1,
        };
        assert!(!runner.exit || t as f64 * 0.1 >= 2.0, "exit before its time");
        let snapshot = Fake::new(fake.has);
        let mut call = |h: u64, a: &[u64]| snapshot.call(h, a);
        runner.tick(now, &mut rows, &mut call, &mut fake, &mut |l| log.push(l));
    }
    assert!(runner.exit && runner.done());
    let at = log.iter().position(|l| l.starts_with("trainer script: exit ok")).unwrap();
    assert!(log[..at].iter().any(|l| l.starts_with("trainer script: where ok")), "{log:?}");
    assert!(log[at].ends_with("(ending the title)"), "{}", log[at]);
    assert!(rows.sets.iter().all(|(r, _)| r == "MOD_TP_WHERE"), "exit sets no row");
}

#[test]
fn appended_steps_run_after_the_rest_with_times_from_when_they_came() {
    let mut fake = Fake::new([true; 9]);
    let mut runner = Runner::new(parse("where@1").unwrap());
    let mut rows = Rows::default();
    let mut log = Vec::new();
    let mut tick = |runner: &mut Runner, fake: &mut Fake, t: f64, log: &mut Vec<String>| {
        let now = Now {
            world: Some(t),
            launch: 30.0 + t,
        };
        let snapshot = Fake::new(fake.has);
        let mut call = |h: u64, a: &[u64]| snapshot.call(h, a);
        runner.tick(now, &mut rows, &mut call, fake, &mut |l| log.push(l));
    };
    for i in 0..30 {
        tick(&mut runner, &mut fake, i as f64 * 0.1, &mut log);
    }
    assert!(runner.done());
    runner.append(
        parse("where@2;exit").unwrap(),
        Now {
            world: Some(3.0),
            launch: 33.0,
        },
    );
    assert!(!runner.done());
    for i in 30..49 {
        tick(&mut runner, &mut fake, i as f64 * 0.1, &mut log);
    }
    assert_eq!(log.iter().filter(|l| l.starts_with("trainer script: where ok")).count(), 1, "@2 is 5 s, not 2 s: {log:?}");
    for i in 49..60 {
        tick(&mut runner, &mut fake, i as f64 * 0.1, &mut log);
    }
    assert_eq!(log.iter().filter(|l| l.starts_with("trainer script: where ok")).count(), 2, "{log:?}");
    assert!(runner.exit && runner.done());
}

#[test]
fn cam_steps_go_to_the_pin_and_read_its_line_back() {
    use super::super::campin::{Pose, Step};
    let mut fake = Fake::new([true; 9]);
    let (log, sets) = run("cam=1,2,3,-10,0,90,40@0;cam=here@1;cam=off@2", &mut fake, 60);
    assert!(sets.is_empty(), "the pin sets no trainer row: {sets:?}");
    assert_eq!(
        fake.cams,
        [
            Step::Pin(Pose { pos: [1.0, 2.0, 3.0], rot: [-10.0, 0.0, 90.0], fov: 40.0 }),
            Step::Here,
            Step::Off
        ]
    );
    let ok = |s: &str| log.iter().any(|l| l.starts_with(s) && l.contains(" ok "));
    assert!(ok("trainer script: cam=1,2,3,-10,0,90,40 ok"), "{log:?}");
    assert!(ok("trainer script: cam=here ok"), "{log:?}");
    assert!(ok("trainer script: cam=off ok"), "{log:?}");
    assert!(parse("cam=1,2,3").is_err());
}

#[test]
fn probing_is_live() {
    assert_eq!(PROBE.name(), PROBE_VAR);
    victory_core::settings::check_live(PROBE_VAR, "1", probe_wanted, false, true);
}
