//! The menu's keys as this layer handles them: the menu's state machine in the DLL, a slice at a
//! time. Up and Down move the cursor; Enter (and Right) on a row that opens a page opens it, on an
//! action row asks the exe to do it; Back goes up a page; typing on the Search page edits the
//! search. The page memory (where the cursor was on each page) is this layer's key state, so it
//! survives a reload. Every other key stays with the built-in menu. Edit [`STEP`], [`WRAP`] or
//! [`REMEMBER`], rebuild, and the running menu moves the new way.

use victory_menu_abi::{Action, Key, KeyIn, KeyOut, Kind};

/// Selectable rows one press moves over.
pub const STEP: usize = 1;
/// Past the last row, back to the first (and the other way).
pub const WRAP: bool = true;
/// Reopen a page where its cursor was.
pub const REMEMBER: bool = true;
/// The longest search.
pub const SEARCH_MOST: usize = 24;

/// The page memory: `path -> cursor`, as the key state's bytes.
fn memory(state: &[u8]) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut r = state;
    while r.len() >= 8 {
        let n = u32::from_le_bytes(r[..4].try_into().unwrap_or_default()) as usize;
        let cursor = u32::from_le_bytes(r[4..8].try_into().unwrap_or_default());
        let Some(path) = r.get(8..8 + n) else { break };
        out.push((String::from_utf8_lossy(path).into_owned(), cursor));
        r = &r[8 + n..];
    }
    out
}

