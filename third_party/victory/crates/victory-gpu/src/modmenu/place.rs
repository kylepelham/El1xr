//! (El1xr) Where a trainer vehicle ends up (`VICTORY_TRAINER_PLACE=1`, Live, with the direct
//! spawn): the cheat spawn drops the vehicle at a spot of its own, which by the canal is over the
//! water (r33: the Sultan held ~4 m over the canal at the pier, then fell in). Once the vehicle
//! exists it is moved, before the player is seated, to the first spot around the player (8
//! directions, [`STEPS`]) where its whole footprint fits:
//! - ground near the player's feet under its centre, no water reported there;
//! - ground within [`FLAT`] of the centre under each corner and each side's middle (the model's
//!   own size, GET_MODEL_DIMENSIONS): r34's ambulance on the pier had its centre on the deck and
//!   half its body over the canal;
//! - clear of the player and of the vehicles placed before ([`ROOM`]): r34's second ambulance went
//!   into the spot of the first.
//!
//! Else the nearest road node (GET_CLOSEST_VEHICLE_NODE_WITH_HEADING) with the same checks, facing
//! along the road; else it stays where the spawn put it and the line says why. It is unfrozen, asked
//! to load collision, set down on its wheels (SET_VEHICLE_ON_GROUND_PROPERLY) and its physics woken,
//! so it simulates at once; the line reads back where it is and whether it is in water.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::spawn::{LAND_ABOVE, LAND_BELOW};
use super::teleport::{pack, show, unpack};

pub const VAR: &str = "VICTORY_TRAINER_PLACE";
pub const GET_ENTITY_COORDS: u64 = 0x6c66_0bb2_5792_a0f9;
pub const GET_ENTITY_FORWARD: u64 = 0xa44f_6468_dbed_263f;
pub const GET_ENTITY_HEADING: u64 = 0x91d0_aaf8_3dcf_226a;
pub const GET_ENTITY_MODEL: u64 = 0x6def_2c9a_2589_560c;
pub const MODEL_DIMENSIONS: u64 = 0x2fab_5818_2347_222a;
pub const GROUND_Z: u64 = 0x9ce6_1954_d5d6_3565;
pub const WATER_HEIGHT: u64 = 0xd77e_c096_0357_4dc0;
pub const ROAD_NODE: u64 = 0x34db_ccab_dc30_02b3;
pub const SET_ENTITY_COORDS: u64 = 0xf9f5_fd94_f97b_c258;
pub const SET_ENTITY_HEADING: u64 = 0xba3b_9ae4_30d4_63f9;
pub const FREEZE: u64 = 0x294e_68ab_8261_0485;
pub const LOAD_COLLISION: u64 = 0x12b7_f8d1_6461_1ce5;
pub const ON_GROUND: u64 = 0xfe1f_80ad_8d9c_ccda;
pub const ACTIVATE_PHYSICS: u64 = 0x0f1d_f8cf_8efc_ee52;
pub const IN_WATER: u64 = 0x53bb_98dc_221a_3eda;
pub const UPRIGHT_VALUE: u64 = 0xae9f_3c41_a9c6_7419;
pub const NTH_NODE_ID: u64 = 0x5808_8992_beeb_1557;
pub const NODE_ID_VALID: u64 = 0x0b0f_4c34_a7d6_5fd5;
pub const NODE_POSITION: u64 = 0xdb21_1e04_7172_8d00;
pub const RANDOM_NODE: u64 = 0xbf48_c582_6c1f_247b;
pub const ROAD_SIDE: u64 = 0x737f_f61b_e90b_904e;
pub const POINT_ON_ROAD: u64 = 0x03ac_94f6_eda4_0b54;
/// GET_ENTITY_UPRIGHT_VALUE at least this (about 25 degrees of roll or pitch) counts as upright.
pub const UPRIGHT_MIN: f32 = 0.9;
/// How long after placement the vehicle is checked for upright (it has settled on its wheels).
pub const UPRIGHT_WAIT: Duration = Duration::from_millis(1500);
/// Ground spread allowed under the footprint per metre of length, and its bounds (r36c: the
/// ambulance, 7.4 m, tipped on the canal bank): 0.2 m for a bike, 0.35 m for a bus or truck.
pub const SPREAD_PER_M: f32 = 0.06;
pub const SPREAD: [f32; 2] = [0.2, 0.35];
/// The left and right sides' ground may differ by this much per metre of width (roll).
pub const CROSS_PER_M: f32 = 0.07;
/// The ground's normal must be at least this upright (about 15 degrees), when the game gives it.
pub const NORMAL_Z: f32 = 0.96;
/// Rings sampled for a road when the node natives find none, metres.
pub const RINGS: [f32; 7] = [10.0, 20.0, 35.0, 50.0, 70.0, 95.0, 120.0];
pub const RANDOM_RADIUS: f32 = 150.0;
/// Ground below 0 is the canal's or the sea's floor (r36: the water natives said "no water" over
/// the canal shallows at z -0.7 to -1.8, and the ambulances and the sanchez were placed there);
/// ground below this is refused only with water within [`NEAR_WATER`] (a low beach or waterfront
/// street is dry land).
pub const SEA_FLOOR: f32 = 0.3;
pub const NEAR_WATER: f32 = 10.0;

