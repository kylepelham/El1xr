//! (auditfix #506) Where `victory translate`'s dump switches (`VICTORY_DUMP_MATCH`,
//! `VICTORY_FAIL_DUMP`, `VICTORY_SHADER_CENSUS`, `VICTORY_EMIT_DUMP`) write game-derived
//! shader bytes: only outside every source tree (`victory_core::ensure_outside_repo`, as the
//! policy asks of every tool that writes such output), and a refused folder or a failed
//! write is said, not dropped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Whether output may go in `dir` (said once per folder when it may not).
pub(crate) fn allowed(dir: &Path) -> bool {
    static SEEN: Mutex<Option<HashMap<PathBuf, bool>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    *seen.get_or_insert_with(HashMap::new).entry(dir.to_path_buf()).or_insert_with(|| {
        match victory_core::ensure_outside_repo(dir) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("dump refused: {e}");
                false
            }
        }
    })
}

/// Writes `bytes` to `path` when its folder is [`allowed`], making the folder; whether it
/// was written (the first failures are said).
pub(crate) fn write(path: &Path, bytes: &[u8]) -> bool {
    static FAILED: AtomicUsize = AtomicUsize::new(0);
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if !allowed(dir) {
        return false;
    }
    let done = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(path, bytes));
    if let Err(e) = &done
        && FAILED.fetch_add(1, Ordering::Relaxed) < 8
    {
        eprintln!("dump not written: {}: {e}", path.display());
    }
    done.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dumps_never_land_in_the_source_tree() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("dump-test-never").join("a.cdxil");
        assert!(!write(&inside, b"x"));
        assert!(!inside.exists());
        let tmp = std::env::temp_dir().join(format!("victory-dump-{}", std::process::id()));
        let outside = tmp.join("a.cdxil");
        assert!(write(&outside, b"x"));
        assert_eq!(std::fs::read(&outside).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
