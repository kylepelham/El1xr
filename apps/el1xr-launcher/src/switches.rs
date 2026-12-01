//! Every `VICTORY_*` switch as the in-game menu knows it (victory-core's
//! settings registry), with the menu's short line, grouped for the Advanced page.

use victory_core::settings::{self, Info, Kind};

include!(concat!(env!("OUT_DIR"), "/short.rs"));

/// The groups shown first; any other group of the registry follows them.
const FIRST: &[&str] = &["Display", "Launch", "Memory", "Loading", "Streaming", "Threads", "Submission", "Shaders", "Fixes"];
const LAST: &[&str] = &["Diagnostics", "Experimental"];

/// The registry's groups, in the order the page shows them.
pub fn groups() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = FIRST.to_vec();
    for info in settings::infos() {
        if !out.contains(&info.group) && !LAST.contains(&info.group) {
            out.push(info.group);
        }
    }
    out.extend_from_slice(LAST);
    out
}

/// One line for a switch: the menu's short line, else the first sentence of its help.
pub fn line(info: &Info) -> String {
    if let Ok(i) = SHORT.binary_search_by(|(n, _)| n.cmp(&info.name)) {
        return SHORT[i].1.to_string();
    }
    let help = info.help.trim();
    let end = help.find(". ").map_or(help.len(), |i| i + 1);
    let first = &help[..end];
    if first.chars().count() > 110 { format!("{}...", first.chars().take(107).collect::<String>()) } else { first.to_string() }
}

/// The switches of `group`, the expert ones only when asked.
pub fn in_group(group: &str, expert: bool) -> Vec<&'static Info> {
    settings::infos().iter().filter(|i| i.group == group && (expert || !i.expert)).collect()
}

/// The value a control steps to from `current`, `dir` = +1 or -1 (ints, floats, choices).
pub fn step(kind: Kind, current: &str, dir: i32) -> Option<String> {
    match kind {
        Kind::Bool => Some(if current == "1" { "0" } else { "1" }.into()),
        Kind::Int { min, max } => {
            let v: i64 = current.trim().parse().unwrap_or(min);
            let span = (max - min).max(1);
            let unit = if span > 10_000 { 10i64.pow((v.abs().max(1) as f64).log10() as u32) } else { 1 };
            Some((v + unit * dir as i64).clamp(min, max).to_string())
        }
        Kind::Float { min, max, step } => {
            let v: f64 = current.trim().parse().unwrap_or(min);
            let next = ((v + step * dir as f64) / step).round() * step;
            let s = format!("{:.3}", next.clamp(min, max));
            Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
        }
        Kind::Choice(choices) => {
            let i = choices.iter().position(|c| *c == current).map_or(0, |i| i as i32);
            let n = choices.len() as i32;
            Some(choices[((i + dir).rem_euclid(n)) as usize].to_string())
        }
        Kind::Text => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_lines_come_from_the_menu_table_sorted() {
        assert!(SHORT.len() > 100);
        assert!(SHORT.windows(2).all(|w| w[0].0 < w[1].0));
        let rt = settings::info("VICTORY_ALIAS_PINS").unwrap();
        assert_eq!(line(rt), "Keeps alias copy sources alive, fixing random or specked surfaces.");
    }

    #[test]
    fn every_group_of_the_registry_is_shown() {
        let groups = groups();
        for info in settings::infos() {
            assert!(groups.contains(&info.group), "{} in {}", info.name, info.group);
        }
        assert_eq!(groups.last(), Some(&"Experimental"));
        assert!(in_group("Experimental", false).is_empty());
        assert!(!in_group("Experimental", true).is_empty());
    }

    #[test]
    fn controls_step_within_their_kind() {
        assert_eq!(step(Kind::Bool, "0", 1).as_deref(), Some("1"));
        assert_eq!(step(Kind::Int { min: 0, max: 5 }, "5", 1).as_deref(), Some("5"));
        assert_eq!(step(Kind::Int { min: 0, max: 1_048_576 }, "1024", 1).as_deref(), Some("2024"));
        assert_eq!(step(Kind::Float { min: 0.0, max: 1.0, step: 0.05 }, "0.3", 1).as_deref(), Some("0.35"));
        assert_eq!(step(Kind::Choice(&["a", "b"]), "b", 1).as_deref(), Some("a"));
        assert_eq!(step(Kind::Choice(&["a", "b"]), "", -1).as_deref(), Some("b"));
        assert_eq!(step(Kind::Text, "x", 1), None);
    }
}
