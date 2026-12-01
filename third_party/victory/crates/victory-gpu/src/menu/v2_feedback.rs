//! (El1xr) The F8 menu v2's answer after an action: the menu shows its own toast at once
//! ("Giving the Duke 1922"), then, when the game side ([`crate::modmenu::cheat::note`]) reports
//! how it went, the toast changes to say so in plain words ("Duke 1922 is in your hands", "No room
//! for it here"). Lines with no plain reading (debug lines) leave the toast as it was.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long after an action its answers still replace the toast (a swap is drop, give, equip).
const FOLLOW: Duration = Duration::from_secs(15);

struct Watch {
    seen: String,
    until: Instant,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

fn note() -> String {
    if cfg!(test) {
        String::new()
    } else {
        crate::modmenu::cheat::note()
    }
}

/// An action went to the game side: follow its answers for a while.
pub fn arm() {
    let w = Watch {
        seen: note(),
        until: Instant::now() + FOLLOW,
    };
    *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
}

/// A new answer since the last call, in plain words, while an action is followed.
pub fn poll() -> Option<String> {
    let mut g = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    let w = g.as_mut()?;
    if Instant::now() > w.until {
        *g = None;
        return None;
    }
    let n = note();
    if n == w.seen {
        return None;
    }
    w.seen = n.clone();
    outcome(&n)
}

/// The part of `line` between `head` and the first `sep` after it.
fn between<'a>(line: &'a str, head: &str, sep: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(head)?;
    Some(rest.split(sep).next().unwrap_or(rest).trim())
}

/// The game side's result line in plain words; `None` for a line a player has no use for.
pub fn outcome(line: &str) -> Option<String> {
    let l = line.trim();
    if l.contains("needs VICTORY_") {
        return Some("Not available: the trainer extras are off".into());
    }
    if let Some(v) = between(l, "Spawned ", ",") {
        return Some(format!("{v} is ready"));
    }
    if l.starts_with("Loading ")
        || l.ends_with(" did not appear")
        || l.ends_with(" is not a vehicle here")
        || l == "Still spawning the last one"
    {
        return Some(l.to_string());
    }
    if let Some(w) = between(l, "give ", ":") {
        let rest = &l[5 + w.len()..];
        return Some(if rest.contains("cannot take it") || rest.contains("no transaction") {
            format!("No room for the {w} (full, or not allowed here)")
        } else if rest.contains("transaction") {
            format!("{w} given")
        } else {
            format!("Could not give the {w}")
        });
    }
    if let Some(w) = between(l, "swap ", ":") {
        if l.contains("no carried weapon") {
            return Some(format!("No room for the {w}, and nothing to replace"));
        }
        if let Some(v) = l
            .split("drawing ")
            .nth(1)
            .and_then(|r| r.split(" to drop").next())
        {
            return Some(format!("Dropping the {v} for the {w}"));
        }
        return None;
    }
    if let Some(v) = between(l, "swap: dropped ", " (") {
        return Some(format!("Dropped the {v}"));
    }
    if let Some(w) = between(l, "equip ", ":") {
        return Some(if l.contains("Ok(true)") {
            format!("{w} in your hands")
        } else if l.contains("not in the inventory") {
            format!("You do not carry the {w}")
        } else {
            format!("Cannot take out the {w} here (not in a vehicle)")
        });
    }
    if l.starts_with("road: player moved") {
        return Some("On the nearest road".into());
    }
    if l.starts_with("road: no dry road") {
        return Some("No road near you".into());
    }
    if l == "engine: no vehicle spawned here yet" {
        return Some("No vehicle spawned yet".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::outcome;

    #[test]
    fn game_lines_read_as_plain_words_and_debug_lines_stay_quiet() {
        let cases = [
            (
                "Spawned Pegassi Tempesta, in the driver's seat",
                Some("Pegassi Tempesta is ready"),
            ),
            ("Spawned Sultan", Some("Sultan is ready")),
            ("Loading Sultan", Some("Loading Sultan")),
            (
                "give Duke 1922: transaction 0xb0000, equip queued",
                Some("Duke 1922 given"),
            ),
            (
                "give Wortham W-10: the inventory cannot take it (full, or refused here); carried 9",
                Some("No room for the Wortham W-10 (full, or not allowed here)"),
            ),
            (
                "give Wortham W-10: the add made no transaction (Ok(0)); carried 9",
                Some("No room for the Wortham W-10 (full, or not allowed here)"),
            ),
            (
                "swap Wortham W-10: full; drawing Duke 1922 to drop it (Ok(true))",
                Some("Dropping the Duke 1922 for the Wortham W-10"),
            ),
            (
                "swap: dropped Duke 1922 (in hand Duke 1922): ran",
                Some("Dropped the Duke 1922"),
            ),
            (
                "equip Moreland 850: item 0x1234, request Ok(true)",
                Some("Moreland 850 in your hands"),
            ),
            (
                "equip Moreland 850: item 0x1234, request Ok(false)",
                Some("Cannot take out the Moreland 850 here (not in a vehicle)"),
            ),
            (
                "road: player moved from (1, 2, 3) to (4, 5, 6) heading 90",
                Some("On the nearest road"),
            ),
            (
                "road: no dry road node within 80 m of (1, 2, 3)",
                Some("No road near you"),
            ),
            (
                "road: needs VICTORY_TRAINER_EXTRAS=1 and VICTORY_TRAINER_DIRECT=1",
                Some("Not available: the trainer extras are off"),
            ),
            (
                "weapons: 131 weapon items, carried [\"Unarmed\"]; written trainer_weapon_items.txt",
                None,
            ),
            ("inventory: 6 carried [..]; in hand Unarmed", None),
            ("replace spawn on", None),
        ];
        for (line, want) in cases {
            assert_eq!(outcome(line).as_deref(), want, "{line}");
        }
    }
}
