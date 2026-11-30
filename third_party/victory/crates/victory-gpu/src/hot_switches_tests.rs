//! `VICTORY_HOT_SWITCHES=1` (`victory_core::settings::hot`): switches read once at start until
//! now follow a change made while running, read as before when unchanged, and wait for the next
//! start without the master switch.

use victory_core::settings::{Applied, check_live, hot, set};

#[test]
fn merge_submissions_follows_a_change_with_the_master_switch() {
    hot::force(Some(true));
    check_live("VICTORY_MERGE_SUBMISSIONS", "1", crate::merge_runs::on, false, true);
    hot::force(None);
}

#[test]
fn split_raw_and_list_views_follow_a_change() {
    hot::force(Some(true));
    check_live("VICTORY_SPLIT_RAW", "1", crate::indirect::split_raw, false, true);
    check_live("VICTORY_LIST_VIEWS", "1", crate::descriptor::host::list_views, false, true);
    hot::force(None);
}

#[test]
fn skin_layers_keep_their_three_values() {
    hot::force(Some(true));
    check_live("VICTORY_SKIN_LAYERS", "first", crate::skin_fill::layers, None, Some(true));
    check_live("VICTORY_SKIN_LAYERS", "all", crate::skin_fill::layers, None, Some(false));
    hot::force(None);
}

#[test]
fn late_wait_lists_reads_its_count_and_whether_it_was_given() {
    if std::env::var_os("VICTORY_SETTLE_ROOM").is_some() {
        return;
    }
    hot::force(Some(true));
    let base = crate::flight_settle::late_most();
    check_live("VICTORY_LATE_WAIT_LISTS", "7", crate::flight_settle::late_most, base, 7);
    check_live("VICTORY_LATE_WAIT_LISTS", "0", crate::flight_settle::late_most, base, 1);
    // (in this test: the room changes what `late_most` gives the test above)
    check_live("VICTORY_SETTLE_ROOM", "0", crate::flight_settle::settle_room, true, false);
    if std::env::var_os("VICTORY_LATE_WAIT_LISTS").is_none() {
        check_live("VICTORY_SETTLE_ROOM", "0", crate::flight_settle::late_most, base, base / 2);
    }
    hot::force(None);
}

#[test]
fn without_the_master_switch_a_change_waits_for_the_next_start() {
    if std::env::var_os("VICTORY_RUN_SPLIT").is_some() {
        return;
    }
    // Names no other test here changes: the store is the process's.
    hot::force(Some(false));
    let before = crate::timeline::on();
    assert_eq!(set("VICTORY_FENCE_TIMELINE", if before { "0" } else { "1" }), Ok(Applied::OnRestart));
    assert_eq!(set("VICTORY_RUN_SPLIT", "1"), Ok(Applied::OnRestart));
    assert_eq!(crate::timeline::on(), before);
    set("VICTORY_FENCE_TIMELINE", "").unwrap();
    set("VICTORY_RUN_SPLIT", "").unwrap();
    hot::force(None);
}

#[test]
fn parallel_refresh_follows_a_change() {
    hot::force(Some(true));
    check_live("VICTORY_PARALLEL_REFRESH", "0", crate::tex_check::parallel_refresh, true, false);
    hot::force(None);
}
