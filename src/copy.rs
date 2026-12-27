//! Fast setup: checks if a folder with dependencies, for example node_modules, can be copied into
//! a worktree.
//!
//! twinpatch uses only "copy-on-write" copies: the disk shares the data until someone changes it,
//! so a copy is fast and a change in it never reaches the real file. It never makes a hard link or
//! a link to the real folder, because then an agent could change the real files.

use std::path::{Path, PathBuf};

use crate::agent::one_line;

/// The command that copies a file or a folder. It fails if the disk has no copy-on-write.
/// "-P" copies a link as a link. There is no option that keeps or makes hard links.
pub fn command(from: &Path, to: &Path) -> Result<Vec<String>, String> {
    let mut command = ["cp", "-R", "-P", "-p", "--reflink=always", "--"]
        .map(String::from)
        .to_vec();
    for path in [from, to] {
        let path = path.to_str().ok_or("a path is not valid text (UTF-8)")?;
        command.push(path.into());
    }
    Ok(command)
}

/// Checks that `folder` can be copied from the project into the worktree.
/// Returns the two full paths, or the reason why it cannot be copied.
pub fn check(project: &Path, worktree: &Path, folder: &str) -> Result<(PathBuf, PathBuf), String> {
    let real = |path: &Path| path.canonicalize().map_err(|error| error.to_string());
    let (project, worktree) = (real(project)?, real(worktree)?);
    // This removes a "/" at the end. With it, the system would follow a link in this place.
    let folder: PathBuf = Path::new(folder).components().collect();

    let from = project.join(&folder);
    let found = real(&from)?;
    // `canonicalize` follows links. If the result is different, there is a link in the path.
    if found != from || !from.is_dir() {
        return Err("it is a link or not a folder".into());
    }
    let to = worktree.join(folder);
    if to.symlink_metadata().is_ok() {
        return Err("it is already in the worktree".into());
    }
    // An agent can have made the worktree of a cross-test, so its folders can be links too.
    let parent = to.parent().ok_or("it has no parent folder")?;
    if real(parent)? != parent {
        return Err("the way to it in the worktree has a link".into());
    }
    check_links(&project, &from)?;
    Ok((from, to))
}

/// In the copy, each link must stay inside the worktree. So it must be relative, and in the
/// project it must not lead out of the project.
fn check_links(project: &Path, folder: &Path) -> Result<(), String> {
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let failed =
            |error: std::io::Error| one_line(&format!("cannot read {}: {error}", folder.display()));
        for entry in std::fs::read_dir(&folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            // This looks at a link itself, not at its target.
            let kind = entry.file_type().map_err(failed)?;
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_symlink() {
                let target = std::fs::read_link(&path).map_err(failed)?;
                let inside = path
                    .canonicalize()
                    .is_ok_and(|end| end.starts_with(project));
                if target.is_absolute() || !inside {
                    let name = path.strip_prefix(project).unwrap_or(&path);
                    let name = one_line(&name.to_string_lossy());
                    return Err(format!("the link {name} leads out of the project"));
                }
            }
        }
    }
    Ok(())
}
