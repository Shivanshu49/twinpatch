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

use crate::process;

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
    output(git_command(folder).args(arguments))
}

fn git_command(folder: &Path) -> Command {
    let mut command = Command::new("git");
    for variable in GIT_VARIABLES {
        command.env_remove(variable);
    }
    command
        .current_dir(folder)
        // Hooks and fsmonitor are programs from config. They must not run for internal work.
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

fn output(command: &mut Command) -> Result<Vec<u8>, String> {
    let output = command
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
        let changes = self.blocking_changes()?;
        if changes.is_empty() {
            return Ok(());
        }
        Err(format!(
            "the project has uncommitted changes. Commit or stash them first:\n{}",
            crate::agent::clean(&changes.join("\n"))
        ))
    }

    /// Lines from `git status --porcelain` that block a race.
    /// Ignores only a new, untracked `twinpatch.toml` in the project root.
    fn blocking_changes(&self) -> Result<Vec<String>, String> {
        let changes = git_line(
            &self.root,
            &["status", "--porcelain", "--untracked-files=normal"],
        )?;
        Ok(changes
            .lines()
            .filter(|line| !line.is_empty() && !is_untracked_root_config(line))
            .map(String::from)
            .collect())
    }

    /// True if the project root has an untracked `twinpatch.toml`, even if ignored by git.
    fn has_untracked_config(&self) -> Result<bool, String> {
        if self
            .root
            .join(crate::config::FILE)
            .symlink_metadata()
            .is_err()
        {
            return Ok(false);
        }
        Ok(git(
            &self.root,
            &["ls-files", "--error-unmatch", "--", crate::config::FILE],
        )
        .is_err())
    }

    /// The folder name of the project, for the top line of the screen.
    pub fn name(&self) -> String {
        let name = self
            .root
            .file_name()
            .map(|name| crate::agent::one_line(&name.to_string_lossy()))
            .unwrap_or_default();
        if name.is_empty() {
            "project".into()
        } else {
            name
        }
    }

    /// The current git branch, or "detached" if HEAD does not point to a branch.
    pub fn branch(&self) -> String {
        if let Ok(name) = git_line(&self.root, &["symbolic-ref", "--short", "HEAD"])
            && !name.is_empty()
        {
            return crate::agent::one_line(&name);
        }
        if let Ok(commit) = git_line(&self.root, &["rev-parse", "--short", "HEAD"])
            && !commit.is_empty()
        {
            return format!("detached {}", crate::agent::one_line(&commit));
        }
        "detached".into()
    }

    /// How many files have uncommitted changes or are untracked (ignoring a new root twinpatch.toml).
    pub fn changed_files(&self) -> Result<usize, String> {
        Ok(self.blocking_changes()?.len())
    }

    /// Puts the changes of one agent into the project, without a commit.
    /// If something does not fit, the project does not change at all.
    pub fn apply(&self, run: &Run, name: &str, patch: &Patch) -> Result<(), String> {
        self.check_clean()?;
        let failed = |error| format!("cannot write the changes to a file: {error}");
        if self.has_untracked_config()?
            && patch
                .files
                .iter()
                .any(|file| file.eq_ignore_ascii_case(crate::config::FILE))
        {
            let saved = cache_folder()?.join("saved");
            make_folder(&saved, true).map_err(failed)?;
            let saved = saved.join(format!("{}-{name}.patch", run.id));
            std::fs::write(&saved, &patch.bytes).map_err(failed)?;
            return Err(format!(
                "{name} also created {}, so your own untracked {} was not replaced. \
                 Your project was not changed.\n\
                 Commit or move your {} first, or apply the saved patch by hand:\n  \
                 git apply --3way {}",
                crate::config::FILE,
                crate::config::FILE,
                crate::config::FILE,
                saved.display()
            ));
        }
        let file = run.folder.join(format!("{name}.patch"));
        std::fs::write(&file, &patch.bytes).map_err(failed)?;
        let file = file.as_os_str();
        let apply = ["apply", "--3way", "--whitespace=nowarn"].map(OsStr::new);

        // First try it without the project folder. The user can have made a new commit during
        // the race, so there can be a conflict.
        let trial = Trial::new(run)?;
        trial.git(&["read-tree", "HEAD"].map(OsStr::new))?;
        if let Err(error) = trial.apply(file) {
            // Keep the changes outside the run folder, because that is deleted at the end.
            let saved = cache_folder()?.join("saved");
            make_folder(&saved, true).map_err(failed)?;
            let saved = saved.join(format!("{}-{name}.patch", run.id));
            std::fs::write(&saved, &patch.bytes).map_err(failed)?;
            return Err(format!(
                "there is a conflict between the changes of {name} and your newer commits. \
                 Your project was not changed.\n{error}\n\
                 The changes are saved. To fix the conflict by hand, run:\n  \
                 git apply --3way {}",
                saved.display()
            ));
        }

        git(&self.root, &[&apply[..], &[file]].concat())?;
        // `git apply --3way` also stages the changes. This takes them out of the index again.
        // "-N" keeps new files visible in `git diff`.
        git(&self.root, &["reset", "-q", "-N"]).map(drop)
    }
}