/// Whether ground at `g` is the water's floor; `wet` says whether water lies near (asked only for
/// ground between 0 and [`SEA_FLOOR`]).
pub fn sea_floor(g: f32, wet: impl FnOnce() -> bool) -> bool {
    g < 0.0 || (g < SEA_FLOOR && wet())
}
/// A vehicle's ground may lie this far below the player's feet at most (the deck's edge to the
/// shallows under it was 2-3 m).
pub const BELOW_FEET: f32 = 1.2;

/// Distances tried around the player: clear of the player, not so far it is out of sight.
pub const STEPS: [f32; 7] = [5.0, 7.0, 9.0, 12.0, 15.0, 19.0, 24.0];
/// The probe starts this far over the feet (over a car, under most roofs).
pub const PROBE_UP: f32 = 3.0;
/// Set down this far over the ground; SET_VEHICLE_ON_GROUND_PROPERLY then puts the wheels on it.
pub const LIFT: f32 = 0.5;
/// The footprint's ground may differ from its centre's by this much (a kerb, a slope).
pub const FLAT: f32 = 0.6;
/// Extra room kept around the footprint (to the player and to earlier vehicles).
pub const ROOM: f32 = 1.5;
/// A vehicle's half width, half length and height.
pub type Size = [f32; 3];
/// When the model's size cannot be read (a saloon).
pub const DEFAULT_HALF: Size = [1.0, 2.5, 1.6];
/// Room kept over the roof: the ground seen from above the roof must be the ground seen from the
/// feet (r35: an ambulance placed under the house's stairs lay on its side).
pub const HEADROOM: f32 = 1.0;
/// Vehicles placed before (their references), kept clear of; the newest last.
pub const KEEP: usize = 6;
/// A road node further than this is not "near".
pub const ROAD_MAX: f32 = 80.0;
/// The player's "nearest road" teleport accepts a road this far (r37: 135-149 m was the nearest).
pub const TELEPORT_ROAD_MAX: f32 = 200.0;
/// GET_CLOSEST_VEHICLE_NODE_WITH_HEADING's node type (1: any road) and its z weighting.
pub const NODE_TYPE: u64 = 1;
pub const NODE_Z: f32 = 3.0;

static PLACED: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());

/// A vector a native writes: 16-byte aligned, as the game's vector stores may need.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default)]
pub struct V4(pub [f32; 4]);

impl V4 {
    fn ptr(&mut self) -> u64 {
        self.0.as_mut_ptr() as u64
    }
    fn get(&self) -> [f32; 4] {
        // SAFETY: ours and alive; a native may have written it through the pointer.
        unsafe { std::ptr::read_volatile(&self.0) }
    }
}

pub fn on() -> bool {
    victory_core::settings::live_var("VICTORY_TRAINER_PLACE").is_some_and(|v| v.trim() == "1")
}

/// A native by its hash, with its cells (`None`: not found, or it faulted).
pub type Call<'a> = dyn FnMut(u64, &[u64]) -> Option<[u64; 4]> + 'a;

fn f(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn ground(call: &mut Call, x: f32, y: f32, from: f32) -> Option<f32> {
    ground_n(call, x, y, from).map(|g| g.0)
}

/// The ground under x, y and how upright its normal is (`None`: the game gave no normal).
fn ground_n(call: &mut Call, x: f32, y: f32, from: f32) -> Option<(f32, Option<f32>)> {
    let mut z = V4::default();
    let mut normal = V4::default();
    let [a, b] = pack([x, y, from]);
    let r = call(GROUND_Z, &[a, b, z.ptr(), normal.ptr()])?;
    let g = z.get()[0];
    let n = normal.get();
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    let up = (len.is_finite() && len > 0.5).then(|| n[2] / len);
    (r[0] & 0xff != 0 && g.is_finite()).then_some((g, up))
}

/// Whether water lies under x, y (its surface, when it does).
fn water(call: &mut Call, x: f32, y: f32, from: f32) -> Option<f32> {
    let mut h = V4::default();
    let [a, b] = pack([x, y, from]);
    let r = call(WATER_HEIGHT, &[a, b, h.ptr()])?;
    let w = h.get()[0];
    (r[0] & 0xff != 0 && w.is_finite()).then_some(w)
}

/// What a footprint must keep clear of: points (the player, earlier vehicles) and their radius.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keep {
    pub points: Vec<([f32; 2], f32)>,
}

/// The footprint's probe points for a vehicle at `c` facing `dir` (unit): the four corners and
/// the middle of each side.
pub fn footprint(c: [f32; 2], dir: [f32; 2], half: [f32; 2]) -> [[f32; 2]; 8] {
    let [fx, fy] = dir;
    let [sx, sy] = [fy, -fx];
    let at = |l: f32, w: f32| {
        [
            c[0] + fx * l * half[1] + sx * w * half[0],
            c[1] + fy * l * half[1] + sy * w * half[0],
        ]
    };
    [
        at(1.0, 1.0),
        at(1.0, -1.0),
        at(-1.0, 1.0),
        at(-1.0, -1.0),
        at(1.0, 0.0),
        at(-1.0, 0.0),
        at(0.0, 1.0),
        at(0.0, -1.0),
    ]
}

