//! Small async-free wrapper around the `git` command line used by the RuTex UI.
//!
//! The UI only needs a handful of high-level operations: inspect status, connect
//! a remote, disconnect it, fetch, pull and push. Everything is delegated to the
//! user's `git` binary so that merge/rebase semantics, credential helpers, SSH
//! keys and `.gitignore` handling match ordinary Git.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

/// Error returned by a Git operation. The string is safe to show in the UI.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct GitError(pub String);

pub type Result<T> = std::result::Result<T, GitError>;

/// Optional HTTPS credentials kept in memory for the current session.
///
/// The token is never written to `.git/config`; if a credential helper is
/// configured, `git credential approve` may persist it in the system keyring.
#[derive(Clone, Default)]
pub struct GitAuth {
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for GitAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitAuth")
            .field("username", &self.username)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

impl ChangeKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "U",
            Self::Conflicted => "!",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::Modified => "git-change-m",
            Self::Added | Self::Untracked => "git-change-a",
            Self::Deleted => "git-change-d",
            Self::Renamed => "git-change-r",
            Self::Conflicted => "git-change-conflict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Path relative to the repository root.
    pub path: PathBuf,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, Default)]
pub struct GitStatus {
    pub is_repo: bool,
    pub root: Option<PathBuf>,
    pub branch: Option<String>,
    /// e.g. `origin/main`
    pub upstream: Option<String>,
    pub remote_url: Option<String>,
    /// Commits ahead of upstream, or commits not yet on any remote when there is
    /// no upstream branch.
    pub ahead: usize,
    pub behind: usize,
    pub has_commits: bool,
    pub changes: Vec<ChangedFile>,
}

const ASKPASS_SCRIPT: &str = r#"#!/bin/sh
case "$1" in
  *[Uu]sername*) printf '%s\n' "${RUTEX_GIT_USERNAME:-x-access-token}" ;;
  *) printf '%s\n' "${RUTEX_GIT_TOKEN:-}" ;;
esac
"#;

const LATEX_GITIGNORE: &str = "\
*.aux
*.log
*.out
*.toc
*.fls
*.fdb_latexmk
*.synctex.gz
*.synctex(busy)
*.bbl
*.blg
*.bcf
*.run.xml
*.xdv
*.nav
*.snm
*.vrb
";

fn askpass_script() -> Option<&'static PathBuf> {
    static SCRIPT: OnceLock<Option<PathBuf>> = OnceLock::new();
    SCRIPT
        .get_or_init(|| {
            let path =
                std::env::temp_dir().join(format!("rutex-git-askpass-{}.sh", std::process::id()));
            fs::write(&path, ASKPASS_SCRIPT).ok()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = fs::metadata(&path).ok()?.permissions();
                perms.set_mode(0o700);
                fs::set_permissions(&path, perms).ok()?;
            }
            Some(path)
        })
        .as_ref()
}

fn effective_username(auth: &GitAuth) -> String {
    let username = auth.username.trim();
    if username.is_empty() {
        "x-access-token".to_string()
    } else {
        username.to_string()
    }
}

fn git_command(dir: &Path, args: &[&str], auth: Option<&GitAuth>) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(auth) = auth
        && !auth.token.is_empty()
        && let Some(script) = askpass_script()
    {
        cmd.env("GIT_ASKPASS", script)
            .env("SSH_ASKPASS", script)
            .env("GIT_ASKPASS_REQUIRE", "force")
            .env("RUTEX_GIT_USERNAME", effective_username(auth))
            .env("RUTEX_GIT_TOKEN", &auth.token);
    }

    cmd
}

fn run_git(dir: &Path, args: &[&str], auth: Option<&GitAuth>) -> Result<Output> {
    git_command(dir, args, auth).output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            GitError("Git is not installed or not available on PATH.".to_string())
        } else {
            GitError(format!("Failed to run git: {err}"))
        }
    })
}

fn describe_failure(out: &Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if text.is_empty() {
        let code = out
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        format!("git exited with status {code}")
    } else {
        text.to_string()
    }
}

fn run_git_ok(dir: &Path, args: &[&str], auth: Option<&GitAuth>) -> Result<String> {
    let out = run_git(dir, args, auth)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(GitError(describe_failure(&out)))
    }
}

