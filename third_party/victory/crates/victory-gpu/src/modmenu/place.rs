//! (El1xr) Where a trainer vehicle ends up (`VICTORY_TRAINER_PLACE=1`, Live, with the direct
//! spawn): the cheat spawn drops the vehicle at a spot of its own, which by the canal is over the
//! water (r33: the Sultan held ~4 m over the canal at the pier, then fell in; the ambulance sat on
//! the water). Once the vehicle exists it is moved, before the player is seated:
//! - to the first land spot around the player ([`super::spawn::land_spot`]: ahead, left, right,
//!   behind), where the ground probe finds ground near the player's feet and no water lies under it;
//! - else to the nearest road node (GET_CLOSEST_VEHICLE_NODE_WITH_HEADING) with no water under it,
//!   facing along the road;
//! - else it stays where the spawn put it, and the line says so.
//!
//! It is unfrozen, asked to load collision, set down on its wheels (SET_VEHICLE_ON_GROUND_PROPERLY)
//! and its physics woken, so it simulates at once; the line reads back where it is and whether it
//! is in water.

use super::spawn::land_spot;
use super::teleport::{pack, show, unpack};

pub const VAR: &str = "VICTORY_TRAINER_PLACE";
pub const GET_ENTITY_COORDS: u64 = 0x6c66_0bb2_5792_a0f9;
pub const GET_ENTITY_FORWARD: u64 = 0xa44f_6468_dbed_263f;
pub const GET_ENTITY_HEADING: u64 = 0x91d0_aaf8_3dcf_226a;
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
pub const ON_ALL_WHEELS: u64 = 0xd69a_b11f_f2a2_ee6a;

/// Distances tried around the player: clear of the player, not so far it is out of sight.
pub const STEPS: [f32; 5] = [5.0, 7.0, 9.0, 4.0, 12.0];
/// The probe starts this far over the feet (over a car, under most roofs).
pub const PROBE_UP: f32 = 3.0;
/// Set down this far over the ground; SET_VEHICLE_ON_GROUND_PROPERLY then puts the wheels on it.
pub const LIFT: f32 = 0.5;
/// A road node further than this is not "near".
pub const ROAD_MAX: f32 = 80.0;
/// GET_CLOSEST_VEHICLE_NODE_WITH_HEADING's node type (1: any road) and its z weighting.
pub const NODE_TYPE: u64 = 1;
pub const NODE_Z: f32 = 3.0;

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

/// Dry ground under x, y probed from `from`: none over water.
fn dry(call: &mut Call, x: f32, y: f32, from: f32) -> Option<f32> {
    let g = ground(call, x, y, from)?;
    water(call, x, y, from).is_none().then_some(g)
}

/// Where the vehicle goes and which way it faces, and how the spot was found.
pub fn spot(
    call: &mut Call,
    p: [f32; 3],
    fwd: [f32; 2],
    heading: f32,
) -> Option<([f32; 3], f32, &'static str)> {
    if let Some(s) = land_spot(p, fwd, &STEPS, |x, y| dry(call, x, y, p[2] + PROBE_UP)) {
        return Some((s, heading, "land beside the player"));
    }
    road(call, p, heading)
}

/// The nearest road node with dry ground, within [`ROAD_MAX`], and the road's heading there.
pub fn road(call: &mut Call, p: [f32; 3], heading: f32) -> Option<([f32; 3], f32, &'static str)> {
    let mut node = [0f32; 4];
    let mut h = [0f32; 4];
    let [a, b] = pack(p);
    let r = call(
        ROAD_NODE,
        &[
            a,
            b,
            node.as_mut_ptr() as u64,
            h.as_mut_ptr() as u64,
            NODE_TYPE,
            f(NODE_Z),
            0,
        ],
    )?;
    // SAFETY: ours and alive; the native wrote them through the pointers.
    let (n, nh) = unsafe {
        (
            std::ptr::read_volatile(&node),
            std::ptr::read_volatile(h.as_ptr()),
        )
    };
    let n = [n[0], n[1], n[2]];
    let far = ((n[0] - p[0]).powi(2) + (n[1] - p[1]).powi(2)).sqrt();
    if r[0] & 0xff == 0 || !n.iter().all(|v| v.is_finite()) || far > ROAD_MAX {
        return None;
    }
    let g = dry(call, n[0], n[1], n[2] + PROBE_UP)?;
    Some((
        [n[0], n[1], g],
        if nh.is_finite() { nh } else { heading },
        "the nearest road",
    ))
}

