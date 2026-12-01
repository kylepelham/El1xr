//! Shared plumbing for every VIctory crate and tool.
//!
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`logging`]: one tracing setup for all binaries.
//! * [`settings`]: every `VICTORY_*` setting, the settings file, live changes.
//! * [`render_plan`]: the output resolution and upscaler quality mode, as switches.

pub mod config;
pub mod engine_abi;
pub mod heapcount;
pub mod live_resolution;
pub mod logging;
pub mod policy;
pub mod quickresume;
pub mod render_plan;
pub mod settings;

pub use config::Config;
pub use policy::{PolicyError, ensure_outside_repo};

/// Set once the title is through its loading (no bake of character skin
/// for a while: `victory-gpu`'s `load_rate`); the loader then gives the
/// title its playing frame rate (`VICTORY_LOAD_FPS`, avatarmanz PR #449).
pub static LOADING_OVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// (loadfast) Set at the title's first skin and decoration bake draw while
/// `VICTORY_LOAD_FPS` holds the loading rate (`victory-gpu`'s
/// `load_rate::bake_seen`): `VICTORY_LOAD_RUSH` ends there.
pub static BAKE_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set at the world's first frame (`victory-gpu`'s `load_rate::world_frame`): the start screens are
/// behind, so `VICTORY_AUTO_A_UNTIL_WORLD=1` stops the auto-press of A (A is jump in the world).
pub static WORLD_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
