use super::*;
use crate::menu::model::{Applied, Apply, Info, SetError};
use crate::modmenu::model::{
    Effect, NATIVE_CLOCK_HOURS, NATIVE_CLOCK_MINUTES, NATIVE_GET_ENTITY_COORDS, NATIVE_PLAYER_PED_ID,
    OPTIONS,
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
    has: [bool; 6],
    started: Vec<usize>,
    pos: [f32; 3],
    landed: Option<([f32; 3], [f32; 3])>,
    paused: bool,
    saved: usize,
    /// Minutes into the day, and the weather's hash.
    time: u64,
    weather: u32,
}

impl Fake {
    fn new(has: [bool; 6]) -> Self {
        Fake {
            has,
            started: Vec::new(),
            pos: [10.0, 20.0, 30.0],
            landed: None,
            paused: false,
            saved: 0,
            time: 22 * 60,
            weather: weather::joaat("CLEAR"),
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
            r => {
                if let Some(i) = STAGE_ROWS.iter().position(|s| *s == r) {
                    self.started.push(i);
                    self.has[i] = true;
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
        None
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
}

/// Runs `script` for `ticks` game ticks of 0.1 s from world entry; the log and the rows set.
fn run(script: &str, fake: &mut Fake, ticks: usize) -> (Vec<String>, Vec<(String, String)>) {
    let mut runner = Runner::new(parse(script).unwrap());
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
    ];
    for a in actions {
        let step = &parse(a).unwrap()[0];
        let mut model = Rows::default();
        for (row, value) in rows(&step.action).unwrap() {
            assert!(model.set(row, &value).is_ok(), "{a}: {row}={value}");
        }
    }
    for (a, says) in [
        ("weapon=all", "weapon finder"),
        ("heading=90", "heading finder"),
        ("camera=behind", "camera finder"),
        ("teleport=bridge", "placeholder"),
    ] {
        let e = rows(&parse(a).unwrap()[0].action).unwrap_err();
        assert!(e.contains(says), "{a}: {e}");
    }
    for (i, row) in STAGE_ROWS.iter().enumerate() {
        assert!(
            Rows::default().set(row, "run").is_ok(),
            "{}",
            finder::STAGES[i]
        );
    }
    assert_eq!(finder::STAGES.len(), STAGE_ROWS.len());
}

#[test]
fn steps_run_in_order_and_failures_say_why() {
    let mut fake = Fake::new([true; 6]);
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
        script[2].starts_with("trainer script: weapon=all failed at_s=")
            && script[2].contains("weapon finder")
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
    let mut fake = Fake::new([false, true, false, true, true, true]);
    let (log, sets) = run("teleport=prison@0;weather=foggy@0", &mut fake, 60);
    assert!(
        log[0].contains("cached none; to run teleport,weather"),
        "{}",
        log[0]
    );
    assert_eq!(sets[0], ("MOD_TP_FIND".into(), "run".into()));
    assert_eq!(sets[1], ("MOD_WEATHER_FIND".into(), "run".into()));
    assert_eq!(sets[2].0, "MOD_TP_TO");
    let i = |s: &str| {
        log.iter()
            .position(|l| l.contains(s))
            .unwrap_or_else(|| panic!("{s} in {log:?}"))
    };
    assert!(i("finder teleport started") < i("finder teleport done"));
    assert!(i("finder teleport done") < i("finder weather started"));
    assert!(i("finds saved") < i("teleport=prison ok"));
    assert!(
        log[i("weather=foggy")].contains("ok") && log[i("weather=foggy")].contains("reads FOGGY")
    );
    assert_eq!(fake.saved, 1);
}

#[test]
fn a_finder_that_finds_nothing_fails_the_steps_that_need_it() {
    struct Empty(Fake);
    let mut fake = Fake::new([false; 6]);
    fake.has = [false; 6];
    let mut runner = Runner::new(parse("wanted=0@0").unwrap());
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
heading=?(needs:heading-getter) time=22:30 paused=1 weather=CLEAR health=130/130 \
armor=?(needs:find-stats-armour-getter) wanted=0 invincible=?(needs:find-invincible) \
vehicle=?(needs:ped-vehicle-getter) vehicle_pos=?(needs:ped-vehicle-getter) spawned=none \
spawned_pos=none weapons=?(needs:weapon-finder) interior=?(needs:interior-getter) \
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
    let mut fake = Fake::new([true; 6]);
    fake.paused = true;
    let snapshot = Fake::new([true; 6]);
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
    "teleport=-1293.00,399.80,1.90@5;time=22:30@5;weather=CLEAR@5;state@5";

#[test]
fn a_state_line_round_trips_through_a_script() {
    let mut fake = Fake::new([true; 6]);
    let (log, _) = run(SCRIPT_FROM_SAMPLE, &mut fake, 120);
    let line = log
        .iter()
        .find(|l| l.starts_with("trainer state: "))
        .unwrap_or_else(|| panic!("{log:?}"));
    let words = |l: &str| -> Vec<String> {
        l.split(' ')
            .filter(|w| {
                ["pos=", "time=", "paused=", "weather="]
                    .iter()
                    .any(|k| w.starts_with(k))
            })
            .map(String::from)
            .collect()
    };
    assert_eq!(words(line), words(SAMPLE_STATE), "{line}");
    assert_eq!(words(line).len(), 4);
}

#[test]
fn the_operators_first_script_parses() {
    // AnyXboxX-coord/modmenu/plans/trainer_script_b1.toml.
    let s = parse(
        "state@3;teleport=prison@5;state@8;where@8;teleport=diner@12;state@15;time=22:00@18;state@21;\
         weather=CLEAR@22;state@25;health=full@26;wanted=0@27;invincible=1@28;state@30;weapon=all@31;\
         vehicle=found@32;state@40;vehicle=adder@42;state@50;teleport=prison@52;state@55;state@every=60",
    )
    .unwrap();
    assert_eq!(s.len(), 22);
    let runner = Runner::new(s);
    assert_eq!((runner.steps.len(), runner.every.len()), (21, 1));
}