fn is_inside_work_tree(dir: &Path) -> Result<bool> {
    let out = run_git(dir, &["rev-parse", "--is-inside-work-tree"], None)?;
    Ok(out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true")
}

fn repo_root(dir: &Path) -> Result<PathBuf> {
    let out = run_git(dir, &["rev-parse", "--show-toplevel"], None)?;
    if out.status.success() {
        Ok(PathBuf::from(
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        ))
    } else {
        Err(GitError("Not a Git repository.".to_string()))
    }
}

fn current_branch(root: &Path) -> Option<String> {
    let out = run_git(root, &["symbolic-ref", "--short", "HEAD"], None).ok()?;
    if out.status.success() {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!name.is_empty()).then_some(name)
    } else {
        None
    }
}

fn local_branch_exists(root: &Path, branch: &str) -> bool {
    run_git(
        root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
        None,
    )
    .map(|out| out.status.success())
    .unwrap_or(false)
}

fn redact_url(url: &str) -> String {
    for scheme in ["https://", "http://"] {
        if let Some(rest) = url.strip_prefix(scheme) {
            let (authority, tail) = match rest.find('/') {
                Some(idx) => (&rest[..idx], &rest[idx..]),
                None => (rest, ""),
            };
            let host = authority.rsplit('@').next().unwrap_or(authority);
            return format!("{scheme}{host}{tail}");
        }
    }
    url.to_string()
}

