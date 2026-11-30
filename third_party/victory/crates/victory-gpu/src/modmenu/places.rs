//! (El1xr) Named places for the trainer script's `teleport=<name>`. Coordinates come from
//! `MOD_PLAYER_COORDS` probe lines of fast-boot runs (`train_b5k_single/04_diag.log`,
//! `train_b5t_mod/01_mm.log`): the player stood at the diner from about 28 to 68 s after the
//! first world frame and at the prison window before and after. The bug spots are placeholders
//! until a run's `trainer where` line names them; a placeholder fails its teleport and says so.
//! The house and the canal dock are gpud's spots (`planning/gpu.md`); the street is where Kyle
//! stood at dusk (`glassfix/ADDENDUM.md`). The Teleport tab's Place row lists the places with
//! coordinates, by `label`.

#[derive(Debug, PartialEq)]
pub struct Place {
    pub name: &'static str,
    /// The name the Teleport tab shows.
    pub label: &'static str,
    /// `None`: a placeholder, not measured yet.
    pub at: Option<[f32; 3]>,
    pub note: &'static str,
}

pub const PLACES: &[Place] = &[
    Place {
        name: "house",
        label: "House",
        at: Some([-2350.7, -5527.5, 7.0]),
        note: "the house of the house_spawn save, inside (gpud's spot)",
    },
    Place {
        name: "dock",
        label: "Canal dock",
        at: Some([-2381.6, -5517.2, 2.4]),
        note: "the canal dock by the house, on the jetty (gpud's spot)",
    },
    Place {
        name: "prison",
        label: "Prison",
        at: Some([-2755.4, -2914.8, 12.3]),
        note: "the prison window of the fast-boot save (probe lines, world +18 s and +78 s on)",
    },
    Place {
        name: "diner",
        label: "Diner",
        at: Some([-1293.0, 399.8, 1.9]),
        note: "the diner of the fast-boot save (probe lines, world +28 to +68 s)",
    },
    Place {
        name: "street",
        label: "Town street",
        at: Some([-1276.1, -1773.3, 4.0]),
        note: "a street with shop windows (Kyle's report at 18:19, trainer position)",
    },
    Place {
        name: "marsh_airboat",
        label: "marsh_airboat",
        at: None,
        note: "marsh with the airboat (bug 2 and 3: dark boat, blocky ground)",
    },
    Place {
        name: "bridge",
        label: "bridge",
        at: None,
        note: "under a bridge over water (bug 1 bands, bug 2 dark)",
    },
    Place {
        name: "pier",
        label: "pier",
        at: None,
        note: "water by a pier (bug 1: water renders only looking north)",
    },
    Place {
        name: "open_sea",
        label: "open_sea",
        at: None,
        note: "open sea, no land in view (bug 1 and 4)",
    },
    Place {
        name: "beach",
        label: "beach",
        at: None,
        note: "a beach with water and sand in view",
    },
    Place {
        name: "street_night",
        label: "street_night",
        at: None,
        note: "a lit street to look at at night (bug 5: tail lights, decals, reflections)",
    },
    Place {
        name: "shack",
        label: "shack",
        at: None,
        note: "a shack interior (bug 2: dark, fogged interior)",
    },
];

/// The places with coordinates, in order.
pub fn with_coords() -> impl Iterator<Item = &'static Place> {
    PLACES.iter().filter(|p| p.at.is_some())
}

pub fn find(name: &str) -> Option<&'static Place> {
    PLACES
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
}
