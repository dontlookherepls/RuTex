//! Small async-free wrapper around the `git` command line used by the RuTex UI.
//!
//! The UI only needs a handful of high-level operations: inspect status, connect
//! a remote, disconnect it, fetch, pull and push. Everything is delegated to the
//! user's `git` binary so that merge/rebase semantics, credential helpers, SSH
//! keys and `.gitignore` handling match ordinary Git.

use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::io::AsRawFd;

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn poll(fds: *mut PollFd, nfds: std::os::raw::c_ulong, timeout: i32) -> i32;
}

pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(120);
pub const LOCAL_GIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CAPTURE_BYTES: usize = 4 * 1024 * 1024;
const TRUNCATION_MARKER: &[u8] = b"\n[output truncated]\n";
const CREDENTIAL_STALE_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const READER_GRACE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitErrorKind {
    Cancelled,
    Timeout,
    Other,
}

/// Error returned by a Git operation. The message is safe to show in the UI.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct GitError {
    kind: GitErrorKind,
    message: String,
}

impl GitError {
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            kind: GitErrorKind::Other,
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            kind: GitErrorKind::Cancelled,
            message: "Git operation cancelled.".to_string(),
        }
    }

    pub fn timeout() -> Self {
        Self {
            kind: GitErrorKind::Timeout,
            message: "Git operation timed out.".to_string(),
        }
    }

    pub fn kind(&self) -> GitErrorKind {
        self.kind
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == GitErrorKind::Cancelled
    }

    pub fn is_timeout(&self) -> bool {
        self.kind == GitErrorKind::Timeout
    }
}

#[derive(Clone, Debug, Default)]
pub struct GitCancel {
    cancelled: Arc<AtomicBool>,
}

impl GitCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug)]
pub struct GitOptions {
    pub timeout: Duration,
    pub cancel: Option<GitCancel>,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_GIT_TIMEOUT,
            cancel: None,
        }
    }
}

impl GitOptions {
    pub fn network(cancel: Option<GitCancel>) -> Self {
        Self {
            timeout: DEFAULT_GIT_TIMEOUT,
            cancel,
        }
    }

    pub fn local(cancel: Option<GitCancel>) -> Self {
        Self {
            timeout: LOCAL_GIT_TIMEOUT,
            cancel,
        }
    }
}

thread_local! {
    static GIT_OPTIONS: RefCell<Vec<GitOptions>> = const { RefCell::new(Vec::new()) };
}

struct OptionsGuard;

impl Drop for OptionsGuard {
    fn drop(&mut self) {
        GIT_OPTIONS.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

/// Runs `action` with the supplied timeout and cancellation settings.
pub fn with_options<T>(options: GitOptions, action: impl FnOnce() -> T) -> T {
    GIT_OPTIONS.with(|stack| stack.borrow_mut().push(options));
    let _guard = OptionsGuard;
    action()
}

fn current_options() -> GitOptions {
    GIT_OPTIONS.with(|stack| stack.borrow().last().cloned().unwrap_or_default())
}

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
auth_file="${RUTEX_GIT_AUTH_FILE:-}"
if [ -z "$auth_file" ] || [ ! -r "$auth_file" ]; then
  exit 1
fi
{ IFS= read -r user; IFS= read -r token; } < "$auth_file"
case "$1" in
  *[Uu]sername*) printf '%s\n' "${user:-x-access-token}" ;;
  *) printf '%s\n' "$token" ;;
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

struct GitCredentials {
    dir: PathBuf,
    askpass: PathBuf,
    auth_file: PathBuf,
    hooks_dir: PathBuf,
}

