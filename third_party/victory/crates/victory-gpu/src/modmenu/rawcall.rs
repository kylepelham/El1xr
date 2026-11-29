//! (El1xr) Trainer script `call=<hash>:<arg>,...` calls one native as given and logs what it
//! returned (`mod menu: call ...`), and `dump` logs the loaded model records of the title's model
//! stores, for reading natives and model types in game without a finder. Both run only with
//! `VICTORY_TRAINER_RAW=1` (a wrong native can fault, and a fault can end the run).
//!
//! Arguments: `player` (the player's handle, two slots), `last` (the handle the last call
//! returned, two slots), `ahead` (a spot 6 m along the camera, two slots), `0x..` or a decimal
//! integer (one slot), `1.5f` (a float, one slot). A `!` before the hash runs it with a lent
//! script thread ([`super::scriptctx`]), as the create natives need.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::teleport::{Native, coords, pack, player, show};
use super::vehicle::{self, Read, live_read};

pub const VAR: &str = "VICTORY_TRAINER_RAW";

/// One argument as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Player,
    Last,
    /// The first slot the last call returned (a hash), one slot.
    Last1,
    Ahead,
    /// Twice as far as `ahead`, so two spawns do not overlap.
    Far,
    /// The Nth vehicle / ped model key the `models` step found (64-bit, one slot).
    Veh(usize),
    PedKey(usize),
    Int(u64),
    Float(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub hash: u64,
    pub lend: bool,
    pub args: Vec<Arg>,
}

pub fn parse(v: &str) -> Result<Spec, String> {
    let (h, a) = v.split_once(':').unwrap_or((v, ""));
    let h = h.trim();
    let (lend, h) = match h.strip_prefix('!') {
        Some(h) => (true, h),
        None => (false, h),
    };
    let hash = u64::from_str_radix(h.trim_start_matches("0x"), 16)
        .map_err(|_| format!("{h}: not a hex hash"))?;
    let mut args = Vec::new();
    for t in a.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        args.push(match t {
            "player" => Arg::Player,
            "last" => Arg::Last,
            "last1" => Arg::Last1,
            "ahead" => Arg::Ahead,
            "far" => Arg::Far,
            _ if t.starts_with("veh") && t[3..].parse::<usize>().is_ok() => Arg::Veh(t[3..].parse().expect("checked")),
            _ if t.starts_with("pedkey") && t[6..].parse::<usize>().is_ok() => {
                Arg::PedKey(t[6..].parse().expect("checked"))
            }
            _ if t.ends_with('f') && !t.starts_with("0x") => Arg::Float(
                t[..t.len() - 1]
                    .parse()
                    .map_err(|_| format!("{t}: not a float"))?,
            ),
            _ if t.starts_with("0x") => {
                Arg::Int(u64::from_str_radix(&t[2..], 16).map_err(|_| format!("{t}: not hex"))?)
            }
            _ => Arg::Int(
                t.parse::<i64>()
                    .map(|n| n as u64)
                    .map_err(|_| format!("{t}: not an argument"))?,
            ),
        });
    }
    Ok(Spec { hash, lend, args })
}

static WANT: Mutex<Option<Spec>> = Mutex::new(None);
static LINE: Mutex<Option<String>> = Mutex::new(None);
static LAST: Mutex<[u64; 2]> = Mutex::new([0; 2]);
static DUMP: AtomicBool = AtomicBool::new(false);
static MODELS: AtomicBool = AtomicBool::new(false);
static VEH_KEYS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static PED_KEYS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// The model table (1.0.2.1): 64-bit model keys in buckets (`+0xbf810` looks a key up: bucket
/// `key % count`, the bucket count a u32 at [`MODEL_BUCKETS_RVA`] + 4, 0x58-byte buckets from
/// [`MODEL_BUCKETS_RVA`] with a u32 key count at +0xc and a key array at +0x10). Script model
/// names are these 64-bit keys, not 32-bit joaat: every 32-bit key gave no vehicle (parts 20-25).
pub const MODEL_BUCKETS_RVA: usize = 0x76d_5cd0;
pub const BUCKET: usize = 0x58;
pub const IS_MODEL_A_VEHICLE: u64 = 0xd218_24f5_cab0_9d98;
pub const IS_MODEL_A_PED: u64 = 0x292e_8225_3c0f_6216;
pub const MAX_KEYS: usize = 200_000;

pub fn queue_models() {
    *lock(&LINE) = None;
    MODELS.store(true, Relaxed);
}

