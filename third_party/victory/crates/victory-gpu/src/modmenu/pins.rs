//! (El1xr) Natives confirmed in game, pinned per title build so the trainer's rows are ready at
//! start with no finder (`VICTORY_TRAINER_PINS=1`, default off). A build is known by its
//! executable's identity as mapped: the PE header's time stamp and image size. On any other build
//! nothing is pinned and the finders stay the way to set the rows up.
//!
//! Each pin names the launch that confirmed it. The finds cache (`VICTORY_MOD_MENU_FOUND` or
//! `trainer_found.txt`) is applied after the pins, so a find made on this PC still wins.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::{pedspawn, vehicle};

pub const VAR: &str = "VICTORY_TRAINER_PINS";

/// A build of the title, and what is pinned on it.
pub struct Build {
    pub label: &'static str,
    pub time_stamp: u32,
    pub image_size: u32,
    /// Vehicle create (Find vehicle's `Found`, model 0: a model loaded nearby). On 1.0.2.1 this is
    /// CREATE_PICKUP by openragee/openrage's native list (MIT, `natives-gta6-merged.json`): it
    /// spawns weapon pickups (part 22b/c), not cars.
    pub vehicle: Option<vehicle::Found>,
    /// Ped create native (a [`pedspawn::CREATE`] entry) and a model it spawned.
    pub ped: Option<(u64, u32)>,
}

pub const BUILDS: &[Build] = &[Build {
    label: "1.0.2.1",
    time_stamp: 0x6af7_83d4,
    image_size: 0x0b06_d000,
    vehicle: Some(vehicle::Found {
        create: 0xc22a_05a7_045f_73af,
        slots: 12,
        model: 0,
        request: 0,
        loaded: 0,
    }),
    ped: None,
}];

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The mapped image's (time stamp, image size), from its PE32+ header.
pub fn identity(image: &[u8]) -> Option<(u32, u32)> {
    let pe = u32_at(image, 0x3c)? as usize;
    if image.get(pe..pe + 4)? != b"PE\0\0" || u16_at(image, pe + 0x18)? != 0x20b {
        return None;
    }
    Some((u32_at(image, pe + 8)?, u32_at(image, pe + 0x18 + 0x38)?))
}

/// The known build an image is.
pub fn build(image: &[u8]) -> Option<&'static Build> {
    let (ts, size) = identity(image)?;
    BUILDS
        .iter()
        .find(|b| b.time_stamp == ts && b.image_size == size)
}

/// Set once this run's build is known and its pins are set.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the pins are set for this run (the switch is on and the build is known).
pub fn active() -> bool {
    ACTIVE.load(Relaxed)
}

/// Whether `hash` builds an entity and so runs with a lent script thread ([`super::scriptctx`]).
/// With the switch on (build known or not: [`super::scriptctx`] checks the code it relies on
/// first), and never called without a thread to lend. Not the weapon gives: three faulted the same
/// with a lent thread as without (`write 0xfa`, parts 21g/h), so their argument shape is wrong.
pub fn lends(hash: u64) -> bool {
    on() && (vehicle::CREATE.iter().any(|c| c.0 == hash) || pedspawn::CREATE.iter().any(|c| c.0 == hash))
}

/// Whether `v` is this run's pinned vehicle create (the finds cache does not keep a pin).
pub fn pinned_vehicle(v: &vehicle::Found) -> bool {
    active() && BUILDS.iter().any(|b| b.vehicle.as_ref() == Some(v))
}

fn on() -> bool {
    std::env::var(VAR).is_ok_and(|v| v.trim() == "1")
}

/// At start: pins what this build has (with the switch on); a line per pin or why none.
pub fn apply(image: &[u8]) -> Vec<String> {
    if !on() {
        return Vec::new();
    }
    let Some(b) = build(image) else {
        let id = identity(image).map_or_else(
            || "no PE header".into(),
            |(t, s)| format!("time stamp {t:#010x}, image size {s:#x}"),
        );
        return vec![format!(
            "pins: unknown build ({id}); the finders set the rows up"
        )];
    };
    ACTIVE.store(true, Relaxed);
    pin(b)
}

/// Sets `b`'s pins; a line each.
pub fn pin(b: &Build) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(v) = b.vehicle {
        vehicle::set_found(v);
        lines.push(format!(
            "pins {}: vehicle create {:#018x} ({} slots)",
            b.label, v.create, v.slots
        ));
    }
    if let Some((h, model)) = b.ped
        && let Some(f) = pedspawn::found_of(h, model)
    {
        pedspawn::set_found(f);
        lines.push(format!(
            "pins {}: ped create {h:#018x} model {model:#010x}",
            b.label
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(ts: u32, size: u32) -> Vec<u8> {
        let mut img = vec![0u8; 0x200];
        img[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        img[0x80..0x84].copy_from_slice(b"PE\0\0");
        img[0x88..0x8c].copy_from_slice(&ts.to_le_bytes());
        img[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
        img[0x98 + 0x38..0x98 + 0x3c].copy_from_slice(&size.to_le_bytes());
        img
    }

    #[test]
    fn a_build_is_known_by_its_time_stamp_and_image_size() {
        let img = header(0x6af7_83d4, 0x0b06_d000);
        assert_eq!(identity(&img), Some((0x6af7_83d4, 0x0b06_d000)));
        assert_eq!(build(&img).map(|b| b.label), Some("1.0.2.1"));
        assert!(build(&header(0x6af7_83d4, 0x0b06_e000)).is_none());
        assert!(build(&header(1, 0x0b06_d000)).is_none());
        assert_eq!(identity(&[0u8; 0x40]), None);
    }

    #[test]
    fn every_pin_names_a_known_native_shape() {
        for b in BUILDS {
            if let Some(v) = b.vehicle {
                assert!(
                    vehicle::CREATE
                        .iter()
                        .any(|c| c.0 == v.create && usize::from(c.1) == v.slots)
                );
                assert!(super::super::may_call(v.create));
            }
            if let Some((h, _)) = b.ped {
                assert!(pedspawn::found_of(h, 0).is_some());
                assert!(super::super::may_call(h));
            }
        }
    }
}
