use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use rutex_git::{
    ChangeKind, connect, disconnect, fetch, pull, push, push_with_message, push_with_selection,
    status,
};

fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rutex-git-{name}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn git_output(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git should be installed");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git(dir: &Path, args: &[&str]) {
    let _ = git_output(dir, args);
}

fn set_identity(dir: &Path) {
    git(dir, &["config", "user.name", "RuTex Test"]);
    git(dir, &["config", "user.email", "rutex@example.invalid"]);
}

#[test]
fn connect_push_pull_disconnect_roundtrip() {
    let base = temp_dir("roundtrip");
    let remote = base.join("remote.git");
    let project = base.join("project");
    let other = base.join("other");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other).unwrap();
    git(&remote, &["init", "--bare"]);

    fs::write(
        project.join("main.tex"),
        "\\documentclass{article}\n\\begin{document}\nHi\n\\end{document}\n",
    )
    .unwrap();

    let remote_url = remote.to_string_lossy().into_owned();

    // Not a repository yet.
    let before = status(&project).unwrap();
    assert!(!before.is_repo);
    assert!(before.changes.is_empty());

    // Connect initializes the repository and sets up origin.
    let after_connect = connect(&project, &remote_url, "main", None).unwrap();
    assert!(after_connect.is_repo);
    assert_eq!(after_connect.branch.as_deref(), Some("main"));
    assert!(after_connect.remote_url.is_some());
    assert!(after_connect.upstream.is_none());
    assert!(
        after_connect
            .changes
            .iter()
            .any(|c| { c.path == *"main.tex" && c.kind == ChangeKind::Untracked })
    );
    assert!(
        after_connect
            .changes
            .iter()
            .any(|c| c.path == *".gitignore")
    );

    // First push commits everything and publishes the branch.
    set_identity(&project);
    let after_push = push(&project, None).unwrap();
    assert_eq!(after_push.upstream.as_deref(), Some("origin/main"));
    assert_eq!(after_push.ahead, 0);
    assert_eq!(after_push.behind, 0);
    assert!(after_push.changes.is_empty());
    assert!(after_push.has_commits);

    // A second clone can connect, track the remote branch and pull files.
    let cloned = connect(&other, &remote_url, "main", None).unwrap();
    assert_eq!(cloned.upstream.as_deref(), Some("origin/main"));
    assert!(other.join("main.tex").exists());
    assert!(status(&other).unwrap().changes.is_empty());

    // Commit and push from the second working copy.
    set_identity(&other);
    fs::write(other.join("main.tex"), "changed on the other copy\n").unwrap();
    let modified = status(&other).unwrap();
    assert_eq!(modified.changes.len(), 1);
    assert_eq!(modified.changes[0].path, PathBuf::from("main.tex"));
    assert_eq!(modified.changes[0].kind, ChangeKind::Modified);
    let pushed = push(&other, None).unwrap();
    assert!(pushed.changes.is_empty());
    assert_eq!(pushed.ahead, 0);

    // First copy sees one change behind after fetch, then pulls it.
    fetch(&project, None).unwrap();
    let behind = status(&project).unwrap();
    assert_eq!(behind.behind, 1);
    assert_eq!(behind.ahead, 0);
    let pulled = pull(&project, None).unwrap();
    assert_eq!(pulled.behind, 0);
    assert_eq!(pulled.ahead, 0);
    assert_eq!(
        fs::read_to_string(project.join("main.tex")).unwrap(),
        "changed on the other copy\n"
    );

    // Disconnect removes the remote and upstream.
    let disconnected = disconnect(&project).unwrap();
    assert!(disconnected.remote_url.is_none());
    assert!(disconnected.upstream.is_none());
    assert!(disconnected.is_repo);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn connect_honors_branch_name_for_existing_local_repo() {
    let base = temp_dir("branch");
    let remote = base.join("remote.git");
    let project = base.join("project");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&project).unwrap();
    git(&remote, &["init", "--bare"]);
    git(&project, &["init"]);
    set_identity(&project);
    fs::write(project.join("main.tex"), "initial\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-m", "initial"]);
    let original_branch = git_output(&project, &["symbolic-ref", "--short", "HEAD"]);

    let remote_url = remote.to_string_lossy().into_owned();
    let connected = connect(&project, &remote_url, "feature", None).unwrap();
    assert_eq!(connected.branch.as_deref(), Some("feature"));
    assert_eq!(
        git_output(&project, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );

    let pushed = push(&project, None).unwrap();
    assert_eq!(pushed.upstream.as_deref(), Some("origin/feature"));
    assert_eq!(pushed.ahead, 0);
    // The original local branch is still present and untouched.
    assert!(local_branch_ref(&project, &original_branch).is_some());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn connect_does_not_reset_existing_local_branch_on_checkout_failure() {
    let base = temp_dir("branch-conflict");
    let remote = base.join("remote.git");
    let seed = base.join("seed");
    let project = base.join("project");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&seed).unwrap();
    fs::create_dir_all(&project).unwrap();
    git(&remote, &["init", "--bare"]);

    // Seed the remote with a `main` branch and a different `other` branch.
    git(&seed, &["init"]);
    set_identity(&seed);
    fs::write(seed.join("a.txt"), "seed main\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-m", "seed main"]);
    let default_branch = git_output(&seed, &["symbolic-ref", "--short", "HEAD"]);
    git(&seed, &["checkout", "-b", "other"]);
    fs::write(seed.join("a.txt"), "seed other\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-m", "seed other"]);
    let remote_url = remote.to_string_lossy().into_owned();
    git(&seed, &["remote", "add", "origin", &remote_url]);
    git(&seed, &["push", "origin", &default_branch, "other"]);

    // Create a local repo on `main` with an existing `other` branch and a dirty
    // file that prevents switching to `other`.
    git(&project, &["init"]);
    set_identity(&project);
    fs::write(project.join("a.txt"), "local main\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-m", "local main"]);
    git(&project, &["checkout", "-b", "other"]);
    fs::write(project.join("a.txt"), "local other\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-m", "local other"]);
    let other_before = git_output(&project, &["rev-parse", "other"]);
    git(&project, &["checkout", &default_branch]);
    fs::write(project.join("a.txt"), "dirty local main\n").unwrap();

    let err = connect(&project, &remote_url, "other", None).unwrap_err();
    assert!(
        !err.to_string().is_empty(),
        "checkout failure should be reported"
    );
    assert_eq!(
        git_output(&project, &["rev-parse", "other"]),
        other_before,
        "existing local branch must not be reset"
    );
    assert_eq!(
        git_output(&project, &["symbolic-ref", "--short", "HEAD"]),
        default_branch
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn disconnect_reports_remote_removal_failure() {
    let base = temp_dir("disconnect-lock");
    let remote = base.join("remote.git");
    let project = base.join("project");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&project).unwrap();
    git(&remote, &["init", "--bare"]);
    let remote_url = remote.to_string_lossy().into_owned();
    git(&project, &["init"]);
    git(&project, &["remote", "add", "origin", &remote_url]);

    let lock = project.join(".git").join("config.lock");
    fs::write(&lock, "").unwrap();
    assert!(disconnect(&project).is_err());
    fs::remove_file(&lock).unwrap();

    let disconnected = disconnect(&project).unwrap();
    assert!(disconnected.remote_url.is_none());
    // Disconnecting an already disconnected repo is harmless.
    let again = disconnect(&project).unwrap();
    assert!(again.remote_url.is_none());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn push_accepts_custom_commit_message() {
    let base = temp_dir("custom-message");
    let remote = base.join("remote.git");
    let project = base.join("project");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&project).unwrap();
    git(&remote, &["init", "--bare"]);
    git(&project, &["init"]);
    set_identity(&project);
    fs::write(project.join("main.tex"), "initial\n").unwrap();
    let remote_url = remote.to_string_lossy().into_owned();
    connect(&project, &remote_url, "main", None).unwrap();
    fs::write(project.join("main.tex"), "changed\n").unwrap();
    push_with_message(&project, None, "Editor changes").unwrap();
    assert_eq!(
        git_output(&project, &["log", "-1", "--pretty=%s"]),
        "Editor changes"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn push_with_selection_commits_only_selected_paths() {
    let base = temp_dir("selection");
    let remote = base.join("remote.git");
    let project = base.join("project");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&project).unwrap();
    git(&remote, &["init", "--bare"]);
    git(&project, &["init"]);
    set_identity(&project);
    fs::write(project.join("one.tex"), "initial one\n").unwrap();
    fs::write(project.join("two.tex"), "initial two\n").unwrap();
    let remote_url = remote.to_string_lossy().into_owned();
    connect(&project, &remote_url, "main", None).unwrap();
    fs::write(project.join("one.tex"), "changed one\n").unwrap();
    fs::write(project.join("two.tex"), "changed two\n").unwrap();
    let selected = vec![std::path::PathBuf::from("one.tex")];
    push_with_selection(&project, None, "Only one", Some(&selected)).unwrap();
    let committed = git_output(
        &project,
        &["show", "--name-only", "--pretty=format:", "HEAD"],
    );
    assert!(committed.contains("one.tex"));
    assert!(!committed.contains("two.tex"));
    let remaining = status(&project).unwrap();
    assert_eq!(remaining.changes.len(), 1);
    assert_eq!(
        remaining.changes[0].path,
        std::path::PathBuf::from("two.tex")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn status_preserves_filenames_with_leading_space() {
    let base = temp_dir("leading-space");
    git(&base, &["init"]);
    set_identity(&base);
    let relative = PathBuf::from(" leading.tex");
    fs::write(base.join(&relative), "content\n").unwrap();
    let untracked = status(&base).unwrap();
    assert_eq!(untracked.changes.len(), 1);
    assert_eq!(untracked.changes[0].path, relative);
    assert_eq!(untracked.changes[0].kind, ChangeKind::Untracked);

    git(&base, &["add", "-A"]);
    git(&base, &["commit", "-m", "add leading-space file"]);
    fs::write(base.join(&relative), "modified\n").unwrap();
    let modified = status(&base).unwrap();
    assert_eq!(modified.changes.len(), 1);
    assert_eq!(modified.changes[0].path, relative);
    assert_eq!(modified.changes[0].kind, ChangeKind::Modified);
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn status_preserves_non_utf8_filenames() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let base = temp_dir("non-utf8");
    git(&base, &["init"]);
    let name = OsString::from_vec(b"bad-\xff-name.tex".to_vec());
    fs::write(base.join(&name), "content\n").unwrap();
    let current = status(&base).unwrap();
    assert_eq!(current.changes.len(), 1);
    assert_eq!(current.changes[0].path.as_os_str(), name.as_os_str());
    let _ = fs::remove_dir_all(&base);
}

fn local_branch_ref(dir: &Path, branch: &str) -> Option<String> {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}