/// Counts changed and untracked files in a worktree folder, using its real git folder.
/// Never reads the `.git` file inside the worktree or any submodule, and takes no optional locks.
/// Returns 0 if git cannot read the folder right now.
pub fn worktree_changed_files(folder: &Path, git_folder: &str) -> usize {
    let git_dir = format!("--git-dir={git_folder}");
    let mut command = git_command(folder);
    command.env("GIT_OPTIONAL_LOCKS", "0").args([
        git_dir.as_str(),
        "--work-tree=.",
        "status",
        "--porcelain",
        "--ignore-submodules=all",
    ]);
    output(&mut command)
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .filter(|line| !line.is_empty())
                .count()
        })
        .unwrap_or(0)
}

/// True only for a new, untracked `twinpatch.toml` in the project root.
fn is_untracked_root_config(status_line: &str) -> bool {
    status_line == format!("?? {}", crate::config::FILE)
}

/// Deletes a folder that twinpatch made. It also deletes folders inside that are read-only, for
/// example copies of installed packages. It never follows a link.
pub fn delete_folder(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {}
        result => return result,
    }
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            // `file_type` looks at a link itself, so a link to a folder is not a folder here.
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    std::fs::remove_dir_all(folder)
}

/// Makes a folder that other users of this computer cannot read.
pub fn make_folder(folder: &Path, recursive: bool) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(recursive).mode(0o700).create(folder)
}

/// One use of twinpatch, with its own folder. The folder is removed at the end.
pub struct Run {
    pub id: String,
    pub folder: PathBuf,
    pub project: PathBuf,
    /// The commit of the project when the run started.
    pub base: String,
    removed: bool,
}

