//! (quickresume #533, P1b) Engine pieces: a DLL of ours whose exports the shell calls only
//! through doors ([`crate::doors`]), so a newer build of the same DLL can take their place in a
//! running process ([`Engine::reload`]): its exports are found by name and every door is
//! pointed at the new one. The first piece is a test fixture
//! (`tests/fixtures/engine-piece`); `victory_engine.dll` takes this path when the split lands.
//!
//! Each load is a copy of the file under a name of its own (`<stem>.<pid>.<n>.dll` in the temp
//! folder), so the build can write the file while a copy is loaded. A loaded copy is never
//! unloaded: a call still running in it, or an address of it something kept, stays valid.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result, bail};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// A loaded engine piece and the doors to its exports.
pub struct Engine {
    path: PathBuf,
    module: usize,
    /// Export name to its door.
    doors: BTreeMap<String, usize>,
    loads: u32,
}

static COPIES: AtomicU32 = AtomicU32::new(0);

fn load_copy(path: &Path) -> Result<(usize, PathBuf)> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("engine piece path has no file name")?;
    let copy = std::env::temp_dir().join(format!(
        "{stem}.{}.{}.dll",
        std::process::id(),
        COPIES.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::copy(path, &copy)
        .with_context(|| format!("copying {} to {}", path.display(), copy.display()))?;
    let wide: Vec<u16> = copy.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path; runs the DLL's initialisation, ours.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) } as usize;
    if module == 0 {
        bail!(
            "loading {}: {}",
            copy.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok((module, copy))
}

fn export(module: usize, name: &str) -> Result<usize> {
    let c = CString::new(name)?;
    // SAFETY: a module we loaded; a NUL-terminated name.
    let f = unsafe { GetProcAddress(module as _, c.as_ptr().cast()) };
    f.map(|f| f as usize)
        .with_context(|| format!("export {name} not found"))
}

impl Engine {
    /// Loads a copy of the piece at `path`.
    pub fn load(path: &Path) -> Result<Engine> {
        let (module, _) = load_copy(path)?;
        Ok(Engine {
            path: path.to_path_buf(),
            module,
            doors: BTreeMap::new(),
            loads: 1,
        })
    }

    /// The door to export `name`: the address to call, now and after every reload.
    pub fn door(&mut self, name: &str) -> Result<usize> {
        if let Some(&door) = self.doors.get(name) {
            return Ok(door);
        }
        let target = export(self.module, name)?;
        let door = crate::doors::make(target).context("no room for a door")?;
        self.doors.insert(name.to_string(), door);
        Ok(door)
    }

    /// Loads a fresh copy of the file the piece came from and points every door at its export
    /// of the same name. Nothing changes if the new copy lacks one of them. Returns the doors
    /// moved.
    pub fn reload(&mut self) -> Result<usize> {
        let next = self.prepare()?;
        next.commit_held();
        Ok(self.finish(next))
    }

    /// The first half of a reload, done while everything runs: loads a fresh copy and finds
    /// every export a door leads to. Nothing changes yet.
    pub fn prepare(&self) -> Result<Prepared> {
        let (module, copy) = load_copy(&self.path)?;
        let moves = self
            .doors
            .iter()
            .map(|(name, &door)| {
                export(module, name)
                    .map(|target| (door, target))
                    .with_context(|| format!("in {}", copy.display()))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Prepared { module, moves })
    }

    /// The last half: the new copy becomes the piece's; returns the doors moved.
    pub fn finish(&mut self, next: Prepared) -> usize {
        for &(door, target) in &next.moves {
            crate::doors::repoint(door, target);
        }
        self.module = next.module;
        self.loads += 1;
        next.moves.len()
    }

    /// Copies loaded so far (the first load counts).
    pub fn loads(&self) -> u32 {
        self.loads
    }
}

/// A loaded copy whose doors are not moved yet ([`Engine::prepare`]).
pub struct Prepared {
    module: usize,
    /// Door and its new target.
    moves: Vec<(usize, usize)>,
}

impl Prepared {
    /// Points every door at the new copy: no lock, no allocation, so it may run while every
    /// other thread is held (`quickresume_hold::at_clean_boundary`).
    pub fn commit_held(&self) {
        for &(door, target) in &self.moves {
            // SAFETY: doors made by `Engine::door`.
            unsafe { crate::doors::retarget(door, target) };
        }
    }
}
