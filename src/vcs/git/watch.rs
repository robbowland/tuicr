use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use git2::Repository;
use notify::{Config, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};

use crate::vcs::watch::ChangeWatcher;

/// Watches the repository whose work tree is `workdir` for changes that can
/// change its review: its files, and its HEAD, index and refs, which move on
/// a stage, commit, checkout or reset. `None` when the repository or the
/// file-system watch can't be opened; the diff watcher then reads on every
/// due tick, as without events.
pub(super) fn watch_changes(workdir: &Path) -> Option<ChangeWatcher> {
    let repo = Repository::open(workdir).ok()?;
    let layout = RepoLayout::of(&repo)?;
    let watched = layout.watched_dirs();

    let changes = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&changes);
    // Reads are left out: reading the tree is what the diff watcher does, so
    // counting reads would make every read ask for another (Linux reports
    // them; macOS does not).
    let config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut events = RecommendedWatcher::new(
        move |event: notify::Result<Event>| {
            if event_touches_review(&repo, &layout, &event) {
                counter.fetch_add(1, Ordering::Release);
            }
        },
        config,
    )
    .ok()?;
    for dir in &watched {
        events.watch(dir, RecursiveMode::Recursive).ok()?;
    }
    Some(ChangeWatcher::new(changes, events))
}

fn event_touches_review(
    repo: &Repository,
    layout: &RepoLayout,
    event: &notify::Result<Event>,
) -> bool {
    match event {
        // A failed or overflowed watch may have dropped events, so assume one
        // of them mattered.
        Err(_) => true,
        Ok(event) if event.need_rescan() || event.paths.is_empty() => true,
        Ok(event) => event
            .paths
            .iter()
            .any(|path| layout.touches_review(repo, path)),
    }
}

/// Where a repository keeps what its review reads. A linked worktree's own
/// Git directory (its HEAD and index) sits inside the shared one (the refs),
/// outside its work tree. Canonical, because events name canonical paths.
struct RepoLayout {
    workdir: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl RepoLayout {
    fn of(repo: &Repository) -> Option<Self> {
        Some(Self {
            workdir: repo.workdir()?.canonicalize().ok()?,
            git_dir: repo.path().canonicalize().ok()?,
            common_dir: repo.commondir().canonicalize().ok()?,
        })
    }

    /// The work tree, and the shared Git directory when it lies outside it.
    /// The worktree's own Git directory is inside the shared one.
    fn watched_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.workdir.clone()];
        if !self.common_dir.starts_with(&self.workdir) {
            dirs.push(self.common_dir.clone());
        }
        dirs
    }

    /// Whether a change at `path` can change the review. In the Git
    /// directories: this worktree's HEAD and index, and the shared state
    /// `is_shared_review_state` lists; not other worktrees' HEADs, indexes or
    /// branches, remote-tracking refs, objects, logs or locks. In the work
    /// tree: every file except an ignored one that isn't tracked, such as
    /// build output, and always the root `.tuicrignore`, which filters the
    /// review.
    fn touches_review(&self, repo: &Repository, path: &Path) -> bool {
        if let Ok(rel) = path.strip_prefix(&self.git_dir)
            && (rel == Path::new("HEAD") || rel == Path::new("index"))
        {
            return true;
        }
        if let Ok(rel) = path.strip_prefix(&self.common_dir) {
            return is_shared_review_state(repo, rel);
        }
        match path.strip_prefix(&self.workdir) {
            Ok(rel) => {
                rel == Path::new(".tuicrignore")
                    || !repo.is_path_ignored(rel).unwrap_or(false)
                    || is_tracked(repo, rel)
            }
            Err(_) => true,
        }
    }
}

/// Whether `rel`, in the shared Git directory, can change this worktree's
/// review: the branch its HEAD is on (a commit, reset or `branch -f` moves
/// it), `packed-refs`, which can hold that branch, the excludes and config
/// that decide which files show and how, and a submodule's state, which a
/// commit inside the submodule moves.
fn is_shared_review_state(repo: &Repository, rel: &Path) -> bool {
    if ["packed-refs", "config", "info/exclude"]
        .iter()
        .any(|state| rel == Path::new(state))
    {
        return true;
    }
    if rel.starts_with("modules") {
        return !rel
            .components()
            .any(|part| part.as_os_str() == "objects" || part.as_os_str() == "logs");
    }
    head_branch(repo).is_some_and(|branch| rel == Path::new(&branch))
}

/// The ref this worktree's HEAD is on, such as `refs/heads/main`; `None`
/// when HEAD is detached, so a commit moves HEAD itself.
fn head_branch(repo: &Repository) -> Option<String> {
    let head = repo.find_reference("HEAD").ok()?;
    head.symbolic_target().map(str::to_owned)
}