/// Moves the player to the nearest road (trainer word `road`): a known road spot for spawn tests
/// and the menu's "Teleport to nearest road".
pub fn to_road(call: &mut Call, player: [u64; 2]) -> (bool, String) {
    let Some(p) = call(GET_ENTITY_COORDS, &[player[0], player[1], 0]).map(unpack) else {
        return (false, "road: no player position".into());
    };
    let Some((s, h, _)) = road(call, p, 0.0) else {
        return (
            false,
            format!("road: no dry road node within {ROAD_MAX} m of {}", show(p)),
        );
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

/// Moves `vehicle` to dry land near `player` and wakes it; the line for the log.
pub fn place(call: &mut Call, player: [u64; 2], vehicle: [u64; 2]) -> String {
    let Some(p) = call(GET_ENTITY_COORDS, &[player[0], player[1], 0]).map(unpack) else {
        return "placement: no player position".into();
    };
    let fwd = call(GET_ENTITY_FORWARD, &[player[0], player[1]]).map_or([1.0, 0.0], |r| {
        let v = unpack(r);
        [v[0], v[1]]
    });
    let heading = call(GET_ENTITY_HEADING, &[player[0], player[1]])
        .map_or(0.0, |r| f32::from_bits(r[0] as u32));
    let [v0, v1] = vehicle;
    let _ = call(FREEZE, &[v0, v1, 0]);
    let _ = call(LOAD_COLLISION, &[v0, v1, 1]);
    let how = match spot(call, p, fwd, heading) {
        Some((s, h, how)) => {
            let [a, b] = pack([s[0], s[1], s[2] + LIFT]);
            let _ = call(SET_ENTITY_COORDS, &[v0, v1, a, b, 0, 0, 0, 0, 0]);
            let _ = call(SET_ENTITY_HEADING, &[v0, v1, f(h)]);
            format!("moved to {} ({how}, heading {h:.0})", show(s))
        }
        None => format!(
            "no dry land or road near {}: left where the spawn put it",
            show(p)
        ),
    };
    let ground = call(ON_GROUND, &[v0, v1, 0, 0, 0]).is_some_and(|r| r[0] & 0xff != 0);
    let _ = call(ACTIVATE_PHYSICS, &[v0, v1]);
    let at = call(GET_ENTITY_COORDS, &[v0, v1, 0]).map(unpack);
    let wet = call(IN_WATER, &[v0, v1]).is_some_and(|r| r[0] & 0xff != 0);
    format!(
        "placement: {how}; on ground {ground}; now {}; in water {wet}",
        at.map_or("?".into(), show)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A canal along x < 0 (water, sea floor at -6) and dry land at z 2 for x >= 0; one road node.
    fn world(addr: u64, a: &[u64], node: Option<[f32; 3]>) -> Option<[u64; 4]> {
        let at = unpack([a[0], a[1], 0, 0]);
        let wet = at[0] < 0.0;
        let put = |p: u64, v: f32| unsafe { (p as *mut f32).write(v) };
        match addr {
            GROUND_Z => {
                put(a[2], if wet { -6.0 } else { 2.0 });
                Some([1, 0, 0, 0])
            }
            WATER_HEIGHT => {
                put(a[2], 0.0);
                Some([u64::from(wet), 0, 0, 0])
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

    #[test]
    fn a_spawn_by_the_canal_goes_to_dry_land_never_the_water() {
        // Facing the canal from its bank: ahead is water, the spot found is behind or beside.
        let mut call = |addr: u64, a: &[u64]| world(addr, a, None);
        let (s, _, how) = spot(&mut call, [1.0, 0.0, 2.4], [-1.0, 0.0], 0.0).unwrap();
        assert!(s[0] >= 0.0, "{s:?}");
        assert_eq!(s[2], 2.0);
        assert_eq!(how, "land beside the player");
    }

    #[test]
    fn on_a_pier_over_water_the_road_node_is_used_and_water_or_far_nodes_refused() {
        // The player stands over water (a pier); land is 30 m away where the road is.
        let pier = [-30.0, 0.0, 2.4];
        let mut call = |addr: u64, a: &[u64]| world(addr, a, Some([5.0, 3.0, 2.0]));
        let (s, h, how) = spot(&mut call, pier, [-1.0, 0.0], 0.0).unwrap();
        assert_eq!((s, h, how), ([5.0, 3.0, 2.0], 90.0, "the nearest road"));
        let mut wet = |addr: u64, a: &[u64]| world(addr, a, Some([-5.0, 3.0, 0.0]));
        assert_eq!(spot(&mut wet, pier, [-1.0, 0.0], 0.0), None);
        let mut far = |addr: u64, a: &[u64]| world(addr, a, Some([200.0, 3.0, 2.0]));
        assert_eq!(spot(&mut far, pier, [-1.0, 0.0], 0.0), None);
    }
}
