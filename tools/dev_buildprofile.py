"""The cargo profile `dev.py build` (no profile flag) and `ask --build WORKTREE` (no --profile) use (buildfast #534).
Job worktrees build release-dev: incremental, lto off, a one-line change rebuilt in 11-13 s instead of 128-139 s;
fps judged equal to release at the dock and at the house (2 launches each). Train, next, stage, Kyle's checkout
and the packaged zip build release until it is judged twice more. The coordinator flips train (its `dev.py build`
and the exe gpud runs) with one line: TRAIN_PROFILE below, or ANYXBOXX_TRAIN_PROFILE in gpud's and the train
build's environment."""
from __future__ import annotations

import os
from pathlib import Path

JOB_PROFILE = os.environ.get("ANYXBOXX_JOB_PROFILE", "release-dev")
TRAIN_PROFILE = os.environ.get("ANYXBOXX_TRAIN_PROFILE", "release")
# Worktrees under AnyXboxX-wt that are not one job's.
SHARED_TREES = ("train", "next", "stage", "_trainmerge", "relbuild")


def is_job_tree(repo_root: Path) -> bool:
    p = Path(repo_root).resolve()
    return p.parent.name.lower() == "anyxboxx-wt" and p.name.lower() not in SHARED_TREES


def default_profile(repo_root: Path) -> str:
    """JOB_PROFILE in a job worktree, TRAIN_PROFILE anywhere else."""
    return JOB_PROFILE if is_job_tree(repo_root) else TRAIN_PROFILE
