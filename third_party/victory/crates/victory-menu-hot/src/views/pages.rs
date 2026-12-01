//! Weapons, Vehicles, Player, World and Peds: rearranged only (every built-in row once, actions
//! unchanged). The label words they look for (built-in labels in victory-gpu `menu/v2.rs`, as of
//! 2026-12-01): Weapons "Carrying", "Refill ammo", "Infinite ammo"; Vehicles "Get in vehicle",
//! "Repair vehicle", "Search", "Favourites", "Recently spawned", "Spawn options"; Player "God",
//! "Heal"/"Health", "Wanted"; World "Time", "Weather"; Peds "Spawn ped". A renamed row is not
//! lost: it falls into its kind's group or last.

use victory_menu_abi::{Kind, RowIn, ViewIn, ViewOut};

use super::arrange::{arrange, layout, says};

/// Weapons: what you carry and the ammo actions first, then the weapon kinds.
pub fn weapons(input: &ViewIn) -> ViewOut {
    let order = arrange(input, &[
        &|r: &RowIn| says(r, &["carrying"]),
        &|r: &RowIn| r.kind == Kind::Act && says(r, &["ammo"]),
    ]);
    layout(input, order, None, &[])
}

/// Vehicles: the actions on the vehicle you are in first, then finding one (search, favourites,
/// recent), then the classes, then the spawn options.
pub fn vehicles(input: &ViewIn) -> ViewOut {
    let order = arrange(input, &[
        &|r: &RowIn| r.kind == Kind::Act && says(r, &["get in", "repair"]),
        &|r: &RowIn| says(r, &["search", "favourite", "recent"]),
        &|r: &RowIn| r.kind == Kind::Open && !says(r, &["spawn options"]),
    ]);
    layout(input, order, None, &[])
}

/// Player: staying alive first (god mode, health), then wanted level, then the rest.
pub fn player(input: &ViewIn) -> ViewOut {
    let order = arrange(input, &[
        &|r: &RowIn| says(r, &["god", "heal", "health"]),
        &|r: &RowIn| says(r, &["wanted"]),
        &|r: &RowIn| r.kind == Kind::Act,
    ]);
    layout(input, order, None, &[])
}

/// World: time and weather first.
pub fn world(input: &ViewIn) -> ViewOut {
    let order = arrange(input, &[&|r: &RowIn| says(r, &["time", "weather"])]);
    layout(input, order, None, &[])
}

/// Peds: the spawn action first.
pub fn peds(input: &ViewIn) -> ViewOut {
    let order = arrange(input, &[&|r: &RowIn| r.kind == Kind::Act && says(r, &["spawn"])]);
    layout(input, order, None, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_menu_abi::RowOut;

    fn page(rows: &[(&str, Kind)]) -> ViewIn {
        ViewIn {
            page: String::new(),
            rows: rows
                .iter()
                .map(|(l, k)| RowIn {
                    label: (*l).into(),
                    value: String::new(),
                    help: String::new(),
                    kind: *k,
                })
                .collect(),
        }
    }

    fn kept(out: &ViewOut) -> Vec<u32> {
        out.rows
            .iter()
            .filter_map(|r| match r {
                RowOut::Keep { index, .. } => Some(*index),
                RowOut::Info { .. } => None,
            })
            .collect()
    }

    fn once(out: &ViewOut, n: usize) {
        let mut k = kept(out);
        k.sort_unstable();
        assert_eq!(k, (0..n as u32).collect::<Vec<_>>(), "every row once");
    }

    #[test]
    fn weapons_and_vehicles_put_the_quick_rows_first() {
        let w = page(&[
            ("Carrying", Kind::Open),
            ("Pistols", Kind::Open),
            ("Refill ammo", Kind::Act),
            ("Rifles", Kind::Open),
            ("Infinite ammo", Kind::Act),
        ]);
        assert_eq!(kept(&weapons(&w)), [0, 2, 4, 1, 3]);
        let v = page(&[
            ("Search", Kind::Open),
            ("Favourites", Kind::Open),
            ("Recently spawned", Kind::Open),
            ("Spawn options", Kind::Open),
            ("Sports", Kind::Open),
            ("Get in vehicle", Kind::Act),
            ("Repair vehicle", Kind::Act),
        ]);
        assert_eq!(kept(&vehicles(&v)), [5, 6, 0, 1, 2, 4, 3]);
    }

    /// Renamed or unknown rows are never dropped, whatever the page.
    #[test]
    fn every_row_is_kept_once_whatever_the_labels() {
        let odd = page(&[
            ("Zed", Kind::Info),
            ("New thing", Kind::Act),
            ("Another", Kind::Open),
            ("Time of day", Kind::Act),
            ("Spawn ped", Kind::Act),
        ]);
        for view in [weapons, vehicles, player, world, peds] {
            once(&view(&odd), odd.rows.len());
        }
        assert_eq!(kept(&world(&odd))[0], 3);
        assert_eq!(kept(&peds(&odd))[0], 4);
    }
}