fn encode(memory: &[(String, u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, cursor) in memory {
        out.extend((path.len() as u32).to_le_bytes());
        out.extend(cursor.to_le_bytes());
        out.extend(path.as_bytes());
    }
    out
}

fn remember(memory: &mut Vec<(String, u32)>, path: &str, cursor: u32) {
    match memory.iter_mut().find(|(p, _)| p == path) {
        Some(m) => m.1 = cursor,
        None => memory.push((path.to_owned(), cursor)),
    }
}

fn recall(memory: &[(String, u32)], path: &str) -> Option<u32> {
    REMEMBER
        .then(|| memory.iter().find(|(p, _)| p == path).map(|m| m.1))
        .flatten()
}

fn child(path: &str, page: &str) -> String {
    if path.is_empty() {
        page.to_owned()
    } else {
        format!("{path} / {page}")
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once(" / ").map_or("", |(p, _)| p)
}

/// The cursor after Up or Down (`None`: no selectable row).
fn moved(input: &KeyIn, down: bool) -> Option<u32> {
    let rows: Vec<usize> = (0..input.rows.len()).filter(|&i| input.rows[i].0).collect();
    if rows.is_empty() {
        return None;
    }
    let cursor = input.cursor as usize;
    let at = rows.iter().rposition(|&i| i <= cursor);
    let n = rows.len() as isize;
    let step = STEP.max(1) as isize * if down { 1 } else { -1 };
    let next = match at {
        Some(at) => at as isize + step,
        None if down => step - 1,
        None => n + step,
    };
    let next = if WRAP {
        next.rem_euclid(n)
    } else {
        next.clamp(0, n - 1)
    };
    Some(rows[next as usize] as u32)
}

/// The answer to `input` (`None`: the built-in menu handles the key).
pub fn key(input: &KeyIn) -> Option<KeyOut> {
    let mut memory = memory(&input.state);
    let here = input.cursor as usize;
    let action = match input.key? {
        Key::Down | Key::Up => Action::Cursor(moved(input, input.key == Some(Key::Down))?),
        Key::Enter | Key::Right => match input.rows.get(here)? {
            (true, Kind::Open) => {
                remember(&mut memory, &input.path, input.cursor);
                let opened = child(&input.path, input.names.get(here)?);
                Action::Open {
                    row: input.cursor,
                    cursor: recall(&memory, &opened),
                }
            }
            (true, Kind::Act) if input.key == Some(Key::Enter) => Action::Act(input.cursor),
            _ => return None,
        },
        Key::Back => {
            remember(&mut memory, &input.path, input.cursor);
            Action::Back {
                cursor: recall(&memory, parent(&input.path)),
            }
        }
        Key::Char(c) if input.typing => {
            if input.search.chars().count() >= SEARCH_MOST {
                return None;
            }
            Action::Search(format!("{}{c}", input.search))
        }
        Key::Backspace if input.typing => {
            let mut s = input.search.clone();
            s.pop();
            Action::Search(s)
        }
        _ => return None,
    };
    Some(KeyOut {
        action,
        state: encode(&memory),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(key: Key, cursor: u32, rows: &[(bool, Kind)]) -> KeyIn {
        KeyIn {
            key: Some(key),
            page: "Weapons".into(),
            path: "Weapons".into(),
            depth: 1,
            cursor,
            rows: rows.to_vec(),
            names: ["Carrying", "Note", "Refill ammo", "Pistols"].iter().map(|s| (*s).to_owned()).collect(),
            ..KeyIn::default()
        }
    }

    const ROWS: [(bool, Kind); 4] = [
        (true, Kind::Open),
        (false, Kind::Info),
        (true, Kind::Act),
        (true, Kind::Open),
    ];

    fn press(key: Key, cursor: u32) -> Option<Action> {
        super::key(&input(key, cursor, &ROWS)).map(|o| o.action)
    }

    /// As the built-in menu: one selectable row at a time, past readouts, round the ends.
    #[test]
    fn up_and_down_move_over_selectable_rows_and_wrap() {
        assert_eq!(press(Key::Down, 0), Some(Action::Cursor(2)));
        assert_eq!(press(Key::Down, 3), Some(Action::Cursor(0)));
        assert_eq!(press(Key::Up, 0), Some(Action::Cursor(3)));
        assert_eq!(
            press(Key::Down, 1),
            Some(Action::Cursor(2)),
            "from a readout"
        );
        assert_eq!(
            super::key(&input(Key::Down, 0, &[(false, Kind::Info)])),
            None
        );
    }

    #[test]
    fn enter_opens_or_acts_and_left_stays_built_in() {
        assert_eq!(
            press(Key::Enter, 0),
            Some(Action::Open {
                row: 0,
                cursor: None
            })
        );
        assert_eq!(
            press(Key::Right, 3),
            Some(Action::Open {
                row: 3,
                cursor: None
            })
        );
        assert_eq!(press(Key::Enter, 2), Some(Action::Act(2)));
        assert_eq!(press(Key::Right, 2), None, "a step change stays built in");
        assert_eq!(press(Key::Enter, 1), None, "a readout");
        assert_eq!(press(Key::Left, 0), None);
    }

    /// Opening a page remembers where the cursor was; going back returns there, through the key
    /// state (which a reload keeps).
    #[test]
    fn the_page_memory_lives_in_the_key_state() {
        let open = super::key(&input(Key::Enter, 3, &ROWS)).unwrap();
        let mut inside = input(Key::Down, 0, &ROWS);
        inside.path = "Weapons / Pistols".into();
        inside.state = open.state.clone();
        let moved = super::key(&inside).unwrap();
        assert_eq!(moved.action, Action::Cursor(2));
        inside.key = Some(Key::Back);
        inside.cursor = 2;
        let back = super::key(&inside).unwrap();
        assert_eq!(back.action, Action::Back { cursor: Some(3) });
        let mut again = input(Key::Enter, 3, &ROWS);
        again.state = back.state;
        assert_eq!(
            super::key(&again).unwrap().action,
            Action::Open {
                row: 3,
                cursor: Some(2)
            }
        );
    }

    #[test]
    fn typing_edits_the_search_only_on_the_search_page() {
        let mut i = input(Key::Char('z'), 0, &ROWS);
        assert_eq!(super::key(&i), None);
        i.typing = true;
        i.search = "ad".into();
        assert_eq!(
            super::key(&i).unwrap().action,
            Action::Search("adz".into())
        );
        i.key = Some(Key::Backspace);
        assert_eq!(
            super::key(&i).unwrap().action,
            Action::Search("a".into())
        );
        i.search = "x".repeat(SEARCH_MOST);
        i.key = Some(Key::Char('q'));
        assert_eq!(super::key(&i), None);
    }
}
