//! (hotswap #457) A live console on the serve channel (`crate::serve`, `dev.py live "<cmd>"`):
//! straight to the running game, beside gpud's queue, one line in and the answer back.
//! `VICTORY_LIVE_CONSOLE=1` (Live, off by default); without it every line is refused.
//!
//! Read-only commands run always:
//! - `get VICTORY_X` the value in effect and when a change applies;
//! - `switches [text]` every setting changed from its launch value (or whose name holds `text`);
//! - `peek <address|image+offset> [len]` title memory, hex, at most 4096 bytes (unreadable
//!   ranges answered as such, never touched);
//! - `natives [hex prefix]` the scanned native table: hash, address, whether it may be called;
//! - `counters` our counters: shader cache, hot shaders, allocations, natives, measure window.
//!
//! Commands that change the game need `write` before them (`dev.py live --write`):
//! - `write set VICTORY_X=v` a Live setting now (as the serve `set`);
//! - `write call <hash>:<args>` one native through the trainer's `call=` step
//!   (`VICTORY_TRAINER_RAW=1`, `VICTORY_TRAINER_SCRIPT`); its answer is the `mod menu: call` line.
//!
//! gpud's measurements stay clean: a `write` while a request is measuring (between its `mark
//! request <id> measure|segment` and the next request's `begin`, at most [`WINDOW`]) is refused,
//! and every console line is logged as `console:` with `during=<request>` when it ran inside one.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The longest a measure or segment mark is taken to last when no later mark ends it.
const WINDOW: Duration = Duration::from_secs(180);
const MOST_PEEK: usize = 4096;
const MOST_LISTED: usize = 64;

/// Live: `dev.py ask --set VICTORY_LIVE_CONSOLE=1` turns it on in a running game.
pub(crate) fn on() -> bool {
    victory_core::settings::live_var("VICTORY_LIVE_CONSOLE").is_some_and(|v| v.trim() == "1")
}

/// The request gpud is measuring now and until when.
static MEASURING: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// A serve `mark` line: gpud's `request <id> begin|measure <n> s|segment ...`.
pub(crate) fn mark(text: &str) {
    note_mark(&MEASURING, text, Instant::now());
}

fn note_mark(state: &Mutex<Option<(String, Instant)>>, text: &str, now: Instant) {
    let mut words = text.split_whitespace();
    let (Some("request"), Some(id), Some(what)) = (words.next(), words.next(), words.next()) else {
        return;
    };
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    match what {
        "begin" => *state = None,
        "measure" => {
            let s = words
                .next()
                .and_then(|n| n.parse::<f64>().ok())
                .unwrap_or(0.0);
            let s = Duration::from_secs_f64(s.clamp(0.0, WINDOW.as_secs_f64()) + 5.0);
            *state = Some((id.to_owned(), now + s.min(WINDOW)));
        }
        "segment" => *state = Some((id.to_owned(), now + WINDOW)),
        _ => {}
    }
}

fn during(state: &Mutex<Option<(String, Instant)>>, now: Instant) -> Option<String> {
    let state = state.lock().unwrap_or_else(|e| e.into_inner());
    state
        .as_ref()
        .filter(|(_, until)| now < *until)
        .map(|(id, _)| id.clone())
}

/// One console line, answered (logged as `console:`).
pub(crate) fn run(line: &str) -> Result<String, String> {
    let busy = during(&MEASURING, Instant::now());
    let r = if on() {
        answer(line, busy.as_deref(), &Game)
    } else {
        Err("the live console is off (VICTORY_LIVE_CONSOLE=1)".into())
    };
    let during = busy.map(|id| format!(" during={id}")).unwrap_or_default();
    match &r {
        Ok(a) => tracing::info!(
            "console: {line} ok{during}: {}",
            a.lines().next().unwrap_or("")
        ),
        Err(e) => tracing::info!("console: {line} refused{during}: {e}"),
    }
    r
}

/// What the console reads and changes, so the parsing is tested without a game.
trait World {
    fn get(&self, name: &str) -> Result<String, String>;
    fn switches(&self, text: &str) -> Vec<String>;
    fn image_base(&self) -> Option<usize>;
    fn read(&self, at: usize, len: usize) -> Option<Vec<u8>>;
    fn natives(&self, prefix: &str) -> Result<Vec<(u64, usize, bool)>, String>;
    fn counters(&self) -> Vec<String>;
    fn set(&self, name: &str, value: &str) -> Result<String, String>;
    fn call(&self, spec: &str) -> Result<String, String>;
}

