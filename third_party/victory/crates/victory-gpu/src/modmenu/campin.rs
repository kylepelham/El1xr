//! (El1xr) Camera pin: a scripted camera held at one exact pose, so OFF and ON pictures of an A/B
//! have the same framing (issue #468). Two ways to ask for it:
//!
//! - the Live switch [`SWITCH`]`=x,y,z,pitch,roll,yaw[,fov]` (`dev.py ask --set ...`): held while it
//!   is set, released when it is cleared (gpud undoes a request's switches after it);
//! - the trainer script's `cam=x,y,z,pitch,roll,yaw[,fov]` step, held until `cam=off`.
//!
//! The switch wins when both are set. `cam=here` logs the pose on screen in the same form
//! (`trainer cam: here cam=...`), to copy into a pin.
//!
//! Natives (1.0.2.1, openragee/openrage names, MIT; argument cells read from their handlers): a
//! Vector3 takes two cells ([`pack`]), a camera handle one. CREATE_CAMERA_WITH_PARAMS reads its
//! script's handler through `+0xa54d90`, so the camera natives run with a lent script thread
//! ([`super::scriptctx`]) and the camera belongs to that script. While pinned the pin checks every
//! [`CHECK_TICKS`] that the camera still exists and renders, and pins again when it does not.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::teleport::{Native, pack, unpack};

pub const SWITCH: &str = "VICTORY_TRAINER_CAM_PIN";

pub const CREATE_CAMERA_WITH_PARAMS: u64 = 0xd81d_29f4_6746_6460;
pub const DESTROY_CAM: u64 = 0x2802_aeba_b198_1f49;
pub const DOES_CAM_EXIST: u64 = 0x89b0_28fb_eac5_2ba8;
pub const SET_CAM_ACTIVE: u64 = 0x9ec7_ff37_78d6_a435;
pub const SET_CAM_COORD: u64 = 0x611b_6219_0611_82be;
pub const SET_CAM_ROT: u64 = 0xf528_78e6_9c20_597e;
pub const SET_CAM_FOV: u64 = 0x7726_2bd6_d899_91a6;
pub const IS_CAM_RENDERING: u64 = 0x3ac9_2c60_bbea_0759;
pub const RENDER_SCRIPT_CAMS: u64 = 0x1b6b_d1b0_ccd7_ee98;
pub const GET_FINAL_RENDERED_CAM_COORD: u64 = 0x13d4_be90_acad_1fda;
pub const GET_FINAL_RENDERED_CAM_ROT: u64 = 0x7a22_d935_9fd9_7a42;
pub const GET_FINAL_RENDERED_CAM_FOV: u64 = 0xe1af_7095_fb50_8868;
pub const GET_GAMEPLAY_CAM_COORD: u64 = 0xf467_a691_a6ac_dfdf;
pub const GET_GAMEPLAY_CAM_ROT: u64 = 0xa7d6_a859_fdad_2d4a;
pub const GET_GAMEPLAY_CAM_FOV: u64 = 0x3113_91af_0956_91a5;

/// The natives that run with a lent script thread.
const LENT: [u64; 8] = [
    CREATE_CAMERA_WITH_PARAMS,
    DESTROY_CAM,
    DOES_CAM_EXIST,
    SET_CAM_ACTIVE,
    RENDER_SCRIPT_CAMS,
    SET_CAM_COORD,
    SET_CAM_ROT,
    SET_CAM_FOV,
];

/// Camera types tried in order (joaat of the metadata name; the native reads a 32-bit hash).
pub const TYPES: [(u32, &str); 2] = [
    (0x0192_86a9, "DEFAULT_SCRIPTED_CAMERA"),
    (0xffe1_773d, "DEFAULT_SCRIPTED_FLY_CAMERA"),
];

/// Euler order the rotations are given in (GTA's default, z then x then y).
pub const ROT_ORDER: u64 = 2;
pub const DEFAULT_FOV: f32 = 50.0;
/// Ticks between the exists/renders checks while pinned.
pub const CHECK_TICKS: u32 = 30;
/// Ticks after a pin before the screen's camera is read back.
pub const VERIFY_TICKS: u32 = 8;
/// Ticks before a pin that failed is tried again at the same pose.
pub const RETRY_TICKS: u32 = 600;
/// A pin reads back within this.
pub const NEAR_M: f32 = 0.05;
pub const NEAR_DEG: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub pos: [f32; 3],
    /// Pitch, roll, yaw in degrees.
    pub rot: [f32; 3],
    pub fov: f32,
}

