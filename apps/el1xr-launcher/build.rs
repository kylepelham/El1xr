//! Copies the in-game menu's short player lines (victory-gpu's menu/short.rs)
//! into a table this app includes: the same words in the menu and here.

use std::path::Path;

fn main() {
    let short = Path::new("../../third_party/victory/crates/victory-gpu/src/menu/short.rs");
    println!("cargo:rerun-if-changed={}", short.display());
    println!("cargo:rerun-if-changed=../../tools/lancer_victory.ps1");
    println!("cargo:rerun-if-env-changed=EL1XR_VERSION");
    let text = std::fs::read_to_string(short).expect("victory-gpu/src/menu/short.rs");
    let mut rows = String::from("pub const SHORT: &[(&str, &str)] = &[\n");
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("(\"VICTORY_") && t.ends_with("),") {
            rows.push_str("    ");
            rows.push_str(t);
            rows.push('\n');
        }
    }
    rows.push_str("];\n");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("short.rs");
    std::fs::write(out, rows).unwrap();
    #[cfg(windows)]
    {
        // The window and Explorer icon: resource 1, which gpui loads for the window class.
        println!("cargo:rerun-if-changed=assets/el1xr.ico");
        embed_resource::compile("assets/el1xr.rc", embed_resource::NONE).manifest_optional().expect("el1xr.rc");
        // Windows subsystem: no console window behind the app.
        println!("cargo:rustc-link-arg-bins=/SUBSYSTEM:WINDOWS");
        println!("cargo:rustc-link-arg-bins=/ENTRY:mainCRTStartup");
    }
}
