//! Everything that uses git: worktrees, diffs and cleanup.
//!
//! All files of a run are in one folder, for example ~/.cache/twinpatch/r-20270204-a1b2/
//!   claude/      the worktree of the agent "claude"
//!   run.txt      shows that twinpatch made this folder, and for which project

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Shows that a folder belongs to twinpatch.
const MARKER: &str = "run.txt";

/// These variables would send git to a different project than the folder that it runs in.
pub const GIT_VARIABLES: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
];

/// Runs git and returns its output. An error has the message from git.
fn git<S: AsRef<OsStr>>(folder: &Path, arguments: &[S]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    for variable in GIT_VARIABLES {
        command.env_remove(variable);
    }
    let output = command
        .current_dir(folder)
        // Hooks are programs from the project. They must not run for internal work.
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(arguments)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let message = String::from_utf8_lossy(&output.stderr);
    Err(format!("git: {}", crate::agent::clean(message.trim())))
}

/// The same, for output that is one line of text.
fn git_line(folder: &Path, arguments: &[&str]) -> Result<String, String> {
    let output = String::from_utf8(git(folder, arguments)?)
        .map_err(|_| "git: the output is not valid text (UTF-8)")?;
    Ok(output.trim_end_matches('\n').to_string())
}

/// The git project of the user.
pub struct Project {
    pub root: PathBuf,
}

impl Project {
    /// Finds the project that contains `folder`.
    pub fn find(folder: &Path) -> Result<Self, String> {
        let root = git_line(folder, &["rev-parse", "--show-toplevel"])
            .map_err(|error| format!("{} is not a git project ({error})", folder.display()))?;
        Ok(Self { root: root.into() })
    }

    pub fn check_clean(&self) -> Result<(), String> {
        let changes = git_line(&self.root, &["status", "--porcelain"])?;
        if changes.is_empty() {
            return Ok(());
        }
        Err(format!(
            "the project has uncommitted changes. Commit or stash them first:\n{}",
            crate::agent::clean(&changes)
        ))
    }
}

/// One use of twinpatch, with its own folder. The folder is removed at the end.
pub struct Run {
    pub id: String,
    pub folder: PathBuf,
    project: PathBuf,
    base: String,
    removed: bool,
}

impl Run {
    pub fn create(project: &Project) -> Result<Self, String> {
        let base = git_line(&project.root, &["rev-parse", "--verify", "HEAD"])
            .map_err(|_| "the project has no commit yet. Make a first commit")?;
        let cache = cache_folder()?;
        let make = |folder: &Path, recursive: bool| {
            use std::os::unix::fs::DirBuilderExt;
            // 0o700: other users of this computer cannot read the code.
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(recursive).mode(0o700).create(folder)
        };
        let fail = |error| format!("cannot make a folder in {}: {error}", cache.display());
        make(&cache, true).map_err(fail)?;
        // Usually the first ID is free. If not, the clock gives a different one next time.
        for _ in 0..20 {
            let id = new_id();
            let folder = cache.join(&id);
            match make(&folder, false) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(fail(error)),
            }
            let marker = format!("{}\n{}\n", std::process::id(), project.root.display());
            std::fs::write(folder.join(MARKER), marker).map_err(fail)?;
            return Ok(Self {
                id,
                folder,
                project: project.root.clone(),
                base,
                removed: false,
            });
        }
        Err("cannot find a free run ID".into())
    }

    /// Makes a second copy of the project at the base commit, on its own branch.
    pub fn worktree(&self, name: &str) -> Result<Worktree, String> {
        let folder = self.folder.join(name);
        let branch = format!("twinpatch/{}/{name}", self.id);
        let arguments: [&OsStr; 7] = [
            "worktree".as_ref(),
            "add".as_ref(),
            "-q".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            folder.as_ref(),
            self.base.as_ref(),
        ];
        git(&self.project, &arguments)?;
        let git_folder = git_line(&folder, &["rev-parse", "--absolute-git-dir"])?;
        let mut worktree = Worktree {
            folder,
            git_folder,
            start: String::new(),
        };
        worktree.mark_start()?;
        Ok(worktree)
    }

    /// Removes the worktrees, the branches and the folder.
    pub fn remove(&mut self) -> Result<(), String> {
        self.removed = true;
        delete_run(&self.folder)
    }
}

/// Runs when a `Run` goes away without `remove`, for example after an error.
impl Drop for Run {
    fn drop(&mut self) {
        if !self.removed
            && let Err(error) = self.remove()
        {
            eprintln!("warning: cleanup is not complete: {error}");
        }
    }
}

pub struct Worktree {
    pub folder: PathBuf,
    git_folder: String,
    /// The state of all files before the agent starts, as a git "tree".
    start: String,
}

impl Worktree {
    /// Remembers the current files, so that the diff shows only what comes later.
    /// Call it again after the setup command, because that can make files too.
    pub fn mark_start(&mut self) -> Result<(), String> {
        self.git(&["add", "-A"])?;
        let tree = self.git(&["write-tree"])?;
        self.start = String::from_utf8_lossy(&tree).trim().to_string();
        Ok(())
    }

