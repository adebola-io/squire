//! Git ignore checks implemented in-process with libgit2.

use crate::util;
use anyhow::{Context, Result};
use git2::{ErrorCode, Index, Repository};
use std::path::Path;

fn repository(path: &Path) -> Result<Option<Repository>> {
    match Repository::discover(path) {
        Ok(repo) => Ok(Some(repo)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn tracked(index: &Index, relative: &Path, is_dir: bool) -> bool {
    let Some(relative_str) = relative.to_str() else {
        return false;
    };
    if !is_dir {
        return index.get_path(relative, 0).is_some();
    }
    // `git2::Index::find_prefix` does not normalize `\` to `/` on Windows,
    // unlike `get_path` and `status_should_ignore`. Git index entries always
    // use `/`, so convert separators explicitly before appending `/`.
    let normalized = relative_str.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    let prefix = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    };
    index.find_prefix(&prefix).is_ok()
}

/// Return one ignored/untracked flag per candidate, preserving input order.
pub(crate) fn ignored_flags<'a>(
    dir: &Path,
    candidates: impl IntoIterator<Item = (&'a Path, bool)>,
) -> Result<Vec<bool>> {
    let candidates = candidates.into_iter();
    let Some(repo) = repository(dir)? else {
        return Ok(candidates.map(|_| false).collect());
    };
    let raw_workdir = repo
        .workdir()
        .context("Git repository has no working tree")?;
    let workdir = dunce::canonicalize(raw_workdir).unwrap_or_else(|_| raw_workdir.to_path_buf());
    let index = repo.index()?;
    let mut ignored = Vec::new();

    for (path, is_dir) in candidates {
        let Some(relative) = util::strip_path_prefix(path, &workdir) else {
            ignored.push(false);
            continue;
        };
        ignored.push(!tracked(&index, &relative, is_dir) && repo.status_should_ignore(&relative)?);
    }

    Ok(ignored)
}

pub(crate) fn is_ignored(dir: &Path, path: &Path, is_dir: bool) -> Result<bool> {
    Ok(ignored_flags(dir, [(path, is_dir)])?[0])
}
