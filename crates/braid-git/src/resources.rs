//! Bounded disk-usage and Git-risk inspection for the worktree resource manager.

use std::path::Path;

use crate::{args, git_capture};

/// Maximum filesystem entries one worktree size walk may inspect.
const MAX_WALK_ENTRIES: usize = 200_000;

/// Disk and Git state of one workspace row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeResourceUsage {
    pub size_bytes: u64,
    pub dirty_files: u32,
    pub unmerged_commits: u32,
}

/// Measure one checkout without following symlinks and count dirty/unmerged work.
pub fn worktree_resource_usage(path: &Path, base_branch: &str) -> WorktreeResourceUsage {
    let mut usage = WorktreeResourceUsage::default();
    if !path.is_dir() {
        return usage;
    }
    usage.size_bytes = directory_size(path);
    if let Ok(output) = git_capture(path, &args(&["status", "--porcelain"])) {
        if output.status.success() {
            usage.dirty_files = output
                .stdout
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
                .count()
                .min(u32::MAX as usize) as u32;
        }
    }
    let base = base_branch.trim();
    if !base.is_empty() {
        let range = format!("{base}..HEAD");
        if let Ok(output) = git_capture(path, &args(&["rev-list", "--count", &range]))
            && output.status.success()
        {
            usage.unmerged_commits = String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u32>()
                .unwrap_or(0);
        }
    }
    usage
}

fn directory_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if seen >= MAX_WALK_ENTRIES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if seen >= MAX_WALK_ENTRIES {
                break;
            }
            seen += 1;
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                stack.push(entry.path());
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}
