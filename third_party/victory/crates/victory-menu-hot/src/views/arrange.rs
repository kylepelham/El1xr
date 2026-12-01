//! A page laid out by groups: each built-in row goes to the first group that takes it, in the
//! groups' order, keeping the built-in order inside a group; a row no group takes comes last. So
//! a renamed or new built-in row is never lost, only placed with the rest.

use victory_menu_abi::{RowIn, RowOut, ViewIn, ViewOut};

/// Lowercase `label` contains any of `words`.
pub fn says(row: &RowIn, words: &[&str]) -> bool {
    let l = row.label.to_ascii_lowercase();
    words.iter().any(|w| l.contains(w))
}

pub fn arrange(input: &ViewIn, groups: &[&dyn Fn(&RowIn) -> bool]) -> Vec<usize> {
    let mut order: Vec<usize> = Vec::with_capacity(input.rows.len());
    for group in groups.iter().copied().chain([&(|_: &RowIn| true) as &dyn Fn(&RowIn) -> bool]) {
        for (i, row) in input.rows.iter().enumerate() {
            if !order.contains(&i) && group(row) {
                order.push(i);
            }
        }
    }
    order
}

/// `order` as kept rows, after `header` as a text row.
pub fn layout(input: &ViewIn, order: Vec<usize>, header: Option<&str>, rename: &[(&str, &str)]) -> ViewOut {
    let mut rows: Vec<RowOut> = header
        .map(|h| RowOut::Info {
            label: h.to_owned(),
            value: String::new(),
            help: "This page is laid out by the hot menu layer (VICTORY_HOT_MENU).".to_owned(),
        })
        .into_iter()
        .collect();
    rows.extend(order.into_iter().map(|i| RowOut::Keep {
        index: i as u32,
        label: rename
            .iter()
            .find(|(from, _)| *from == input.rows[i].label)
            .map(|(_, to)| (*to).to_owned()),
        value: None,
        help: None,
    }));
    ViewOut { rows }
}
