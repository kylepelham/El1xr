//! (memcut #190) The translator's source fingerprint for the shader cache key, worked out by
//! `build.rs` (which includes this file) and tested here. Only what is compiled into the
//! translator counts: comments, whitespace runs, test files (`*tests.rs`, `*_tests/`, `tests/`,
//! each declared only under `#[cfg(test)]`, which a test below checks) and inline
//! `#[cfg(test)] mod name { .. }` blocks are left out, so an edit to them keeps every cached
//! translation. Any other change to the text (a token, a literal, a new file) changes the key.
//! Also lists every `VICTORY_*` switch the code names, and how each site reads it.

use std::collections::{BTreeMap, BTreeSet};

/// The fingerprint (two FNV-1a lanes), the switches named in code and how each site reads them.
pub struct SourceKey {
    pub hash: [u64; 2],
    pub switches: BTreeSet<String>,
    pub reads: BTreeMap<String, Vec<char>>,
}

/// A file only tests compile.
pub fn is_test_file(rel: &str) -> bool {
    rel.ends_with("tests.rs") || rel.contains("/tests/") || rel.contains("_tests/")
}

/// FNV-1a, 64 bits, two lanes with different offsets: a mismatch only costs a cache miss, so
/// this need not be cryptographic.
fn fnv(state: &mut [u64; 2], bytes: &[u8]) {
    for &b in bytes {
        for (i, s) in state.iter_mut().enumerate() {
            *s ^= u64::from(b) ^ (i as u64 * 0x9e);
            *s = s.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// The end (exclusive) of the string, raw string or char literal starting at `i`, if one does.
fn literal_end(c: &[char], i: usize) -> Option<usize> {
    let ident = |k: usize| c[k].is_alphanumeric() || c[k] == '_';
    match c[i] {
        '"' => {
            let mut j = i + 1;
            while j < c.len() && c[j] != '"' {
                j += if c[j] == '\\' { 2 } else { 1 };
            }
            Some((j + 1).min(c.len()))
        }
        'r' if (i == 0 || !ident(i - 1) || (c[i - 1] == 'b' && (i < 2 || !ident(i - 2)))) => {
            let mut j = i + 1;
            while j < c.len() && c[j] == '#' {
                j += 1;
            }
            if j >= c.len() || c[j] != '"' {
                return None;
            }
            let hashes = j - i - 1;
            let mut k = j + 1;
            while k < c.len() {
                if c[k] == '"'
                    && c[k + 1..]
                        .iter()
                        .take(hashes)
                        .filter(|&&h| h == '#')
                        .count()
                        == hashes
                {
                    return Some(k + 1 + hashes);
                }
                k += 1;
            }
            Some(c.len())
        }
        '\'' => {
            if c.get(i + 1) == Some(&'\\') {
                let mut j = i + 3;
                while j < c.len() && c[j] != '\'' {
                    j += 1;
                }
                Some((j + 1).min(c.len()))
            } else if c.get(i + 2) == Some(&'\'') {
                Some(i + 3)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The text without comments, with each whitespace run as one space, literals as written.
pub fn code_only(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    };
    while i < c.len() {
        if c[i] == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            space(&mut out);
        } else if c[i] == '/' && c.get(i + 1) == Some(&'*') {
            let mut depth = 1;
            i += 2;
            while i < c.len() && depth > 0 {
                if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            space(&mut out);
        } else if let Some(end) = literal_end(&c, i) {
            out.extend(&c[i..end]);
            i = end;
        } else if c[i].is_whitespace() {
            space(&mut out);
            i += 1;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    drop_test_modules(&out)
}

/// `code` (from [`code_only`]) without its inline `#[cfg(test)] mod name { .. }` blocks.
fn drop_test_modules(code: &str) -> String {
    const ATTR: &str = "#[cfg(test)]";
    let c: Vec<char> = code.chars().collect();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    while i < c.len() {
        if let Some(end) = literal_end(&c, i) {
            out.extend(&c[i..end]);
            i = end;
            continue;
        }
        if let Some(open) = test_module_brace(&c, i, ATTR) {
            let mut depth = 1;
            let mut j = open + 1;
            while j < c.len() && depth > 0 {
                if let Some(end) = literal_end(&c, j) {
                    j = end;
                    continue;
                }
                match c[j] {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            i = j;
            if out.ends_with(' ') && c.get(i) == Some(&' ') {
                i += 1;
            }
            continue;
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

/// Where the `{` of `#[cfg(test)] [pub[(..)]] mod name {` starting at `i` is, if one starts there.
fn test_module_brace(c: &[char], i: usize, attr: &str) -> Option<usize> {
    let rest: String = c[i..c.len().min(i + 80)].iter().collect();
    let after = rest.strip_prefix(attr)?.trim_start();
    let after = after
        .strip_prefix("pub(crate) ")
        .or_else(|| after.strip_prefix("pub(super) "))
        .or_else(|| after.strip_prefix("pub "))
        .unwrap_or(after);
    let after = after.strip_prefix("mod ")?;
    let name_len = after
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .count();
    if name_len == 0 {
        return None;
    }
    let tail = after[name_len..].trim_start();
    if !tail.starts_with('{') {
        return None;
    }
    let consumed = rest.chars().count() - tail.chars().count();
    Some(i + consumed)
}

/// The fingerprint of `files` (path relative to `src`, text), sorted by path.
pub fn source_key(files: &[(String, String)]) -> SourceKey {
    let mut state = [0xcbf2_9ce4_8422_2325u64, 0x8422_2325_cbf2_9ce4u64];
    let mut switches = BTreeSet::new();
    let mut reads: BTreeMap<String, Vec<char>> = BTreeMap::new();
    for (rel, text) in files {
        let test_file = is_test_file(rel);
        let s = code_only(text);
        if !test_file {
            fnv(&mut state, b"code ");
            fnv(&mut state, rel.as_bytes());
            fnv(&mut state, &(s.len() as u64).to_le_bytes());
            fnv(&mut state, s.as_bytes());
        }
        let mut rest = &s[..];
        let mut before = 0;
        while let Some(at) = rest.find("\"VICTORY_") {
            let tail = &rest[at + 1..];
            let end = tail
                .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(tail.len());
            if tail[end..].starts_with('"') {
                let name = tail[..end].to_string();
                let site = before + at;
                let read = if test_file {
                    't'
                } else {
                    read_kind(rel, &s, &s[..site], &tail[end + 1..])
                };
                reads.entry(name.clone()).or_default().push(read);
                switches.insert(name);
            }
            before += at + 1 + end;
            rest = &tail[end..];
        }
    }
    SourceKey {
        hash: state,
        switches,
        reads,
    }
}

/// How the site of a switch's name read in `rel` (code `whole`, `head` before the name's quote,
/// `after` past its closing quote) reads it: `1` on only for exactly "1", `T` on only for "1"
/// trimmed, `0` off only for exactly "0", `?` any other way (`emit::key_normal`).
pub fn read_kind(rel: &str, whole: &str, head: &str, after: &str) -> char {
    // (hotswap) `hot.rs`'s own test module names switches only to test the overlay.
    if rel == "hot.rs" && head.contains("mod tests {") {
        return 't';
    }
    let after: String = after
        .chars()
        .take(80)
        .filter(|c| !c.is_whitespace())
        .collect();
    let head: String = head
        .chars()
        .rev()
        .take(40)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|c| !c.is_whitespace())
        .collect();
    if head.ends_with("env::var_os(") {
        if after.starts_with(").is_some_and(|v|v==\"1\")") {
            return '1';
        }
        if after.starts_with(").is_none_or(|v|v!=\"0\")") {
            return '0';
        }
    }
    if head.ends_with("env::var(") {
        if after.starts_with(").is_ok_and(|v|v==\"1\")") {
            return '1';
        }
        if after.starts_with(").is_ok_and(|v|v.trim()==\"1\")") {
            return 'T';
        }
    }
    // (hotswap) `crate::hot::flag(name, &ON, |v| v.is_some_and(|v| v.trim() == "1"))`.
    if head.ends_with("hot::flag(")
        && after.starts_with(",&ON,|v|v.is_some_and(|v|v.trim()==\"1\"))")
    {
        return 'T';
    }
    // `emit/isa_fixes.rs`: each fix's name in `Fix::name`, read in `Fix::on` alone.
    if rel == "emit/isa_fixes.rs"
        && head.ends_with("=>")
        && whole.contains("std::env::var(self.name()).is_ok_and(|v| v.trim() == \"1\")")
        && whole.matches("self.name()").count() == 1
    {
        return 'T';
    }
    '?'
}

#[cfg(test)]
#[path = "source_key_tests.rs"]
mod tests;
