//! Tests for the code-only source fingerprint (`source_key`).

use super::*;

/// The switch prefix, spelt so that the tree's own switch scans do not take these test names
/// for switches; the texts below write `ZZTORY_` for it.
fn prefix() -> String {
    ["VICTORY", "_"].concat()
}

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(r, t)| (r.to_string(), t.replace("ZZTORY_", &prefix())))
        .collect()
}

const LIB: &str = r#"//! The crate.
/// Reads the switch.
pub fn on() -> bool {
    std::env::var_os("ZZTORY_FOO").is_some_and(|v| v == "1") // on for "1"
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_reads() {
        assert!(std::env::var("ZZTORY_TEST_ONLY").is_err());
    }
}
"#;

const TESTS: &str = r#"#[test]
fn more() {
    let _ = std::env::var("ZZTORY_IN_TESTS");
}
"#;

fn base() -> SourceKey {
    source_key(&files(&[("emit/a.rs", LIB), ("emit/a_tests.rs", TESTS)]))
}

/// The switches the key names: test-only ones are left out by `key_normal::switches`.
fn keyed(k: &SourceKey) -> Vec<String> {
    k.switches
        .iter()
        .filter(|n| k.reads[*n].iter().any(|&r| r != 't'))
        .cloned()
        .collect()
}

#[test]
fn comment_and_whitespace_edits_keep_the_key() {
    let b = base();
    for edited in [
        LIB.replace(
            "/// Reads the switch.",
            "/// Reads the switch, \"ZZTORY_IN_A_COMMENT\" too.",
        ),
        LIB.replace("// on for \"1\"", "/* on for \"1\" /* nested */ */"),
        LIB.replace("//! The crate.", "//! The crate.\n//! More words."),
        LIB.replace("    std::env", "\n\n        std::env"),
        format!("{LIB}\n// trailing note\n"),
    ] {
        let k = source_key(&files(&[
            ("emit/a.rs", &edited),
            ("emit/a_tests.rs", TESTS),
        ]));
        assert_eq!(k.hash, b.hash, "{edited}");
        assert_eq!(keyed(&k), keyed(&b), "{edited}");
    }
}

#[test]
fn test_only_edits_keep_the_key() {
    let b = base();
    let inline = LIB.replace(
        "ZZTORY_TEST_ONLY\").is_err());",
        "ZZTORY_OTHER\").is_err());\n        let x = 2;",
    );
    let file = TESTS.replace("ZZTORY_IN_TESTS", "ZZTORY_NEW_IN_TESTS");
    for set in [
        files(&[("emit/a.rs", &inline), ("emit/a_tests.rs", TESTS)]),
        files(&[("emit/a.rs", LIB), ("emit/a_tests.rs", &file)]),
        files(&[
            ("emit/a.rs", LIB),
            ("emit/a_tests.rs", TESTS),
            ("emit/b_tests.rs", TESTS),
        ]),
        files(&[
            ("emit/a.rs", LIB),
            ("emit/a_tests.rs", TESTS),
            ("emit/x_tests/y.rs", TESTS),
        ]),
    ] {
        let k = source_key(&set);
        assert_eq!(k.hash, b.hash);
        assert_eq!(keyed(&k), keyed(&b));
    }
    let foo = format!("{}FOO", prefix());
    assert_eq!(keyed(&b), [foo.clone()]);
    assert_eq!(b.reads[&foo], ['1']);
}

#[test]
fn code_edits_change_the_key() {
    let b = base();
    for edited in [
        LIB.replace("v == \"1\"", "v == \"2\""),
        LIB.replace("pub fn on", "pub fn of"),
        LIB.replace("std::env::var_os", "std :: env :: var_os")
            .replace("is_some_and", "is_none_or"),
        LIB.replace("// on for \"1\"", "; // on for \"1\""),
        LIB.replace("#[cfg(test)]", "#[cfg(any(test, windows))]"),
        LIB.replace("\"ZZTORY_FOO\"", "\"ZZTORY_FOO \""),
        LIB.replace("\"ZZTORY_FOO\"", "\"ZZTORY_FOO  \""),
    ] {
        let k = source_key(&files(&[
            ("emit/a.rs", &edited),
            ("emit/a_tests.rs", TESTS),
        ]));
        assert_ne!(k.hash, b.hash, "{edited}");
    }
    let added = source_key(&files(&[
        ("emit/a.rs", LIB),
        ("emit/a_tests.rs", TESTS),
        ("emit/b.rs", "fn b() {}"),
    ]));
    assert_ne!(added.hash, b.hash, "a new code file");
    let renamed = source_key(&files(&[("emit/c.rs", LIB), ("emit/a_tests.rs", TESTS)]));
    assert_ne!(renamed.hash, b.hash, "a moved file");
}

