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
/// Ground this low is the canal's or the sea's floor (r36: the water natives said "no water" over
/// the canal shallows at z -0.7 to -1.8, and the ambulances and the sanchez were placed there).
pub const SEA_FLOOR: f32 = 0.3;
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
/// GET_CLOSEST_VEHICLE_NODE_WITH_HEADING's node type (1: any road) and its z weighting.
pub const NODE_TYPE: u64 = 1;
pub const NODE_Z: f32 = 3.0;

static PLACED: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());

pub fn on() -> bool {
    victory_core::settings::live_var("VICTORY_TRAINER_PLACE").is_some_and(|v| v.trim() == "1")
}

/// A native by its hash, with its cells (`None`: not found, or it faulted).
pub type Call<'a> = dyn FnMut(u64, &[u64]) -> Option<[u64; 4]> + 'a;

fn f(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn ground(call: &mut Call, x: f32, y: f32, from: f32) -> Option<f32> {
    let mut z = [0f32; 4];
    let mut normal = [0f32; 4];
    let [a, b] = pack([x, y, from]);
    let r = call(
        GROUND_Z,
        &[a, b, z.as_mut_ptr() as u64, normal.as_mut_ptr() as u64],
    )?;
    // SAFETY: ours and alive; the native wrote it through the pointer.
    let g = unsafe { std::ptr::read_volatile(z.as_ptr()) };
    (r[0] & 0xff != 0 && g.is_finite()).then_some(g)
}

/// Whether water lies under x, y (its surface, when it does).
fn water(call: &mut Call, x: f32, y: f32, from: f32) -> Option<f32> {
    let mut h = [0f32; 4];
    let [a, b] = pack([x, y, from]);
    let r = call(WATER_HEIGHT, &[a, b, h.as_mut_ptr() as u64])?;
    // SAFETY: as above.
    let w = unsafe { std::ptr::read_volatile(h.as_ptr()) };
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
    if g < SEA_FLOOR {
        return Err("below sea level");
    }
    // The vertical water probe also meets the water under a pier's deck (r36b refused every
    // deck spot and left the cars in the canal): the sea-level floor above covers the shallows.
    if water(call, c[0], c[1], from).is_some() {
        return Err("water");
    }
    let over = g + half[2] + HEADROOM;
    for q in footprint(c, dir, [half[0], half[1]]) {
        match ground(call, q[0], q[1], from) {
            Some(h) if (h - g).abs() <= FLAT => {}
            _ => return Err("does not fit"),
        }
    }
    for q in std::iter::once(c).chain(footprint(c, dir, [half[0], half[1]])) {
        match ground(call, q[0], q[1], over.max(from)) {
            Some(h) if (h - g).abs() <= FLAT => {}
            _ => return Err("no headroom"),
        }
    }
    Ok(g)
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

/// The nearest road node within [`ROAD_MAX`] where the vehicle fits, facing along the road.
pub fn road(
    call: &mut Call,
    p: [f32; 3],
    heading: f32,
    half: Size,
    keep: &Keep,
) -> Result<([f32; 3], f32, &'static str), String> {
    let mut node = [0f32; 4];
    let mut h = [0f32; 4];
    let [a, b] = pack(p);
    // r35: type 1 found no node by the house; 0 (main roads only in GTA V) is tried second.
    let mut r = [0u64; 4];
    for t in [NODE_TYPE, 0] {
        r = call(
            ROAD_NODE,
            &[
                a,
                b,
                node.as_mut_ptr() as u64,
                h.as_mut_ptr() as u64,
                t,
                f(NODE_Z),
                0,
            ],
        )
        .ok_or("the road node native was not called")?;
        if r[0] & 0xff != 0 {
            break;
        }
    }
    // SAFETY: ours and alive; the native wrote them through the pointers.
    let (n, nh) = unsafe {
        (
            std::ptr::read_volatile(&node),
            std::ptr::read_volatile(h.as_ptr()),
        )
    };
    let n = [n[0], n[1], n[2]];
    if r[0] & 0xff == 0 || !n.iter().all(|v| v.is_finite()) {
        return Err(format!("no node (returned {:#x}, node {n:?})", r[0]));
    }
    let far = (n[0] - p[0]).hypot(n[1] - p[1]);
    if far > ROAD_MAX {
        return Err(format!("nearest node {} is {far:.0} m away", show(n)));
    }
    let nh = if nh.is_finite() { nh } else { heading };
    let g = fits(call, [n[0], n[1]], n[2], dir_of(nh), half, keep)
        .map_err(|e| format!("node {} {e}", show(n)))?;
    Ok(([n[0], n[1], g], nh, "the nearest road"))
}

/// Moves the player to the nearest road (trainer word `road`): a known road spot for spawn tests
/// and the menu's "Teleport to nearest road".
pub fn to_road(call: &mut Call, player: [u64; 2]) -> (bool, String) {
    let Some(p) = call(GET_ENTITY_COORDS, &[player[0], player[1], 0]).map(unpack) else {
        return (false, "road: no player position".into());
    };
    let (s, h, _) = match road(call, p, 0.0, [0.4, 0.4, 1.8], &Keep::default()) {
        Ok(r) => r,
        Err(e) => return (false, format!("road: none near {}: {e}", show(p))),
    };
    let [a, b] = pack([s[0], s[1], s[2] + 1.0]);
    let r = call(
        SET_ENTITY_COORDS,
        &[player[0], player[1], a, b, 0, 0, 0, 0, 0],
    );
    let _ = call(SET_ENTITY_HEADING, &[player[0], player[1], f(h)]);
    (
        r.is_some(),
        format!(
            "road: player moved from {} to {} heading {h:.0}",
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
    let (mut lo, mut hi) = ([0f32; 4], [0f32; 4]);
    if call(
        MODEL_DIMENSIONS,
        &[model, lo.as_mut_ptr() as u64, hi.as_mut_ptr() as u64],
    )
    .is_none()
    {
        return (DEFAULT_HALF, false);
    }
    // SAFETY: ours and alive; the native wrote them through the pointers.
    let (lo, hi) = unsafe { (std::ptr::read_volatile(&lo), std::ptr::read_volatile(&hi)) };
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

/// Moves `vehicle` to dry land near `player` and wakes it; the line for the log.
pub fn place(call: &mut Call, player: [u64; 2], vehicle: [u64; 2]) -> String {
    let Some(p) = call(GET_ENTITY_COORDS, &[player[0], player[1], 0]).map(unpack) else {
        return "placement: no player position".into();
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
            format!("moved to {} ({how}, heading {h:.0})", show(s))
        }
        // Never leave it where the spawn put it (r36b: in the canal, the player seated under
        // water): the player's own spot, which holds the player, is the last resort.
        Err(e) => {
            let g = ground(call, p[0], p[1], p[2] + PROBE_UP)
                .filter(|g| *g >= SEA_FLOOR && *g <= p[2] + LAND_ABOVE);
            match g {
                Some(g) => {
                    let [a, b] = pack([p[0], p[1], g + LIFT]);
                    let _ = call(SET_ENTITY_COORDS, &[v0, v1, a, b, 0, 0, 0, 0, 0]);
                    let _ = call(SET_ENTITY_HEADING, &[v0, v1, f(heading)]);
                    format!(
                        "moved to the player's own spot {} (no room around: {e})",
                        show([p[0], p[1], g])
                    )
                }
                None => format!(
                    "left where the spawn put it: no spot near {} and no ground under the player ({e})",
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
    format!(
        "placement: {how}; size {:.1} x {:.1} m{}; kept clear of {} vehicles; on ground {ground}; now {}; in water {wet}",
        half[0] * 2.0,
        half[1] * 2.0,
        if measured { "" } else { " (default)" },
        keep.points.len() - 1,
        at.map_or("?".into(), show)
    )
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
        assert_eq!((s, h, how), ([30.0, 3.0, 2.0], 90.0, "the nearest road"));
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
