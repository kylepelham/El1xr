//! (quickresume #533) The app's source compiled as the engine DLL: `cfg(victory_engine)` leaves
//! out what only the shell exe does (running an engine, its exports) and takes the shell's heap.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(victory_engine)");
    println!("cargo:rustc-check-cfg=cfg(victory_agility_sdk)");
    println!("cargo:rustc-cfg=victory_engine");
}