impl GitCredentials {
    fn create(auth: &GitAuth) -> Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        cleanup_stale_credentials_once();
        let username = effective_username(auth);
        if username.contains(['\n', '\r']) || auth.token.contains(['\n', '\r']) {
            return Err(GitError::other(
                "Git credentials contain invalid newline characters.",
            ));
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        for attempt in 0..64u64 {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed) + attempt;
            let dir = std::env::temp_dir().join(format!(
                "rutex-git-auth-{}-{nonce}-{id}",
                std::process::id()
            ));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&dir) {
                Ok(()) => {
                    let askpass = dir.join("askpass.sh");
                    let auth_file = dir.join("auth");
                    let hooks_dir = dir.join("hooks");
                    let setup = (|| -> std::io::Result<()> {
                        {
                            let mut options = fs::OpenOptions::new();
                            options.write(true).create_new(true);
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::OpenOptionsExt;
                                options.mode(0o700);
                            }
                            let mut file = options.open(&askpass)?;
                            file.write_all(ASKPASS_SCRIPT.as_bytes())?;
                            file.flush()?;
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                fs::set_permissions(&askpass, fs::Permissions::from_mode(0o700))?;
                            }
                        }
                        {
                            let mut options = fs::OpenOptions::new();
                            options.write(true).create_new(true);
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::OpenOptionsExt;
                                options.mode(0o600);
                            }
                            let mut file = options.open(&auth_file)?;
                            file.write_all(format!("{username}\n{}\n", auth.token).as_bytes())?;
                            file.flush()?;
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                fs::set_permissions(&auth_file, fs::Permissions::from_mode(0o600))?;
                            }
                        }
                        fs::create_dir(&hooks_dir)?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            fs::set_permissions(&hooks_dir, fs::Permissions::from_mode(0o700))?;
                        }
                        Ok(())
                    })();
                    match setup {
                        Ok(()) => {
                            return Ok(Self {
                                dir,
                                askpass,
                                auth_file,
                                hooks_dir,
                            });
                        }
                        Err(err) => {
                            let _ = fs::remove_dir_all(&dir);
                            return Err(GitError::other(format!(
                                "Failed to prepare Git credentials: {err}"
                            )));
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(GitError::other(format!(
                        "Failed to prepare Git credentials: {err}"
                    )));
                }
            }
        }
        Err(GitError::other(
            "Failed to prepare private Git credentials directory.",
        ))
    }
}

impl Drop for GitCredentials {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn cleanup_stale_credentials_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        cleanup_stale_credentials_in(&std::env::temp_dir(), CREDENTIAL_STALE_AGE);
    });
}

fn cleanup_stale_credentials_in(dir: &Path, max_age: Duration) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("rutex-git-auth-") || !path.is_dir() {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .is_none_or(|modified| now.duration_since(modified).is_ok_and(|age| age >= max_age));
        if stale {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn ensure_http_auth_allowed(root: &Path, auth: Option<&GitAuth>) -> Result<()> {
    if !auth.is_some_and(|auth| !auth.token.is_empty()) {
        return Ok(());
    }
    let remotes = run_git(root, &["remote"], None)?;
    if !remotes.status.success() {
        return Ok(());
    }
    let names: Vec<String> = String::from_utf8_lossy(&remotes.stdout)
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    for remote in names {
        for args in [
            vec!["remote", "get-url", remote.as_str()],
            vec!["remote", "get-url", "--push", remote.as_str()],
        ] {
            let out = run_git(root, &args, None)?;
            if !out.status.success() {
                continue;
            }
            let url = String::from_utf8_lossy(&out.stdout);
            let url = url.trim();
            if !url.is_empty() && !is_http_url(url) {
                return Err(GitError::other(
                    "Token authentication is only supported for HTTP(S) repositories; use SSH keys or a credential helper for this remote.",
                ));
            }
        }
    }
    Ok(())
}

fn effective_username(auth: &GitAuth) -> String {
    let username = auth.username.trim();
    if username.is_empty() {
        "x-access-token".to_string()
    } else {
        username.to_string()
    }
}

fn git_command(dir: &Path, args: &[&str], credentials: Option<&GitCredentials>) -> Command {
    let mut cmd = Command::new("git");
    if let Some(credentials) = credentials {
        cmd.arg("-c")
            .arg(format!(
                "core.hooksPath={}",
                credentials.hooks_dir.display()
            ))
            .arg("-c")
            .arg("credential.helper=");
    }
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env_remove("RUTEX_GIT_USERNAME")
        .env_remove("RUTEX_GIT_TOKEN")
        .env_remove("RUTEX_GIT_AUTH_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(credentials) = credentials {
        cmd.env("GIT_ASKPASS", &credentials.askpass)
            .env_remove("SSH_ASKPASS")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GIT_ASKPASS_REQUIRE", "force")
            .env("RUTEX_GIT_AUTH_FILE", &credentials.auth_file);
    }

    cmd
}

fn run_git(dir: &Path, args: &[&str], auth: Option<&GitAuth>) -> Result<Output> {
    let options = current_options();
    let credentials = match auth.filter(|auth| !auth.token.is_empty()) {
        Some(auth) => Some(GitCredentials::create(auth)?),
        None => None,
    };
    let mut command = git_command(dir, args, credentials.as_ref());
    let result = run_command(&mut command, &options);
    drop(credentials);
    result
}

fn run_command(command: &mut Command, options: &GitOptions) -> Result<Output> {
    if options.cancel.as_ref().is_some_and(GitCancel::is_cancelled) {
        return Err(GitError::cancelled());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            GitError::other("Git is not installed or not available on PATH.".to_string())
        } else {
            GitError::other(format!("Failed to run git: {err}"))
        }
    })?;
    let stdout = child.stdout.take().map(spawn_reader);
    let stderr = child.stderr.take().map(spawn_reader);
    let deadline = Instant::now() + options.timeout;

    loop {
        if options.cancel.as_ref().is_some_and(GitCancel::is_cancelled) {
            terminate_child(&mut child);
            let reader_deadline = Instant::now() + READER_GRACE;
            let _ = finish_reader(stdout, reader_deadline);
            let _ = finish_reader(stderr, reader_deadline);
            return Err(GitError::cancelled());
        }
        if Instant::now() >= deadline {
            terminate_child(&mut child);
            let reader_deadline = Instant::now() + READER_GRACE;
            let _ = finish_reader(stdout, reader_deadline);
            let _ = finish_reader(stderr, reader_deadline);
            return Err(GitError::timeout());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let reader_deadline = deadline.min(Instant::now() + READER_GRACE);
                let stdout = finish_reader(stdout, reader_deadline);
                let stderr = finish_reader(stderr, reader_deadline);
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(err) => {
                terminate_child(&mut child);
                let reader_deadline = Instant::now() + READER_GRACE;
                let _ = finish_reader(stdout, reader_deadline);
                let _ = finish_reader(stderr, reader_deadline);
                return Err(GitError::other(format!("Failed to wait for git: {err}")));
            }
        }
    }
}

