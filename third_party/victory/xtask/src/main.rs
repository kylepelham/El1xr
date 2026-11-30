//! Repository maintenance. Run with `cargo xtask <command>`.

mod policy;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Enforce the asset policy: the repository holds only small text files
    /// we wrote. Checks tracked and untracked-but-not-ignored files.
    Policy {
        /// Check only what is staged for commit (used by the pre-commit hook).
        #[arg(long)]
        staged: bool,
    },
    /// Point git at .githooks/ so every commit runs the policy check.
    InstallHooks,
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Cmd::Policy { staged } => policy::run(&root, staged),
        Cmd::InstallHooks => {
            install_hooks(&root)?;
            println!("hooks installed: commits now run `cargo xtask policy --staged`");
            Ok(())
        }
    }
}

/// Points git at `root/.githooks` by its absolute path: git reads a relative
/// `core.hooksPath` from the repository's top, which is not `root` when the
/// workspace sits inside another repository (auditfix #506).
fn install_hooks(root: &Path) -> Result<()> {
    let hooks = std::fs::canonicalize(root.join(".githooks")).context("no .githooks folder")?;
    let hooks = hooks.to_string_lossy().replace('\\', "/");
    let hooks = hooks.strip_prefix("//?/").unwrap_or(&hooks);
    let status = Command::new("git")
        .args(["config", "core.hooksPath", hooks])
        .current_dir(root)
        .status()
        .context("running git")?;
    anyhow::ensure!(
        status.success(),
        "git config failed (is this a git repository?)"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A fresh git repository in the temp folder, with `inner/` as a workspace inside it.
    pub(crate) fn nested_repo(name: &str) -> PathBuf {
        let top = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("inner/.githooks")).unwrap();
        git(&top, &["init", "-q"]);
        top
    }

    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// (auditfix #506) The hooks path names the workspace's own folder, read from anywhere.
    #[test]
    fn hooks_are_found_from_the_outer_repository() {
        let top = nested_repo("hooks");
        super::install_hooks(&top.join("inner")).unwrap();
        let set = PathBuf::from(git(&top, &["config", "core.hooksPath"]));
        assert!(set.is_absolute(), "{}", set.display());
        assert_eq!(
            std::fs::canonicalize(&set).unwrap(),
            std::fs::canonicalize(top.join("inner/.githooks")).unwrap()
        );
        let _ = std::fs::remove_dir_all(&top);
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .into()
}
