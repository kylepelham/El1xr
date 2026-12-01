//! The Teleport page: where to go now first (the map marker, the nearest road, into the last
//! vehicle), then the lists (places, saved spots), then the readouts and the rest, as built in.

use victory_menu_abi::{Kind, RowOut, ViewIn, ViewOut};

/// A text row over the page (`None`: none).
pub const HEADER: Option<&str> = None;

/// Built-in labels shown under another name.
pub const RENAME: &[(&str, &str)] = &[];

fn go_now(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    l.contains("marker") || l.contains("road") || l.starts_with("into")
}

pub fn view(input: &ViewIn) -> ViewOut {
    let mut order: Vec<usize> = Vec::with_capacity(input.rows.len());
    let groups: [&dyn Fn(usize) -> bool; 3] = [
        &|i| input.rows[i].kind == Kind::Act && go_now(&input.rows[i].label),
        &|i| input.rows[i].kind == Kind::Open,
        &|_| true,
    ];
    for group in groups {
        for i in 0..input.rows.len() {
            if !order.contains(&i) && group(i) {
                order.push(i);
            }
        }
    }
    let mut rows: Vec<RowOut> = HEADER
        .map(|h| RowOut::Info {
            label: h.to_owned(),
            value: String::new(),
            help: "This page is laid out by the hot menu layer (VICTORY_HOT_MENU).".to_owned(),
        })
        .into_iter()
        .collect();
    rows.extend(order.into_iter().map(|i| RowOut::Keep {
        index: i as u32,
        label: RENAME
            .iter()
            .find(|(from, _)| *from == input.rows[i].label)
            .map(|(_, to)| (*to).to_owned()),
        value: None,
        help: None,
    }));
    ViewOut { rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_menu_abi::RowIn;

    fn row(label: &str, kind: Kind) -> RowIn {
        RowIn {
            label: label.into(),
            value: String::new(),
            help: String::new(),
            kind,
        }
    }

    #[test]
    fn go_now_rows_first_then_lists_then_the_rest_every_row_once() {
        let input = ViewIn {
            page: "Teleport".into(),
            rows: vec![
                row("Position", Kind::Info),
                row("Places", Kind::Open),
                row("To map marker", Kind::Act),
                row("Saved spots", Kind::Open),
                row("Nearest road", Kind::Act),
                row("Freeze", Kind::Act),
            ],
        };
        let out = view(&input);
        let order: Vec<u32> = out
            .rows
            .iter()
            .filter_map(|r| match r {
                RowOut::Keep { index, .. } => Some(*index),
                RowOut::Info { .. } => None,
            })
            .collect();
        assert_eq!(order, [2, 4, 1, 3, 0, 5]);
    }
}