/// Whether a vehicle fits at `c` (x, y) facing `dir`: its ground under the centre when it does.
/// `feet`: the height the centre's ground must be near ([`LAND_BELOW`], [`LAND_ABOVE`]).
pub fn fits(
    call: &mut Call,
    c: [f32; 2],
    feet: f32,
    dir: [f32; 2],
    half: Size,
    keep: &Keep,
) -> Result<f32, &'static str> {
    let r = half[0].hypot(half[1]);
    if keep
        .points
        .iter()
        .any(|(q, qr)| (q[0] - c[0]).hypot(q[1] - c[1]) < r + qr + ROOM)
    {
        return Err("taken");
    }
    let from = feet + PROBE_UP;
    let g = ground(call, c[0], c[1], from).ok_or("no ground")?;
    if g < feet - LAND_BELOW.min(BELOW_FEET) || g > feet + LAND_ABOVE {
        return Err("ground not at the feet");
    }
    let wet = |call: &mut Call| {
        [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0]]
            .iter()
            .any(|d| {
                water(
                    call,
                    c[0] + d[0] * NEAR_WATER,
                    c[1] + d[1] * NEAR_WATER,
                    from,
                )
                .is_some()
            })
    };
    if sea_floor(g, || wet(call)) {
        return Err("below sea level");
    }
    // The vertical water probe also meets the water under a pier's deck (r36b refused every
    // deck spot and left the cars in the canal): the sea-level floor above covers the shallows.
    if water(call, c[0], c[1], from).is_some() {
        return Err("water");
    }
    let over = g + half[2] + HEADROOM;
    let mut hs = [0f32; 8];
    for (i, q) in footprint(c, dir, [half[0], half[1]])
        .into_iter()
        .enumerate()
    {
        match ground_n(call, q[0], q[1], from) {
            Some((h, _)) if (h - g).abs() > FLAT => return Err("does not fit"),
            Some((_, Some(up))) if up < NORMAL_Z => return Err("too steep"),
            Some((h, _)) => hs[i] = h,
            None => return Err("does not fit"),
        }
    }
    flat(&hs, g, half)?;
    for q in std::iter::once(c).chain(footprint(c, dir, [half[0], half[1]])) {
        match ground(call, q[0], q[1], over.max(from)) {
            Some(h) if (h - g).abs() <= FLAT => {}
            _ => return Err("no headroom"),
        }
    }
    Ok(g)
}

/// Whether the ground under a footprint ([`footprint`]'s order) is flat enough for the vehicle:
/// the spread over all points within [`SPREAD_PER_M`] of its length, and the left and right
/// sides within [`CROSS_PER_M`] of its width.
pub fn flat(hs: &[f32; 8], centre: f32, half: Size) -> Result<(), &'static str> {
    let (lo, hi) = hs
        .iter()
        .fold((centre, centre), |(lo, hi), &h| (lo.min(h), hi.max(h)));
    let spread = (SPREAD_PER_M * 2.0 * half[1]).clamp(SPREAD[0], SPREAD[1]);
    if hi - lo > spread {
        return Err("not flat");
    }
    let left = (hs[0] + hs[2] + hs[6]) / 3.0;
    let right = (hs[1] + hs[3] + hs[7]) / 3.0;
    if (left - right).abs() > CROSS_PER_M * 2.0 * half[0] {
        return Err("tilted sideways");
    }
    Ok(())
}

fn unit(v: [f32; 2]) -> [f32; 2] {
    let n = v[0].hypot(v[1]);
    if n > 1e-3 {
        [v[0] / n, v[1] / n]
    } else {
        [0.0, 1.0]
    }
}

/// The forward vector of a heading in degrees (GTA: 0 north, counter-clockwise).
pub fn dir_of(heading: f32) -> [f32; 2] {
    let r = heading.to_radians();
    [-r.sin(), r.cos()]
}

/// Where the vehicle goes and which way it faces, and how the spot was found; else why not.
pub fn spot(
    call: &mut Call,
    p: [f32; 3],
    fwd: [f32; 2],
    heading: f32,
    half: Size,
    keep: &Keep,
) -> Result<([f32; 3], f32, &'static str), String> {
    let [dx, dy] = unit(fwd);
    let d = std::f32::consts::FRAC_1_SQRT_2;
    let dirs = [
        [dx, dy],
        [-dy, dx],
        [dy, -dx],
        [(dx - dy) * d, (dy + dx) * d],
        [(dx + dy) * d, (dy - dx) * d],
        [-dx, -dy],
        [(-dx - dy) * d, (-dy + dx) * d],
        [(-dx + dy) * d, (-dy - dx) * d],
    ];
    let mut why = std::collections::BTreeMap::<&str, u32>::new();
    for &step in &STEPS {
        for u in dirs {
            let c = [p[0] + u[0] * step, p[1] + u[1] * step];
            match fits(call, c, p[2], [dx, dy], half, keep) {
                Ok(g) => return Ok(([c[0], c[1], g], heading, "land beside the player")),
                Err(e) => *why.entry(e).or_default() += 1,
            }
        }
    }
    match road(call, p, heading, half, keep) {
        Ok(r) => Ok(r),
        Err(e) => Err(format!("around the player {why:?}; road: {e}")),
    }
}