impl Pose {
    /// `x,y,z,pitch,roll,yaw[,fov]`.
    pub fn parse(v: &str) -> Result<Pose, String> {
        let n: Vec<f32> = v
            .split(',')
            .map(|t| {
                t.trim()
                    .parse::<f32>()
                    .map_err(|_| format!("{t}: not a number"))
            })
            .collect::<Result<_, _>>()?;
        if !(n.len() == 6 || n.len() == 7) || n.iter().any(|f| !f.is_finite()) {
            return Err(format!("{v}: want x,y,z,pitch,roll,yaw[,fov]"));
        }
        let fov = n.get(6).copied().unwrap_or(DEFAULT_FOV);
        if !(1.0..=130.0).contains(&fov) {
            return Err(format!("{v}: fov {fov} not in 1..130"));
        }
        Ok(Pose {
            pos: [n[0], n[1], n[2]],
            rot: [n[3], n[4], n[5]],
            fov,
        })
    }

    /// The form [`Pose::parse`] reads.
    pub fn text(&self) -> String {
        let [x, y, z] = self.pos;
        let [p, r, w] = self.rot;
        format!("{x:.3},{y:.3},{z:.3},{p:.3},{r:.3},{w:.3},{:.3}", self.fov)
    }
}

/// A `cam=` script step.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Pin(Pose),
    Off,
    Here,
}

pub fn parse_step(v: &str) -> Result<Step, String> {
    match v.trim() {
        "off" | "0" => Ok(Step::Off),
        "here" => Ok(Step::Here),
        v => Pose::parse(v).map(Step::Pin),
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y) * (x - y))
        .sum::<f32>()
        .sqrt()
}

fn deg(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let d = (x - y).rem_euclid(360.0);
            d.min(360.0 - d)
        })
        .fold(0.0, f32::max)
}

/// The camera on screen, or what was not readable.
pub fn on_screen(call: &mut Native) -> Result<Pose, String> {
    let pos =
        call(GET_FINAL_RENDERED_CAM_COORD, &[]).ok_or("rendered camera coord not readable")?;
    let rot =
        call(GET_FINAL_RENDERED_CAM_ROT, &[ROT_ORDER]).ok_or("rendered camera rot not readable")?;
    let fov = call(GET_FINAL_RENDERED_CAM_FOV, &[]).ok_or("rendered camera fov not readable")?;
    Ok(Pose {
        pos: unpack(pos),
        rot: unpack(rot),
        fov: f32::from_bits(fov[0] as u32),
    })
}

fn gameplay(call: &mut Native) -> Option<Pose> {
    Some(Pose {
        pos: unpack(call(GET_GAMEPLAY_CAM_COORD, &[])?),
        rot: unpack(call(GET_GAMEPLAY_CAM_ROT, &[ROT_ORDER])?),
        fov: f32::from_bits(call(GET_GAMEPLAY_CAM_FOV, &[])?[0] as u32),
    })
}

/// `cam=here`'s line.
pub fn here(call: &mut Native) -> Result<String, String> {
    let shown = on_screen(call)?;
    let game = gameplay(call).map_or_else(|| "?".into(), |p| p.text());
    Ok(format!(
        "here cam={} (on screen; gameplay camera {game})",
        shown.text()
    ))
}

/// Finds the title's camera types ([`super::camtypes::scan`]).
pub type Scan<'a> = dyn FnMut() -> Result<Vec<super::camtypes::Kind>, String> + 'a;

/// The held camera.
#[derive(Debug, Default)]
pub struct Pin {
    /// What is pinned now: the pose, the camera handle and its type hash.
    held: Option<(Pose, i64, u32)>,
    /// A pose that failed, and the ticks before it is tried again.
    failed: Option<(Pose, u32)>,
    verify: Option<u32>,
    check: u32,
    /// Whether the last check found the camera rendering (logged on a change only).
    rendering: bool,
    /// Type hashes found in the registry (with their class), once the named ones failed.
    found: Option<Vec<(u32, u32)>>,
    /// Types that made no camera, or one that did not show the pose.
    bad: Vec<u32>,
    /// The type that pinned last (tried first next time).
    good: Option<u32>,
    /// The last pin's or release's line, for the script's check (taken).
    pub line: Option<Result<String, String>>,
}