/// Every key of the model table.
pub fn model_keys(read: Read, base: usize) -> Result<Vec<u64>, String> {
    let at = base + MODEL_BUCKETS_RVA;
    let n = le(read, at + 4, 4).ok_or("bucket count not readable")? as usize;
    if n == 0 || n > MAX_KEYS {
        return Err(format!("bucket count {n} out of range"));
    }
    let mut keys = Vec::new();
    for i in 0..n {
        let b = at + i * BUCKET;
        let (Some(c), Some(p)) = (le(read, b + 0xc, 4), le(read, b + 0x10, 8)) else { continue };
        if c == 0 || p == 0 || keys.len() + c as usize > MAX_KEYS {
            continue;
        }
        if let Some(raw) = read(p as usize, c as usize * 8) {
            keys.extend(raw.chunks_exact(8).map(|k| u64::from_le_bytes(k.try_into().expect("8 bytes"))));
        }
    }
    Ok(keys)
}

/// Sorts the table's keys into vehicles and peds with the title's own checks; a summary line.
fn classify(call: &mut Native) -> String {
    let Some(base) = super::image_base() else { return "models: no title image".into() };
    let keys = match model_keys(&live_read, base) {
        Ok(k) => k,
        Err(e) => return format!("models: {e}"),
    };
    let (mut veh, mut peds) = (Vec::new(), Vec::new());
    for &k in &keys {
        if call(IS_MODEL_A_VEHICLE, &[k]).is_some_and(|r| r[0] & 0xff == 1) {
            veh.push(k);
        } else if call(IS_MODEL_A_PED, &[k]).is_some_and(|r| r[0] & 0xff == 1) {
            peds.push(k);
        }
    }
    let show = |v: &[u64]| v.iter().take(12).map(|k| format!("{k:#018x}")).collect::<Vec<_>>().join(" ");
    let line = format!(
        "models: {} keys, {} vehicles ({} ...), {} peds ({} ...)",
        keys.len(),
        veh.len(),
        show(&veh),
        peds.len(),
        show(&peds)
    );
    *lock(&VEH_KEYS) = veh;
    *lock(&PED_KEYS) = peds;
    line
}
/// The native a call in progress lends a script thread to (0: none).
static LENDING: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn allowed() -> bool {
    std::env::var(VAR).is_ok_and(|v| v.trim() == "1")
}

/// Whether `hash` is the call in progress and asked for a lent script thread.
pub fn lends(hash: u64) -> bool {
    hash != 0 && LENDING.load(Relaxed) == hash
}

pub fn queue(spec: Spec) {
    *lock(&LINE) = None;
    *lock(&WANT) = Some(spec);
}

pub fn queue_dump() {
    *lock(&LINE) = None;
    DUMP.store(true, Relaxed);
}

/// The line of the last call or dump once it ran (the trainer script's check).
pub fn take_line() -> Option<String> {
    lock(&LINE).take()
}

/// The slots `spec` passes, `None` when an argument has no value now.
pub fn slots(
    spec: &Spec,
    player: Option<[u64; 2]>,
    last: [u64; 2],
    ahead: Option<[f32; 3]>,
    far: Option<[f32; 3]>,
) -> Option<Vec<u64>> {
    let mut out = Vec::new();
    for a in &spec.args {
        match a {
            Arg::Player => out.extend(player?),
            Arg::Last => out.extend(last),
            Arg::Last1 => out.push(last[0]),
            Arg::Ahead => out.extend(pack(ahead?)),
            Arg::Far => out.extend(pack(far?)),
            Arg::Veh(n) => out.push(*lock(&VEH_KEYS).get(*n)?),
            Arg::PedKey(n) => out.push(*lock(&PED_KEYS).get(*n)?),
            Arg::Int(n) => out.push(*n),
            Arg::Float(f) => out.push(u64::from(f.to_bits())),
        }
    }
    Some(out)
}

