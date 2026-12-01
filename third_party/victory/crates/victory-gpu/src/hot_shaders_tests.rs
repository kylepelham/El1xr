//! `VICTORY_HOT_SHADERS` (`super`): which pipeline a draw gets while variants are made.

use std::sync::{Arc, Mutex};

use victory_shader::hot::Overlay;

use super::{Made, State, Variants, key_of, parse};

/// A made variant standing for a host pipeline: its number, or `None` (made, no pipeline).
struct Fake(Option<u32>);

impl Made for Fake {
    type Pipeline = u32;
    fn pipeline(&self) -> Option<&u32> {
        self.0.as_ref()
    }
}

type List = Arc<Mutex<Vec<(u64, State<Fake>)>>>;

fn values(collapse: &str) -> (u64, Arc<Overlay>) {
    let o = Overlay::new(vec![(
        "VICTORY_WAVE_COLLAPSE".into(),
        Some(collapse.into()),
    )]);
    (key_of(&o), Arc::new(o))
}

/// What the hot threads do when they finish a variant.
fn finish(list: &List, key: u64, state: State<Fake>) {
    let mut list = list.lock().unwrap();
    list.iter_mut().find(|(k, _)| *k == key).unwrap().1 = state;
}

fn not_queued(_: u64, _: Arc<Overlay>, _: List) {
    panic!("queued again");
}

#[test]
fn a_draw_keeps_its_pipeline_until_the_variant_is_made_then_swaps() {
    let v: Variants<Fake> = Variants::default();
    let on = values("1");
    let mut queued: Vec<(u64, List)> = Vec::new();
    // Generation 1, values changed: the variant is asked for once, the draw keeps the launch
    // pipeline (None) meanwhile, however often it asks.
    assert_eq!(v.pick(1, Some(&on), |k, _, l| queued.push((k, l))), None);
    assert_eq!(v.pick(1, Some(&on), not_queued), None);
    assert_eq!(queued.len(), 1);
    let (key, list) = queued.pop().unwrap();
    assert_eq!(key, on.0);
    // Made: the next draw gets it (a draw boundary), and every draw after.
    finish(&list, key, State::Made(Fake(Some(7))));
    assert_eq!(v.pick(1, Some(&on), not_queued), Some(&7));
    assert_eq!(v.pick(1, Some(&on), not_queued), Some(&7));
    // Back to the launch values: at once.
    assert_eq!(v.pick(2, None, not_queued), None);
    // The same values again: the variant kept, at once, not made again.
    assert_eq!(v.pick(3, Some(&on), not_queued), Some(&7));
}

#[test]
fn the_old_variant_stays_until_the_new_one_is_made() {
    let v: Variants<Fake> = Variants::default();
    let (a, b) = (values("1"), values("0"));
    let mut queued: Vec<(u64, List)> = Vec::new();
    v.pick(1, Some(&a), |k, _, l| queued.push((k, l)));
    let (key_a, list) = queued.pop().unwrap();
    finish(&list, key_a, State::Made(Fake(Some(1))));
    assert_eq!(v.pick(1, Some(&a), not_queued), Some(&1));
    // Other values: while their variant is made, draws keep variant 1, never a half-made one.
    assert_eq!(v.pick(2, Some(&b), |k, _, l| queued.push((k, l))), Some(&1));
    let (key_b, list) = queued.pop().unwrap();
    assert_ne!(key_a, key_b);
    assert_eq!(v.pick(2, Some(&b), not_queued), Some(&1));
    finish(&list, key_b, State::Made(Fake(Some(2))));
    assert_eq!(v.pick(2, Some(&b), not_queued), Some(&2));
    // Both kept: either back at once.
    assert_eq!(v.pick(3, Some(&a), not_queued), Some(&1));
    assert_eq!(v.pick(4, Some(&b), not_queued), Some(&2));
}

#[test]
fn a_variant_with_the_launch_code_or_refused_draws_with_the_launch_pipeline() {
    let v: Variants<Fake> = Variants::default();
    let (a, b) = (values("1"), values("0"));
    let mut queued: Vec<(u64, List)> = Vec::new();
    v.pick(1, Some(&a), |k, _, l| queued.push((k, l)));
    let (key, list) = queued.pop().unwrap();
    finish(&list, key, State::Launch);
    assert_eq!(v.pick(1, Some(&a), not_queued), None);
    v.pick(2, Some(&b), |k, _, l| queued.push((k, l)));
    let (key, list) = queued.pop().unwrap();
    finish(&list, key, State::Refused);
    assert_eq!(v.pick(2, Some(&b), not_queued), None);
}

#[test]
fn the_switch_names_all_hot_switches_or_some() {
    assert!(parse(None).is_empty());
    assert!(parse(Some("0")).is_empty());
    assert!(parse(Some("")).is_empty());
    assert_eq!(parse(Some("1")), super::HOT);
    assert_eq!(parse(Some("WAVE_COLLAPSE")), ["VICTORY_WAVE_COLLAPSE"]);
    assert_eq!(
        parse(Some("VICTORY_SELECT_ARMS, div_inf_zero,VICTORY_NOT_HOT")),
        ["VICTORY_DIV_INF_ZERO", "VICTORY_SELECT_ARMS"]
    );
}

#[test]
fn hot_switches_are_translator_switches_in_the_cache_key() {
    assert!(super::HOT.windows(2).all(|w| w[0] < w[1]), "sorted");
    for name in super::HOT {
        let info = victory_core::settings::info(name).unwrap();
        assert_eq!(
            info.apply,
            victory_core::settings::Apply::Retranslate,
            "{name}"
        );
    }
}

#[test]
fn keys_name_the_values_and_are_never_zero() {
    let (a, b) = (values("1"), values("0"));
    assert_ne!(a.0, b.0);
    assert_eq!(a.0, values("1").0);
    assert_ne!(a.0, 0);
}

#[test]
fn the_thread_cap_is_one_to_four_and_four_unless_set() {
    assert_eq!(super::parse_threads(None), 4);
    assert_eq!(super::parse_threads(Some("1")), 1);
    assert_eq!(super::parse_threads(Some("0")), 1);
    assert_eq!(super::parse_threads(Some("9")), 4);
    assert_eq!(super::parse_threads(Some("x")), 4);
}