fn cell(handle: i64) -> u64 {
    handle as u64
}

fn type_name(ty: u32) -> String {
    TYPES
        .iter()
        .find(|t| t.0 == ty)
        .map_or_else(|| format!("type {ty:08x}"), |t| format!("{} {ty:08x}", t.1))
}

impl Pin {
    /// One game tick: makes the screen's camera `want` (or the game's own with `None`).
    pub fn tick(
        &mut self,
        want: Option<Pose>,
        call: &mut Native,
        scan: &mut Scan,
        log: &mut dyn FnMut(String),
    ) {
        if let Some((p, n)) = &mut self.failed {
            if want != Some(*p) {
                self.failed = None;
            } else if *n > 0 {
                *n -= 1;
                return;
            } else {
                self.failed = None;
                self.bad.clear();
            }
        }
        match (want, self.held) {
            (None, None) => {}
            (None, Some((_, cam, _))) => {
                self.release(cam, call);
                self.held = None;
                self.verify = None;
                let l = "released (the game's own camera again)".to_string();
                log(format!("trainer cam: {l}"));
                self.line = Some(Ok(l));
            }
            (Some(p), Some((held, cam, _))) if p == held => self.hold(cam, call, log),
            (Some(p), held) => {
                if let Some((_, cam, _)) = held {
                    self.release(cam, call);
                    self.held = None;
                }
                match self.create(p, call, scan, log) {
                    Ok((cam, ty)) => {
                        self.held = Some((p, cam, ty));
                        self.verify = Some(VERIFY_TICKS);
                        self.check = CHECK_TICKS;
                        self.rendering = true;
                    }
                    Err(e) => {
                        let l = format!(
                            "not pinned at cam={} ({e}); tried again in {RETRY_TICKS} ticks",
                            p.text()
                        );
                        log(format!("trainer cam: {l}"));
                        self.line = Some(Err(l));
                        self.failed = Some((p, RETRY_TICKS));
                    }
                }
            }
        }
        self.verify_tick(call, log);
    }

    fn verify_tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        let Some(n) = self.verify else { return };
        if n > 0 {
            self.verify = Some(n - 1);
            return;
        }
        self.verify = None;
        let Some((p, cam, ty)) = self.held else {
            return;
        };
        let name = type_name(ty);
        let (l, ok) = match on_screen(call) {
            Ok(s) => {
                let (m, d) = (dist(s.pos, p.pos), deg(s.rot, p.rot));
                let ok = m <= NEAR_M && d <= NEAR_DEG;
                (
                    format!(
                        "{} at cam={} (camera {cam} {name}; on screen cam={}: {m:.3} m, {d:.2} deg off)",
                        if ok { "pinned" } else { "not shown" },
                        p.text(),
                        s.text()
                    ),
                    ok,
                )
            }
            Err(e) => (
                format!("not shown at cam={} (camera {cam} {name}; {e})", p.text()),
                false,
            ),
        };
        log(format!("trainer cam: {l}"));
        if ok {
            self.good = Some(ty);
            self.line = Some(Ok(l));
        } else {
            // The next tick tries the next type.
            self.release(cam, call);
            self.held = None;
            self.bad.push(ty);
            if self.good == Some(ty) {
                self.good = None;
            }
        }
    }

    fn hold(&mut self, cam: i64, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.check > 0 {
            self.check -= 1;
            return;
        }
        self.check = CHECK_TICKS;
        let exists = call(DOES_CAM_EXIST, &[cell(cam)]).is_some_and(|r| r[0] & 1 == 1);
        if !exists {
            log(format!(
                "trainer cam: camera {cam} gone (its script ended?); pinning again"
            ));
            self.held = None;
            return;
        }
        let rendering = call(IS_CAM_RENDERING, &[cell(cam)]).is_some_and(|r| r[0] & 1 == 1);
        if !rendering {
            call(SET_CAM_ACTIVE, &[cell(cam), 1]);
            call(RENDER_SCRIPT_CAMS, &[1, 0, 0, 1, 0, 0]);
        }
        if rendering != self.rendering {
            log(format!(
                "trainer cam: camera {cam} {}",
                if rendering {
                    "renders again"
                } else {
                    "stopped rendering (a cutscene or script took the screen?); asked again"
                }
            ));
            self.rendering = rendering;
        }
    }

    /// The types to try, in order, without the ones that failed this pose.
    fn candidates(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.good.into_iter().collect();
        v.extend(TYPES.iter().map(|t| t.0));
        v.extend(self.found.iter().flatten().map(|t| t.0));
        let mut seen = Vec::new();
        v.retain(|t| !self.bad.contains(t) && !seen.contains(t) && {
            seen.push(*t);
            true
        });
        v
    }

    fn create(
        &mut self,
        p: Pose,
        call: &mut Native,
        scan: &mut Scan,
        log: &mut dyn FnMut(String),
    ) -> Result<(i64, u32), String> {
        loop {
            if let Some(ty) = self.candidates().first().copied() {
                match make(ty, p, call) {
                    Ok(cam) => return Ok((cam, ty)),
                    Err(e) => {
                        log(format!("trainer cam: {} made no camera ({e})", type_name(ty)));
                        self.bad.push(ty);
                    }
                }
                continue;
            }
            if self.found.is_some() {
                return Err(format!("no type made a camera showing it ({} tried)", self.bad.len()));
            }
            match scan() {
                Ok(kinds) => {
                    log(format!("trainer cam: scan {}", super::camtypes::summary(&kinds)));
                    self.found = Some(super::camtypes::order(&kinds));
                }
                Err(e) => {
                    log(format!("trainer cam: scan found no camera types ({e})"));
                    self.found = Some(Vec::new());
                }
            }
        }
    }

    fn release(&self, cam: i64, call: &mut Native) {
        call(RENDER_SCRIPT_CAMS, &[0, 0, 0, 1, 0, 0]);
        call(SET_CAM_ACTIVE, &[cell(cam), 0]);
        call(DESTROY_CAM, &[cell(cam), 0]);
    }
}

