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
    assert!(rows.contains(&"All vehicles".to_string()), "no classes yet: one list");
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

const WEAPONS: &str = "a2719263 a00fc1e4 0 WEAPON_UNARMED
b5c5d8f1 a00fc1e4 0 WEAPON_HORSE
11111111 18d5fa97 0 WEAPON_PISTOL_MILITARY
362c337e 18d5fa97 1 WEAPONSPEC_PISTOL_MILITARY_DEFAULT
22222222 18d5fa97 0 WEAPONSPEC_PISTOL_MILITARY_BURST
77cb0c4d 39d5c192 0 WEAPON_AUTORIFLE_ASSAULT
6b992eee d49321d4 1 WEAPONSPEC_MELEE_KNIFE_DEFAULT
";

const CLASSES: &str = "c5dfeb180225a12a 7 tempesta
17e47fd641c94862 6 sultan
090032e09079f6fe 28 bison1800
";

fn with_cache(f: impl FnOnce()) {
    data::TEST_CACHE.with(|c| *c.borrow_mut() = (CLASSES.into(), WEAPONS.into()));
    f();
    data::TEST_CACHE.with(|c| *c.borrow_mut() = (String::new(), String::new()));
}

#[test]
fn weapons_list_by_group_and_say_give_does_not_work_yet() {
    with_cache(|| {
        let mut menu = open();
        let mut m = Fake::new(true);
        go(&mut menu, &mut m, &[Action::Down, Action::Down, Action::Activate]);
        let lines = menu.compact_lines(&m);
        let rows: Vec<&str> = lines.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(rows, ["Carrying", "Pistols", "Rifles", "Melee"], "animals and bare hands out");
        assert_eq!(lines[0].value, "2 weapons");
        go(&mut menu, &mut m, &[Action::Activate]);
        assert_eq!(menu.crumb().as_deref(), Some("Weapons / Carrying"));
        let carried = labels(&menu, &m);
        assert_eq!(carried, ["Military pistol", "Knife", "Read again"]);
        go(&mut menu, &mut m, &[Action::Close, Action::Down, Action::Activate]);
        let lines = menu.compact_lines(&m);
        let pistols: Vec<(&str, &str)> = lines.iter().map(|l| (l.label.as_str(), l.value.as_str())).collect();
        assert_eq!(
            pistols,
            [
                ("Giving weapons is not working yet", ""),
                ("Military pistol", "Carrying"),
                ("Military pistol (burst)", "")
            ],
            "one note row, not a value on every weapon; a spec stands for its type"
        );
        go(&mut menu, &mut m, &[Action::Down, Action::Down, Action::Activate]);
        assert_eq!(
            menu.status.as_deref(),
            Some("Giving weapons does not work in this game build yet"),
            "never silent"
        );
    });
}

#[test]
fn vehicles_list_classes_most_played_first() {
    with_cache(|| {
        let mut menu = open();
        let mut m = Fake::new(true);
        go(&mut menu, &mut m, &[Action::Down, Action::Activate]);
        let rows = labels(&menu, &m);
        assert_eq!(rows[..4], ["Search", "Favourites", "Recently spawned", "Spawn options"]);
        assert_eq!(rows[4..7], ["Super", "Sports", "Bravado Bison 1800"], "{rows:?}");
        menu.selected = 4;
        go(&mut menu, &mut m, &[Action::Activate]);
        assert_eq!(menu.crumb().as_deref(), Some("Vehicles / Super"));
        assert_eq!(labels(&menu, &m)[0], "Pegassi Tempesta");
    });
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
    assert!(rows.iter().all(|r| !r.contains("spot ")), "spots live in their submenu: {rows:?}");
    let at = rows.iter().position(|r| r == "Saved spots").expect("Saved spots row");
    assert_eq!(rows.last().map(String::as_str), Some("Position"));
    for _ in 0..at {
        menu.act(&mut m, Action::Down);
    }
    go(&mut menu, &mut m, &[Action::Activate]);
    assert_eq!(menu.crumb().as_deref(), Some("Teleport / Saved spots"));
    assert_eq!(
        labels(&menu, &m),
        ["Go to spot 1", "Save spot 1", "Save spot 2", "Save spot 3"],
        "going back comes first"
    );
    go(&mut menu, &mut m, &[Action::Close]);
    for _ in 0..at {
        menu.act(&mut m, Action::Up);
    }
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

#[test]
fn search_puts_word_starts_first_and_hints_follow_the_page() {
    let mut menu = open();
    let mut m = Fake::new(true);
    go(&mut menu, &mut m, &[Action::FocusSearch]);
    for c in "air".chars() {
        menu.act(&mut m, Action::SearchChar(c));
    }
    let hits = labels(&menu, &m);
    let chair = hits.iter().position(|l| l == "Wheelchair").unwrap();
    let tug = hits.iter().position(|l| l.contains("Airtug")).unwrap();
    assert!(tug < chair, "{hits:?}");
    use crate::menu::input::Device;
    let keys = hints(Device::Keys, "F8", true, "spawn");
    assert!(keys.iter().any(|(c, w)| c == "Esc" && *w == "back"));
    assert!(!keys.iter().any(|(_, w)| *w == "tabs"));
    let pad = hints(Device::Pad, "F8", false, "spawn");
    assert!(pad.iter().any(|(c, w)| c == "B" && *w == "back"));
    assert!(pad.iter().any(|(c, w)| c == "A" && *w == "spawn"), "Enter says what it does");
    go(&mut menu, &mut m, &[Action::Down]);
    assert_eq!(menu.v2_enter(&m), "spawn");
}

#[test]
fn a_walk_finds_rows_by_label() {
    let mut d = super::super::Driver::new(Box::new(Fake::new(true)));
    d.menu = open();
    let line = d.drive(super::super::v2_drive::Do::Go("Telep".into()));
    assert_eq!(d.menu.selected, 3, "{line}");
    let line = d.drive(super::super::v2_drive::Do::Go("Nothing".into()));
    assert!(line.contains("no such row") && line.contains("Player, Vehicles"), "{line}");
    assert_eq!(d.menu.selected, 3, "a miss leaves the cursor");
}
