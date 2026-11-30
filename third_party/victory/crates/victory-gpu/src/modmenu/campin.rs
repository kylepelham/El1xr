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

/// The rotation `[x, y, z]` (radians) as the title composes it for [`ROT_ORDER`]: z, then x,
/// then y (`Rz * Rx * Ry`). Read back from game: a pin at `-8, 0, 0` given as degrees came back
/// as `-1.425, pi, pi`, the same rotation as `-8` radians in this order (gpud, 20261130T043133266).
fn matrix(rot: [f32; 3]) -> [[f64; 3]; 3] {
    let [x, y, z] = rot.map(f64::from);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    [
        [cz * cy - sz * sx * sy, -sz * cx, cz * sy + sz * sx * cy],
        [sz * cy + cz * sx * sy, cz * cx, sz * sy - cz * sx * cy],
        [-cx * sy, sx, cx * cy],
    ]
}

/// Degrees (pitch, roll, yaw) as the natives take them: radians.
pub fn to_game(rot: [f32; 3]) -> [f32; 3] {
    rot.map(f32::to_radians)
}

/// Radians from the natives as degrees, in one form: pitch in -90..90, roll and yaw in -180..180.
pub fn from_game(rot: [f32; 3]) -> [f32; 3] {
    let m = matrix(rot);
    let x = m[2][1].clamp(-1.0, 1.0).asin();
    let y = (-m[2][0]).atan2(m[2][2]);
    let z = (-m[0][1]).atan2(m[1][1]);
    [x, y, z].map(|v| {
        let d = v.to_degrees() as f32;
        if d.abs() < 5e-4 { 0.0 } else { d }
    })
}

/// The angle in degrees between two rotations given in degrees.
fn deg(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (m, n) = (matrix(to_game(a)), matrix(to_game(b)));
    let trace: f64 = (0..3).map(|i| (0..3).map(|k| m[k][i] * n[k][i]).sum::<f64>()).sum();
    ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees() as f32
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
        rot: from_game(unpack(rot)),
        fov: f32::from_bits(fov[0] as u32),
    })
}