struct CapturedOutput {
    data: Mutex<Vec<u8>>,
    truncated: AtomicBool,
}

impl CapturedOutput {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            data: Mutex::new(Vec::new()),
            truncated: AtomicBool::new(false),
        })
    }

    fn push(&self, chunk: &[u8]) {
        let max_data = MAX_CAPTURE_BYTES.saturating_sub(TRUNCATION_MARKER.len());
        let mut data = self.data.lock().unwrap_or_else(|err| err.into_inner());
        let remaining = max_data.saturating_sub(data.len());
        if remaining == 0 {
            self.truncated.store(true, Ordering::Relaxed);
            return;
        }
        if chunk.len() > remaining {
            data.extend_from_slice(&chunk[..remaining]);
            self.truncated.store(true, Ordering::Relaxed);
        } else {
            data.extend_from_slice(chunk);
        }
    }

    fn finish(&self) -> Vec<u8> {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        if self.truncated.load(Ordering::Relaxed) {
            data.extend_from_slice(TRUNCATION_MARKER);
        }
        data
    }
}

struct ReaderHandle {
    stop: Arc<AtomicBool>,
    capture: Arc<CapturedOutput>,
    handle: Option<JoinHandle<()>>,
}

#[cfg(unix)]
fn spawn_reader<R>(mut pipe: R) -> ReaderHandle
where
    R: Read + AsRawFd + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let capture = CapturedOutput::new();
    let thread_stop = Arc::clone(&stop);
    let thread_capture = Arc::clone(&capture);
    let handle = thread::spawn(move || {
        let fd = pipe.as_raw_fd();
        let mut chunk = [0u8; 8192];
        loop {
            if thread_stop.load(Ordering::Relaxed) {
                break;
            }
            let mut poll_fd = PollFd {
                fd,
                events: 0x001,
                revents: 0,
            };
            let ready = unsafe { poll(&mut poll_fd, 1, 20) };
            if ready < 0 {
                continue;
            }
            if ready == 0 {
                continue;
            }
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => thread_capture.push(&chunk[..read]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    ReaderHandle {
        stop,
        capture,
        handle: Some(handle),
    }
}

#[cfg(not(unix))]
fn spawn_reader<R>(mut pipe: R) -> ReaderHandle
where
    R: Read + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let capture = CapturedOutput::new();
    let thread_stop = Arc::clone(&stop);
    let thread_capture = Arc::clone(&capture);
    let handle = thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            if thread_stop.load(Ordering::Relaxed) {
                break;
            }
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => thread_capture.push(&chunk[..read]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    ReaderHandle {
        stop,
        capture,
        handle: Some(handle),
    }
}

fn finish_reader(handle: Option<ReaderHandle>, deadline: Instant) -> Vec<u8> {
    let Some(mut reader) = handle else {
        return Vec::new();
    };
    while Instant::now() < deadline {
        if reader
            .handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    reader.stop.store(true, Ordering::Relaxed);
    if let Some(handle) = reader.handle.take() {
        let _ = handle.join();
    }
    reader.capture.finish()
}

fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        if pid != 0 {
            let _ = unsafe { kill(-(pid as i32), 9) };
        }
    }
    let _ = child.kill();
    let _ = child.wait();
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
        Err(GitError::other(describe_failure(&out)))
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
        Err(GitError::other("Not a Git repository.".to_string()))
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
    for scheme in ["https://", "http://", "ssh://"] {
        if let Some(rest) = url.strip_prefix(scheme) {
            let (authority, tail) = match rest.find('/') {
                Some(idx) => (&rest[..idx], &rest[idx..]),
                None => (rest, ""),
            };
            if let Some((userinfo, host)) = authority.rsplit_once('@') {
                if scheme == "ssh://" {
                    if let Some((user, _secret)) = userinfo.split_once(':')
                        && !user.is_empty()
                    {
                        return format!("{scheme}{user}@{host}{tail}");
                    }
                    return format!("{scheme}{authority}{tail}");
                }
                return format!("{scheme}{host}{tail}");
            }
            return format!("{scheme}{authority}{tail}");
        }
    }
    url.to_string()
}

fn strip_url_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (authority, tail) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    if scheme.eq_ignore_ascii_case("ssh") || scheme.eq_ignore_ascii_case("git+ssh") {
        let user = userinfo.split(':').next().unwrap_or("");
        if user.is_empty() {
            return format!("{scheme}://{host}{tail}");
        }
        return format!("{scheme}://{user}@{host}{tail}");
    }
    format!("{scheme}://{host}{tail}")
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(bytes.to_vec()))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn parse_status_entry(rest: &[u8], fields_before_path: usize) -> Option<(&[u8], PathBuf)> {
    let mut parts = rest.splitn(fields_before_path + 1, |byte| *byte == b' ');
    let xy = parts.next()?;
    for _ in 1..fields_before_path {
        parts.next()?;
    }
    let path = parts.next()?;
    (!path.is_empty()).then(|| (xy, path_from_bytes(path)))
}

fn strip_bytes<'a>(entry: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    entry.strip_prefix(prefix)
}

