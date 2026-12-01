//! (El1xr) Readable names for the 64-bit model keys of 1.0.2.1: the Vehicle model and Ped model
//! rows step through these lists. A model key is the low 64 bits of MurmurHash3_x64_128 (seed 0)
//! of the lower-cased model name, so only the names are kept here and each key is computed.
//!
//! The name lists (`names/vehicles.txt`: model and display name, `names/peds.txt`: model) are the
//! entries of modpapi/scripthook-vi's nativedb name tables (CC BY 4.0, see THIRD_PARTY.md) whose
//! keys the trainer's `models` step found in the game's model table (327 vehicles, 800 of 2714
//! peds; the other peds have no known name).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const VEHICLES: &str = include_str!("names/vehicles.txt");
const PEDS: &str = include_str!("names/peds.txt");

const C1: u64 = 0x87c3_7b91_1142_53d5;
const C2: u64 = 0x4cf5_ad43_2745_937f;

fn fmix(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^ (k >> 33)
}

fn mix1(k: u64) -> u64 {
    k.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2)
}

fn mix2(k: u64) -> u64 {
    k.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1)
}

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |v, &x| v << 8 | u64::from(x))
}

/// A model name's key: MurmurHash3_x64_128 (seed 0) of the ASCII-lower-cased name, low 64 bits.
pub fn mm3(name: &str) -> u64 {
    let data = name.to_ascii_lowercase().into_bytes();
    let (mut h1, mut h2) = (0u64, 0u64);
    let blocks = data.len() / 16;
    for b in data.chunks_exact(16) {
        h1 ^= mix1(le(&b[..8]));
        h1 = h1
            .rotate_left(27)
            .wrapping_add(h2)
            .wrapping_mul(5)
            .wrapping_add(0x52dc_e729);
        h2 ^= mix2(le(&b[8..]));
        h2 = h2
            .rotate_left(31)
            .wrapping_add(h1)
            .wrapping_mul(5)
            .wrapping_add(0x3849_5ab5);
    }
    let tail = &data[blocks * 16..];
    if tail.len() > 8 {
        h2 ^= mix2(le(&tail[8..]));
    }
    if !tail.is_empty() {
        h1 ^= mix1(le(&tail[..tail.len().min(8)]));
    }
    let n = data.len() as u64;
    h1 ^= n;
    h2 ^= n;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1.wrapping_add(h2)
}

/// One list entry: the model key and what the menu shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub key: u64,
    pub model: &'static str,
    pub label: String,
}

/// Vehicles sorted by display name; a display name two models share gets the model added.
pub fn vehicles() -> &'static [Named] {
    static LIST: OnceLock<Vec<Named>> = OnceLock::new();
    LIST.get_or_init(|| {
        let rows: Vec<(&str, &str)> = VEHICLES
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(m, d)| (m.trim(), d.trim()))
            .filter(|(m, _)| !m.is_empty())
            .collect();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for (_, d) in &rows {
            *seen.entry(d).or_default() += 1;
        }
        let mut out: Vec<Named> = rows
            .iter()
            .map(|&(model, d)| Named {
                key: mm3(model),
                model,
                label: match d {
                    "" => model.to_string(),
                    d if seen[d] > 1 => format!("{d} [{model}]"),
                    d => d.to_string(),
                },
            })
            .collect();
        out.sort_by_key(|n| n.label.to_ascii_lowercase());
        out
    })
}

/// Peds sorted by model name.
pub fn peds() -> &'static [Named] {
    static LIST: OnceLock<Vec<Named>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut out: Vec<Named> = PEDS
            .lines()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|model| Named {
                key: mm3(model),
                model,
                label: model.to_string(),
            })
            .collect();
        out.sort_by(|a, b| a.model.cmp(b.model));
        out
    })
}

/// The entry of `list` with this key or model name (any case), or `#N` (1-based).
pub fn find<'a>(list: &'a [Named], v: &str) -> Option<(usize, &'a Named)> {
    let v = v.trim();
    if let Some(n) = v.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
        return n.checked_sub(1).and_then(|i| list.get(i).map(|e| (i, e)));
    }
    let key = match v.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok()?,
        None => mm3(v),
    };
    list.iter().enumerate().find(|(_, e)| e.key == key)
}

