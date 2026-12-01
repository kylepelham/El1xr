//! (hotswap #457) A page of the menu v2 as the hot menu layer lays it out (`crate::hot_menu`,
//! `VICTORY_HOT_MENU`): the page's built-in rows go to the DLL's view, which orders, relabels,
//! explains and adds text rows; each kept row keeps its action here. A DLL without a view, or a
//! page it leaves as built in, changes nothing. The menu's keys go to the layer's key export when
//! it has one ([`key`]): its answer moves the cursor, opens a page, goes back, edits the search,
//! or names the row whose own action Enter runs here.

use victory_menu_abi::{Kind, RowIn, RowOut, ViewIn};

use victory_menu_abi::{Action as HotAction, Key, KeyIn};

use super::super::model::MenuModel;
use super::super::state::{Action, Menu};
use super::{Act, Nav, Page, Row};

fn kind(act: &Act) -> Kind {
    match act {
        Act::Open(_) | Act::Back => Kind::Open,
        Act::Say(_) | Act::Show => Kind::Info,
        _ => Kind::Act,
    }
}

/// What the hot layer made of a menu action.
pub(super) enum Hot {
    /// Handled: whether anything drawn changed.
    Done(bool),
    /// The built-in menu goes on with this action (the same one, or Enter on the row the layer
    /// chose).
    As(Action),
}

fn key_of(nav: &Nav, action: Action) -> Option<Key> {
    Some(match action {
        Action::Up => Key::Up,
        Action::Down => Key::Down,
        Action::Left => Key::Left,
        Action::Right => Key::Right,
        Action::Activate => Key::Enter,
        Action::Close => Key::Back,
        Action::SearchChar(c) if nav.typing() => Key::Char(c),
        Action::SearchBackspace if nav.typing() => Key::Backspace,
        _ => return None,
    })
}

/// `action` on `rows` through the hot layer's key export (`crate::hot_menu::key`); with no layer,
/// no export or an answer that does not fit, the built-in menu handles it unchanged.
pub(super) fn key(nav: &mut Nav, menu: &mut Menu, model: &dyn MenuModel, rows: &[Row], action: Action) -> Hot {
    let Some(k) = key_of(nav, action) else {
        return Hot::As(action);
    };
    if !crate::hot_menu::has_key() {
        return Hot::As(action);
    }
    let mut input = KeyIn {
        key: Some(k),
        page: nav.page().title(),
        path: if nav.stack.len() > 1 { nav.crumb() } else { String::new() },
        depth: nav.stack.len().saturating_sub(1) as u32,
        cursor: menu.selected as u32,
        rows: rows.iter().map(|r| (super::line(r).selectable(), kind(&r.act))).collect(),
        names: rows
            .iter()
            .map(|r| match r.act {
                Act::Open(p) => p.title(),
                _ => r.label.clone(),
            })
            .collect(),
        typing: nav.typing(),
        search: nav.search.clone(),
        state: Vec::new(),
    };
    let Some(answer) = crate::hot_menu::key(&mut input) else {
        return Hot::As(action);
    };
    let then = |nav: &Nav, menu: &mut Menu, cursor: Option<u32>| {
        if let Some(c) = cursor {
            let lines = nav.lines(model);
            if lines.get(c as usize).is_some_and(|l| l.selectable()) {
                menu.selected = c as usize;
            }
        }
    };
    let out = match &answer.action {
        HotAction::Cursor(i) => {
            let changed = *i as usize != menu.selected;
            menu.selected = *i as usize;
            Hot::Done(changed)
        }
        HotAction::Open { row, cursor } => match rows[*row as usize].act {
            Act::Open(p) => {
                menu.selected = *row as usize;
                nav.push(menu, p);
                then(nav, menu, *cursor);
                Hot::Done(true)
            }
            _ => return Hot::As(action),
        },
        HotAction::Back { cursor } => {
            if nav.back(menu) {
                then(nav, menu, *cursor);
            } else {
                menu.open = false;
            }
            Hot::Done(true)
        }
        HotAction::Act(i) => {
            menu.selected = *i as usize;
            Hot::As(Action::Activate)
        }
        HotAction::Search(text) => {
            nav.search = text.clone();
            menu.selected = 0;
            Hot::Done(true)
        }
    };
    crate::hot_menu::applied(answer);
    if let Hot::Done(true) = out {
        nav.fix_cursor(menu, model);
    }
    out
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