fn split_http_url(url: &str) -> Option<(&str, &str)> {
    let (protocol, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else {
        let rest = url.strip_prefix("http://")?;
        ("http", rest)
    };
    let authority = rest.split('/').next()?;
    let host = authority.rsplit('@').next()?;
    (!host.is_empty()).then_some((protocol, host))
}

fn store_credentials(url: &str, username: &str, token: &str) {
    let Some((protocol, host)) = split_http_url(url) else {
        return;
    };
    let Ok(mut child) = Command::new("git")
        .args(["credential", "approve"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = write!(
            stdin,
            "protocol={protocol}\nhost={host}\nusername={username}\npassword={token}\n\n"
        );
    }
    let _ = child.wait();
}

fn parse_v2_ordinary(rest: &str) -> Option<(&str, PathBuf)> {
    // XY sub mH mI mW hH hI path
    let mut parts = rest.splitn(8, ' ');
    let xy = parts.next()?;
    for _ in 0..6 {
        parts.next()?;
    }
    let path = parts.next()?;
    Some((xy, PathBuf::from(path)))
}

fn parse_v2_renamed(rest: &str) -> Option<(&str, PathBuf)> {
    // XY sub mH mI mW hH hI Xscore path
    let mut parts = rest.splitn(9, ' ');
    let xy = parts.next()?;
    for _ in 0..7 {
        parts.next()?;
    }
    let path = parts.next()?;
    Some((xy, PathBuf::from(path)))
}

fn parse_v2_unmerged(rest: &str) -> Option<(&str, PathBuf)> {
    // XY sub m1 m2 m3 mW h1 h2 h3 path
    let mut parts = rest.splitn(10, ' ');
    let xy = parts.next()?;
    for _ in 0..8 {
        parts.next()?;
    }
    let path = parts.next()?;
    Some((xy, PathBuf::from(path)))
}

fn classify_xy(xy: &str) -> ChangeKind {
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');
    if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
        ChangeKind::Conflicted
    } else if x == 'R' || y == 'R' || x == 'C' || y == 'C' {
        ChangeKind::Renamed
    } else if x == 'D' || y == 'D' {
        ChangeKind::Deleted
    } else if x == 'A' {
        ChangeKind::Added
    } else {
        ChangeKind::Modified
    }
}

/// Reads the local repository state without contacting any remote.
pub fn status(dir: &Path) -> Result<GitStatus> {
    if !dir.exists() {
        return Err(GitError(format!(
            "Folder does not exist: {}",
            dir.display()
        )));
    }
    if !is_inside_work_tree(dir)? {
        return Ok(GitStatus::default());
    }
    let root = repo_root(dir)?;

    let out = run_git(&root, &["status", "--porcelain=v2", "--branch", "-z"], None)?;
    if !out.status.success() {
        return Err(GitError(describe_failure(&out)));
    }

    let mut status = GitStatus {
        is_repo: true,
        root: Some(root.clone()),
        ..Default::default()
    };

    let raw = String::from_utf8_lossy(&out.stdout);
    let entries: Vec<&str> = raw.split('\0').collect();
    let mut i = 0;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.is_empty() {
            continue;
        }
        if let Some(rest) = entry.strip_prefix("# branch.head ") {
            let name = rest.trim();
            if !name.is_empty() && name != "(detached)" {
                status.branch = Some(name.to_string());
            } else if name == "(detached)" {
                status.branch = Some("detached HEAD".to_string());
            }
        } else if let Some(rest) = entry.strip_prefix("# branch.oid ") {
            status.has_commits = !rest.trim().starts_with("(initial)");
        } else if let Some(rest) = entry.strip_prefix("# branch.upstream ") {
            let name = rest.trim();
            if !name.is_empty() {
                status.upstream = Some(name.to_string());
            }
        } else if let Some(rest) = entry.strip_prefix("# branch.ab ") {
            for token in rest.split_whitespace() {
                if let Some(n) = token.strip_prefix('+') {
                    status.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = token.strip_prefix('-') {
                    status.behind = n.parse().unwrap_or(0);
                }
            }
        } else if let Some(rest) = entry.strip_prefix("1 ") {
            if let Some((xy, path)) = parse_v2_ordinary(rest) {
                status.changes.push(ChangedFile {
                    path,
                    kind: classify_xy(xy),
                });
            }
        } else if let Some(rest) = entry.strip_prefix("2 ") {
            if let Some((xy, path)) = parse_v2_renamed(rest) {
                status.changes.push(ChangedFile {
                    path,
                    kind: classify_xy(xy),
                });
            }
            // The original path is the next NUL-delimited entry; skip it.
            if i < entries.len() {
                i += 1;
            }
        } else if let Some(rest) = entry.strip_prefix("u ") {
            if let Some((_xy, path)) = parse_v2_unmerged(rest) {
                status.changes.push(ChangedFile {
                    path,
                    kind: ChangeKind::Conflicted,
                });
            }
        } else if let Some(rest) = entry.strip_prefix("? ") {
            status.changes.push(ChangedFile {
                path: PathBuf::from(rest),
                kind: ChangeKind::Untracked,
            });
        }
    }
    status
        .changes
        .sort_by(|a, b| a.path.to_string_lossy().cmp(&b.path.to_string_lossy()));

    let out = run_git(&root, &["remote", "get-url", "origin"], None)?;
    if out.status.success() {
        let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !url.is_empty() {
            status.remote_url = Some(redact_url(&url));
        }
    }

    // Without an upstream branch `branch.ab` is absent; count commits that are
    // not reachable from any remote so the Push button can show a useful label.
    if status.upstream.is_none() && status.has_commits {
        let out = run_git(
            &root,
            &["rev-list", "--count", "HEAD", "--not", "--remotes"],
            None,
        )?;
        if out.status.success() {
            status.ahead = String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse()
                .unwrap_or(0);
        }
    }

    Ok(status)
}

/// Fetches from `origin` so ahead/behind counts reflect the remote state.
pub fn fetch(dir: &Path, auth: Option<&GitAuth>) -> Result<()> {
    if !is_inside_work_tree(dir)? {
        return Err(GitError("Not a Git repository.".to_string()));
    }
    let root = repo_root(dir)?;
    run_git_ok(&root, &["fetch", "--prune", "origin"], auth).map(|_| ())
}

/// Connects `dir` to a remote repository over HTTPS or SSH.
///
/// If `dir` is not a repository yet it is initialized (with a LaTeX-friendly
/// `.gitignore`), `origin` is added and fetched. The local branch is checked
/// out and configured to track `origin/<branch>` when it exists remotely.
pub fn connect(dir: &Path, url: &str, branch: &str, auth: Option<&GitAuth>) -> Result<GitStatus> {
    let url = url.trim();
    if url.is_empty() {
        return Err(GitError("Repository URL is required.".to_string()));
    }
    if !dir.exists() {
        return Err(GitError(format!(
            "Folder does not exist: {}",
            dir.display()
        )));
    }
    let branch = branch.trim();
    let branch = if branch.is_empty() { "main" } else { branch };

    let (repo_dir, initialized) = if is_inside_work_tree(dir)? {
        (repo_root(dir)?, false)
    } else {
        run_git_ok(dir, &["init"], None)?;
        let _ = run_git(
            dir,
            &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
            None,
        );
        (dir.to_path_buf(), true)
    };

    let previous_origin = run_git(&repo_dir, &["remote", "get-url", "origin"], None)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|existing| !existing.is_empty());

    if previous_origin.is_some() {
        run_git_ok(&repo_dir, &["remote", "set-url", "origin", url], None)?;
    } else {
        run_git_ok(&repo_dir, &["remote", "add", "origin", url], None)?;
    }

    if let Err(err) = run_git_ok(&repo_dir, &["fetch", "--prune", "origin"], auth) {
        // Keep the previous connection intact when the new URL is unreachable.
        match &previous_origin {
            Some(previous) => {
                let _ = run_git(&repo_dir, &["remote", "set-url", "origin", previous], None);
            }
            None => {
                let _ = run_git(&repo_dir, &["remote", "remove", "origin"], None);
            }
        }
        return Err(err);
    }

    if let Some(auth) = auth
        && !auth.token.is_empty()
    {
        store_credentials(url, &effective_username(auth), &auth.token);
    }

    let has_commits = run_git(&repo_dir, &["rev-parse", "--verify", "HEAD"], None)
        .map(|out| out.status.success())
        .unwrap_or(false);
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let remote_exists = run_git(&repo_dir, &["rev-parse", "--verify", &remote_ref], None)
        .map(|out| out.status.success())
        .unwrap_or(false);

    if !has_commits {
        if remote_exists {
            let remote_start = format!("origin/{branch}");
            let checkout = if local_branch_exists(&repo_dir, branch) {
                run_git(&repo_dir, &["checkout", branch], None)?
            } else {
                run_git(&repo_dir, &["checkout", "-b", branch, &remote_start], None)?
            };
            if !checkout.status.success() {
                // The folder already contains local files that collide with the
                // remote branch (untracked-file checkout protection). Adopt the
                // remote branch without overwriting local files: sync the index
                // and restore only files that are missing locally.
                run_git_ok(&repo_dir, &["reset", "--mixed", &remote_start], None)?;
                let missing = run_git_ok(&repo_dir, &["ls-files", "-d", "-z"], None)?;
                for path in missing.split('\0').filter(|path| !path.is_empty()) {
                    let _ = run_git(&repo_dir, &["checkout", "--", path], None);
                }
                let _ = run_git(
                    &repo_dir,
                    &["branch", "--set-upstream-to", &remote_start],
                    None,
                );
            }
        } else {
            let _ = run_git(
                &repo_dir,
                &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
                None,
            );
        }
    } else {
        if current_branch(&repo_dir).as_deref() != Some(branch) {
            if local_branch_exists(&repo_dir, branch) {
                // Never force-reset an existing local branch; fail instead of
                // discarding commits if it cannot be checked out safely.
                run_git_ok(&repo_dir, &["checkout", branch], None)?;
            } else if remote_exists {
                run_git_ok(
                    &repo_dir,
                    &["checkout", "-b", branch, &format!("origin/{branch}")],
                    None,
                )?;
            } else {
                run_git_ok(&repo_dir, &["checkout", "-b", branch], None)?;
            }
        }
        if remote_exists {
            run_git_ok(
                &repo_dir,
                &["branch", "--set-upstream-to", &format!("origin/{branch}")],
                None,
            )?;
        }
    }

    // When publishing a brand-new repository, keep LaTeX build artifacts out
    // of Git from the start. Existing remote repositories bring their own
    // `.gitignore`.
    if initialized && !remote_exists {
        let ignore = repo_dir.join(".gitignore");
        if !ignore.exists() {
            let _ = fs::write(
                &ignore,
                format!("# Generated by RuTex for LaTeX build artifacts\n{LATEX_GITIGNORE}"),
            );
        }
    }

    status(&repo_dir)
}