/// A road point near `p` and the road's heading there, and which way found it; else what each
/// way said. r35/r36: GET_CLOSEST_VEHICLE_NODE_WITH_HEADING returned 0 at the pier and the house
/// with node types 1 and 0, so the n-th node id, rings of points asked IS_POINT_ON_ROAD, a random
/// node and the side of the road are tried in turn (r37: the random node came back 100-150 m off
/// with a road beside the house, so the rings go before it).
pub fn road_point(call: &mut Call, p: [f32; 3]) -> Result<([f32; 3], f32, &'static str), String> {
    let [a, b] = pack(p);
    let ok3 = |n: [f32; 4]| {
        let v = [n[0], n[1], n[2]];
        (v.iter().all(|x| x.is_finite()) && (v[0] != 0.0 || v[1] != 0.0)).then_some(v)
    };
    let mut said = Vec::new();
    for t in [NODE_TYPE, 0] {
        let (mut node, mut h) = (V4::default(), V4::default());
        let r = call(ROAD_NODE, &[a, b, node.ptr(), h.ptr(), t, f(NODE_Z), 0]);
        match (r, ok3(node.get())) {
            (Some(r), Some(n)) if r[0] & 0xff != 0 => return Ok((n, h.get()[0], "closest node")),
            (r, _) => said.push(format!("closest node type {t}: {:x?}", r.map(|r| r[0]))),
        }
    }
    for flags in [0u64, 1] {
        let (mut h, mut lanes) = (V4::default(), V4::default());
        let id = call(
            NTH_NODE_ID,
            &[a, b, 1, h.ptr(), lanes.ptr(), flags, f(NODE_Z), 0],
        )
        .map(|r| r[0] as u32);
        let valid = id.is_some_and(|i| {
            call(NODE_ID_VALID, &[u64::from(i)]).is_some_and(|r| r[0] & 0xff != 0)
        });
        if let (Some(i), true) = (id, valid) {
            let mut pos = V4::default();
            if call(NODE_POSITION, &[u64::from(i), pos.ptr()]).is_some()
                && let Some(n) = ok3(pos.get())
            {
                return Ok((n, h.get()[0], "n-th node id"));
            }
        }
        said.push(format!("n-th node flags {flags}: id {id:x?} valid {valid}"));
    }
    let mut asked = 0;
    for &ring in &RINGS {
        for k in 0..16 {
            let t = k as f32 * std::f32::consts::TAU / 16.0;
            let (x, y) = (p[0] + ring * t.cos(), p[1] + ring * t.sin());
            let Some(g) = ground(call, x, y, p[2] + 30.0) else {
                continue;
            };
            asked += 1;
            let [qa, qb] = pack([x, y, g]);
            if call(POINT_ON_ROAD, &[qa, qb, 0, 0]).is_some_and(|r| r[0] & 0xff != 0) {
                return Ok(([x, y, g], f32::NAN, "ring sample"));
            }
        }
    }
    said.push(format!("rings: {asked} points with ground, none on a road"));
    {
        let (mut pos, mut id) = (V4::default(), V4::default());
        let r = call(
            RANDOM_NODE,
            &[a, b, f(RANDOM_RADIUS), 0, 0, 0, pos.ptr(), id.ptr()],
        );
        match (r, ok3(pos.get())) {
            (Some(r), Some(n)) if r[0] & 0xff != 0 => return Ok((n, f32::NAN, "random node")),
            (r, _) => said.push(format!("random node: {:x?}", r.map(|r| r[0]))),
        }
    }
    {
        let mut pos = V4::default();
        let r = call(ROAD_SIDE, &[a, b, u64::from(u32::MAX), pos.ptr()]);
        match (r, ok3(pos.get())) {
            (Some(r), Some(n)) if r[0] & 0xff != 0 => return Ok((n, f32::NAN, "side of the road")),
            (r, _) => said.push(format!("side of the road: {:x?}", r.map(|r| r[0]))),
        }
    }
    Err(said.join("; "))
}

/// The nearest road point within [`ROAD_MAX`] where the vehicle fits, facing along the road.
pub fn road(
    call: &mut Call,
    p: [f32; 3],
    heading: f32,
    half: Size,
    keep: &Keep,
) -> Result<([f32; 3], f32, &'static str), String> {
    let (n, nh, how) = road_point(call, p)?;
    let far = (n[0] - p[0]).hypot(n[1] - p[1]);
    if far > ROAD_MAX {
        return Err(format!(
            "nearest road {} ({how}) is {far:.0} m away",
            show(n)
        ));
    }
    let nh = if nh.is_finite() { nh } else { heading };
    let g = fits(call, [n[0], n[1]], n[2], dir_of(nh), half, keep)
        .map_err(|e| format!("road {} ({how}) {e}", show(n)))?;
    Ok(([n[0], n[1], g], nh, how))
}