/// The game-thread step: one queued call or dump.
pub fn tick(call: &mut Native) {
    if DUMP.swap(false, Relaxed) {
        let line = match super::image_base() {
            Some(base) => dump(&live_read, base),
            None => "dump: no title image".into(),
        };
        *lock(&LINE) = Some(line);
    }
    if MODELS.swap(false, Relaxed) {
        let line = classify(call);
        tracing::info!("mod menu: {line}");
        *lock(&LINE) = Some(line);
    }
    let Some(spec) = lock(&WANT).take() else {
        return;
    };
    let me = player(call);
    let at = me.and_then(|p| coords(call, p));
    let ahead = at.map(|p| vehicle::in_view(p, vehicle::camera_forward()));
    let far = at.zip(ahead).map(|(p, a)| [2.0 * a[0] - p[0], 2.0 * a[1] - p[1], a[2]]);
    let line = match slots(&spec, me, *lock(&LAST), ahead, far) {
        None => format!(
            "call {:#018x}: an argument has no value now (no player?)",
            spec.hash
        ),
        Some(args) => {
            if spec.lend {
                LENDING.store(spec.hash, Relaxed);
            }
            let r = call(spec.hash, &args);
            LENDING.store(0, Relaxed);
            match r {
                Some(r) => {
                    if r[0] | r[1] != 0 {
                        *lock(&LAST) = [r[0], r[1]];
                    }
                    format!(
                        "call {:#018x} args {args:x?} at {}: returned {:#x} {:#x} {:#x} {:#x}",
                        spec.hash,
                        ahead.map_or_else(|| "?".into(), show),
                        r[0],
                        r[1],
                        r[2],
                        r[3]
                    )
                }
                None => format!(
                    "call {:#018x} args {args:x?}: no call (faulted, refused or not in this build)",
                    spec.hash
                ),
            }
        }
    };
    tracing::info!("mod menu: {line}");
    *lock(&LINE) = Some(line);
}

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

/// Bytes of each model record logged.
pub const RECORD: usize = 0x100;

/// Logs every loaded entry of the general store (`model key: record bytes`) and of the weapon
/// store (`key -> general key`); a summary line back.
pub fn dump(read: Read, base: usize) -> String {
    let mut general = 0;
    let mut weapons = 0;
    for (name, rva) in [
        ("general", vehicle::STORE_RVA),
        ("weapon", vehicle::VEHICLE_STORE_RVA),
    ] {
        let Some(hdr) = le(read, base + rva, 8).map(|h| h as usize) else {
            continue;
        };
        let (Some(count), Some(offs), Some(b)) = (
            le(read, hdr + 0x14, 4),
            le(read, hdr + 0x18, 8),
            le(read, base + vehicle::STORE_BASE_RVA, 8),
        ) else {
            continue;
        };
        let Some(raw) = read(offs as usize, count.min(8192) as usize * 4) else {
            continue;
        };
        for (i, o) in raw.chunks_exact(4).enumerate() {
            let o = u32::from_le_bytes(o.try_into().expect("4 bytes")) as usize;
            if o == 0 {
                continue;
            }
            let e = b as usize + o;
            let (Some(model), Some(key), Some(ld)) = (
                le(read, e + 0x10, 8),
                le(read, e + 0x20, 4),
                le(read, e + 0x19, 1),
            ) else {
                continue;
            };
            if ld != 1 || model == 0 {
                continue;
            }
            let model = model as usize;
            if name == "general" {
                general += 1;
                let rec = read(model, RECORD).map_or_else(|| "unreadable".into(), |r| hex(&r));
                let vt = le(read, model, 8).map_or(0, |v| (v as usize).wrapping_sub(base));
                tracing::info!("mod menu: dump general #{i} key {key:#010x} vt {vt:#x} rec {rec}");
            } else {
                weapons += 1;
                let gk = le(read, model + 0x10, 4).unwrap_or(0);
                tracing::info!("mod menu: dump weapon #{i} key {key:#010x} general {gk:#010x}");
            }
        }
    }
    format!("dump: {general} general and {weapons} weapon-store entries logged")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_parse_into_slots() {
        let s = parse("!a301e31ade02065d:player,250,0x1fe1a8d2,0,1").unwrap();
        assert!(s.lend);
        assert_eq!(s.hash, 0xa301_e31a_de02_065d);
        let a = slots(&s, Some([7, 8]), [0; 2], None, None).unwrap();
        assert_eq!(a, vec![7, 8, 250, 0x1fe1_a8d2, 0, 1]);
        assert_eq!(slots(&s, None, [0; 2], None, None), None);
        let s = parse("c22a05a7045f73af:0x10,ahead,1.5f,-1").unwrap();
        assert!(!s.lend);
        let a = slots(&s, None, [9, 5], Some([1.0, 2.0, 3.0]), None).unwrap();
        assert_eq!(a[0], 0x10);
        assert_eq!(&a[1..3], &pack([1.0, 2.0, 3.0]));
        assert_eq!(a[3], u64::from(1.5f32.to_bits()));
        assert_eq!(a[4], u64::MAX);
        assert_eq!(parse("1:0xc703db5f").unwrap().args, vec![Arg::Int(0xc703_db5f)]);
        assert_eq!(parse("1:veh3,pedkey0").unwrap().args, vec![Arg::Veh(3), Arg::PedKey(0)]);
        assert!(parse("zz:1").is_err());
        assert!(parse("12:what").is_err());
    }
}