/// Makes a camera of type `ty` at `p`, active and rendering. The pose is given at creation and
/// again through SET_CAM_COORD/ROT/FOV, for types that take it only one way.
fn make(ty: u32, p: Pose, call: &mut Native) -> Result<i64, String> {
    let [a, b] = pack(p.pos);
    let [c, d] = pack(p.rot);
    let fov = u64::from(p.fov.to_bits());
    let args = [u64::from(ty), a, b, c, d, fov, 1, ROT_ORDER];
    let r = call(CREATE_CAMERA_WITH_PARAMS, &args).ok_or("not called: no script thread to lend, or faulted")?;
    let cam = i64::from(r[0] as u32 as i32);
    if cam < 0 || !call(DOES_CAM_EXIST, &[cell(cam)]).is_some_and(|r| r[0] & 1 == 1) {
        return Err(format!("gave {cam}"));
    }
    call(SET_CAM_COORD, &[cell(cam), a, b, 0]);
    call(SET_CAM_ROT, &[cell(cam), c, d, ROT_ORDER, 0]);
    call(SET_CAM_FOV, &[cell(cam), fov]);
    call(SET_CAM_ACTIVE, &[cell(cam), 1]).ok_or("SET_CAM_ACTIVE not called")?;
    call(RENDER_SCRIPT_CAMS, &[1, 0, 0, 1, 0, 0]).ok_or("RENDER_SCRIPT_CAMS not called")?;
    Ok(cam)
}

/// The camera native in progress that runs with a lent script thread (0: none).
static LENDING: AtomicU64 = AtomicU64::new(0);

/// Whether `hash` is a camera native this module is calling now ([`super::scriptctx`]).
pub fn lends(hash: u64) -> bool {
    hash != 0 && LENDING.load(Relaxed) == hash
}