/// Moves the player to the nearest road (trainer word `road`): a known road spot for spawn tests
/// and the menu's "Teleport to nearest road".
pub fn to_road(call: &mut Call, player: [u64; 2]) -> (bool, String) {
    let Some(p) = call(GET_ENTITY_COORDS, &[player[0], player[1], 0]).map(unpack) else {
        return (false, "road: no player position".into());
    };
    let (n, nh, how) = match road_point(call, p) {
        Ok(r) => r,
        Err(e) => return (false, format!("road: none near {}: {e}", show(p))),
    };
    let far = (n[0] - p[0]).hypot(n[1] - p[1]);
    if far > TELEPORT_ROAD_MAX {
        return (
            false,
            format!("road: nearest road {} ({how}) is {far:.0} m away", show(n)),
        );
    }
    let g = ground(call, n[0], n[1], n[2] + PROBE_UP).unwrap_or(n[2]);
    let (s, h) = ([n[0], n[1], g], if nh.is_finite() { nh } else { 0.0 });
    let [a, b] = pack([s[0], s[1], s[2] + 1.0]);
    let r = call(
        SET_ENTITY_COORDS,
        &[player[0], player[1], a, b, 0, 0, 0, 0, 0],
    );
    let _ = call(SET_ENTITY_HEADING, &[player[0], player[1], f(h)]);
    (
        r.is_some(),
        format!(
            "road: player moved from {} to {} heading {h:.0} ({how})",
            show(p),
            show(s)
        ),
    )
}

/// Puts `vehicle` back on its wheels where it is (trainer word `flip`), physics awake.
pub fn flip(call: &mut Call, vehicle: [u64; 2]) -> (bool, String) {
    let [v0, v1] = vehicle;
    let _ = call(FREEZE, &[v0, v1, 0]);
    let ok = call(ON_GROUND, &[v0, v1, 0, 0, 0]).is_some_and(|r| r[0] & 0xff != 0);
    let _ = call(ACTIVATE_PHYSICS, &[v0, v1]);
    let at = call(GET_ENTITY_COORDS, &[v0, v1, 0]).map(unpack);
    (
        ok,
        format!(
            "flip: on its wheels {ok}; now {}",
            at.map_or("?".into(), show)
        ),
    )
}

/// The vehicle's half width and half length from its model's size, else [`DEFAULT_HALF`].
fn half_of(call: &mut Call, v: [u64; 2]) -> (Size, bool) {
    let Some(model) = call(GET_ENTITY_MODEL, &[v[0], v[1]]).map(|r| r[0]) else {
        return (DEFAULT_HALF, false);
    };
    let (mut lo, mut hi) = (V4::default(), V4::default());
    if call(MODEL_DIMENSIONS, &[model, lo.ptr(), hi.ptr()]).is_none() {
        return (DEFAULT_HALF, false);
    }
    let (lo, hi) = (lo.get(), hi.get());
    let half = [(hi[0] - lo[0]) / 2.0, (hi[1] - lo[1]) / 2.0, hi[2] - lo[2]];
    if half
        .iter()
        .all(|h| h.is_finite() && (0.2..12.0).contains(h))
    {
        (half, true)
    } else {
        (DEFAULT_HALF, false)
    }
}