/// Whether `rel` is a tracked file, or a directory holding one: moving or
/// removing a directory reports the directory alone.
fn is_tracked(repo: &Repository, rel: &Path) -> bool {
    let Ok(mut index) = repo.index() else {
        return true;
    };
    // Picks up a stage or commit made since the last look; a no-op otherwise.
    if index.read(false).is_err() {
        return true;
    }
    let dir: Vec<_> = rel.iter().map(|part| part.to_string_lossy()).collect();
    index.get_path(rel, 0).is_some() || index.find_prefix(dir.join("/") + "/").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    /// A repository with a tracked file, an ignored `target/` holding one
    /// tracked file, and a linked worktree at `<tmp>/linked`.
    fn repo_with_linked_worktree() -> (TempDir, PathBuf, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let main = tmp.path().join("main");
        fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        fs::write(main.join(".gitignore"), "target/\n.tuicrignore\n").unwrap();
        fs::write(main.join("a.txt"), "a\n").unwrap();
        fs::create_dir(main.join("target")).unwrap();
        fs::write(main.join("target/kept.txt"), "kept\n").unwrap();
        git(&main, &["add", ".gitignore", "a.txt"]);
        git(&main, &["add", "-f", "target/kept.txt"]);
        git(&main, &["commit", "-q", "-m", "init"]);
        let linked = tmp.path().join("linked");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );
        let main = main.canonicalize().unwrap();
        let linked = linked.canonicalize().unwrap();
        (tmp, main, linked)
    }

    fn layout_of(workdir: &Path) -> (Repository, RepoLayout) {
        let repo = Repository::open(workdir).unwrap();
        let layout = RepoLayout::of(&repo).unwrap();
        (repo, layout)
    }

    #[test]
    fn counts_the_work_tree_and_the_review_state_but_not_git_internals_or_ignored_output() {
        let (_tmp, main, linked) = repo_with_linked_worktree();
        let common = main.join(".git");
        let own = common.join("worktrees/linked");

        for (workdir, git_dir, branch, other) in [
            (&main, &common, "main", "side"),
            (&linked, &own, "side", "main"),
        ] {
            let (repo, layout) = layout_of(workdir);
            let touches = |path: PathBuf| layout.touches_review(&repo, &path);

            assert!(touches(workdir.join("a.txt")), "a tracked file");
            assert!(touches(workdir.join("new.txt")), "an untracked file");
            assert!(
                touches(workdir.join("target/kept.txt")),
                "a tracked file in an ignored directory"
            );
            assert!(
                touches(workdir.join("target")),
                "an ignored directory holding a tracked file"
            );
            assert!(!touches(workdir.join("target/debug/out.o")), "build output");
            assert!(!touches(workdir.join("target/debug")), "a build directory");
            assert!(
                touches(workdir.join(".tuicrignore")),
                "an ignored .tuicrignore"
            );
            assert!(touches(git_dir.join("HEAD")), "this worktree's HEAD");
            assert!(touches(git_dir.join("index")), "this worktree's index");
            assert!(
                touches(common.join("refs/heads").join(branch)),
                "the branch HEAD is on"
            );
            assert!(
                !touches(common.join("refs/heads").join(other)),
                "another worktree's branch"
            );
            assert!(
                !touches(common.join("refs/remotes/origin/main")),
                "a remote-tracking ref"
            );
            assert!(touches(common.join("packed-refs")), "packed refs");
            assert!(touches(common.join("info/exclude")), "the excludes");
            assert!(touches(common.join("config")), "the config");
            assert!(
                touches(common.join("modules/sub/HEAD")),
                "a submodule's HEAD"
            );
            assert!(
                !touches(common.join("modules/sub/objects/ab/cdef")),
                "a submodule's object"
            );
            assert!(!touches(common.join("objects/ab/cdef")), "an object");
            assert!(!touches(git_dir.join("index.lock")), "a lock");
            assert!(!touches(git_dir.join("logs/HEAD")), "a reflog");
        }

        let (repo, layout) = layout_of(&linked);
        assert!(
            !layout.touches_review(&repo, &common.join("index")),
            "the main worktree's index is not the linked worktree's"
        );
        assert!(
            !layout.touches_review(&repo, &common.join("HEAD")),
            "the main worktree's HEAD is not the linked worktree's"
        );
        assert_eq!(layout.watched_dirs(), vec![linked.clone(), common.clone()]);
        assert_eq!(layout_of(&main).1.watched_dirs(), vec![main.clone()]);
    }

    /// An event that may stand for dropped ones counts, whatever its paths.
    #[test]
    fn counts_an_event_that_may_have_dropped_others() {
        use notify::event::{EventKind, Flag};
        let (_tmp, main, _linked) = repo_with_linked_worktree();
        let (repo, layout) = layout_of(&main);
        let build_output = || Event::new(EventKind::Any).add_path(main.join("target/out.o"));
        let touches = |event: notify::Result<Event>| event_touches_review(&repo, &layout, &event);

        assert!(
            touches(Err(notify::Error::generic("watch lost"))),
            "a failed watch"
        );
        assert!(
            touches(Ok(Event::new(EventKind::Any))),
            "an event without paths"
        );
        assert!(
            touches(Ok(build_output().set_flag(Flag::Rescan))),
            "a rescan notice"
        );
        assert!(!touches(Ok(build_output())), "build output alone");
    }

    #[test]
    fn counts_an_edit_from_file_system_events() {
        let (_tmp, _main, linked) = repo_with_linked_worktree();
        let watcher = watch_changes(&linked).expect("the watch starts");
        let before = watcher.count();

        let deadline = Instant::now() + Duration::from_secs(10);
        while watcher.count() == before {
            assert!(Instant::now() < deadline, "no event counted for the edit");
            // Repeated, as an event for a write made while the watch is still
            // starting can be lost.
            fs::write(linked.join("a.txt"), format!("{:?}\n", Instant::now())).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
