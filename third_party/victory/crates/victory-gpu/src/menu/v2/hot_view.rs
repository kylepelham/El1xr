//! (hotswap #457) A page of the menu v2 as the hot menu layer lays it out (`crate::hot_menu`,
//! `VICTORY_HOT_MENU`): the page's built-in rows go to the DLL's view, which orders, relabels,
//! explains and adds text rows; each kept row keeps its action here. A DLL without a view, or a
//! page it leaves as built in, changes nothing.

use victory_menu_abi::{Kind, RowIn, RowOut, ViewIn};

use super::{Act, Page, Row};

fn kind(act: &Act) -> Kind {
    match act {
        Act::Open(_) | Act::Back => Kind::Open,
        Act::Say(_) | Act::Show => Kind::Info,
        _ => Kind::Act,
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
