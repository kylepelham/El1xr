use super::*;
use crate::menu::trainer_quick::tests::Fake;

fn open() -> Menu {
    Menu {
        open: true,
        quick: true,
        v2: Some(Box::default()),
        ..Menu::default()
    }
}

fn labels(menu: &Menu, m: &Fake) -> Vec<String> {
    menu.compact_lines(m).into_iter().map(|l| l.label).collect()
}

fn go(menu: &mut Menu, m: &mut Fake, actions: &[Action]) {
    for &a in actions {
        menu.act(m, a);
    }
}

#[test]
fn the_top_is_a_short_list_of_categories() {
    let menu = open();
    let m = Fake::new(true);
    assert_eq!(
        labels(&menu, &m),
        [
            "Player", "Vehicles", "Weapons", "Teleport", "World", "Peds", "Settings"
        ]
    );
    assert_eq!(menu.crumb().as_deref(), Some("Menu"));
    assert!(
        menu.tabs(&m).is_empty(),
        "no tab bar: the crumb is in its place"
    );
    assert!(menu.compact_help(&m).is_some(), "every row has a help line");
}

#[test]
fn back_goes_up_one_level_and_each_level_keeps_its_cursor() {
    let mut menu = open();
    let mut m = Fake::new(true);
    go(
        &mut menu,
        &mut m,
        &[Action::Down, Action::Down, Action::Down, Action::Activate],
    );
    assert_eq!(menu.crumb().as_deref(), Some("Teleport"));
    go(&mut menu, &mut m, &[Action::Down]);
    let inner = menu.selected;
    go(&mut menu, &mut m, &[Action::Close]);
    assert_eq!(menu.crumb().as_deref(), Some("Menu"));
    assert_eq!(menu.selected, 3, "back on Teleport");
    go(&mut menu, &mut m, &[Action::Activate]);
    assert_eq!(menu.selected, inner, "Teleport remembers its row");
    go(&mut menu, &mut m, &[Action::SearchBackspace]);
    assert!(menu.open);
    go(&mut menu, &mut m, &[Action::Close]);
    assert!(!menu.open, "back at the top closes");
    go(&mut menu, &mut m, &[Action::Toggle]);
    assert!(menu.open && menu.crumb().as_deref() == Some("Menu"));
}

#[test]
fn moving_wraps_and_pages_jump_ten() {
    let mut menu = open();
    let mut m = Fake::new(true);
    go(&mut menu, &mut m, &[Action::Up]);
    assert_eq!(menu.selected, 6, "up from the first row wraps to Settings");
    go(&mut menu, &mut m, &[Action::Down]);
    assert_eq!(menu.selected, 0);
    go(&mut menu, &mut m, &[Action::NextTab]);
    assert_eq!(menu.selected, 6, "a page down stops at the last row");
}

#[test]
fn vehicles_search_spawns_and_marks_favourites() {
    let mut menu = open();
    let mut m = Fake::new(true);
    go(&mut menu, &mut m, &[Action::Down, Action::Activate]);
    let rows = labels(&menu, &m);
    assert_eq!(
        rows[..4],
        ["Search", "Favourites", "Recently spawned", "Spawn options"]
    );
    assert!(
        rows.contains(&"All vehicles".to_string()),
        "no classes yet: one list"
    );
    go(&mut menu, &mut m, &[Action::Activate]);
    assert!(menu.v2_typing());
    for c in "airtug".chars() {
        menu.act(&mut m, Action::SearchChar(c));
    }
    let lines = menu.compact_lines(&m);
    assert_eq!(lines[0].value, "airtug_");
    assert!(
        lines[1..].iter().any(|l| l.label.contains("Airtug")),
        "{lines:?}"
    );
    go(&mut menu, &mut m, &[Action::Down, Action::Activate]);
    let status = menu.status.clone().unwrap();
    assert!(status.starts_with("Spawning"), "{status}");
    assert!(
        m.sets
            .iter()
            .any(|(k, v)| k == "MOD_VEHICLE_NAME" && v == "airtug")
    );
    assert!(
        m.sets
            .iter()
            .any(|(k, v)| k == "MOD_VEHICLE_SPAWN" && v == "spawn")
    );
    go(&mut menu, &mut m, &[Action::ResetRow]);
    assert!(
        menu.status
            .as_deref()
            .unwrap()
            .contains("added to favourites")
    );
    go(&mut menu, &mut m, &[Action::ResetRow]);
    assert!(
        menu.status
            .as_deref()
            .unwrap()
            .contains("removed from favourites")
    );
    go(&mut menu, &mut m, &[Action::SearchBackspace]);
    assert_eq!(
        menu.compact_lines(&m)[0].value,
        "airtu_",
        "backspace edits the search"
    );
    go(&mut menu, &mut m, &[Action::Close]);
    assert_eq!(menu.crumb().as_deref(), Some("Vehicles"));
}

