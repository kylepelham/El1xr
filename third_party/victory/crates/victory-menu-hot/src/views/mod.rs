//! The menu pages this layer lays out (the menu v2's built-in rows in, their order, labels and
//! text rows out; `victory_menu_abi::ViewIn`/`ViewOut`). A page not listed here stays as built in.

use victory_menu_abi::{ViewIn, ViewOut};

mod teleport;

/// The layout of `input`'s page, or `None` to leave it as built in.
pub fn view(input: &ViewIn) -> Option<ViewOut> {
    match input.page.as_str() {
        "Teleport" => Some(teleport::view(input)),
        _ => None,
    }
}
