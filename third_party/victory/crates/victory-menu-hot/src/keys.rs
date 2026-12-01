//! The menu's keys as this layer handles them (the first slice of the state machine in the DLL):
//! Up and Down move the cursor over the rows it may rest on; every other key stays with the
//! built-in menu. Edit [`STEP`] or [`WRAP`], rebuild, and the running menu moves the new way.

use victory_menu_abi::{Key, KeyIn, KeyOut};

/// Selectable rows one press moves over.
pub const STEP: usize = 1;
/// Past the last row, back to the first (and the other way).
pub const WRAP: bool = true;

/// The answer to `input` (`None`: the built-in menu handles the key).
pub fn key(input: &KeyIn) -> Option<KeyOut> {
    let down = match input.key {
        Key::Down => true,
        Key::Up => false,
        _ => return None,
    };
    let rows: Vec<usize> = (0..input.selectable.len()).filter(|&i| input.selectable[i]).collect();
    if rows.is_empty() {
        return None;
    }
    let cursor = input.cursor as usize;
    // where the cursor is among the selectable rows (a readout: the one before it)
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
    Some(KeyOut::Cursor(rows[next as usize] as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key, cursor: u32, selectable: &[bool]) -> Option<u32> {
        let input = KeyIn {
            key,
            page: "Weapons".into(),
            depth: 1,
            cursor,
            selectable: selectable.to_vec(),
        };
        super::key(&input).map(|KeyOut::Cursor(i)| i)
    }

    /// As the built-in menu: one selectable row at a time, past readouts, round the ends.
    #[test]
    fn up_and_down_move_over_selectable_rows_and_wrap() {
        let rows = [true, false, true, true];
        assert_eq!(press(Key::Down, 0, &rows), Some(2));
        assert_eq!(press(Key::Down, 3, &rows), Some(0));
        assert_eq!(press(Key::Up, 0, &rows), Some(3));
        assert_eq!(press(Key::Up, 2, &rows), Some(0));
        assert_eq!(press(Key::Down, 1, &rows), Some(2), "from a readout");
        assert_eq!(press(Key::Enter, 0, &rows), None, "built in");
        assert_eq!(press(Key::Down, 0, &[false, false]), None);
    }
}