/// Comment markers inside literals are code, and literals inside comments are not.
#[test]
fn literals_are_kept_as_written() {
    assert_eq!(
        code_only("let a = \"x // y\"; // z"),
        "let a = \"x // y\"; "
    );
    assert_eq!(
        code_only("let a = \"a  /* b */  c\";"),
        "let a = \"a  /* b */  c\";"
    );
    assert_eq!(
        code_only("let a = r#\"q \" // w\"#; // e"),
        "let a = r#\"q \" // w\"#; "
    );
    assert_eq!(code_only("let a = br\"//\";"), "let a = br\"//\";");
    assert_eq!(
        code_only("let a = '\"'; // \"\nlet b = 1;"),
        "let a = '\"'; let b = 1;"
    );
    assert_eq!(code_only("let a = '\\''; // x"), "let a = '\\''; ");
    assert_eq!(
        code_only("fn f<'a>(x: &'a u8) {} // c"),
        "fn f<'a>(x: &'a u8) {} "
    );
    assert_eq!(
        code_only("let a = \"\\\" // still\"; x"),
        "let a = \"\\\" // still\"; x"
    );
    assert_eq!(code_only("for r in 0..1 {} // r\"x"), "for r in 0..1 {} ");
}

/// Only a whole `#[cfg(test)] mod name { .. }` goes, braces in its literals included.
#[test]
fn only_test_modules_go() {
    let s = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn b() { let s = \"}\"; let c = '}'; }\n}\nfn c() {}";
    assert_eq!(code_only(s), "fn a() {} fn c() {}");
    let kept = "#[cfg(test)]\nfn helper() {}\n#[cfg(test)]\nmod tests;\n";
    assert_eq!(
        code_only(kept),
        "#[cfg(test)] fn helper() {} #[cfg(test)] mod tests; "
    );
    let other = "#[cfg(not(test))]\nmod live { fn x() {} }";
    assert_eq!(code_only(other), "#[cfg(not(test))] mod live { fn x() {} }");
}

/// Each file the key leaves out as a test file is declared only under `#[cfg(test)]` (or
/// `#[cfg(all(test, ..))]`), or sits in a test file's own folder: no compiled code hides there.
#[test]
fn every_test_file_is_compiled_only_for_tests() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    let mut stack = vec![src.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let rel = p
                    .strip_prefix(&src)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                all.push((rel, std::fs::read_to_string(&p).unwrap()));
            }
        }
    }
    let mut checked = 0;
    for (rel, _) in all.iter().filter(|(r, _)| is_test_file(r)) {
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        let in_test_dir = dir.ends_with("_tests") || dir.ends_with("/tests") || dir == "tests";
        if in_test_dir {
            let parent = format!("{dir}.rs");
            assert!(
                is_test_file(&parent) && all.iter().any(|(r, _)| *r == parent),
                "{rel}: parent {parent}"
            );
            checked += 1;
            continue;
        }
        let stem = name.trim_end_matches(".rs");
        let path_attr = format!("#[path = \"{name}\"]");
        let mod_decl = format!("mod {stem};");
        let mut sites = 0;
        for (r, text) in all.iter().filter(|(r, _)| !is_test_file(r)) {
            let same_dir = r.rsplit_once('/').map_or("", |(d, _)| d) == dir;
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            for (i, line) in lines.iter().enumerate() {
                let declares = line.contains(&path_attr)
                    || (same_dir && stem != "tests" && line.ends_with(&mod_decl));
                if !declares || line.starts_with("//") {
                    continue;
                }
                sites += 1;
                let attrs = lines[..i]
                    .iter()
                    .rev()
                    .take_while(|l| l.starts_with("#["))
                    .collect::<Vec<_>>();
                assert!(
                    attrs
                        .iter()
                        .any(|a| a.starts_with("#[cfg(test)]") || a.starts_with("#[cfg(all(test")),
                    "{rel} is declared in {r} line {} without #[cfg(test)]",
                    i + 1
                );
            }
        }
        if sites > 0 {
            checked += 1;
        }
    }
    assert!(checked >= 30, "only {checked} test files found declared");
}