/// Moves `vehicle` to dry land near `player`, clear of `avoid` (spots it tipped on), and wakes
/// it; the line for the log and the spot's centre and the vehicle's radius.
pub fn place(
    call: &mut Call,
    player: [u64; 2],
    vehicle: [u64; 2],
    avoid: &[([f32; 2], f32)],
) -> (String, Option<([f32; 2], f32)>) {
    let Some(p) = call(GET_ENTITY_COORDS, &[player[0], player[1], 0]).map(unpack) else {
        return ("placement: no player position".into(), None);
    };
    let fwd = call(GET_ENTITY_FORWARD, &[player[0], player[1]]).map_or([0.0, 1.0], |r| {
        let v = unpack(r);
        [v[0], v[1]]
    });
    let heading = call(GET_ENTITY_HEADING, &[player[0], player[1]])
        .map_or(0.0, |r| f32::from_bits(r[0] as u32));
    let [v0, v1] = vehicle;
    let (half, measured) = half_of(call, vehicle);
    let mut keep = Keep {
        points: vec![([p[0], p[1]], 0.5)],
    };
    keep.points.extend_from_slice(avoid);
    let mut centre = None;
    let before: Vec<[u64; 2]> = PLACED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for o in before.iter().filter(|o| **o != vehicle) {
        if let Some(q) = call(GET_ENTITY_COORDS, &[o[0], o[1], 0]).map(unpack)
            && q.iter().all(|v| v.is_finite())
            && (q[0] != 0.0 || q[1] != 0.0)
        {
            let oh = half_of(call, *o).0;
            keep.points.push(([q[0], q[1]], oh[0].hypot(oh[1])));
        }
    }
    let _ = call(FREEZE, &[v0, v1, 0]);
    let _ = call(LOAD_COLLISION, &[v0, v1, 1]);
    let how = match spot(call, p, fwd, heading, half, &keep) {
        Ok((s, h, how)) => {
            let [a, b] = pack([s[0], s[1], s[2] + LIFT]);
            let _ = call(SET_ENTITY_COORDS, &[v0, v1, a, b, 0, 0, 0, 0, 0]);
            let _ = call(SET_ENTITY_HEADING, &[v0, v1, f(h)]);
            centre = Some(([s[0], s[1]], half[0].hypot(half[1])));
            format!("moved to {} ({how}, heading {h:.0})", show(s))
        }
        // r36b: left where the spawn put it, in the canal, with the player seated under water. The
        // player's own spot is the last resort, when it passes the same checks as any spot (not
        // inside stairs or geometry, not over water); else it stays where the spawn put it, and
        // the line says whether that is in water (the upright check still follows).
        Err(e) => {
            let own = fits(
                call,
                [p[0], p[1]],
                p[2],
                dir_of(heading),
                half,
                &Keep::default(),
            );
            match own {
                Ok(g) => {
                    let [a, b] = pack([p[0], p[1], g + LIFT]);
                    let _ = call(SET_ENTITY_COORDS, &[v0, v1, a, b, 0, 0, 0, 0, 0]);
                    let _ = call(SET_ENTITY_HEADING, &[v0, v1, f(heading)]);
                    centre = Some(([p[0], p[1]], half[0].hypot(half[1])));
                    format!(
                        "moved to the player's own spot {} (no room around: {e})",
                        show([p[0], p[1], g])
                    )
                }
                Err(o) => format!(
                    "left where the spawn put it: no spot near {} ({e}) and the player's own spot does not fit ({o})",
                    show(p)
                ),
            }
        }
    };
    {
        let mut placed = PLACED.lock().unwrap_or_else(|e| e.into_inner());
        placed.retain(|o| *o != vehicle);
        placed.push(vehicle);
        let n = placed.len();
        placed.drain(..n.saturating_sub(KEEP));
    }
    let ground = call(ON_GROUND, &[v0, v1, 0, 0, 0]).is_some_and(|r| r[0] & 0xff != 0);
    let _ = call(ACTIVATE_PHYSICS, &[v0, v1]);
    let at = call(GET_ENTITY_COORDS, &[v0, v1, 0]).map(unpack);
    let wet = call(IN_WATER, &[v0, v1]).is_some_and(|r| r[0] & 0xff != 0);
    let line = format!(
        "placement: {how}; size {:.1} x {:.1} m{}; kept clear of {} vehicles and spots; on ground {ground}; now {}; in water {wet}",
        half[0] * 2.0,
        half[1] * 2.0,
        if measured { "" } else { " (default)" },
        keep.points.len() - 1,
        at.map_or("?".into(), show)
    );
    (line, centre)
}

/// A placement in progress: placed, then checked for upright after [`UPRIGHT_WAIT`]; placed once
/// more on the next spot if it is not.
#[derive(Debug)]
struct Job {
    player: [u64; 2],
    vehicle: [u64; 2],
    /// When to check it (`None`: not placed yet).
    check: Option<Instant>,
    tries: u8,
    avoid: Vec<([f32; 2], f32)>,
    lines: Vec<String>,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);