#[test]
fn slash_opens_the_search_from_anywhere() {
    let mut menu = open();
    let mut m = Fake::new(true);
    go(
        &mut menu,
        &mut m,
        &[
            Action::Down,
            Action::Down,
            Action::Down,
            Action::Activate,
            Action::FocusSearch,
        ],
    );
    assert_eq!(menu.crumb().as_deref(), Some("Vehicles / Search"));
}

#[test]
fn weapons_list_by_group_and_say_why_they_cannot_give() {
    let mut menu = open();
    let mut m = Fake::new(true);
    go(
        &mut menu,
        &mut m,
        &[Action::Down, Action::Down, Action::Activate],
    );
    let rows = labels(&menu, &m);
    assert_eq!(rows[0], "Carrying");
    assert_ne!(menu.selected, 0, "the cursor skips the readout");
    assert!(
        rows.contains(&"Pistols".to_string()) && rows.contains(&"Rifles".to_string()),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|r| r.contains("all")), "no give all");
    let pistols = rows.iter().position(|r| r == "Pistols").unwrap();
    menu.selected = pistols;
    go(&mut menu, &mut m, &[Action::Activate, Action::Activate]);
    assert_eq!(
        menu.status.as_deref(),
        Some("Giving weapons is not available yet"),
        "never silent"
    );
    m.values.insert("MOD_DIRECT_GIVE", "give".into());
    go(&mut menu, &mut m, &[Action::Activate]);
    assert_eq!(menu.status.as_deref(), Some("Giving the Pistol"));
    assert!(m.sets.ends_with(&[
        ("MOD_DIRECT_WEAPON".into(), "pistol".into()),
        ("MOD_DIRECT_GIVE".into(), "give".into())
    ]));
}

#[test]
fn teleport_puts_the_map_marker_first_and_places_in_a_submenu() {
    let mut menu = open();
    let mut m = Fake::new(true);
    for (k, v) in [
        ("MOD_TP_WAYPOINT", "go"),
        ("MOD_TP_PLACE", "house"),
        ("MOD_TP_PLACE_GO", "House"),
        ("MOD_TP_VEHICLE", "go"),
    ] {
        m.values.insert(k, v.to_string());
    }
    go(
        &mut menu,
        &mut m,
        &[Action::Down, Action::Down, Action::Down, Action::Activate],
    );
    let rows = labels(&menu, &m);
    assert_eq!(rows[..3], ["To map marker", "Places", "Into last vehicle"]);
    go(&mut menu, &mut m, &[Action::Down, Action::Activate]);
    assert_eq!(menu.crumb().as_deref(), Some("Teleport / Places"));
    go(&mut menu, &mut m, &[Action::Activate]);
    assert_eq!(menu.status.as_deref(), Some("Going to House"));
}

#[test]
fn no_row_holds_debug_words_and_empty_pages_say_so() {
    let m = Fake::new(false);
    for page in [
        Page::Root,
        Page::Player,
        Page::Vehicles,
        Page::Weapons,
        Page::Teleport,
        Page::World,
        Page::Peds,
        Page::Settings,
        Page::SpawnOptions,
        Page::Group(0),
    ] {
        let rows = rows(&m, page, "");
        assert!(!rows.is_empty(), "{page:?}");
        for r in &rows {
            for text in [&r.label, &r.value, &r.help] {
                assert_eq!(
                    super::super::compact::debug_word(text),
                    None,
                    "{page:?}: {text}"
                );
            }
        }
    }
}
