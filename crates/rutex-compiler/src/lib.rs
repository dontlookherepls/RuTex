use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

pub const DEFAULT_COMPILE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_RETAINED_LOG_BYTES: usize = 128 * 1024;
const STALE_BUILD_AGE: Duration = Duration::from_secs(24 * 60 * 60);
static COPY_COUNTER: AtomicU64 = AtomicU64::new(0);
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone)]
pub struct CompileOptions {
    pub tex_file: PathBuf,
    pub output_dir: Option<PathBuf>,
    pub synctex: bool,
    pub timeout: Duration,
}

impl CompileOptions {
    pub fn new(tex_file: impl Into<PathBuf>) -> Self {
        Self {
            tex_file: tex_file.into(),
            output_dir: None,
            synctex: true,
            timeout: DEFAULT_COMPILE_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CompileCancel {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CompileCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn wait(&self) {
        if self.is_cancelled() {
            return;
        }
        self.notify.notified().await;
    }
}

#[derive(Debug, Clone)]
pub struct CompileResult {
    pub success: bool,
    pub cancelled: bool,
    pub timed_out: bool,
    pub exit_code: Option<i32>,
    pub pdf_path: Option<PathBuf>,
    pub log: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    #[error("input file does not exist: {0}")]
    MissingInput(PathBuf),
    #[error("failed to run latexmk: {0}")]
    Spawn(std::io::Error),
    #[error("failed to read latexmk output: {0}")]
    Read(#[from] std::io::Error),
    #[error("failed to finalize build output: {0}")]
    Finalize(String),
}

struct TempBuildDir {
    path: PathBuf,
}

impl TempBuildDir {
    fn create() -> io::Result<Self> {
        cleanup_stale_build_dirs_once();
        let base_nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        for attempt in 0..32u32 {
            let nonce = base_nonce.wrapping_add(u128::from(attempt));
            let path =
                std::env::temp_dir().join(format!("rutex-build-{}-{nonce}", std::process::id()));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create unique temporary build directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempBuildDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn cleanup_stale_build_dirs_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        cleanup_stale_build_dirs_in(&std::env::temp_dir(), STALE_BUILD_AGE);
    });
}

fn cleanup_stale_build_dirs_in(dir: &Path, max_age: Duration) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("rutex-build-") || !path.is_dir() {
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

fn input_argument(file_name: &OsStr) -> PathBuf {
    if file_name.as_encoded_bytes().first() == Some(&b'-') {
        Path::new(".").join(file_name)
    } else {
        PathBuf::from(file_name)
    }
}

fn copy_file_atomic(source: &Path, destination: &Path) -> io::Result<()> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if fs::create_dir_all(parent).is_err() {
        return Err(io::Error::other("cannot create output directory"));
    }
    let file_name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output".to_string());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let mut temp_file = None;
    for _ in 0..16 {
        let id = COPY_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(
            ".{file_name}.{}.{nonce}.{id}.tmp",
            std::process::id()
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => {
                temp_file = Some((temp, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some((temp, mut destination_file)) = temp_file else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create temporary output file",
        ));
    };

    let result = (|| -> io::Result<()> {
        let mut source_file = fs::File::open(source)?;
        io::copy(&mut source_file, &mut destination_file)?;
        destination_file.flush()?;
        destination_file.sync_all()?;
        if let Ok(metadata) = fs::metadata(source) {
            let _ = fs::set_permissions(&temp, metadata.permissions());
        }
        drop(destination_file);
        fs::rename(&temp, destination)?;
        #[cfg(unix)]
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Runs `latexmk` asynchronously on the given `.tex` file and streams output lines to `on_line`.
pub async fn compile_with_latexmk<F>(
    options: &CompileOptions,
    cancel: &CompileCancel,
    on_line: F,
) -> Result<CompileResult, CompileError>
where
    F: FnMut(&str) + Send,
{
    compile_with_program("latexmk", options, cancel, on_line).await
}

async fn compile_with_program<F>(
    program: &str,
    options: &CompileOptions,
    cancel: &CompileCancel,
    mut on_line: F,
) -> Result<CompileResult, CompileError>
where
    F: FnMut(&str) + Send,
{
    if !options.tex_file.exists() {
        return Err(CompileError::MissingInput(options.tex_file.clone()));
    }

    let work_dir = options
        .tex_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let file_name = options
        .tex_file
        .file_name()
        .unwrap_or_else(|| options.tex_file.as_os_str());

    let temp_build_dir = if options.output_dir.is_none() {
        Some(TempBuildDir::create()?)
    } else {
        None
    };
    let cleanup_build_dir = temp_build_dir.is_some();
    let build_dir = match &options.output_dir {
        Some(dir) if dir.is_absolute() => dir.clone(),
        Some(dir) => work_dir.join(dir),
        None => temp_build_dir
            .as_ref()
            .map(|guard| guard.path().to_path_buf())
            .unwrap_or_default(),
    };

    let mut cmd = Command::new(program);
    cmd.current_dir(work_dir)
        .arg("-pdf")
        .arg("-interaction=nonstopmode")
        .arg("-file-line-error")
        .arg("-halt-on-error")
        .arg(if options.synctex {
            "-synctex=1"
        } else {
            "-synctex=0"
        })
        .arg(format!("-outdir={}", build_dir.display()));

    cmd.arg(input_argument(file_name))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(CompileError::Spawn)?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let mut stdout_reader = stdout.map(BufReader::new);
    let mut stderr_reader = stderr.map(BufReader::new);
    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    let mut stdout_open = stdout_reader.is_some();
    let mut stderr_open = stderr_reader.is_some();
    let mut log = String::new();

    // Stream both pipes line-by-line into one bounded buffer. This keeps the
    // callback ordering deterministic and tolerates non-UTF-8 TeX output.
    let deadline = tokio::time::Instant::now() + options.timeout;
    let mut cancelled = false;
    let mut timed_out = false;
    while stdout_open || stderr_open {
        let next = tokio::select! {
            _ = cancel.wait() => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                break;
            }
            line = async {
                match stdout_reader.as_mut() {
                    Some(reader) => next_lossy_line(reader, &mut stdout_buf).await,
                    None => Ok(None),
                }
            }, if stdout_open => {
                match line? {
                    Some(line) => Some(line),
                    None => {
                        stdout_open = false;
                        None
                    }
                }
            }
            line = async {
                match stderr_reader.as_mut() {
                    Some(reader) => next_lossy_line(reader, &mut stderr_buf).await,
                    None => Ok(None),
                }
            }, if stderr_open => {
                match line? {
                    Some(line) => Some(line),
                    None => {
                        stderr_open = false;
                        None
                    }
                }
            }
        };

        if let Some(line) = next {
            on_line(&line);
            append_retained_line(&mut log, &line);
        }
    }

    if cancelled || timed_out || cancel.is_cancelled() {
        let cancelled = !timed_out && cancel.is_cancelled();
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            let result = unsafe { kill(-(pid as i32), 9) };
            if result != 0 {
                eprintln!("rutex-compiler: failed to kill process group {pid}");
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(CompileResult {
            success: false,
            cancelled,
            timed_out,
            exit_code: None,
            pdf_path: None,
            log,
        });
    }

    let status = match child.wait().await {
        Ok(status) => status,
        Err(err) => {
            return Err(CompileError::Spawn(err));
        }
    };

    let success = status.success();

    let mut final_pdf_path = None;
    let mut finalize_error = None;
    if success
        && let Some(expected) = expected_pdf_path(&options.tex_file, Some(&build_dir))
        && expected.is_file()
    {
        if cleanup_build_dir {
            match expected_pdf_path(&options.tex_file, None) {
                Some(destination) => {
                    if let Err(err) = copy_file_atomic(&expected, &destination) {
                        finalize_error = Some(err.to_string());
                    } else {
                        if options.synctex
                            && let Some(stem) = options.tex_file.file_stem()
                        {
                            let source_dir = options
                                .tex_file
                                .parent()
                                .filter(|path| !path.as_os_str().is_empty())
                                .unwrap_or_else(|| Path::new("."));
                            for extension in ["synctex.gz", "synctex"] {
                                let source = build_dir
                                    .join(format!("{}.{extension}", stem.to_string_lossy()));
                                if source.is_file() {
                                    let destination = source_dir
                                        .join(format!("{}.{extension}", stem.to_string_lossy()));
                                    if let Err(err) = copy_file_atomic(&source, &destination) {
                                        finalize_error = Some(err.to_string());
                                        break;
                                    }
                                }
                            }
                        }
                        if finalize_error.is_none() {
                            final_pdf_path = Some(destination);
                        }
                    }
                }
                None => {
                    finalize_error = Some("missing source file name".to_string());
                }
            }
        } else {
            final_pdf_path = Some(expected);
        }
    }

    drop(temp_build_dir);
    if let Some(err) = finalize_error {
        return Err(CompileError::Finalize(err));
    }

    Ok(CompileResult {
        success,
        cancelled: false,
        timed_out: false,
        exit_code: status.code(),
        pdf_path: final_pdf_path,
        log,
    })
}

async fn next_lossy_line<R>(reader: &mut R, buf: &mut Vec<u8>) -> io::Result<Option<String>>
where
    R: AsyncBufRead + Unpin,
{
    buf.clear();
    let read = reader.read_until(b'\n', buf).await?;
    if read == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
    }
    Ok(Some(String::from_utf8_lossy(buf).into_owned()))
}

fn append_retained_line(log: &mut String, line: &str) {
    if log.len() >= MAX_RETAINED_LOG_BYTES {
        return;
    }
    let remaining = MAX_RETAINED_LOG_BYTES - log.len();
    if line.len() < remaining {
        log.push_str(line);
        log.push('\n');
    } else {
        let mut end = remaining.min(line.len());
        while end > 0 && !line.is_char_boundary(end) {
            end -= 1;
        }
        log.push_str(&line[..end]);
        log.push_str("…\n");
    }
}

fn expected_pdf_path(tex_file: &Path, output_dir: Option<&Path>) -> Option<PathBuf> {
    let stem = tex_file.file_stem()?;
    let base_dir = match output_dir {
        Some(dir) => dir,
        None => tex_file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    };
    Some(base_dir.join(stem).with_extension("pdf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEMP_BUILD_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn test_source_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rutex-compiler-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.tex"), "\\documentclass{article}\n").unwrap();
        dir
    }

    fn temp_build_count() -> usize {
        let prefix = format!("rutex-build-{}-", std::process::id());
        fs::read_dir(std::env::temp_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
                    .count()
            })
            .unwrap_or(0)
    }

    #[cfg(unix)]
    fn fake_program(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-latexmk");
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn wait_until_gone(pid: u32) -> bool {
        let proc_path = PathBuf::from(format!("/proc/{pid}"));
        for _ in 0..50 {
            if !proc_path.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn cancel_marks_and_notifies() {
        let cancel = CompileCancel::new();
        assert!(!cancel.is_cancelled());
        cancel.cancel();
        assert!(cancel.is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_token_wakes_immediately() {
        let cancel = CompileCancel::new();
        cancel.cancel();
        cancel.wait().await;
    }

    #[tokio::test]
    async fn lossy_log_reader_preserves_non_utf8_output() {
        let mut reader = BufReader::new(&b"caf\xe9\r\nnext\n"[..]);
        let mut buf = Vec::new();
        assert_eq!(
            next_lossy_line(&mut reader, &mut buf)
                .await
                .unwrap()
                .as_deref(),
            Some("caf\u{fffd}")
        );
        assert_eq!(
            next_lossy_line(&mut reader, &mut buf)
                .await
                .unwrap()
                .as_deref(),
            Some("next")
        );
        assert_eq!(next_lossy_line(&mut reader, &mut buf).await.unwrap(), None);
    }

    #[test]
    fn temp_build_dir_is_private_and_removed_on_drop() {
        let _guard = TEMP_BUILD_TEST_LOCK.blocking_lock();
        let path = {
            let guard = TempBuildDir::create().unwrap();
            let path = guard.path().to_path_buf();
            assert!(path.is_dir());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700);
            }
            path
        };
        assert!(!path.exists());
    }

    #[test]
    fn temp_build_dirs_are_unique_and_cleanup_on_drop() {
        let _guard = TEMP_BUILD_TEST_LOCK.blocking_lock();
        let (first_path, second_path) = {
            let first = TempBuildDir::create().unwrap();
            let second = TempBuildDir::create().unwrap();
            assert_ne!(first.path(), second.path());
            assert!(first.path().is_dir());
            assert!(second.path().is_dir());
            (first.path().to_path_buf(), second.path().to_path_buf())
        };
        assert!(!first_path.exists());
        assert!(!second_path.exists());
    }

    #[test]
    fn copy_file_atomic_replaces_destination() {
        let _lock = TEMP_BUILD_TEST_LOCK.blocking_lock();
        let guard = TempBuildDir::create().unwrap();
        let dir = guard.path();
        let source = dir.join("source.pdf");
        let destination = dir.join("dest.pdf");
        fs::write(&source, b"new").unwrap();
        fs::write(&destination, b"old").unwrap();
        copy_file_atomic(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
    }

    #[test]
    fn concurrent_atomic_copies_do_not_collide() {
        let _lock = TEMP_BUILD_TEST_LOCK.blocking_lock();
        let guard = TempBuildDir::create().unwrap();
        let dir = guard.path().to_path_buf();
        let first = dir.join("first.pdf");
        let second = dir.join("second.pdf");
        let destination = dir.join("dest.pdf");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        let dir_first = dir.clone();
        let dir_second = dir.clone();
        let dest_first = destination.clone();
        let dest_second = destination.clone();
        let t1 =
            std::thread::spawn(move || copy_file_atomic(&dir_first.join("first.pdf"), &dest_first));
        let t2 = std::thread::spawn(move || {
            copy_file_atomic(&dir_second.join("second.pdf"), &dest_second)
        });
        t1.join().unwrap().unwrap();
        t2.join().unwrap().unwrap();
        let contents = fs::read(&destination).unwrap();
        assert!(contents == b"first" || contents == b"second");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn leading_dash_input_is_prefixed() {
        assert_eq!(
            input_argument(OsStr::new("-main.tex")),
            PathBuf::from("./-main.tex")
        );
        assert_eq!(
            input_argument(OsStr::new("main.tex")),
            PathBuf::from("main.tex")
        );
    }

    #[test]
    fn stale_build_dirs_are_cleaned_but_other_dirs_kept() {
        let base =
            std::env::temp_dir().join(format!("rutex-build-cleanup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let stale = base.join("rutex-build-stale");
        let fresh = base.join("rutex-build-fresh");
        let other = base.join("other-dir");
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&fresh).unwrap();
        fs::create_dir_all(&other).unwrap();
        cleanup_stale_build_dirs_in(&base, Duration::ZERO);
        assert!(!stale.exists());
        assert!(!fresh.exists());
        assert!(other.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn missing_program_cleans_temp_build_dir() {
        let _lock = TEMP_BUILD_TEST_LOCK.lock().await;
        let dir = test_source_dir("missing");
        let before = temp_build_count();
        let options = CompileOptions::new(dir.join("main.tex"));
        let err = compile_with_program(
            "/nonexistent/rutex-latexmk-missing",
            &options,
            &CompileCancel::new(),
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CompileError::Spawn(_)));
        assert_eq!(temp_build_count(), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_kills_child_process_and_cleans_build_dir() {
        let _lock = TEMP_BUILD_TEST_LOCK.lock().await;
        let dir = test_source_dir("cancel");
        let pid_file = dir.join("child.pid");
        let script = fake_program(
            &dir,
            &format!("#!/bin/sh\necho $$ > '{}'\nsleep 30\n", pid_file.display()),
        );
        let mut options = CompileOptions::new(dir.join("main.tex"));
        options.synctex = false;
        options.timeout = Duration::from_secs(10);
        let cancel = CompileCancel::new();
        let cancel_thread = cancel.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            cancel_thread.cancel();
        });
        let before = temp_build_count();
        let started = std::time::Instant::now();
        let result = compile_with_program(script.to_str().unwrap(), &options, &cancel, |_| {})
            .await
            .unwrap();
        handle.join().unwrap();
        assert!(result.cancelled);
        assert!(!result.timed_out);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(temp_build_count(), before);
        let pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(wait_until_gone(pid));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_child_process_and_cleans_build_dir() {
        let _lock = TEMP_BUILD_TEST_LOCK.lock().await;
        let dir = test_source_dir("timeout");
        let pid_file = dir.join("child.pid");
        let script = fake_program(
            &dir,
            &format!("#!/bin/sh\necho $$ > '{}'\nsleep 30\n", pid_file.display()),
        );
        let mut options = CompileOptions::new(dir.join("main.tex"));
        options.synctex = false;
        options.timeout = Duration::from_millis(200);
        let before = temp_build_count();
        let started = std::time::Instant::now();
        let result = compile_with_program(
            script.to_str().unwrap(),
            &options,
            &CompileCancel::new(),
            |_| {},
        )
        .await
        .unwrap();
        assert!(result.timed_out);
        assert!(!result.cancelled);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(temp_build_count(), before);
        let pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(wait_until_gone(pid));
        let _ = fs::remove_dir_all(&dir);
    }
}