/// Removes the `origin` remote and stops tracking its upstream branch.
pub fn disconnect(dir: &Path) -> Result<GitStatus> {
    if !is_inside_work_tree(dir)? {
        return Ok(GitStatus::default());
    }
    let root = repo_root(dir)?;
    let has_origin = run_git(&root, &["remote", "get-url", "origin"], None)?
        .status
        .success();
    if has_origin {
        run_git_ok(&root, &["remote", "remove", "origin"], None)?;
    }
    let _ = run_git(&root, &["branch", "--unset-upstream"], None);
    status(&root)
}

fn abort_in_progress_merge_or_rebase(root: &Path) {
    let git_dir = run_git(root, &["rev-parse", "--git-dir"], None)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim().to_string()));
    let Some(git_dir) = git_dir else {
        return;
    };
    let git_dir = if git_dir.is_absolute() {
        git_dir
    } else {
        root.join(git_dir)
    };
    if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        let _ = run_git(root, &["rebase", "--abort"], None);
    }
    if git_dir.join("MERGE_HEAD").exists() {
        let _ = run_git(root, &["merge", "--abort"], None);
    }
}

fn unmerged_files(root: &Path) -> Vec<String> {
    run_git(root, &["diff", "--name-only", "--diff-filter=U"], None)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Pulls remote changes, rebasing local commits and autostashing local edits.
///
/// On conflicts the rebase/merge is aborted so the working tree stays usable,
/// and the conflicting paths are included in the error message.
pub fn pull(dir: &Path, auth: Option<&GitAuth>) -> Result<GitStatus> {
    if !is_inside_work_tree(dir)? {
        return Err(GitError("Not a Git repository.".to_string()));
    }
    let root = repo_root(dir)?;
    let before = status(&root)?;
    if before.remote_url.is_none() {
        return Err(GitError("Connect a Git repository first.".to_string()));
    }
    if before.upstream.is_none() {
        return Err(GitError(
            "No upstream branch yet. Push once to set it, then pull.".to_string(),
        ));
    }
    if before
        .changes
        .iter()
        .any(|change| change.kind == ChangeKind::Conflicted)
    {
        return Err(GitError(
            "Resolve the merge conflicts before pulling.".to_string(),
        ));
    }

    let out = run_git(&root, &["pull", "--rebase", "--autostash"], auth)?;
    if out.status.success() {
        return status(&root);
    }

    let conflicts = unmerged_files(&root);
    abort_in_progress_merge_or_rebase(&root);
    let mut message = describe_failure(&out);
    if !conflicts.is_empty() {
        message.push_str("\n\nConflicting files:\n");
        for file in conflicts {
            message.push_str("  ");
            message.push_str(&file);
            message.push('\n');
        }
    }
    Err(GitError(message.trim_end().to_string()))
}

/// Commits all pending changes (if any) and pushes to `origin`.
///
/// When the current branch has no upstream yet, the first push publishes it
/// with `git push -u origin HEAD`.
pub fn push(dir: &Path, auth: Option<&GitAuth>) -> Result<GitStatus> {
    if !is_inside_work_tree(dir)? {
        return Err(GitError("Not a Git repository.".to_string()));
    }
    let root = repo_root(dir)?;
    let before = status(&root)?;
    if before.remote_url.is_none() {
        return Err(GitError("Connect a Git repository first.".to_string()));
    }
    if before
        .changes
        .iter()
        .any(|change| change.kind == ChangeKind::Conflicted)
    {
        return Err(GitError(
            "Resolve the merge conflicts before pushing.".to_string(),
        ));
    }

    run_git_ok(&root, &["add", "-A"], None)?;
    let staged = run_git(&root, &["diff", "--cached", "--quiet"], None)?;
    match staged.status.code() {
        Some(0) => {}
        Some(1) => {
            run_git_ok(&root, &["commit", "-m", "Update from RuTex"], None)?;
        }
        _ => return Err(GitError(describe_failure(&staged))),
    }

    let has_upstream = run_git(
        &root,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        None,
    )
    .map(|out| out.status.success())
    .unwrap_or(false);

    if has_upstream {
        run_git_ok(&root, &["push"], auth)?;
    } else {
        run_git_ok(&root, &["push", "-u", "origin", "HEAD"], auth)?;
    }

    status(&root)
}
