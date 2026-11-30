//! El1xr launcher: the logic behind the window (no UI here), so it is tested
//! without a display.

pub mod caps;
pub mod config;
pub mod install;
pub mod launch;
#[cfg(windows)]
pub mod probe;
pub mod process;
pub mod source;
pub mod switches;
pub mod system;
pub mod textedit;
