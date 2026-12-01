//! (hotswap #457) A page of the menu v2 as the hot menu layer lays it out (`crate::hot_menu`,
//! `VICTORY_HOT_MENU`): the page's built-in rows go to the DLL's view, which orders, relabels,
//! explains and adds text rows; each kept row keeps its action here. A DLL without a view, or a
//! page it leaves as built in, changes nothing. Up and Down go to the layer's key export when it
//! has one ([`cursor`]); its answer is the row the cursor moves to.

use victory_menu_abi::{Kind, RowIn, RowOut, ViewIn};

use super::{Act, Nav, Page, Row};

fn kind(act: &Act) -> Kind {
    match act {
        Act::Open(_) | Act::Back => Kind::Open,
        Act::Say(_) | Act::Show => Kind::Info,
        _ => Kind::Act,
    }
}

/// The hot layer's cursor after Up or Down on `rows` (`None`: the built-in menu moves it).
pub(super) fn cursor(nav: &Nav, rows: &[Row], selected: usize, up: bool) -> Option<usize> {
    let input = victory_menu_abi::KeyIn {
        key: if up { victory_menu_abi::Key::Up } else { victory_menu_abi::Key::Down },
        page: nav.page().title(),
        depth: nav.stack.len().saturating_sub(1) as u32,
        cursor: selected as u32,
        selectable: rows.iter().map(|r| super::line(r).selectable()).collect(),
    };
    match crate::hot_menu::key(&input)? {
        victory_menu_abi::KeyOut::Cursor(i) => Some(i as usize),
    }
}

pub(super) fn lay_out(page: Page, rows: Vec<Row>) -> Vec<Row> {
    if !crate::hot_menu::has_view() {
        return rows;
    }
    let input = ViewIn {
        page: page.title(),
        rows: rows
            .iter()
            .map(|r| RowIn {
                label: r.label.clone(),
                value: r.value.clone(),
                help: r.help.clone(),
                kind: kind(&r.act),
            })
            .collect(),
    };
    let Some(view) = crate::hot_menu::view(&input) else {
        return rows;
    };
    view.rows
        .into_iter()
        .filter_map(|r| match r {
            RowOut::Keep { index, label, value, help } => rows.get(index as usize).map(|row| {
                let mut row = row.clone();
                row.label = label.unwrap_or(row.label);
                row.value = value.unwrap_or(row.value);
                row.help = help.unwrap_or(row.help);
                row
            }),
            RowOut::Info { label, value, help } => Some(Row::new(label, value, help, Act::Show)),
        })
        .collect()
}