fn gameplay(call: &mut Native) -> Option<Pose> {
    Some(Pose {
        pos: unpack(call(GET_GAMEPLAY_CAM_COORD, &[])?),
        rot: from_game(unpack(call(GET_GAMEPLAY_CAM_ROT, &[ROT_ORDER])?)),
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

/// Runs natives on a script thread, later: after the game's own next script call
/// ([`super::vmcall`], `VICTORY_TRAINER_VMCALL=1`). CREATE_CAMERA_WITH_PARAMS gives -1 from the
/// game-input hook even with a lent script thread (gpud launches 6-8).
pub trait Vm {
    /// Queues the calls (an argument [`FIRST`] takes the handle the first returned): `Ok(false)`
    /// while other work is in hand.
    fn start(&mut self, calls: Vec<(u64, Vec<u64>)>) -> Result<bool, String>;
    /// The queued calls' results, once they ran.
    fn done(&mut self) -> Option<Vec<Result<[u64; 4], String>>>;
    /// Whether the queued calls may still run.
    fn busy(&self) -> bool;
}

pub const FIRST: u64 = super::vmcall::FIRST;
/// Ticks a queued batch may wait for a script call.
pub const VM_WAIT_TICKS: u32 = 300;
/// The calls of [`create_calls`].
pub const CREATE_CALLS: usize = 6;

/// A camera of type `ty` at `p`, active and rendering, in one batch.
pub fn create_calls(ty: u32, p: Pose) -> Vec<(u64, Vec<u64>)> {
    let [a, b] = pack(p.pos);
    let [c, d] = pack(to_game(p.rot));
    let fov = u64::from(p.fov.to_bits());
    vec![
        (CREATE_CAMERA_WITH_PARAMS, vec![u64::from(ty), a, b, c, d, fov, 1, ROT_ORDER]),
        (SET_CAM_COORD, vec![FIRST, a, b, 0]),
        (SET_CAM_ROT, vec![FIRST, c, d, ROT_ORDER, 0]),
        (SET_CAM_FOV, vec![FIRST, fov]),
        (SET_CAM_ACTIVE, vec![FIRST, 1]),
        (RENDER_SCRIPT_CAMS, vec![1, 0, 0, 1, 0, 0]),
    ]
}

pub fn release_calls(cam: i64) -> Vec<(u64, Vec<u64>)> {
    vec![
        (RENDER_SCRIPT_CAMS, vec![0, 0, 0, 1, 0, 0]),
        (SET_CAM_ACTIVE, vec![cell(cam), 0]),
        (DESTROY_CAM, vec![cell(cam), 0]),
    ]
}

/// The script call hook as a [`Vm`].
struct Hook;

impl Vm for Hook {
    fn start(&mut self, calls: Vec<(u64, Vec<u64>)>) -> Result<bool, String> {
        let batch = calls
            .into_iter()
            .map(|(h, a)| super::native_entry(h).map(|e| (h, e, a)).ok_or_else(|| format!("{h:#018x} not in this build")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(super::vmcall::queue(super::vmcall::Job::Batch(batch)).is_ok())
    }
    fn done(&mut self) -> Option<Vec<Result<[u64; 4], String>>> {
        super::vmcall::take_batch()
    }
    fn busy(&self) -> bool {
        super::vmcall::pending()
    }
}

fn near(s: Pose, p: Pose) -> bool {
    dist(s.pos, p.pos) <= NEAR_M && deg(s.rot, p.rot) <= NEAR_DEG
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
    /// (script call hook) The batch in flight: a create (pose, type) or a release (`None`),
    /// and the ticks it has waited.
    flight: Option<(Option<(Pose, u32)>, u32)>,
    /// Cameras to destroy through the hook when it is free.
    releasing: Vec<i64>,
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
        mut vm: Option<&mut dyn Vm>,
        scan: &mut Scan,
        log: &mut dyn FnMut(String),
    ) {
        let hooked = vm.is_some();
        if let Some(vm) = vm.as_deref_mut() {
            if !self.land(vm, log) {
                return;
            }
            if self.flight.is_none()
                && let Some(&cam) = self.releasing.first()
                && vm.start(release_calls(cam)) == Ok(true)
            {
                self.releasing.remove(0);
                self.flight = Some((None, 0));
                return;
            }
        }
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
                self.drop_cam(cam, call, hooked);
                self.held = None;
                self.verify = None;
                let l = "released (the game's own camera again)".to_string();
                log(format!("trainer cam: {l}"));
                self.line = Some(Ok(l));
            }
            (Some(p), Some((held, cam, _))) if p == held => self.hold(p, cam, call, hooked, log),
            (Some(p), held) => {
                if let Some((_, cam, _)) = held {
                    self.drop_cam(cam, call, hooked);
                    self.held = None;
                }
                let made = match vm {
                    Some(vm) => self.start_create(p, vm, scan, log),
                    None => self.create(p, call, scan, log).map(Some),
                };
                match made {
                    Ok(None) => {}
                    Ok(Some((cam, ty))) => {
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
        self.verify_tick(call, hooked, log);
    }

    /// (hook) Takes the batch in flight's results; false while it waits.
    fn land(&mut self, vm: &mut dyn Vm, log: &mut dyn FnMut(String)) -> bool {
        let Some((what, waited)) = self.flight.as_mut() else {
            return true;
        };
        let Some(res) = vm.done() else {
            *waited += 1;
            let name = if what.is_some() { "create" } else { "release" };
            if *waited == VM_WAIT_TICKS && vm.busy() {
                // Still queued: it runs after a script with a handler returns; a dropped job
                // could otherwise run later and leave a camera nothing holds.
                log(format!("trainer cam: the {name} still waits for a script with a handler"));
            } else if *waited > VM_WAIT_TICKS && !vm.busy() {
                let what = *what;
                self.flight = None;
                log(format!("trainer cam: the {name} was dropped (no script with a handler ran it)"));
                if let Some((p, _)) = what {
                    self.failed = Some((p, RETRY_TICKS));
                }
            }
            return false;
        };
        let Some((p, ty)) = self.flight.take().and_then(|f| f.0) else {
            return true;
        };
        let cam = match res.first() {
            Some(Ok(r)) => i64::from(r[0] as u32 as i32),
            _ => -1,
        };
        let errs: Vec<&str> = res.iter().filter_map(|r| r.as_ref().err().map(String::as_str)).collect();
        if cam >= 0 && errs.is_empty() && res.len() == CREATE_CALLS {
            self.held = Some((p, cam, ty));
            self.verify = Some(VERIFY_TICKS);
            self.check = CHECK_TICKS;
            self.rendering = true;
        } else {
            log(format!(
                "trainer cam: {} made no camera on a script thread (gave {cam}{}{})",
                type_name(ty),
                if errs.is_empty() { "" } else { "; " },
                errs.join("; ")
            ));
            self.bad.push(ty);
            if cam >= 0 {
                self.releasing.push(cam);
            }
        }
        true
    }

    /// (hook) Queues the next type's create; `Ok(None)` while it runs or the hook is busy.
    fn start_create(
        &mut self,
        p: Pose,
        vm: &mut dyn Vm,
        scan: &mut Scan,
        log: &mut dyn FnMut(String),
    ) -> Result<Option<(i64, u32)>, String> {
        if self.flight.is_some() || !self.releasing.is_empty() {
            return Ok(None);
        }
        let ty = self.next_type(scan, log)?;
        if vm.start(create_calls(ty, p))? {
            self.flight = Some((Some((p, ty)), 0));
        }
        Ok(None)
    }

    fn drop_cam(&mut self, cam: i64, call: &mut Native, hooked: bool) {
        if hooked {
            self.releasing.push(cam);
        } else {
            self.release(cam, call);
        }
    }

    fn verify_tick(&mut self, call: &mut Native, hooked: bool, log: &mut dyn FnMut(String)) {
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
                let ok = near(s, p);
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
            self.drop_cam(cam, call, hooked);
            self.held = None;
            self.bad.push(ty);
            if self.good == Some(ty) {
                self.good = None;
            }
        }
    }

    fn hold(&mut self, p: Pose, cam: i64, call: &mut Native, hooked: bool, log: &mut dyn FnMut(String)) {
        if self.check > 0 {
            self.check -= 1;
            return;
        }
        self.check = CHECK_TICKS;
        if hooked {
            // The camera's natives run on a script thread; the screen says whether it holds.
            if !on_screen(call).is_ok_and(|s| near(s, p)) {
                log(format!("trainer cam: camera {cam} no longer shown; pinning again"));
                self.held = None;
                self.releasing.push(cam);
            }
            return;
        }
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
            let ty = self.next_type(scan, log)?;
            match make(ty, p, call) {
                Ok(cam) => return Ok((cam, ty)),
                Err(e) => {
                    log(format!("trainer cam: {} made no camera ({e})", type_name(ty)));
                    self.bad.push(ty);
                }
            }
        }
    }

    /// The next type to try; scans the registry once the named ones failed.
    fn next_type(&mut self, scan: &mut Scan, log: &mut dyn FnMut(String)) -> Result<u32, String> {
        loop {
            if let Some(ty) = self.candidates().first().copied() {
                return Ok(ty);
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
    let [c, d] = pack(to_game(p.rot));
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
    let mut hook = Hook;
    let vm: Option<&mut dyn Vm> = if super::vmcall::installed() { Some(&mut hook) } else { None };
    live.pin.tick(want, &mut lent, vm, &mut scan, &mut |l| tracing::info!("{l}"));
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
                        rot: from_game(unpack([a[3], a[4], 0, 0])),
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
                        GET_FINAL_RENDERED_CAM_ROT => {
                            let r = pack(to_game(p.rot));
                            Some([r[0], r[1], 0, 0])
                        }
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

    /// The same pose up to the float error of the radians round trip.
    fn same(a: Pose, b: Pose) -> bool {
        dist(a.pos, b.pos) < 1e-3 && deg(a.rot, b.rot) < 1e-2 && (a.fov - b.fov).abs() < 1e-4
    }

    #[test]
    fn rotations_go_to_the_title_in_radians_and_come_back_in_one_degree_form() {
        // What the title gave back for a pin asked at -8, 0, 0 as radians (gpud 20261130T043133266).
        let back = from_game([-1.425, std::f32::consts::PI, std::f32::consts::PI]);
        let asked = from_game([-8.0, 0.0, 0.0]);
        assert!(deg(back, asked) < 0.05, "{back:?} {asked:?}");
        for r in [[-8.0, 0.0, 0.0], [-15.0, 0.0, 180.0], [10.0, 5.0, -135.0], [0.0, 0.0, 90.0]] {
            let b = from_game(to_game(r));
            assert!(deg(r, b) < 1e-2, "{r:?} {b:?}");
            assert!((r[0] - b[0]).abs() < 1e-2 && (r[1] - b[1]).abs() < 1e-2, "pitch and roll kept: {r:?} {b:?}");
        }
        assert!((deg([0.0, 0.0, 0.0], [0.0, 0.0, 90.0]) - 90.0).abs() < 1e-3);
        assert!((deg([-8.0, 0.0, 0.0], [-8.0, 0.0, 10.0]) - 10.0).abs() < 0.05);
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
            pin.tick(want, &mut |h, a| f.call(h, a), None, &mut scan, &mut |l| lines.push(l));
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
        assert!(same(f.shown(), want));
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
        assert!(same(f.shown(), want));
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
        assert!(same(f.shown(), GAME));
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
        assert!(same(f.shown(), want), "{:?} {want:?}", f.shown());
    }

    /// The hook: runs a batch on the fake title a few ticks after it is queued.
    struct FakeVm<'a> {
        f: &'a mut Fake,
        queued: Option<(Vec<(u64, Vec<u64>)>, u32)>,
        /// Natives that give nothing outside the hook (the create, as in game).
        batches: usize,
    }

    impl Vm for FakeVm<'_> {
        fn start(&mut self, calls: Vec<(u64, Vec<u64>)>) -> Result<bool, String> {
            if self.queued.is_some() {
                return Ok(false);
            }
            self.queued = Some((calls, 2));
            Ok(true)
        }
        fn done(&mut self) -> Option<Vec<Result<[u64; 4], String>>> {
            let (_, n) = self.queued.as_mut()?;
            if *n > 0 {
                *n -= 1;
                return None;
            }
            let (calls, _) = self.queued.take()?;
            self.batches += 1;
            let mut out = Vec::new();
            let mut first = None;
            for (h, a) in calls {
                if a.contains(&FIRST) && first.is_none_or(|f: u64| (f as u32 as i32) < 0) {
                    out.push(Err("no handle".into()));
                    break;
                }
                let a: Vec<u64> = a.iter().map(|&x| if x == FIRST { first.unwrap() } else { x }).collect();
                let r = self.f.call(h, &a).unwrap_or([0; 4]);
                first.get_or_insert(r[0]);
                out.push(Ok(r));
            }
            Some(out)
        }
        fn busy(&self) -> bool {
            self.queued.is_some()
        }
    }

    #[test]
    fn through_the_hook_the_camera_is_made_on_a_script_thread_and_given_back_there() {
        let want = Pose::parse("3,4,5,-8,0,30,48").unwrap();
        let mut f = Fake {
            bad_types: vec![TYPES[0].0],
            ..Fake::default()
        };
        let mut pin = Pin::default();
        let mut lines = Vec::new();
        let mut vm = FakeVm { f: &mut f, queued: None, batches: 0 };
        let mut no_scan = || Err::<Vec<super::super::camtypes::Kind>, String>("unused".into());
        let mut idle = |_: u64, _: &[u64]| -> Option<[u64; 4]> { None };
        for _ in 0..3 * VERIFY_TICKS {
            // Outside the hook only the screen reads answer; they go to the fake title too.
            let shown = vm.f.shown();
            let mut screen = |h: u64, a: &[u64]| match h {
                GET_FINAL_RENDERED_CAM_COORD => Some([pack(shown.pos)[0], pack(shown.pos)[1], 0, 0]),
                GET_FINAL_RENDERED_CAM_ROT => {
                    let r = pack(to_game(shown.rot));
                    Some([r[0], r[1], 0, 0])
                }
                GET_FINAL_RENDERED_CAM_FOV => Some([u64::from(shown.fov.to_bits()), 0, 0, 0]),
                _ => idle(h, a),
            };
            pin.tick(Some(want), &mut screen, Some(&mut vm), &mut no_scan, &mut |l| lines.push(l));
        }
        assert!(lines[0].starts_with("trainer cam: DEFAULT_SCRIPTED_CAMERA 019286a9 made no camera on a script thread (gave -1; no handle)"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("trainer cam: pinned at") && l.contains(TYPES[1].1)), "{lines:?}");
        assert!(same(vm.f.shown(), want));
        for _ in 0..10 {
            pin.tick(None, &mut idle, Some(&mut vm), &mut no_scan, &mut |l| lines.push(l));
        }
        assert!(same(vm.f.shown(), GAME));
        assert!(vm.f.cams.is_empty(), "destroyed on the script thread");
        assert_eq!(vm.batches, 3, "create -1, create, release");
    }

    #[test]
    fn a_create_that_waits_for_a_script_is_not_counted_as_failed_and_a_dropped_one_is_tried_again() {
        let want = Pose::parse("3,4,5,-8,0,30,48").unwrap();
        let mut f = Fake::default();
        let mut pin = Pin::default();
        let mut lines = Vec::new();
        let mut vm = FakeVm { f: &mut f, queued: None, batches: 0 };
        let mut no_scan = || Err::<Vec<super::super::camtypes::Kind>, String>("unused".into());
        let mut idle = |_: u64, _: &[u64]| -> Option<[u64; 4]> { None };
        pin.tick(Some(want), &mut idle, Some(&mut vm), &mut no_scan, &mut |l| lines.push(l));
        // No script with a handler returns for a long time.
        vm.queued.as_mut().unwrap().1 = u32::MAX;
        for _ in 0..VM_WAIT_TICKS + 5 {
            pin.tick(Some(want), &mut idle, Some(&mut vm), &mut no_scan, &mut |l| lines.push(l));
        }
        assert_eq!(lines, ["trainer cam: the create still waits for a script with a handler"]);
        assert!(pin.bad.is_empty());
        vm.queued = None;
        for _ in 0..3 {
            pin.tick(Some(want), &mut idle, Some(&mut vm), &mut no_scan, &mut |l| lines.push(l));
        }
        assert_eq!(lines[1], "trainer cam: the create was dropped (no script with a handler ran it)");
        assert!(pin.bad.is_empty() && pin.failed.is_some() && vm.queued.is_none());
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
        assert!(same(f.shown(), want), "asked to render again");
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
        assert!(same(f.shown(), want));
        let lines = run(&mut pin, &mut f, None, 2);
        assert_eq!(
            lines,
            ["trainer cam: released (the game's own camera again)"]
        );
        assert!(same(f.shown(), GAME));
        assert!(f.cams.is_empty());
    }

    #[test]
    fn a_new_pose_replaces_the_camera() {
        let a = Pose::parse("1,2,3,0,0,0").unwrap();
        let b = Pose::parse("4,5,6,0,0,45").unwrap();
        let (mut pin, mut f) = (Pin::default(), Fake::default());
        run(&mut pin, &mut f, Some(a), VERIFY_TICKS + 2);
        run(&mut pin, &mut f, Some(b), VERIFY_TICKS + 2);
        assert!(same(f.shown(), b));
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
        assert!(same(Pose::parse(back).unwrap(), GAME));
    }
}
