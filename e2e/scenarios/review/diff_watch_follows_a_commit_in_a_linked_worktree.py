#!/usr/bin/env python3
# `diff_watch_interval_ms` in a linked Git worktree: a commit made there takes its file out of a `-w` review without
# `:e`. The watch re-reads only after a file-system event, and a commit changes nothing in the work tree: it moves the
# worktree's index and HEAD and a ref, which live outside the work tree. Fork `rb`, idle diff watch.
from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    d = s.dir
    repo = repos.git_repo(d / "repo")
    linked = d / "linked"
    repos.git(repo, "worktree", "add", "-q", "-b", "side", str(linked))
    repos.write(d / "config/tuicr/config.toml", "diff_watch_interval_ms = 200\n")
    repos.write(linked / "first.txt", "first change\n")
    tui = s.start("-w", cwd=linked, keep=True)
    tui.wait_for("first change")
    # The watch reads once when it starts, whatever changed; an edit it shows proves that read is done.
    with open(linked / "first.txt", "a") as f:
        f.write("second change\n")
    tui.wait_for("second change")
    repos.git(linked, "add", "first.txt")
    repos.git(linked, "commit", "-q", "-m", "commit first.txt")
    tui.wait_gone("first change", 15)
    tui.quit()