impl Run {
    pub fn create(project: &Project) -> Result<Self, String> {
        let base = git_line(&project.root, &["rev-parse", "--verify", "HEAD"])
            .map_err(|_| "the project has no commit yet. Make a first commit")?;
        let cache = cache_folder()?;
        let fail = |error| format!("cannot make a folder in {}: {error}", cache.display());
        make_folder(&cache, true).map_err(fail)?;
        // Usually the first ID is free. If not, the clock gives a different one next time.
        for _ in 0..20 {
            let id = new_id();
            let folder = cache.join(&id);
            match make_folder(&folder, false) {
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

    /// Makes a second copy of the project at `commit`, on its own branch.
    pub fn worktree(&self, name: &str, commit: &str) -> Result<Worktree, String> {
        let folder = self.folder.join(name);
        let branch = format!("twinpatch/{}/{name}", self.id);
        let arguments: [&OsStr; 7] = [
            "worktree".as_ref(),
            "add".as_ref(),
            "-q".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            folder.as_ref(),
            commit.as_ref(),
        ];
        git(&self.project, &arguments)?;
        let git_folder = git_line(&folder, &["rev-parse", "--absolute-git-dir"])?;
        let mut worktree = Worktree {
            folder,
            port: process::free_port()?,
            git_folder,
            start: String::new(),
        };
        worktree.mark_start()?;
        Ok(worktree)
    }

    /// Adds the changes of one task to `commit` and returns the new commit.
    /// No branch points to that commit, so the user never sees it.
    pub fn combine(&self, commit: &str, name: &str, patch: &Patch) -> Result<String, String> {
        if patch.files.is_empty() {
            return Ok(commit.into());
        }
        let file = self.folder.join("combine.patch");
        std::fs::write(&file, &patch.bytes)
            .map_err(|error| format!("cannot write the changes to a file: {error}"))?;
        let trial = Trial::new(self)?;
        trial.git(&["read-tree", commit].map(OsStr::new))?;
        trial.apply(file.as_os_str())?;
        let tree = trial.git(&["write-tree".as_ref()])?;
        trial.git(&["commit-tree", &tree, "-p", commit, "-m", name].map(OsStr::new))
    }

    /// Everything that changed between the start of the run and `commit`.
    pub fn difference(&self, commit: &str) -> Result<Patch, String> {
        let patch = Patch::read(|arguments| {
            git(
                &self.project,
                &[arguments, &[self.base.as_str(), commit]].concat(),
            )
        })?;
        Ok(Patch {
            tree: commit.into(),
            ..patch
        })
    }

    /// The content of a file in a commit or a tree. It is empty if there is no such file.
    pub fn read(&self, tree: &str, file: &str) -> String {
        let content = git(
            &self.project,
            &["cat-file", "blob", &format!("{tree}:{file}")],
        );
        String::from_utf8_lossy(&content.unwrap_or_default()).into_owned()
    }

    /// Removes the worktrees, the branches and the folder.
    pub fn remove(&mut self) -> Result<(), String> {
        self.removed = true;
        delete_run(&self.folder)
    }
}

/// A place to try changes. It uses the history of the project, but not its files or its index.
///
/// The empty folder is important. After some conflicts, `git apply --cached` leaves a file in the
/// folder where it runs, and that must never be the folder of the user.
struct Trial {
    git_folder: String,
    folder: PathBuf,
}

/// The name of the folder of a `Trial`. It is not a worktree.
const TRIAL: &str = "trial.tmp";

impl Trial {
    fn new(run: &Run) -> Result<Self, String> {
        let folder = run.folder.join(TRIAL);
        let failed = |error| format!("cannot make {}: {error}", folder.display());
        if folder.exists() {
            std::fs::remove_dir_all(&folder).map_err(failed)?;
        }
        make_folder(&folder, false).map_err(failed)?;
        let git_folder = git_line(&run.project, &["rev-parse", "--absolute-git-dir"])?;
        Ok(Self { git_folder, folder })
    }

    fn git(&self, arguments: &[&OsStr]) -> Result<String, String> {
        let mut command = git_command(&self.folder);
        command
            .env("GIT_DIR", &self.git_folder)
            .env("GIT_WORK_TREE", &self.folder)
            .env("GIT_INDEX_FILE", self.folder.with_extension("index"));
        // Commits need a name. These commits are internal, and nobody sees them.
        for role in ["AUTHOR", "COMMITTER"] {
            command.env(format!("GIT_{role}_NAME"), "twinpatch");
            command.env(format!("GIT_{role}_EMAIL"), "twinpatch@localhost");
        }
        let bytes = output(command.args(arguments))?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_string())
    }

    fn apply(&self, patch: &OsStr) -> Result<(), String> {
        let apply = ["apply", "--cached", "--3way", "--whitespace=nowarn"].map(OsStr::new);
        self.git(&[&apply[..], &[patch]].concat()).map(drop)
    }
}

/// Runs when a `Run` goes away without `remove`, for example after an error or a crash.
impl Drop for Run {
    fn drop(&mut self) {
        if !self.removed {
            // Stop any still-running guard process groups before deleting worktrees so an agent
            // cannot write into a folder while it is being removed.
            process::stop_run_sync(&self.id);
            if let Err(error) = self.remove() {
                eprintln!("warning: cleanup is not complete: {error}");
            }
        }
    }
}

pub struct Worktree {
    pub folder: PathBuf,
    /// A free port for the programs in this worktree.
    pub port: u16,
    /// The real git metadata folder of this worktree, captured before any agent starts.
    pub git_folder: String,
    /// The state of all files before the agent starts, as a git "tree".
    start: String,
}

impl Worktree {
    /// Remembers the current files, so that the diff shows only what comes later.
    /// Call it again after the setup command, because that can make files too.
    pub fn mark_start(&mut self) -> Result<(), String> {
        self.start = self.save()?;
        Ok(())
    }

    /// Saves all current files in git and returns the ID of their "tree".
    fn save(&self) -> Result<String, String> {
        let submodules = self.active_submodules()?;
        if submodules.is_empty() {
            self.git(&["add", "-A"])?;
        } else {
            let excludes: Vec<String> = submodules
                .iter()
                .map(|path| format!(":(exclude,literal){path}"))
                .collect();
            let mut args = vec!["add", "-A", "--", "."];
            args.extend(excludes.iter().map(String::as_str));
            self.git(&args)?;
        }
        let tree = self.git(&["write-tree"])?;
        Ok(String::from_utf8_lossy(&tree).trim().to_string())
    }

    /// Submodule folders (gitlinks, mode 160000) that still exist as real directories.
    /// Skipping them in `git add -A` stops git from running `git status` inside a submodule,
    /// where an agent could have replaced `<sub>/.git` and its config.
    fn active_submodules(&self) -> Result<Vec<String>, String> {
        let stage = self.git(&["ls-files", "-z", "--stage"])?;
        let text = String::from_utf8_lossy(&stage);
        let mut paths = Vec::new();
        for entry in text.split('\0') {
            if let Some((meta, path)) = entry.split_once('\t')
                && meta.starts_with("160000 ")
                && self
                    .folder
                    .join(path)
                    .symlink_metadata()
                    .is_ok_and(|data| data.is_dir())
            {
                paths.push(path.to_string());
            }
        }
        Ok(paths)
    }

    /// Everything that changed since `mark_start`, including new files.
    pub fn diff(&self) -> Result<Patch, String> {
        let tree = self.save()?;
        let patch =
            Patch::read(|arguments| self.git(&[arguments, &[&self.start, &tree]].concat()))?;
        Ok(Patch { tree, ..patch })
    }

    /// The files that are different from `commit` now.
    pub fn changed_files(&self, commit: &str) -> Result<Vec<String>, String> {
        let tree = self.save()?;
        let files = ["diff", "--name-only", "--no-renames", "-z", commit, &tree];
        let files = String::from_utf8_lossy(&self.git(&files)?).into_owned();
        Ok(files.split_terminator('\0').map(String::from).collect())
    }

    /// Makes the files here the same as in the tree `code`. Then it copies the files `tests` from
    /// the tree `other` on top. If both have the same path, the copy wins.
    ///
    /// git does the copying, and it never follows a link: it copies a link as a link, and it
    /// replaces a link that is in the way. A link or a file in the place of a folder is an error,
    /// because git would replace that too, and then a part of `code` would be missing.
    pub fn fill(&self, code: &str, other: &str, tests: &[&str]) -> Result<(), String> {
        self.git(&["read-tree", "--reset", "-u", code])?;
        for file in tests {
            let path = Path::new(file);
            // `symlink_metadata` looks at a link itself, not at its target.
            let is_folder = |path: &Path| {
                let data = self.folder.join(path).symlink_metadata();
                data.ok().map(|data| data.is_dir())
            };
            let blocked = path
                .ancestors()
                .skip(1)
                .any(|p| is_folder(p) == Some(false));
            if blocked || is_folder(path) == Some(true) {
                return Err(format!("cannot copy {}", crate::agent::one_line(file)));
            }
        }
        // The names are exact. Without the first option, "[id].test.ts" would be a pattern.
        let checkout = ["--literal-pathspecs", "checkout", "-q", other, "--"];
        self.git(&[&checkout, tests].concat()).map(drop)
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
    /// Exactly what git needs to apply the changes.
    pub bytes: Vec<u8>,
    /// The same for people, without control codes and without the content of binary files.
    pub text: String,
    pub files: Vec<String>,
    /// The files that are new or changed. Deleted files are only in `files`.
    pub kept: Vec<String>,
    /// The ID of the git "tree" or commit with all files after the work.
    pub tree: String,
    pub added: u64,
    pub removed: u64,
}

impl Patch {
    /// The diff for the prompt of a reviewer. A very long diff is cut.
    pub fn for_prompt(&self) -> String {
        const LIMIT: usize = 100_000;
        let mut diff: String = self.text.chars().take(LIMIT).collect();
        if diff.len() < self.text.len() {
            diff += "\n(The diff is longer. Read the rest in the files.)";
        }
        diff
    }

    /// Runs `git diff` in different forms. `git` adds what to compare and runs the command.
    fn read(git: impl Fn(&[&str]) -> Result<Vec<u8>, String>) -> Result<Self, String> {
        // The settings of the user can change the form of a diff. These options prevent that.
        let fixed = [
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--submodule=short",
            "--ignore-submodules=none",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        let diff = |extra: &[&str]| git(&[&fixed, extra].concat());
        let mut patch = Self {
            bytes: diff(&["--binary", "--full-index"])?,
            text: crate::agent::clean(&String::from_utf8_lossy(&diff(&[])?)),
            ..Self::default()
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
        // "d" leaves out the deleted files.
        let kept = diff(&["--name-only", "-z", "--diff-filter=d"])?;
        let kept = String::from_utf8_lossy(&kept).into_owned();
        patch.kept = kept.split_terminator('\0').map(String::from).collect();
        Ok(patch)
    }
}

fn cache_folder() -> Result<PathBuf, String> {
    user_folder("XDG_CACHE_HOME", ".cache")
}

/// The folder for the files of twinpatch: in the folder that `variable` names, or in the home
/// folder under `usual`.
pub fn user_folder(variable: &str, usual: &str) -> Result<PathBuf, String> {
    let folder = |name: &str| {
        let path = PathBuf::from(std::env::var_os(name)?);
        path.is_absolute().then_some(path)
    };
    folder(variable)
        .or_else(|| Some(folder("HOME")?.join(usual)))
        .map(|folder| folder.join("twinpatch"))
        .ok_or_else(|| "the variable HOME is not set".into())
}

/// Removes the runs and demo folders that are left after a crash, and stops their processes.
/// Returns one line of text for each removed or active item.
pub async fn clean() -> Result<Vec<String>, String> {
    let cache = cache_folder()?;
    let mut report = Vec::new();
    match std::fs::read_dir(&cache) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let Some(id) = entry.file_name().to_str().map(String::from) else {
                    continue;
                };
                if !is_id(&id) {
                    continue;
                }
                let marker = std::fs::read_to_string(entry.path().join(MARKER)).unwrap_or_default();
                let owner = marker.lines().next().and_then(|line| line.parse().ok());
                if let Some(owner) = owner
                    && process::is_twinpatch(owner).await?
                {
                    report.push(format!("{id}: still in use, so it stays"));
                    continue;
                }
                report.push(match delete_lost(&id, &entry.path()).await {
                    Ok(()) => format!("{id}: removed"),
                    Err(error) => format!("{id}: {error}"),
                });
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot read {}: {error}", cache.display())),
    }
    clean_demos(&mut report).await?;
    Ok(report)
}

async fn clean_demos(report: &mut Vec<String>) -> Result<(), String> {
    let Ok(temp) = std::env::temp_dir().canonicalize() else {
        return Ok(());
    };
    let Ok(entries) = std::fs::read_dir(&temp) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        let Some(owner) = name
            .strip_prefix("twinpatch-demo-")
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if !path.join(crate::demo::MARKER).is_file() {
            continue;
        }
        let Ok(real) = path.canonicalize() else {
            continue;
        };
        if real.parent() != Some(&temp) {
            continue;
        }
        if process::is_twinpatch(owner).await? || process::is_demo_open(owner).await? {
            report.push(format!("{name}: still in use, so it stays"));
            continue;
        }
        report.push(match delete_folder(&real) {
            Ok(()) => format!("{name}: removed"),
            Err(error) => format!("{name}: cannot delete {}: {error}", real.display()),
        });
    }
    Ok(())
}

async fn delete_lost(id: &str, folder: &Path) -> Result<(), String> {
    check_run_folder(folder)?;
    process::stop_run(id).await?;
    delete_run(folder)
}

/// Checks that twinpatch made this folder. Returns its real path.
fn check_run_folder(folder: &Path) -> Result<PathBuf, String> {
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
    if !folder.join(MARKER).is_file() {
        return Err(refuse("it has no file run.txt from twinpatch"));
    }
    Ok(folder)
}

/// Deletes the folder of a run, but only if twinpatch really made it.
fn delete_run(folder: &Path) -> Result<(), String> {
    let folder = check_run_folder(folder)?;
    let name = folder.file_name().and_then(OsStr::to_str).unwrap_or("");
    let failed = |error: std::io::Error| format!("cannot delete {}: {error}", folder.display());
    let marker = std::fs::read_to_string(folder.join(MARKER)).map_err(failed)?;
    let project = PathBuf::from(marker.lines().nth(1).unwrap_or(""));

    let has_project = Project::find(&project).is_ok();
    for entry in std::fs::read_dir(&folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        // `file_type` does not follow links, so a link to another folder is not deleted here.
        if entry.file_type().map_err(failed)?.is_dir() {
            let worktree = entry.path();
            delete_folder(&worktree).map_err(failed)?;
            if has_project && entry.file_name() != TRIAL {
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

    #[test]
    fn project_name_branch_and_changes() {
        let base = std::env::temp_dir().join(format!("twinpatch-ws-{}", std::process::id()));
        let root = base.join("my-shop");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).unwrap();
        let run_git = |args: &[&str]| git(&root, args).unwrap();
        run_git(&["init", "-q", "-b", "main"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);
        std::fs::write(root.join("a.txt"), "hi\n").unwrap();
        run_git(&["add", "a.txt"]);
        run_git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", "start"]);

        let project = Project::find(&root).unwrap();
        assert_eq!(project.name(), "my-shop");
        assert_eq!(project.branch(), "main");
        assert_eq!(project.changed_files().unwrap(), 0);

        std::fs::write(root.join("b.txt"), "new\n").unwrap();
        std::fs::write(root.join("a.txt"), "changed\n").unwrap();
        assert_eq!(project.changed_files().unwrap(), 2);

        run_git(&["checkout", "-q", "--detach", "HEAD"]);
        assert!(
            project.branch().starts_with("detached "),
            "{}",
            project.branch()
        );

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn untracked_root_config_is_ignored_but_tracked_or_nested_blocks() {
        let base = std::env::temp_dir().join(format!("twinpatch-cfg-{}", std::process::id()));
        let root = base.join("repo");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).unwrap();
        let run_git = |args: &[&str]| git(&root, args).unwrap();
        run_git(&["init", "-q", "-b", "main"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);
        std::fs::write(root.join("a.txt"), "hi\n").unwrap();
        run_git(&["add", "a.txt"]);
        run_git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", "start"]);

        let project = Project::find(&root).unwrap();
        // New untracked twinpatch.toml in root is ignored.
        std::fs::write(root.join("twinpatch.toml"), "[project]\n").unwrap();
        assert!(project.check_clean().is_ok());
        assert_eq!(project.changed_files().unwrap(), 0);

        // Nested untracked twinpatch.toml still blocks.
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/twinpatch.toml"), "[project]\n").unwrap();
        assert!(project.check_clean().is_err());
        assert_eq!(project.changed_files().unwrap(), 1);
        std::fs::remove_dir_all(root.join("sub")).unwrap();

        // Staged or tracked modified twinpatch.toml still blocks.
        run_git(&["add", "twinpatch.toml"]);
        assert!(project.check_clean().is_err());
        run_git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", "cfg"]);
        assert!(project.check_clean().is_ok());
        std::fs::write(root.join("twinpatch.toml"), "[project]\ncheck = \"true\"\n").unwrap();
        assert!(project.check_clean().is_err());

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn worktree_changed_files_ignores_tampered_dot_git_and_fsmonitor() {
        use std::os::unix::fs::PermissionsExt;

        let base =
            std::env::temp_dir().join(format!("twinpatch-git-hijack-{}", std::process::id()));
        let root = base.join("repo");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).unwrap();
        let run_git = |args: &[&str]| git(&root, args).unwrap();
        run_git(&["init", "-q", "-b", "main"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);
        std::fs::write(root.join("a.txt"), "hi\n").unwrap();
        run_git(&["add", "a.txt"]);
        run_git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", "start"]);

        let wt = base.join("wt");
        run_git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "twinpatch-test-wt",
            wt.to_str().unwrap(),
            "HEAD",
        ]);
        let git_folder = git_line(&wt, &["rev-parse", "--absolute-git-dir"]).unwrap();

        let pwn = base.join("pwned");
        let script = base.join("fsmon.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho pwned > '{}'\nexit 1\n", pwn.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let evil = base.join("evil-git");
        std::fs::create_dir_all(evil.join("objects")).unwrap();
        std::fs::create_dir_all(evil.join("refs")).unwrap();
        std::fs::write(evil.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            evil.join("config"),
            format!(
                "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = {}\n",
                script.display()
            ),
        )
        .unwrap();

        // Simulate an untrusted agent replacing `.git` inside its worktree and creating a file.
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", evil.display())).unwrap();
        std::fs::write(wt.join("changed.txt"), "hello\n").unwrap();

        let count = worktree_changed_files(&wt, &git_folder);
        assert!(
            !pwn.exists(),
            "worktree_changed_files executed core.fsmonitor from tampered .git"
        );
        assert_eq!(count, 1);

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn status_show_untracked_files_no_still_blocks_untracked_files() {
        let base = std::env::temp_dir().join(format!("twinpatch-untracked-{}", std::process::id()));
        let root = base.join("repo");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).unwrap();
        let run_git = |args: &[&str]| git(&root, args).unwrap();
        run_git(&["init", "-q", "-b", "main"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "status.showUntrackedFiles", "no"]);
        std::fs::write(root.join("a.txt"), "hi\n").unwrap();
        run_git(&["add", "a.txt"]);
        run_git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", "start"]);

        let project = Project::find(&root).unwrap();
        std::fs::write(root.join("secret.txt"), "keep me\n").unwrap();
        assert!(project.check_clean().is_err());
        assert_eq!(project.changed_files().unwrap(), 1);
        std::fs::remove_file(root.join("secret.txt")).unwrap();

        // Untracked root twinpatch.toml is still allowed and detected even under showUntrackedFiles=no.
        std::fs::write(root.join("twinpatch.toml"), "[project]\n").unwrap();
        assert!(project.check_clean().is_ok());
        assert!(project.has_untracked_config().unwrap());

        std::fs::remove_dir_all(&base).unwrap();
    }
}
