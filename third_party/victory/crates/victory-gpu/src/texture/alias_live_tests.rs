//! `VICTORY_ALIAS_DIRECT` is Live: an alias pair made with the switch off
//! copies directly once it is set, and through a buffer again once cleared.
//! Pairs of the same format always copy directly; other pairs never do.

use super::*;

fn pair(same: bool, reinterpret: bool) -> Through {
    Through {
        buffer: std::sync::OnceLock::new(),
        bytes: 4096,
        name: "test alias copy".into(),
        same,
        reinterpret,
        parts: Vec::new(),
        from_parts: None,
    }
}

/// (One test: the switch is process-wide.)
#[test]
fn a_pair_made_before_the_switch_takes_it_at_its_next_copy() {
    assert!(pair(true, false).direct(), "one format: always direct");
    let through = pair(false, true);
    let other = pair(false, false);
    let both = || (through.direct(), other.direct());
    if !victory_core::settings::check_live("VICTORY_ALIAS_DIRECT", "1", both, (false, false), (true, false)) {
        eprintln!("VICTORY_ALIAS_DIRECT is set in the environment: skipped");
        return;
    }
    assert!(through.buffer.get().is_none(), "no buffer made by asking the path");
}