/// A row's pick in one list: 0 before the first press, else the 1-based index.
pub struct Pick(AtomicUsize);

impl Pick {
    pub const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    /// `prev`/`next` step (the first press picks the first entry); a model name, `0x` key or
    /// `#N` picks that entry.
    pub fn set(&self, list: &[Named], v: &str) {
        let n = list.len();
        if n == 0 {
            return;
        }
        let at = match (self.0.load(Relaxed).checked_sub(1), v) {
            (None, "prev" | "next") => 0,
            (Some(at), "next") => (at + 1) % n,
            (Some(at), "prev") => (at + n - 1) % n,
            _ => match find(list, v) {
                Some((at, _)) => at,
                None => return,
            },
        };
        self.0.store(at + 1, Relaxed);
    }

    /// `label (i/n)`, or `n models: press to pick` before a pick.
    pub fn get(&self, list: &[Named]) -> String {
        match self.picked(list) {
            Some((at, e)) => format!("{} ({}/{})", e.label, at + 1, list.len()),
            None => format!("{} models: press to pick", list.len()),
        }
    }

    pub fn picked<'a>(&self, list: &'a [Named]) -> Option<(usize, &'a Named)> {
        let at = self.0.load(Relaxed).checked_sub(1)?;
        list.get(at).map(|e| (at, e))
    }
}

pub static VEHICLE: Pick = Pick::new();
pub static PED: Pick = Pick::new();

/// The Vehicle model row.
pub fn vehicle_get() -> String {
    VEHICLE.get(vehicles())
}

pub fn vehicle_set(v: &str) {
    VEHICLE.set(vehicles(), v);
}

/// The Ped model row.
pub fn ped_get() -> String {
    PED.get(peds())
}

pub fn ped_set(v: &str) {
    PED.set(peds(), v);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_keys_are_murmur3_low_64() {
        assert_eq!(mm3("airbus"), 0xeeba_e6ad_3830_e800);
        assert_eq!(mm3("AIRBUS"), 0xeeba_e6ad_3830_e800);
        assert_eq!(mm3("216cstreamer"), 0xa10b_b1f7_eda7_d841);
        assert_eq!(mm3("a_c_alligator_01"), 0xe164_99eb_1b7a_6734);
        assert_eq!(mm3("global"), 0x0691_1816_43ba_ce08);
        assert_eq!(mm3(""), 0);
    }

    #[test]
    fn lists_are_named_sorted_and_unique() {
        let v = vehicles();
        assert_eq!(v.len(), 327);
        assert!(
            v.windows(2)
                .all(|w| w[0].label.to_ascii_lowercase() <= w[1].label.to_ascii_lowercase())
        );
        let air = find(v, "airtug").expect("airtug listed").1;
        assert_eq!(
            (air.key, air.label.as_str()),
            (0xf5cc_db99_2ca0_bfd0, "HVY Airtug")
        );
        assert!(v.iter().any(|n| n.label == "Boat Trailer [trailerboats1]"));
        assert!(v.iter().all(|n| n.label != "Boat Trailer"));
        let p = peds();
        assert_eq!(p.len(), 800);
        assert_eq!(
            find(p, "0xD824844D21A18524").expect("by key").1.model,
            "crr_alligator_american_m_00"
        );
        assert_eq!(find(p, "#1").expect("first").0, 0);
        let mut keys: Vec<u64> = v.iter().chain(p).map(|n| n.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 327 + 800);
    }

    #[test]
    fn a_pick_steps_wraps_and_takes_names() {
        let list = vehicles();
        let p = Pick::new();
        assert_eq!(p.get(list), "327 models: press to pick");
        p.set(list, "prev");
        assert_eq!(
            p.picked(list).expect("first").0,
            0,
            "the first press picks the first"
        );
        p.set(list, "prev");
        assert_eq!(p.picked(list).expect("wrapped").0, 326);
        p.set(list, "next");
        assert_eq!(p.picked(list).expect("wrapped back").0, 0);
        p.set(list, "airtug");
        let (at, e) = p.picked(list).expect("by name");
        assert_eq!(p.get(list), format!("HVY Airtug ({}/327)", at + 1));
        assert_eq!(e.key, 0xf5cc_db99_2ca0_bfd0);
        p.set(list, "no such model");
        assert_eq!(p.picked(list).expect("kept").1.model, "airtug");
    }
}
