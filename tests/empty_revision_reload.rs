use std::{fs, path::Path};

use git2::{Repository, Signature};
use tuicr::{
    app::{App, AppStartupOptions, CommitSelectionStart},
    theme::Theme,
    vcs::{DiffWhitespaceMode, git::GitBackendPreference},
};

fn commit(repo: &Repository, path: &str, message: &str) {
    let mut index = repo.index().unwrap();
    index.add_path(Path::new(path)).unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = Signature::now("tuicr test", "tuicr-test@example.invalid").unwrap();
    let parent = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
    let parents = parent.iter().collect::<Vec<_>>();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        message,
        &tree,
        &parents,
    )
    .unwrap();
}

/// A review of `-r BASE..HEAD -w` opened before the branch has commits of
/// its own reloads from BASE: a change committed while it is open stays in
/// the diff, beside what is still uncommitted.
#[test]
fn empty_revision_range_with_working_tree_reloads_from_its_base() {
    let temp = tempfile::tempdir().unwrap();
    let repo = Repository::init(temp.path()).unwrap();
    fs::write(temp.path().join("committed.txt"), "base\n").unwrap();
    commit(&repo, "committed.txt", "base");
    fs::write(temp.path().join("committed.txt"), "base\nchanged\n").unwrap();
    fs::write(temp.path().join("uncommitted.txt"), "new\n").unwrap();

    // App::new discovers the repository from the process cwd. This is one test
    // in its own integration-test process, so the temporary cwd cannot race
    // other test binaries or parallel tests in this binary.
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(temp.path()).unwrap();
    let mut app = App::new(
        Theme::dark(),
        None,
        false,
        AppStartupOptions {
            revisions: Some("HEAD..HEAD"),
            working_tree: true,
            path_filter: None,
            file_path: None,
            all_files: false,
            show_pr_checks: false,
            show_pr_comments: false,
            pr_comments_visibility: None,
            git_backend_preference: GitBackendPreference::Libgit2,
            diff_whitespace_mode: DiffWhitespaceMode::default(),
            include_untracked: true,
            staged_markers: false,
            commit_selection: CommitSelectionStart::All,
            pr_target: None,
            pr_current_branch: false,
            repo_url_override: None,
            stdin_diff: None,
        },
    )
    .unwrap();
    commit(&repo, "committed.txt", "commit one of the two changes");
    app.reload_diff_files().unwrap();
    std::env::set_current_dir(original_dir).unwrap();

    let shown: Vec<&Path> = app
        .diff_files
        .iter()
        .map(|file| file.display_path().as_path())
        .collect();
    assert_eq!(
        shown,
        [Path::new("committed.txt"), Path::new("uncommitted.txt")]
    );
}