struct Live {
    pin: Pin,
    script: Option<Pose>,
    here: bool,
    /// The switch's last value and what it parsed to.
    switch: (String, Option<Pose>),
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// (script) A `cam=` step: pins, releases or asks for the `here` line.
pub fn request(step: &Step) {
    let mut g = lock(&LIVE);
    let live = g.get_or_insert_with(|| Live {
        pin: Pin::default(),
        script: None,
        here: false,
        switch: (String::new(), None),
    });
    live.pin.line = None;
    match step {
        Step::Pin(p) => live.script = Some(*p),
        Step::Off => live.script = None,
        Step::Here => live.here = true,
    }
}

/// (script) The last pin, release or `here` line, once.
pub fn take_line() -> Option<Result<String, String>> {
    lock(&LIVE).as_mut().and_then(|l| l.pin.line.take())
}

/// The game-thread step. Nothing runs until the switch or a `cam=` step asks.
pub fn tick(call: &mut Native) {
    let raw = victory_core::settings::live_var("VICTORY_TRAINER_CAM_PIN").unwrap_or_default();
    let mut g = lock(&LIVE);
    if g.is_none() && raw.trim().is_empty() {
        return;
    }
    let live = g.get_or_insert_with(|| Live {
        pin: Pin::default(),
        script: None,
        here: false,
        switch: (String::new(), None),
    });
    if raw != live.switch.0 {
        let p = match raw.trim() {
            "" | "0" | "off" => None,
            v => match Pose::parse(v) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!("trainer cam: {SWITCH}={raw} refused ({e})");
                    None
                }
            },
        };
        live.switch = (raw, p);
    }
    let mut lent = |hash: u64, args: &[u64]| {
        if LENT.contains(&hash) {
            LENDING.store(hash, Relaxed);
        }
        let r = call(hash, args);
        LENDING.store(0, Relaxed);
        r
    };
    if std::mem::take(&mut live.here) {
        let l = here(&mut lent);
        match &l {
            Ok(l) => tracing::info!("trainer cam: {l}"),
            Err(e) => tracing::info!("trainer cam: here not read ({e})"),
        }
        live.pin.line = Some(l);
    }
    let want = live.switch.1.or(live.script);
    let mut scan = || {
        let base = super::image_base().ok_or("image base not known")?;
        tracing::info!("trainer cam: create checks: {}", super::camtypes::diag(&super::vehicle::live_read, base));
        super::camtypes::scan(&super::vehicle::live_read, base)
    };
    live.pin.tick(want, &mut lent, &mut scan, &mut |l| tracing::info!("{l}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake title: cameras by handle, which renders, and every call made.
    #[derive(Default)]
    struct Fake {
        next: i32,
        cams: Vec<(i32, u32, Pose, bool)>,
        rendering: bool,
        calls: Vec<u64>,
        bad_types: Vec<u32>,
        /// Types whose cameras exist but never reach the screen.
        blind_types: Vec<u32>,
        /// What the registry scan gives (none: it fails).
        kinds: Option<Vec<super::super::camtypes::Kind>>,
    }

    impl Fake {
        fn call(&mut self, hash: u64, a: &[u64]) -> Option<[u64; 4]> {
            self.calls.push(hash);
            let cam = |a: &[u64]| a[0] as i64 as i32;
            let r = |v: u64| Some([v, 0, 0, 0]);
            match hash {
                CREATE_CAMERA_WITH_PARAMS => {
                    let ty = a[0] as u32;
                    if self.bad_types.contains(&ty) {
                        return r(u64::from(u32::MAX));
                    }
                    self.next += 1;
                    let p = Pose {
                        pos: unpack([a[1], a[2], 0, 0]),
                        rot: unpack([a[3], a[4], 0, 0]),
                        fov: f32::from_bits(a[5] as u32),
                    };
                    self.cams.push((self.next, ty, p, false));
                    r(self.next as u64)
                }
                DOES_CAM_EXIST => r(u64::from(self.cams.iter().any(|c| c.0 == cam(a)))),
                SET_CAM_ACTIVE => {
                    for c in &mut self.cams {
                        c.3 = c.0 == cam(a) && a[1] == 1;
                    }
                    r(0)
                }
                RENDER_SCRIPT_CAMS => {
                    self.rendering = a[0] == 1;
                    r(0)
                }
                IS_CAM_RENDERING => r(u64::from(
                    self.rendering && self.cams.iter().any(|c| c.0 == cam(a) && c.3),
                )),
                DESTROY_CAM => {
                    self.cams.retain(|c| c.0 != cam(a));
                    r(0)
                }
                GET_FINAL_RENDERED_CAM_COORD
                | GET_FINAL_RENDERED_CAM_ROT
                | GET_FINAL_RENDERED_CAM_FOV => {
                    let p = self.shown();
                    match hash {
                        GET_FINAL_RENDERED_CAM_COORD => {
                            Some([pack(p.pos)[0], pack(p.pos)[1], 0, 0])
                        }
                        GET_FINAL_RENDERED_CAM_ROT => Some([pack(p.rot)[0], pack(p.rot)[1], 0, 0]),
                        _ => r(u64::from(p.fov.to_bits())),
                    }
                }
                GET_GAMEPLAY_CAM_COORD | GET_GAMEPLAY_CAM_ROT | GET_GAMEPLAY_CAM_FOV => None,
                _ => None,
            }
        }

        fn shown(&self) -> Pose {
            let blind = |c: &&(i32, u32, Pose, bool)| self.blind_types.contains(&c.1);
            match self.cams.iter().find(|c| c.3 && !blind(c)).filter(|_| self.rendering) {
                Some(c) => c.2,
                None => GAME,
            }
        }
    }

    const GAME: Pose = Pose {
        pos: [1.0, 2.0, 3.0],
        rot: [-5.0, 0.0, 90.0],
        fov: 40.0,
    };

    fn run(pin: &mut Pin, f: &mut Fake, want: Option<Pose>, ticks: u32) -> Vec<String> {
        let mut lines = Vec::new();
        let kinds = f.kinds.clone();
        for _ in 0..ticks {
            let mut scan = || kinds.clone().ok_or_else(|| "nothing readable".to_string());
            pin.tick(want, &mut |h, a| f.call(h, a), &mut scan, &mut |l| lines.push(l));
        }
        lines
    }

    #[test]
    fn a_pose_reads_with_or_without_its_fov_and_round_trips() {
        let p = Pose::parse("-2381.6,-5517.2,4.4,-10,0,135").unwrap();
        assert_eq!(p.fov, DEFAULT_FOV);
        assert_eq!(p.rot, [-10.0, 0.0, 135.0]);
        let q = Pose::parse(&p.text()).unwrap();
        assert_eq!(p, q);
        assert_eq!(Pose::parse("1,2,3,4,5,6,33.5").unwrap().fov, 33.5);
        assert!(Pose::parse("1,2,3").is_err());
        assert!(Pose::parse("1,2,3,4,5,6,0").is_err());
        assert!(Pose::parse("1,2,x,4,5,6").is_err());
        assert_eq!(parse_step("off"), Ok(Step::Off));
        assert_eq!(parse_step("here"), Ok(Step::Here));
    }

    #[test]
    fn a_pin_makes_the_screen_camera_that_pose_and_logs_it() {
        let want = Pose::parse("10,20,30,-15,0,180,45").unwrap();
        let (mut pin, mut f) = (Pin::default(), Fake::default());
        let lines = run(&mut pin, &mut f, Some(want), VERIFY_TICKS + 2);
        assert_eq!(f.shown(), want);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with(
                "trainer cam: pinned at cam=10.000,20.000,30.000,-15.000,0.000,180.000,45.000"
            ),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("0.000 m, 0.00 deg off"), "{}", lines[0]);
        assert!(matches!(pin.line.take(), Some(Ok(_))));
        let made = f
            .calls
            .iter()
            .filter(|&&h| h == CREATE_CAMERA_WITH_PARAMS)
            .count();
        run(&mut pin, &mut f, Some(want), 200);
        assert_eq!(
            f.calls
                .iter()
                .filter(|&&h| h == CREATE_CAMERA_WITH_PARAMS)
                .count(),
            made,
            "held, not made again"
        );
    }

    #[test]
    fn the_next_camera_type_is_tried_when_one_makes_no_camera() {
        let want = Pose::parse("1,1,1,0,0,0").unwrap();
        let mut f = Fake {
            bad_types: vec![TYPES[0].0],
            ..Fake::default()
        };
        let mut pin = Pin::default();
        let lines = run(&mut pin, &mut f, Some(want), VERIFY_TICKS + 2);
        assert!(lines[0].starts_with("trainer cam: DEFAULT_SCRIPTED_CAMERA 019286a9 made no camera (gave -1)"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("trainer cam: pinned") && l.contains(TYPES[1].1)), "{lines:?}");
        assert_eq!(f.shown(), want);
    }

    #[test]
    fn no_camera_type_works_fails_once_and_waits_before_trying_again() {
        let want = Pose::parse("1,1,1,0,0,0").unwrap();
        let mut f = Fake {
            bad_types: TYPES.iter().map(|t| t.0).collect(),
            ..Fake::default()
        };
        let mut pin = Pin::default();
        let lines = run(&mut pin, &mut f, Some(want), 100);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[2], "trainer cam: scan found no camera types (nothing readable)");
        assert!(lines[3].starts_with("trainer cam: not pinned"), "{}", lines[3]);
        assert_eq!(f.shown(), GAME);
    }

    #[test]
    fn when_the_named_types_fail_the_registry_types_are_tried_until_one_shows_the_pose() {
        use super::super::camtypes::{CAMERA_CLASS, Kind};
        let want = Pose::parse("7,8,9,-20,0,45,55").unwrap();
        let mut f = Fake {
            bad_types: TYPES.iter().map(|t| t.0).collect(),
            blind_types: vec![0x5c41_0001],
            kinds: Some(vec![
                Kind { class: 0x5c41, parent: CAMERA_CLASS, names: vec![0x5c41_0001, 0x5c41_0002] },
                Kind { class: 0xf1f1, parent: 0x5c41, names: vec![0xf1f1_0001] },
                Kind { class: 0x0b1d, parent: 0xb1d0, names: vec![0x0b1d_0001] },
            ]),
            ..Fake::default()
        };
        let mut pin = Pin::default();
        let lines = run(&mut pin, &mut f, Some(want), 3 * VERIFY_TICKS);
        assert!(lines[2].starts_with("trainer cam: scan 4 camera types in 3 classes"), "{lines:?}");
        assert!(lines[3].starts_with("trainer cam: not shown at") && lines[3].contains("type 5c410001"), "{lines:?}");
        assert!(lines[4].starts_with("trainer cam: pinned at") && lines[4].contains("type 0b1d0001"), "{lines:?}");
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!(f.shown(), want);
    }

    #[test]
    fn a_lost_camera_is_pinned_again_and_off_gives_the_game_its_camera_back() {
        let want = Pose::parse("5,5,5,0,0,90,60").unwrap();
        let (mut pin, mut f) = (Pin::default(), Fake::default());
        run(&mut pin, &mut f, Some(want), VERIFY_TICKS + 2);
        f.rendering = false;
        let lines = run(&mut pin, &mut f, Some(want), CHECK_TICKS + 2);
        assert!(
            lines.iter().any(|l| l.contains("stopped rendering")),
            "{lines:?}"
        );
        assert_eq!(f.shown(), want, "asked to render again");
        f.cams.clear();
        let lines = run(
            &mut pin,
            &mut f,
            Some(want),
            2 * CHECK_TICKS + VERIFY_TICKS + 4,
        );
        assert!(lines.iter().any(|l| l.contains("gone")), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("trainer cam: pinned at")),
            "{lines:?}"
        );
        assert_eq!(f.shown(), want);
        let lines = run(&mut pin, &mut f, None, 2);
        assert_eq!(
            lines,
            ["trainer cam: released (the game's own camera again)"]
        );
        assert_eq!(f.shown(), GAME);
        assert!(f.cams.is_empty());
    }

    #[test]
    fn a_new_pose_replaces_the_camera() {
        let a = Pose::parse("1,2,3,0,0,0").unwrap();
        let b = Pose::parse("4,5,6,0,0,45").unwrap();
        let (mut pin, mut f) = (Pin::default(), Fake::default());
        run(&mut pin, &mut f, Some(a), VERIFY_TICKS + 2);
        run(&mut pin, &mut f, Some(b), VERIFY_TICKS + 2);
        assert_eq!(f.shown(), b);
        assert_eq!(f.cams.len(), 1);
    }

    #[test]
    fn here_logs_the_screen_pose_in_the_pin_form() {
        let mut f = Fake::default();
        let l = here(&mut |h, a| f.call(h, a)).unwrap();
        assert!(
            l.starts_with("here cam=1.000,2.000,3.000,-5.000,0.000,90.000,40.000 "),
            "{l}"
        );
        let back = l
            .split_whitespace()
            .nth(1)
            .unwrap()
            .strip_prefix("cam=")
            .unwrap();
        assert_eq!(Pose::parse(back).unwrap(), GAME);
    }
}