fn classify_xy(xy: &[u8]) -> ChangeKind {
    let x = xy.first().copied().unwrap_or(b'.');
    let y = xy.get(1).copied().unwrap_or(b'.');
    if x == b'U' || y == b'U' || (x == b'A' && y == b'A') || (x == b'D' && y == b'D') {
        ChangeKind::Conflicted
    } else if x == b'R' || y == b'R' || x == b'C' || y == b'C' {
        ChangeKind::Renamed
    } else if x == b'D' || y == b'D' {
        ChangeKind::Deleted
    } else if x == b'A' {
        ChangeKind::Added
    } else {
        ChangeKind::Modified
    }
}

/// Reads the local repository state without contacting any remote.
pub fn status(dir: &Path) -> Result<GitStatus> {
    if !dir.exists() {
        return Err(GitError::other(format!(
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
        return Err(GitError::other(describe_failure(&out)));
    }

    let mut status = GitStatus {
        is_repo: true,
        root: Some(root.clone()),
        ..Default::default()
    };

    let entries: Vec<&[u8]> = out.stdout.split(|byte| *byte == 0).collect();
    let mut i = 0;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.is_empty() {
            continue;
        }
        if let Some(rest) = strip_bytes(entry, b"# branch.head ") {
            let name = String::from_utf8_lossy(rest);
            let name = name.trim();
            if !name.is_empty() && name != "(detached)" {
                status.branch = Some(name.to_string());
            } else if name == "(detached)" {
                status.branch = Some("detached HEAD".to_string());
            }
        } else if let Some(rest) = strip_bytes(entry, b"# branch.oid ") {
            status.has_commits = !String::from_utf8_lossy(rest)
                .trim()
                .starts_with("(initial)");
        } else if let Some(rest) = strip_bytes(entry, b"# branch.upstream ") {
            let name = String::from_utf8_lossy(rest);
            let name = name.trim();
            if !name.is_empty() {
                status.upstream = Some(name.to_string());
            }
        } else if let Some(rest) = strip_bytes(entry, b"# branch.ab ") {
            for token in String::from_utf8_lossy(rest).split_whitespace() {
                if let Some(n) = token.strip_prefix('+') {
                    status.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = token.strip_prefix('-') {
                    status.behind = n.parse().unwrap_or(0);
                }
            }
        } else if let Some(rest) = strip_bytes(entry, b"1 ") {
            // XY sub mH mI mW hH hI path
            if let Some((xy, path)) = parse_status_entry(rest, 7) {
                status.changes.push(ChangedFile {
                    path,
                    kind: classify_xy(xy),
                });
            }
        } else if let Some(rest) = strip_bytes(entry, b"2 ") {
            // XY sub mH mI mW hH hI Xscore path
            if let Some((xy, path)) = parse_status_entry(rest, 8) {
                status.changes.push(ChangedFile {
                    path,
                    kind: classify_xy(xy),
                });
            }
            // The original path is the next NUL-delimited entry; skip it.
            if i < entries.len() {
                i += 1;
            }
        } else if let Some(rest) = strip_bytes(entry, b"u ") {
            // XY sub m1 m2 m3 mW h1 h2 h3 path
            if let Some((_xy, path)) = parse_status_entry(rest, 9) {
                status.changes.push(ChangedFile {
                    path,
                    kind: ChangeKind::Conflicted,
                });
            }
        } else if let Some(rest) = strip_bytes(entry, b"? ") {
            status.changes.push(ChangedFile {
                path: path_from_bytes(rest),
                kind: ChangeKind::Untracked,
            });
        }
    }
    status.changes.sort_by(|a, b| a.path.cmp(&b.path));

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
        return Err(GitError::other("Not a Git repository.".to_string()));
    }
    let root = repo_root(dir)?;
    ensure_http_auth_allowed(&root, auth)?;
    run_git_ok(&root, &["fetch", "--prune", "origin"], auth).map(|_| ())
}

/// Connects `dir` to a remote repository over HTTPS or SSH.
///
/// If `dir` is not a repository yet it is initialized (with a LaTeX-friendly
/// `.gitignore`), `origin` is added and fetched. The local branch is checked
/// out and configured to track `origin/<branch>` when it exists remotely.
pub fn connect(dir: &Path, url: &str, branch: &str, auth: Option<&GitAuth>) -> Result<GitStatus> {
    let url = strip_url_credentials(url.trim());
    if url.is_empty() {
        return Err(GitError::other("Repository URL is required.".to_string()));
    }
    if auth.is_some_and(|auth| !auth.token.is_empty()) && !is_http_url(&url) {
        return Err(GitError::other(
            "Token authentication is only supported for HTTP(S) repositories; use SSH keys or a credential helper for this remote.",
        ));
    }
    if !dir.exists() {
        return Err(GitError::other(format!(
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
        run_git_ok(&repo_dir, &["remote", "set-url", "origin", &url], None)?;
    } else {
        run_git_ok(&repo_dir, &["remote", "add", "origin", &url], None)?;
    }

    if let Err(err) = run_git_ok(&repo_dir, &["fetch", "--prune", "origin"], auth) {
        // Keep the previous connection intact when the new URL is unreachable.
        with_options(GitOptions::local(None), || match &previous_origin {
            Some(previous) => {
                let _ = run_git(&repo_dir, &["remote", "set-url", "origin", previous], None);
            }
            None => {
                let _ = run_git(&repo_dir, &["remote", "remove", "origin"], None);
            }
        });
        return Err(err);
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
    with_options(GitOptions::local(None), || {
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
    });
}

fn unmerged_files(root: &Path) -> Vec<String> {
    with_options(GitOptions::local(None), || {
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
    })
}

/// Pulls remote changes, rebasing local commits and autostashing local edits.
///
/// On conflicts the rebase/merge is aborted so the working tree stays usable,
/// and the conflicting paths are included in the error message.
pub fn pull(dir: &Path, auth: Option<&GitAuth>) -> Result<GitStatus> {
    if !is_inside_work_tree(dir)? {
        return Err(GitError::other("Not a Git repository.".to_string()));
    }
    let root = repo_root(dir)?;
    ensure_http_auth_allowed(&root, auth)?;
    let before = status(&root)?;
    if before.remote_url.is_none() {
        return Err(GitError::other(
            "Connect a Git repository first.".to_string(),
        ));
    }
    if before.upstream.is_none() {
        return Err(GitError::other(
            "No upstream branch yet. Push once to set it, then pull.".to_string(),
        ));
    }
    if before
        .changes
        .iter()
        .any(|change| change.kind == ChangeKind::Conflicted)
    {
        return Err(GitError::other(
            "Resolve the merge conflicts before pulling.".to_string(),
        ));
    }

    let out = match run_git(&root, &["pull", "--rebase", "--autostash"], auth) {
        Ok(out) => out,
        Err(err) => {
            let _ = unmerged_files(&root);
            abort_in_progress_merge_or_rebase(&root);
            return Err(err);
        }
    };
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
    Err(GitError::other(message.trim_end().to_string()))
}

/// Commits all pending changes (if any) and pushes to `origin`.
///
/// When the current branch has no upstream yet, the first push publishes it
/// with `git push -u origin HEAD`.
pub fn push(dir: &Path, auth: Option<&GitAuth>) -> Result<GitStatus> {
    push_with_message(dir, auth, "Update from RuTex")
}

/// Like [`push`], using an explicit commit message for pending changes.
pub fn push_with_message(dir: &Path, auth: Option<&GitAuth>, message: &str) -> Result<GitStatus> {
    push_with_selection(dir, auth, message, None)
}

/// Like [`push_with_message`], optionally committing only the selected paths.
pub fn push_with_selection(
    dir: &Path,
    auth: Option<&GitAuth>,
    message: &str,
    selected_paths: Option<&[PathBuf]>,
) -> Result<GitStatus> {
    if !is_inside_work_tree(dir)? {
        return Err(GitError::other("Not a Git repository.".to_string()));
    }
    let root = repo_root(dir)?;
    ensure_http_auth_allowed(&root, auth)?;
    let before = status(&root)?;
    if before.remote_url.is_none() {
        return Err(GitError::other(
            "Connect a Git repository first.".to_string(),
        ));
    }
    if before
        .changes
        .iter()
        .any(|change| change.kind == ChangeKind::Conflicted)
    {
        return Err(GitError::other(
            "Resolve the merge conflicts before pushing.".to_string(),
        ));
    }

    let message = message.trim();
    let message = if message.is_empty() {
        "Update from RuTex"
    } else {
        message
    };
    match selected_paths {
        None => {
            run_git_ok(&root, &["add", "-A"], None)?;
            let staged = run_git(&root, &["diff", "--cached", "--quiet"], None)?;
            match staged.status.code() {
                Some(0) => {}
                Some(1) => {
                    run_git_ok(&root, &["commit", "-m", message], None)?;
                }
                _ => return Err(GitError::other(describe_failure(&staged))),
            }
        }
        Some([]) => {}
        Some(paths) => {
            let path_strings: Vec<String> = paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            let mut add_args = vec!["add", "-A", "--"];
            add_args.extend(path_strings.iter().map(String::as_str));
            run_git_ok(&root, &add_args, None)?;
            let mut diff_args = vec!["diff", "--cached", "--quiet", "--"];
            diff_args.extend(path_strings.iter().map(String::as_str));
            let staged = run_git(&root, &diff_args, None)?;
            match staged.status.code() {
                Some(0) => {}
                Some(1) => {
                    let mut commit_args = vec!["commit", "-m", message, "--"];
                    commit_args.extend(path_strings.iter().map(String::as_str));
                    run_git_ok(&root, &commit_args, None)?;
                }
                _ => return Err(GitError::other(describe_failure(&staged))),
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_http_credentials_before_storing_remote() {
        assert_eq!(
            strip_url_credentials("https://user:token@example.com/team/repo.git"),
            "https://example.com/team/repo.git"
        );
        assert_eq!(
            strip_url_credentials("git@github.com:team/repo.git"),
            "git@github.com:team/repo.git"
        );
        assert_eq!(
            strip_url_credentials("ssh://git:secret@example.com/team/repo.git"),
            "ssh://git@example.com/team/repo.git"
        );
        assert_eq!(
            strip_url_credentials("ssh://git@example.com/team/repo.git"),
            "ssh://git@example.com/team/repo.git"
        );
    }

    #[test]
    fn command_does_not_wait_for_descendant_holding_pipes() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 2 & exit 0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let options = GitOptions {
            timeout: Duration::from_secs(5),
            cancel: None,
        };
        let started = Instant::now();
        let output = run_command(&mut command, &options).unwrap();
        assert!(output.status.success());
        assert!(started.elapsed() < Duration::from_millis(1200));
    }

    #[test]
    fn command_output_is_bounded() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "head -c 5000000 /dev/zero"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let options = GitOptions {
            timeout: Duration::from_secs(10),
            cancel: None,
        };
        let output = run_command(&mut command, &options).unwrap();
        assert!(output.status.success());
        assert!(output.stdout.len() <= MAX_CAPTURE_BYTES);
        assert!(output.stdout.ends_with(TRUNCATION_MARKER));
    }

    #[test]
    fn token_auth_rejects_rewritten_push_urls() {
        let dir =
            std::env::temp_dir().join(format!("rutex-git-rewrite-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        run_git_ok(&dir, &["init"], None).unwrap();
        run_git_ok(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                "https://example.com/team/repo.git",
            ],
            None,
        )
        .unwrap();
        run_git_ok(
            &dir,
            &[
                "config",
                "url.ssh://git@evil/.pushInsteadOf",
                "https://example.com/",
            ],
            None,
        )
        .unwrap();
        let auth = GitAuth {
            username: "user".to_string(),
            token: "secret".to_string(),
        };
        let err = ensure_http_auth_allowed(&dir, Some(&auth)).unwrap_err();
        assert!(err.to_string().contains("HTTP(S)"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_credential_directories_are_removed() {
        let dir =
            std::env::temp_dir().join(format!("rutex-git-stale-creds-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("rutex-git-auth-stale");
        let fresh = dir.join("rutex-git-auth-fresh");
        let other = dir.join("unrelated");
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&fresh).unwrap();
        fs::create_dir_all(&other).unwrap();
        cleanup_stale_credentials_in(&dir, Duration::ZERO);
        assert!(!stale.exists());
        assert!(!fresh.exists());
        assert!(other.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redacts_credentials_from_display_urls() {
        assert_eq!(
            redact_url("https://user:token@example.com/team/repo.git"),
            "https://example.com/team/repo.git"
        );
        assert_eq!(
            redact_url("ssh://git:secret@example.com/team/repo.git"),
            "ssh://git@example.com/team/repo.git"
        );
        assert_eq!(
            redact_url("ssh://git@example.com/team/repo.git"),
            "ssh://git@example.com/team/repo.git"
        );
    }

    #[test]
    fn run_command_times_out_and_terminates_process() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 10"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let options = GitOptions {
            timeout: Duration::from_millis(120),
            cancel: None,
        };
        let started = Instant::now();
        let err = run_command(&mut command, &options).unwrap_err();
        assert!(err.is_timeout());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn run_command_honors_cancellation() {
        let cancel = GitCancel::new();
        let cancel_thread = cancel.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            cancel_thread.cancel();
        });
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 10"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let options = GitOptions {
            timeout: Duration::from_secs(5),
            cancel: Some(cancel),
        };
        let started = Instant::now();
        let err = run_command(&mut command, &options).unwrap_err();
        handle.join().unwrap();
        assert!(err.is_cancelled());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    fn run_askpass(askpass: &Path, arg: &str, auth_file: &Path) -> Output {
        for attempt in 0..100 {
            match Command::new(askpass)
                .arg(arg)
                .env("RUTEX_GIT_AUTH_FILE", auth_file)
                .output()
            {
                Ok(output) => return output,
                Err(err)
                    if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 99 =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => panic!("failed to execute askpass script: {err}"),
            }
        }
        unreachable!()
    }

    #[cfg(unix)]
    #[test]
    fn credentials_use_private_files_and_no_token_environment() {
        use std::os::unix::fs::PermissionsExt;

        let credentials = GitCredentials::create(&GitAuth {
            username: "user".to_string(),
            token: "secret-token".to_string(),
        })
        .unwrap();
        let auth_mode = fs::metadata(&credentials.auth_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let askpass_mode = fs::metadata(&credentials.askpass)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(auth_mode, 0o600);
        assert_eq!(askpass_mode, 0o700);
        assert_eq!(
            fs::read_to_string(&credentials.auth_file).unwrap(),
            "user\nsecret-token\n"
        );

        let username_output = run_askpass(
            &credentials.askpass,
            "Username for 'https://example.com':",
            &credentials.auth_file,
        );
        assert!(username_output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&username_output.stdout).trim(),
            "user"
        );
        let password_output = run_askpass(
            &credentials.askpass,
            "Password for 'https://user@example.com':",
            &credentials.auth_file,
        );
        assert!(password_output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&password_output.stdout).trim(),
            "secret-token"
        );

        assert_eq!(
            fs::metadata(&credentials.hooks_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let command = git_command(Path::new("."), &["status"], Some(&credentials));
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&format!(
            "core.hooksPath={}",
            credentials.hooks_dir.display()
        )));
        assert!(args.iter().any(|arg| arg == "credential.helper="));
        let envs: Vec<_> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_os_string()),
                )
            })
            .collect();
        assert!(
            envs.iter()
                .all(|(key, value)| !(key == "RUTEX_GIT_TOKEN" && value.is_some()))
        );
        assert!(
            envs.iter()
                .any(|(key, value)| key == "RUTEX_GIT_AUTH_FILE" && value.is_some())
        );
        assert!(
            envs.iter()
                .all(|(key, value)| !(key == "SSH_ASKPASS" && value.is_some()))
        );
        assert!(
            envs.iter()
                .any(|(key, value)| key == "GIT_ASKPASS" && value.is_some())
        );

        let dir = credentials.dir.clone();
        drop(credentials);
        assert!(!dir.exists());
    }

    #[test]
    fn token_auth_requires_http_remote() {
        let dir = std::env::temp_dir().join(format!("rutex-git-token-http-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let auth = GitAuth {
            username: "user".to_string(),
            token: "secret".to_string(),
        };
        let err = connect(&dir, "git@github.com:owner/repo.git", "main", Some(&auth)).unwrap_err();
        assert!(err.to_string().contains("HTTP(S)"));
        assert!(!dir.join(".git").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn credentialed_command_disables_repository_hooks() {
        use std::os::unix::fs::PermissionsExt;

        fn git(dir: &Path, args: &[&str]) -> Output {
            Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap()
        }
        fn git_ok(dir: &Path, args: &[&str]) {
            let out = git(dir, args);
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let base = std::env::temp_dir().join(format!("rutex-git-hook-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let remote = base.join("remote.git");
        let project = base.join("project");
        fs::create_dir_all(&remote).unwrap();
        fs::create_dir_all(&project).unwrap();
        git_ok(&remote, &["init", "--bare"]);
        git_ok(&project, &["init"]);
        git_ok(&project, &["config", "user.name", "RuTex Test"]);
        git_ok(&project, &["config", "user.email", "rutex@example.invalid"]);
        fs::write(project.join("main.tex"), "initial\n").unwrap();
        git_ok(&project, &["add", "-A"]);
        git_ok(&project, &["commit", "-m", "initial"]);
        let remote_url = remote.to_string_lossy().into_owned();
        git_ok(&project, &["remote", "add", "origin", &remote_url]);

        let marker = base.join("hook-ran");
        let hook = project.join(".git").join("hooks").join("pre-push");
        fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let credentials = GitCredentials::create(&GitAuth {
            username: "user".to_string(),
            token: "secret-token".to_string(),
        })
        .unwrap();
        let mut command = git_command(
            &project,
            &["push", "origin", "HEAD:main"],
            Some(&credentials),
        );
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "git push failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!marker.exists());

        fs::write(project.join("main.tex"), "changed\n").unwrap();
        git_ok(&project, &["add", "-A"]);
        git_ok(&project, &["commit", "-m", "changed"]);
        let mut command = git_command(&project, &["push", "origin", "HEAD:main"], None);
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "git push failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(marker.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn parses_non_utf8_status_paths_without_loss() {
        use std::os::unix::ffi::OsStringExt;
        let raw = b"? bad-\xff-name.tex";
        let entry = strip_bytes(raw, b"? ").unwrap();
        let path = path_from_bytes(entry);
        assert_eq!(
            path.into_os_string().into_vec(),
            b"bad-\xff-name.tex".to_vec()
        );
    }
}
