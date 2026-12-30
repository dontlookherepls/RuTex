use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use rutex_git::{ChangeKind, connect, disconnect, fetch, pull, push, status};

fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rutex-git-{name}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) {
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
            .any(|c| { c.path == PathBuf::from("main.tex") && c.kind == ChangeKind::Untracked })
    );
    assert!(
        after_connect
            .changes
            .iter()
            .any(|c| c.path == PathBuf::from(".gitignore"))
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