    /// Everything that changed since `mark_start`, including new files.
    pub fn diff(&self) -> Result<Patch, String> {
        self.git(&["add", "-A"])?;
        let diff = |extra: &[&str]| {
            let fixed = [
                "diff",
                "--cached",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ];
            self.git(&[&fixed, extra, &[self.start.as_str()]].concat())
        };
        let mut patch = Patch {
            text: crate::agent::clean(&String::from_utf8_lossy(&diff(&[])?)),
            ..Patch::default()
        };
        // Each entry is "added<TAB>removed<TAB>path". A binary file has "-" for the numbers.
        for entry in String::from_utf8_lossy(&diff(&["--numstat", "-z"])?).split('\0') {
            let mut parts = entry.splitn(3, '\t');
            if let (Some(added), Some(removed), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            {
                patch.added += added.parse().unwrap_or(0);
                patch.removed += removed.parse().unwrap_or(0);
                patch.files.push(path.to_string());
            }
        }
        Ok(patch)
    }

    /// The git folder is given directly. The file `.git` in the worktree is not used, because an
    /// agent could change it and send git to other settings.
    fn git(&self, arguments: &[&str]) -> Result<Vec<u8>, String> {
        let git_folder = format!("--git-dir={}", self.git_folder);
        let mut all = vec![git_folder.as_str(), "--work-tree=."];
        all.extend(arguments);
        git(&self.folder, &all)
    }
}

/// The changes of one agent.
#[derive(Default)]
pub struct Patch {
    /// The diff for people, without control codes and without the content of binary files.
    pub text: String,
    pub files: Vec<String>,
    pub added: u64,
    pub removed: u64,
}

fn cache_folder() -> Result<PathBuf, String> {
    let folder = |name: &str| {
        let path = PathBuf::from(std::env::var_os(name)?);
        path.is_absolute().then_some(path)
    };
    folder("XDG_CACHE_HOME")
        .or_else(|| Some(folder("HOME")?.join(".cache")))
        .map(|cache| cache.join("twinpatch"))
        .ok_or_else(|| "the variable HOME is not set".into())
}

/// Deletes the folder of a run, but only if twinpatch really made it.
fn delete_run(folder: &Path) -> Result<(), String> {
    let refuse = |why: &str| format!("{} was not deleted: {why}", folder.display());
    let real = |path: &Path| {
        path.canonicalize()
            .map_err(|error| refuse(&error.to_string()))
    };
    let cache = real(&cache_folder()?)?;
    let folder = real(folder)?;
    let name = folder.file_name().and_then(OsStr::to_str).unwrap_or("");
    if folder.parent() != Some(&cache) || !is_id(name) {
        return Err(refuse("it is not a run folder"));
    }
    let marker = std::fs::read_to_string(folder.join(MARKER))
        .map_err(|_| refuse("it has no file run.txt from twinpatch"))?;
    let project = PathBuf::from(marker.lines().nth(1).unwrap_or(""));

    let failed = |error: std::io::Error| refuse(&error.to_string());
    let has_project = Project::find(&project).is_ok();
    for entry in std::fs::read_dir(&folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        // `file_type` does not follow links, so a link to another folder is not deleted here.
        if entry.file_type().map_err(failed)?.is_dir() {
            let worktree = entry.path();
            std::fs::remove_dir_all(&worktree).map_err(failed)?;
            if has_project {
                // The files are gone already. This removes what git remembers about them.
                let arguments = ["worktree", "remove", "--force"].map(OsStr::new);
                git(
                    &project,
                    &[&arguments[..], &[worktree.as_os_str()]].concat(),
                )?;
            }
        }
    }
    if has_project {
        let pattern = format!("refs/heads/twinpatch/{name}/");
        let format = "--format=%(refname:short)";
        for branch in git_line(&project, &["for-each-ref", format, &pattern])?.lines() {
            git(&project, &["branch", "-q", "-D", "--", branch])?;
        }
    }
    std::fs::remove_dir_all(&folder).map_err(failed)
}

/// Makes an ID from the date and four more characters, for example r-20270204-a1b2.
fn new_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (year, month, day) = date(now.as_secs() / 86_400);
    let extra = (now.subsec_nanos() ^ std::process::id()) & 0xffff;
    format!("r-{year:04}{month:02}{day:02}-{extra:04x}")
}

fn is_id(name: &str) -> bool {
    let parts: Vec<&str> = name.split('-').collect();
    matches!(parts[..], ["r", date, extra]
        if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit())
        && extra.len() == 4 && extra.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Changes the number of days since 1 January 1970 (UTC) into year, month and day.
fn date(mut days: u64) -> (u64, u64, u64) {
    let leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let february = 28 + u64::from(leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    (year, month, days + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_ids() {
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(date(19_782), (2024, 2, 29));
        assert_eq!(date(20_818), (2026, 12, 31));
        assert_eq!(date(20_819), (2027, 1, 1));
        assert!(is_id(&new_id()));
        for bad in [
            "",
            "r",
            "..",
            "r-20270204-",
            "r-2027020x-a1b2",
            "x-20270204-a1b2",
        ] {
            assert!(!is_id(bad), "{bad}");
        }
    }
}
