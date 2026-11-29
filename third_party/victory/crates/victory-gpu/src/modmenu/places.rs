//! (El1xr) Named places for the trainer script's `teleport=<name>`. Coordinates come from
//! `MOD_PLAYER_COORDS` probe lines of fast-boot runs (`train_b5k_single/04_diag.log`,
//! `train_b5t_mod/01_mm.log`): the player stood at the diner from about 28 to 68 s after the
//! first world frame and at the prison window before and after. The bug spots are placeholders
//! until a run's `trainer where` line names them; a placeholder fails its teleport and says so.

pub struct Place {
    pub name: &'static str,
    /// `None`: a placeholder, not measured yet.
    pub at: Option<[f32; 3]>,
    pub note: &'static str,
}

pub const PLACES: &[Place] = &[
    Place {
        name: "prison",
        at: Some([-2755.4, -2914.8, 12.3]),
        note: "the prison window of the fast-boot save (probe lines, world +18 s and +78 s on)",
    },
    Place {
        name: "diner",
        at: Some([-1293.0, 399.8, 1.9]),
        note: "the diner of the fast-boot save (probe lines, world +28 to +68 s)",
    },
    Place {
        name: "marsh_airboat",
        at: None,
        note: "marsh with the airboat (bug 2 and 3: dark boat, blocky ground)",
    },
    Place {
        name: "bridge",
        at: None,
        note: "under a bridge over water (bug 1 bands, bug 2 dark)",
    },
    Place {
        name: "pier",
        at: None,
        note: "water by a pier (bug 1: water renders only looking north)",
    },
    Place {
        name: "open_sea",
        at: None,
        note: "open sea, no land in view (bug 1 and 4)",
    },
    Place {
        name: "beach",
        at: None,
        note: "a beach with water and sand in view",
    },
    Place {
        name: "street_night",
        at: None,
        note: "a lit street to look at at night (bug 5: tail lights, decals, reflections)",
    },
    Place {
        name: "shack",
        at: None,
        note: "a shack interior (bug 2: dark, fogged interior)",
    },
];

pub fn find(name: &str) -> Option<&'static Place> {
    PLACES
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
}
