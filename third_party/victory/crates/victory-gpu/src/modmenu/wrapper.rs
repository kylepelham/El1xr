//! (El1xr) Finds the game's own script wrapper of an async native in module `native`: the short
//! function that takes the native's cells, pushes its `Task<T>` type and calls the native (the
//! ped create at `+0x18247` is one, [`super::vmcall::PED_WRAPPER_CODE`]). Calling the wrapper
//! through [`super::vmcall`] gives the native the task type of the calling program, which a
//! direct call cannot.
//!
//! The wrapper is found by its native-call instruction: opcode bytes [`NATIVE_OPCODE`], then the
//! handler offset (4 bytes), the cell count and the return count, each operand byte encoded as
//! [`super::vmcall::decode_operand`] reads it. Before the call: the type push ([`TYPE_OPCODE`],
//! the type handle in 4 bytes); after it, a return ([`RETURN_OPCODE`]). The function start is the
//! nearest entry instruction ([`ENTER_OPCODE`]) at most [`MAX_HEAD`] bytes before the call; its
//! operand's high nibble is the number of cells the wrapper takes (13 for the ped create, whose
//! native gets 14 with the type).

use super::vmcall::{KEY_A, MUL, decode_operand};

pub const NATIVE_OPCODE: [u8; 2] = [0x1f, 0xcd];
pub const TYPE_OPCODE: [u8; 2] = [0x33, 0x47];
pub const RETURN_OPCODE: [u8; 2] = [0x8d, 0xe6];
pub const ENTER_OPCODE: [u8; 2] = [0x37, 0xab];
/// The type push is 6 bytes, right before the native call.
pub const TYPE_LEN: usize = 6;
/// The native call: opcode, handler (4), cells (1), returns (1).
pub const NATIVE_LEN: usize = 8;
pub const MAX_HEAD: usize = 0x40;

/// A wrapper found in a module's code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// The function's offset in the code.
    pub start: u32,
    /// Cells the wrapper takes (its entry operand's high nibble).
    pub cells: u8,
    /// Cells the native gets (the wrapper's cells plus the type).
    pub native_cells: u8,
    pub type_handle: u32,
}

fn byte(code: &[u8], at: usize, i: usize) -> u8 {
    (code[at + 2 + i] ^ KEY_A[i]).wrapping_mul(MUL)
}

/// Every native-call instruction in `code` for handler offset `native`, wrapper or not.
pub fn sites(code: &[u8], native: u32) -> Vec<usize> {
    if code.len() < NATIVE_LEN + 2 {
        return Vec::new();
    }
    (0..code.len() - NATIVE_LEN)
        .filter(|&at| code[at..at + 2] == NATIVE_OPCODE && decode_operand(code, at) == native)
        .collect()
}

/// Every wrapper in `code` that calls the native with handler offset `native`.
pub fn find(code: &[u8], native: u32) -> Vec<Found> {
    let mut out = Vec::new();
    if code.len() < NATIVE_LEN + 2 {
        return out;
    }
    for at in TYPE_LEN..code.len() - NATIVE_LEN - 2 {
        if code[at..at + 2] != NATIVE_OPCODE || decode_operand(code, at) != native {
            continue;
        }
        let ty = at - TYPE_LEN;
        let after = at + NATIVE_LEN;
        if code[ty..ty + 2] != TYPE_OPCODE || code[after..after + 2] != RETURN_OPCODE {
            continue;
        }
        let Some(start) = (ty.saturating_sub(MAX_HEAD)..ty)
            .rev()
            .find(|&s| code[s..s + 2] == ENTER_OPCODE)
        else {
            continue;
        };
        out.push(Found {
            start: start as u32,
            cells: byte(code, start, 0) >> 4,
            native_cells: byte(code, at, 4),
            type_handle: decode_operand(code, ty),
        });
    }
    out
}

/// The one wrapper fit to call with `cells` cells, or why not.
pub fn pick(found: &[Found], cells: usize) -> Result<Found, String> {
    let fit: Vec<&Found> = found
        .iter()
        .filter(|f| usize::from(f.cells) == cells && usize::from(f.native_cells) == cells + 1)
        .collect();
    match fit.as_slice() {
        [one] => Ok(**one),
        [] => Err(format!("no wrapper takes {cells} cells (found {found:x?})")),
        _ => Err(format!(
            "{} wrappers take {cells} cells: {found:x?}",
            fit.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modmenu::vmcall::{
        NATIVE_OPERAND, PED_NATIVE, PED_TASK_TYPE, PED_WRAPPER_CODE, encode_operand,
    };

    #[test]
    fn the_ped_wrapper_is_found_by_its_native() {
        let mut code = vec![0u8; 0x100];
        code.extend_from_slice(&PED_WRAPPER_CODE);
        code.extend_from_slice(&[0u8; 0x20]);
        let f = find(&code, PED_NATIVE);
        assert_eq!(
            f,
            vec![Found {
                start: 0x100,
                cells: 13,
                native_cells: 14,
                type_handle: PED_TASK_TYPE,
            }]
        );
        assert_eq!(pick(&f, 13), Ok(f[0]));
        assert!(pick(&f, 9).is_err());
        assert!(find(&code, 0x4a8_7f20).is_empty());
        assert_eq!(sites(&code, PED_NATIVE), vec![0x100 + NATIVE_OPERAND]);
    }

    #[test]
    fn a_call_without_the_type_push_or_return_is_not_a_wrapper() {
        let mut w = PED_WRAPPER_CODE;
        encode_operand(&mut w, NATIVE_OPERAND, 0x4a8_7f20);
        let mut code = vec![0u8; 0x80];
        code.extend_from_slice(&w);
        code.extend_from_slice(&[0u8; 0x10]);
        assert_eq!(find(&code, 0x4a8_7f20).len(), 1);
        let at = 0x80 + NATIVE_OPERAND + NATIVE_LEN;
        code[at] = 0;
        assert!(find(&code, 0x4a8_7f20).is_empty());
        assert!(find(&[0u8; 4], 1).is_empty());
    }
}
