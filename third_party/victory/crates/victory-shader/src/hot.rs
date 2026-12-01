//! (hotswap #457) Translator switches changed while the title runs (`VICTORY_HOT_SHADERS`,
//! victory-gpu's `hot_shaders`): the values the translation made on this thread takes.
//!
//! A switch made hot is read through [`flag`]: outside an [`Overlay`] that is the value read at
//! start, as before; inside one, the overlay's. The overlay is set for a whole translation and
//! for the cache key worked out for it (`crate::emit::translation_fingerprint` reads it too), so
//! a translation never mixes two values of a switch and is filed under the values it was made
//! with.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

/// The values a translation takes for the switches it names (`None`: unset), sorted by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Overlay(Vec<(String, Option<String>)>);

impl Overlay {
    pub fn new(mut values: Vec<(String, Option<String>)>) -> Overlay {
        values.sort();
        Overlay(values)
    }

    /// `Some(value)` when the overlay names `name`.
    pub fn get(&self, name: &str) -> Option<Option<&str>> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_deref())
    }

    pub fn values(&self) -> &[(String, Option<String>)] {
        &self.0
    }
}

/// Whether any thread ever set an overlay: until then [`var`] is one load.
static USED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static CURRENT: RefCell<Option<Arc<Overlay>>> = const { RefCell::new(None) };
}

/// Runs `f` with `overlay` as this thread's (`None`: the values read at start), then puts back
/// the one before.
pub fn with<R>(overlay: Option<&Arc<Overlay>>, f: impl FnOnce() -> R) -> R {
    if overlay.is_none() && !USED.load(Relaxed) {
        return f();
    }
    USED.store(true, Relaxed);
    struct Restore(Option<Arc<Overlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            CURRENT.with(|c| *c.borrow_mut() = before);
        }
    }
    let before = CURRENT.with(|c| c.replace(overlay.cloned()));
    let _restore = Restore(before);
    f()
}

/// `Some(value)` when this thread's overlay names `name`.
pub fn var(name: &str) -> Option<Option<String>> {
    if !USED.load(Relaxed) {
        return None;
    }
    CURRENT.with(|c| {
        c.borrow()
            .as_ref()
            .and_then(|o| o.get(name).map(|v| v.map(str::to_owned)))
    })
}

/// This thread's overlay (`None`: the launch values).
pub fn current() -> Option<Arc<Overlay>> {
    if !USED.load(Relaxed) {
        return None;
    }
    CURRENT.with(|c| c.borrow().clone())
}

/// A switch made hot: the overlay's value of `name` when it names it, else the value read at
/// start (kept in `launch`), both read by `parse`.
pub fn flag(name: &str, launch: &OnceLock<bool>, parse: fn(Option<&str>) -> bool) -> bool {
    if let Some(value) = var(name) {
        return parse(value.as_deref());
    }
    *launch.get_or_init(|| parse(std::env::var(name).ok().as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overlay_holds_for_its_call_only_and_nests() {
        static LAUNCH: OnceLock<bool> = OnceLock::new();
        let parse = |v: Option<&str>| v == Some("1");
        let name = "HOT_TEST_SWITCH_NOT_A_VARIABLE";
        assert!(!flag(name, &LAUNCH, parse));
        let on = Arc::new(Overlay::new(vec![(name.into(), Some("1".into()))]));
        let off = Arc::new(Overlay::new(vec![(name.into(), None)]));
        with(Some(&on), || {
            assert!(flag(name, &LAUNCH, parse));
            with(Some(&off), || assert!(!flag(name, &LAUNCH, parse)));
            with(None, || assert!(!flag(name, &LAUNCH, parse), "None: the launch values"));
            assert!(flag(name, &LAUNCH, parse), "the outer overlay again");
        });
        assert!(!flag(name, &LAUNCH, parse));
        assert_eq!(var("NOT_NAMED"), None);
    }

    /// A translation under an overlay is filed under its values: the fingerprint changes with
    /// a value the launch does not have, and comes back without the overlay.
    #[test]
    fn the_cache_key_follows_the_overlay() {
        let name = "VICTORY_WAVE_COLLAPSE";
        let launch = std::env::var(name).ok();
        let other = if launch.as_deref() == Some("1") { "0" } else { "1" };
        let base = crate::emit::translation_fingerprint();
        let overlay = Arc::new(Overlay::new(vec![(name.into(), Some(other.into()))]));
        let hot = with(Some(&overlay), crate::emit::translation_fingerprint);
        assert_ne!(hot, base);
        let same = Arc::new(Overlay::new(vec![(name.into(), launch)]));
        assert_eq!(with(Some(&same), crate::emit::translation_fingerprint), base);
        assert_eq!(crate::emit::translation_fingerprint(), base);
    }

    #[test]
    fn overlays_of_the_same_values_are_equal_whatever_their_order() {
        let a = Overlay::new(vec![("B".into(), None), ("A".into(), Some("1".into()))]);
        let b = Overlay::new(vec![("A".into(), Some("1".into())), ("B".into(), None)]);
        assert_eq!(a, b);
        assert_eq!(a.get("A"), Some(Some("1")));
        assert_eq!(a.get("B"), Some(None));
        assert_eq!(a.get("C"), None);
    }
}