fn answer(line: &str, busy: Option<&str>, w: &dyn World) -> Result<String, String> {
    let line = line.trim();
    let (write, line) = match line.strip_prefix("write ") {
        Some(rest) => (true, rest.trim()),
        None => (false, line),
    };
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    let changes = matches!(word, "set" | "call");
    if changes && !write {
        return Err(format!(
            "{word} changes the game: send it as `write {line}` (dev.py live --write)"
        ));
    }
    if changes && let Some(id) = busy {
        return Err(format!(
            "request {id} is measuring; a change now would be in its numbers"
        ));
    }
    match word {
        "get" if !rest.is_empty() => w.get(rest),
        "switches" => {
            let rows = w.switches(rest);
            Ok(if rows.is_empty() {
                "none changed".into()
            } else {
                rows.join("\n")
            })
        }
        "peek" => {
            let mut args = rest.split_whitespace();
            let at = address(
                args.next().ok_or("peek <address|image+offset> [len]")?,
                w.image_base(),
            )?;
            let len = match args.next() {
                Some(n) => number(n)? as usize,
                None => 64,
            };
            if len == 0 || len > MOST_PEEK {
                return Err(format!("len {len}: 1 to {MOST_PEEK}"));
            }
            let bytes = w
                .read(at, len)
                .ok_or_else(|| format!("{at:#x}+{len:#x} is not readable"))?;
            Ok(hex_rows(at, &bytes))
        }
        "natives" => {
            let rows = w.natives(rest)?;
            Ok(rows
                .iter()
                .map(|(h, at, ok)| {
                    format!(
                        "{h:016x} at {at:#x}{}",
                        if *ok { "" } else { " (not callable)" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "counters" if rest.is_empty() => Ok(w.counters().join("\n")),
        "set" => {
            let (name, value) = rest.split_once('=').ok_or("set VICTORY_X=value")?;
            w.set(name.trim(), value.trim())
        }
        "call" if !rest.is_empty() => w.call(rest),
        _ => Err(format!(
            "{line:?}: get, switches, peek, natives, counters; write set, write call"
        )),
    }
}

fn number(s: &str) -> Result<u64, String> {
    let r = match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16),
        None => s.parse(),
    };
    r.map_err(|_| format!("{s}: not a number (decimal or 0x hex)"))
}

/// `0x...`, a decimal, or `image+<offset>` from the mapped title image.
fn address(s: &str, image: Option<usize>) -> Result<usize, String> {
    match s.strip_prefix("image") {
        Some(off) => {
            let base = image.ok_or("the title image is not mapped yet")?;
            let off = match off.strip_prefix('+') {
                Some(o) => number(o)? as usize,
                None if off.is_empty() => 0,
                None => return Err(format!("{s}: image+<offset>")),
            };
            base.checked_add(off)
                .ok_or_else(|| format!("{s}: past the address space"))
        }
        None => Ok(number(s)? as usize),
    }
}

fn hex_rows(at: usize, bytes: &[u8]) -> String {
    bytes
        .chunks(16)
        .enumerate()
        .map(|(i, row)| {
            let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
            format!("{:012x}  {}", at + 16 * i, hex.join(" "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The running game.
struct Game;

impl World for Game {
    fn get(&self, name: &str) -> Result<String, String> {
        let apply = victory_core::settings::apply_of(name)
            .ok_or_else(|| format!("{name} is not a setting"))?;
        let now = victory_core::settings::get(name);
        let launched = std::env::var(name).ok();
        Ok(format!(
            "{name}={} (launch {}, {apply:?})",
            now.as_deref().unwrap_or(""),
            launched.as_deref().unwrap_or("unset")
        ))
    }

    fn switches(&self, text: &str) -> Vec<String> {
        victory_core::settings::infos()
            .iter()
            .filter(|i| {
                if text.is_empty() {
                    victory_core::settings::get(i.name) != std::env::var(i.name).ok()
                } else {
                    i.name.contains(&text.to_ascii_uppercase())
                }
            })
            .take(MOST_LISTED * 4)
            .map(|i| {
                format!(
                    "{}={}",
                    i.name,
                    victory_core::settings::get(i.name).unwrap_or_default()
                )
            })
            .collect()
    }

    fn image_base(&self) -> Option<usize> {
        crate::modmenu::image_base()
    }

    fn read(&self, at: usize, len: usize) -> Option<Vec<u8>> {
        crate::modmenu::vehicle::live_read(at, len)
    }

    fn natives(&self, prefix: &str) -> Result<Vec<(u64, usize, bool)>, String> {
        crate::modmenu::natives_like(prefix, MOST_LISTED)
    }

    fn counters(&self) -> Vec<String> {
        let (hits, misses) = crate::shader_cache::counts();
        let (alive, made, peak) = crate::alloc_count::counts();
        vec![
            format!("shader cache: hits={hits} translated={misses}"),
            crate::hot_shaders::stats_line(),
            format!("allocations: alive={alive} made={made} peak={peak}"),
            format!("natives: {}", crate::modmenu::status()),
            format!(
                "measuring: {}",
                during(&MEASURING, Instant::now()).unwrap_or_else(|| "no".into())
            ),
        ]
    }

    fn set(&self, name: &str, value: &str) -> Result<String, String> {
        victory_core::settings::set(name, value)
            .map(|a| format!("{name}={value} ({a:?})"))
            .map_err(|e| e.to_string())
    }

    fn call(&self, spec: &str) -> Result<String, String> {
        crate::modmenu::script::push(&format!("call={spec}"))
            .map(|_| "queued on the game thread; the answer is its `mod menu: call` line".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        did: RefCell<Vec<String>>,
    }

    impl World for Fake {
        fn get(&self, name: &str) -> Result<String, String> {
            Ok(format!("{name}=1"))
        }
        fn switches(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
        fn image_base(&self) -> Option<usize> {
            Some(0x1_4000_0000)
        }
        fn read(&self, at: usize, len: usize) -> Option<Vec<u8>> {
            (at >= 0x1_4000_0000).then(|| (0..len).map(|i| i as u8).collect())
        }
        fn natives(&self, prefix: &str) -> Result<Vec<(u64, usize, bool)>, String> {
            Ok(vec![(
                0xabcd_0000_0000_0001,
                0x1_4000_1000,
                prefix.is_empty(),
            )])
        }
        fn counters(&self) -> Vec<String> {
            vec!["a=1".into()]
        }
        fn set(&self, name: &str, value: &str) -> Result<String, String> {
            self.did.borrow_mut().push(format!("set {name}={value}"));
            Ok(String::new())
        }
        fn call(&self, spec: &str) -> Result<String, String> {
            self.did.borrow_mut().push(format!("call {spec}"));
            Ok(String::new())
        }
    }

    #[test]
    fn reads_answer_and_changes_need_write_and_no_measure() {
        let w = Fake::default();
        assert_eq!(answer("get VICTORY_X", None, &w).unwrap(), "VICTORY_X=1");
        assert_eq!(answer("switches", None, &w).unwrap(), "none changed");
        assert_eq!(
            answer("counters", Some("r1"), &w).unwrap(),
            "a=1",
            "reads run while measuring"
        );
        assert!(
            answer("set VICTORY_X=1", None, &w)
                .unwrap_err()
                .contains("write set")
        );
        assert!(
            answer("call 0x1:1", None, &w)
                .unwrap_err()
                .contains("write call")
        );
        assert!(
            answer("write set VICTORY_X=1", Some("r1"), &w)
                .unwrap_err()
                .contains("request r1 is measuring")
        );
        assert!(w.did.borrow().is_empty());
        answer("write set VICTORY_X=1", None, &w).unwrap();
        answer("write call 0xabcd:player,1.5f", None, &w).unwrap();
        assert_eq!(
            *w.did.borrow(),
            ["set VICTORY_X=1", "call 0xabcd:player,1.5f"]
        );
        assert!(answer("poke 0 0", None, &w).is_err());
    }

    #[test]
    fn peek_reads_image_offsets_and_bounds_its_length() {
        let w = Fake::default();
        let out = answer("peek image+0x10 20", None, &w).unwrap();
        assert_eq!(
            out,
            "000140000010  00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f\n000140000020  10 11 12 13"
        );
        assert!(
            answer("peek 0x10", None, &w)
                .unwrap_err()
                .contains("not readable")
        );
        assert!(
            answer("peek image 5000", None, &w)
                .unwrap_err()
                .contains("1 to 4096")
        );
        assert!(answer("peek image-4", None, &w).is_err());
        assert_eq!(
            answer("peek image 1", None, &w).unwrap(),
            "000140000000  00"
        );
    }

    #[test]
    fn natives_list_with_their_addresses() {
        let w = Fake::default();
        assert_eq!(
            answer("natives", None, &w).unwrap(),
            "abcd000000000001 at 0x140001000"
        );
        assert_eq!(
            answer("natives ab", None, &w).unwrap(),
            "abcd000000000001 at 0x140001000 (not callable)"
        );
    }

    #[test]
    fn a_measure_mark_holds_until_its_time_or_the_next_begin() {
        let state = Mutex::new(None);
        let t = Instant::now();
        note_mark(&state, "request r1 begin", t);
        assert_eq!(during(&state, t), None);
        note_mark(&state, "request r1 measure 20 s", t);
        assert_eq!(
            during(&state, t + Duration::from_secs(24)).as_deref(),
            Some("r1")
        );
        assert_eq!(during(&state, t + Duration::from_secs(26)), None);
        note_mark(&state, "request r2 segment 1 VICTORY_X=1", t);
        assert_eq!(
            during(&state, t + Duration::from_secs(100)).as_deref(),
            Some("r2")
        );
        note_mark(&state, "request r3 begin", t);
        assert_eq!(during(&state, t), None);
        note_mark(&state, "something else", t);
        assert_eq!(during(&state, t), None);
    }
}