static DONE: Mutex<Option<([u64; 2], String)>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts placing `vehicle` for `player` (done by [`tick`], outside the cheat state's lock).
pub fn request(player: [u64; 2], vehicle: [u64; 2]) {
    *lock(&DONE) = None;
    *lock(&JOB) = Some(Job {
        player,
        vehicle,
        check: None,
        tries: 0,
        avoid: Vec::new(),
        lines: Vec::new(),
    });
}

/// The placement's line once `vehicle` is placed and checked.
pub fn take_done(vehicle: [u64; 2]) -> Option<String> {
    let mut d = lock(&DONE);
    if d.as_ref().is_some_and(|(v, _)| *v == vehicle) {
        return d.take().map(|(_, l)| l);
    }
    None
}

/// GET_ENTITY_UPRIGHT_VALUE: 1 upright, 0 on its side, -1 on its roof.
fn upright(call: &mut Call, v: [u64; 2]) -> Option<f32> {
    call(UPRIGHT_VALUE, &[v[0], v[1]])
        .map(|r| f32::from_bits(r[0] as u32))
        .filter(|u| u.is_finite())
}

/// The game-thread step: places, waits, checks upright, places again once if it is not.
pub fn tick() {
    let Some(mut job) = lock(&JOB).take() else {
        return;
    };
    let mut call = |hash: u64, a: &[u64]| {
        let e = super::native_entry(hash)?;
        // SAFETY: a scanned handler of the image, on the title thread that ticks the trainer.
        unsafe { super::natives::invoke(e, a) }.ok()
    };
    let v = job.vehicle;
    match job.check {
        Some(at) if Instant::now() < at => {
            *lock(&JOB) = Some(job);
            return;
        }
        Some(_) => {
            let u = upright(&mut call, v);
            let at = call(GET_ENTITY_COORDS, &[v[0], v[1], 0]).map(unpack);
            let fine = u.is_none_or(|u| u >= UPRIGHT_MIN);
            job.lines.push(format!(
                "upright {} at {}",
                u.map_or("?".into(), |u| format!("{u:.2}")),
                at.map_or("?".into(), show)
            ));
            if fine || job.tries >= 2 {
                if !fine {
                    let (ok, l) = flip(&mut call, v);
                    job.lines
                        .push(format!("still not upright after a second spot: {l} ({ok})"));
                }
                *lock(&DONE) = Some((v, job.lines.join("; ")));
                return;
            }
            job.lines
                .push("not upright: placed again on the next spot".into());
            if let Some(q) = at {
                let r = half_of(&mut call, v).0;
                job.avoid.push(([q[0], q[1]], r[0].hypot(r[1])));
            }
        }
        None => {}
    }
    let (line, spot) = place(&mut call, job.player, v, &job.avoid);
    job.lines.push(line);
    if let Some(s) = spot {
        job.avoid.push(s);
    }
    job.tries += 1;
    job.check = Some(Instant::now() + UPRIGHT_WAIT);
    *lock(&JOB) = Some(job);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A canal at x < 0 (sea floor -6, water) and dry land at z 2 for x >= 0, with a 3 m wide pier
    /// at z 2 along y over the water at -40 < x < -37 (more than 24 m out); one road node.
    fn world(addr: u64, a: &[u64], node: Option<[f32; 3]>) -> Option<[u64; 4]> {
        let at = unpack([a[0], a[1], 0, 0]);
        let pier = at[0] > -40.0 && at[0] < -37.0;
        let wet = at[0] < 0.0;
        let put = |p: u64, v: f32| unsafe { (p as *mut f32).write(v) };
        match addr {
            GROUND_Z => {
                put(a[2], if pier || !wet { 2.0 } else { -6.0 });
                Some([1, 0, 0, 0])
            }
            // r34: the water native said "no water" over the pier: so does this one.
            WATER_HEIGHT => {
                put(a[2], 0.0);
                Some([u64::from(wet && !pier), 0, 0, 0])
            }
            ROAD_NODE => {
                let n = node?;
                let o = a[2] as *mut f32;
                unsafe { (0..3).for_each(|i| o.add(i).write(n[i])) };
                put(a[3], 90.0);
                Some([1, 0, 0, 0])
            }
            _ => None,
        }
    }

    const CAR: Size = [1.0, 2.4, 1.5];
    const AMBULANCE: Size = [1.3, 3.4, 3.0];

    #[test]
    fn a_spawn_by_the_canal_goes_to_dry_land_never_the_water() {
        let mut call = |addr: u64, a: &[u64]| world(addr, a, None);
        let (s, _, how) = spot(
            &mut call,
            [1.0, 0.0, 2.4],
            [-1.0, 0.0],
            90.0,
            CAR,
            &Keep::default(),
        )
        .unwrap();
        assert!(s[0] - CAR[1] >= 0.0 && s[0] - CAR[0] >= 0.0, "{s:?}");
        assert_eq!(s[2], 2.0);
        assert_eq!(how, "land beside the player");
    }

    #[test]
    fn a_wide_vehicle_does_not_hang_off_a_narrow_pier_and_the_road_is_used() {
        // On the pier, facing across it (the r34 ambulance): no spot on the 3 m deck fits it, the
        // shore is more than 24 m away, so the road node; a wet or far node is refused.
        let pier = [-38.5, 0.0, 2.4];
        let mut call = |addr: u64, a: &[u64]| world(addr, a, Some([30.0, 3.0, 2.0]));
        let (s, h, how) = spot(
            &mut call,
            pier,
            [-1.0, 0.0],
            90.0,
            AMBULANCE,
            &Keep::default(),
        )
        .unwrap();
        assert_eq!((s, h, how), ([30.0, 3.0, 2.0], 90.0, "closest node"));
        let mut wet = |addr: u64, a: &[u64]| world(addr, a, Some([-20.0, 3.0, 0.0]));
        assert!(
            spot(
                &mut wet,
                pier,
                [-1.0, 0.0],
                90.0,
                AMBULANCE,
                &Keep::default()
            )
            .is_err()
        );
        let mut far = |addr: u64, a: &[u64]| world(addr, a, Some([200.0, 3.0, 2.0]));
        let e = spot(
            &mut far,
            pier,
            [-1.0, 0.0],
            90.0,
            AMBULANCE,
            &Keep::default(),
        )
        .unwrap_err();
        assert!(e.contains("m away") && e.contains("does not fit"), "{e}");
    }

    #[test]
    fn a_second_vehicle_keeps_clear_of_the_first() {
        let mut call = |addr: u64, a: &[u64]| world(addr, a, None);
        let p = [10.0, 0.0, 2.4];
        let first = spot(&mut call, p, [0.0, 1.0], 0.0, CAR, &Keep::default())
            .unwrap()
            .0;
        let keep = Keep {
            points: vec![([first[0], first[1]], CAR[0].hypot(CAR[1]))],
        };
        let second = spot(&mut call, p, [0.0, 1.0], 0.0, CAR, &keep).unwrap().0;
        let gap = (second[0] - first[0]).hypot(second[1] - first[1]);
        assert!(
            gap >= 2.0 * CAR[0].hypot(CAR[1]) + ROOM,
            "{first:?} {second:?}"
        );
    }

    #[test]
    fn a_spot_under_stairs_or_a_deck_is_refused() {
        // Flat land at z 2 everywhere, and stairs at z 5.8 over x in 3..9 that only a probe from over
        // a tall roof meets (the r35 ambulance under the house's stairs).
        let mut call = |addr: u64, a: &[u64]| {
            let at = unpack([a[0], a[1], 0, 0]);
            match addr {
                GROUND_Z => {
                    let deck = at[0] > 3.0 && at[0] < 9.0 && at[2] > 5.9;
                    unsafe { (a[2] as *mut f32).write(if deck { 5.8 } else { 2.0 }) };
                    Some([1, 0, 0, 0])
                }
                WATER_HEIGHT => Some([0, 0, 0, 0]),
                _ => None,
            }
        };
        let keep = Keep::default();
        assert_eq!(
            fits(&mut call, [6.0, 0.0], 2.4, [1.0, 0.0], AMBULANCE, &keep),
            Err("no headroom")
        );
        assert_eq!(
            fits(&mut call, [20.0, 0.0], 2.4, [1.0, 0.0], AMBULANCE, &keep),
            Ok(2.0)
        );
        let (s, _, _) = spot(
            &mut call,
            [6.0, 0.0, 2.4],
            [1.0, 0.0],
            270.0,
            AMBULANCE,
            &keep,
        )
        .unwrap();
        assert!(
            s[0] - AMBULANCE[1] >= 9.0 || s[0] + AMBULANCE[1] <= 3.0 || s[1].abs() > 0.0,
            "{s:?}"
        );
    }

    #[test]
    fn the_canal_shallows_are_refused_when_the_water_natives_miss_them() {
        // r36: ground at -0.7 under the pier, both water natives said "no water".
        let mut call = |addr: u64, a: &[u64]| match addr {
            GROUND_Z => {
                unsafe { (a[2] as *mut f32).write(-0.7) };
                Some([1, 0, 0, 0])
            }
            _ => Some([0, 0, 0, 0]),
        };
        let keep = Keep::default();
        assert!(fits(&mut call, [0.0, 0.0], 0.5, [0.0, 1.0], CAR, &keep).is_err());
        assert_eq!(
            fits(&mut call, [0.0, 0.0], -0.5, [0.0, 1.0], CAR, &keep),
            Err("below sea level")
        );
    }

    #[test]
    fn low_ground_is_the_sea_floor_only_near_water() {
        // A low beach (0.1 m) with no water within 10 m is land; beside water it is the shallows.
        assert!(!sea_floor(0.1, || false));
        assert!(sea_floor(0.1, || true));
        // Below 0 is always refused, without asking (the water natives miss the canal).
        assert!(sea_floor(-0.2, || panic!("not asked")));
        assert!(!sea_floor(0.5, || panic!("not asked")));
        let mut call = |addr: u64, a: &[u64]| match addr {
            GROUND_Z => {
                unsafe { (a[2] as *mut f32).write(0.1) };
                Some([1, 0, 0, 0])
            }
            _ => Some([0, 0, 0, 0]),
        };
        assert_eq!(
            fits(
                &mut call,
                [0.0, 0.0],
                0.5,
                [0.0, 1.0],
                CAR,
                &Keep::default()
            ),
            Ok(0.1)
        );
    }

    #[test]
    fn a_wide_vehicle_needs_flatter_ground_than_a_bike() {
        // The canal bank: the ground falls 0.3 m from one side to the other over 3 m.
        let bank = [2.0, 2.3, 2.0, 2.3, 2.15, 2.15, 2.0, 2.3];
        let ambulance = [1.55, 3.7, 3.0];
        assert_eq!(flat(&bank, 2.15, ambulance), Err("tilted sideways"));
        let level = [2.0, 2.05, 2.1, 2.0, 2.0, 2.1, 2.05, 2.05];
        assert_eq!(flat(&level, 2.05, ambulance), Ok(()));
        // A long slope: 0.5 m over a bus is too much, 0.15 m over a bike is fine.
        let slope = [2.5, 2.5, 2.0, 2.0, 2.5, 2.0, 2.25, 2.25];
        assert_eq!(flat(&slope, 2.25, [1.3, 5.0, 3.2]), Err("not flat"));
        let bike = [2.15, 2.15, 2.0, 2.0, 2.15, 2.0, 2.07, 2.07];
        assert_eq!(flat(&bike, 2.07, [0.5, 1.15, 1.2]), Ok(()));
    }

    #[test]
    fn the_footprint_spans_the_vehicle_along_its_heading() {
        let f = footprint([0.0, 0.0], dir_of(0.0), [1.0, 2.0]);
        assert!(
            f.iter()
                .any(|q| (q[1] - 2.0).abs() < 1e-5 && (q[0].abs() - 1.0).abs() < 1e-5)
        );
        let n = dir_of(90.0);
        assert!((n[0] + 1.0).abs() < 1e-5 && n[1].abs() < 1e-5);
    }
}
