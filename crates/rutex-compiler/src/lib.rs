use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

const MAX_RETAINED_LOG_BYTES: usize = 128 * 1024;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone)]
pub struct CompileOptions {
    pub tex_file: PathBuf,
    pub output_dir: Option<PathBuf>,
    pub synctex: bool,
}

impl CompileOptions {
    pub fn new(tex_file: impl Into<PathBuf>) -> Self {
        Self {
            tex_file: tex_file.into(),
            output_dir: None,
            synctex: true,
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
    pub exit_code: Option<i32>,
    pub pdf_path: Option<PathBuf>,
    pub log: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    #[error("input file does not exist: {0}")]
    MissingInput(PathBuf),
    #[error("failed to spawn latexmk: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("failed to finalize build output: {0}")]
    Finalize(String),
}

fn temp_build_dir() -> io::Result<PathBuf> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("rutex-build-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir)?;
    Ok(dir)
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
    let temp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    fs::copy(source, &temp)?;
    if let Err(err) = fs::rename(&temp, destination) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}

/// Runs `latexmk` asynchronously on the given `.tex` file and streams output lines to `on_line`.
pub async fn compile_with_latexmk<F>(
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

    let (build_dir, cleanup_build_dir) = match &options.output_dir {
        Some(dir) if dir.is_absolute() => (dir.clone(), false),
        Some(dir) => (work_dir.join(dir), false),
        None => (temp_build_dir()?, true),
    };

    let mut cmd = Command::new("latexmk");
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

    cmd.arg(file_name)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            if cleanup_build_dir {
                let _ = fs::remove_dir_all(&build_dir);
            }
            return Err(CompileError::Spawn(err));
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let mut stdout_lines = stdout.map(|stream| BufReader::new(stream).lines());
    let mut stderr_lines = stderr.map(|stream| BufReader::new(stream).lines());
    let mut stdout_open = stdout_lines.is_some();
    let mut stderr_open = stderr_lines.is_some();
    let mut log = String::new();

    // Stream both pipes line-by-line into one bounded buffer. This keeps the
    // callback ordering deterministic and avoids collecting unbounded stderr.
    let mut cancelled = false;
    while stdout_open || stderr_open {
        let next = tokio::select! {
            _ = cancel.wait() => {
                cancelled = true;
                break;
            }
            line = async {
                match stdout_lines.as_mut() {
                    Some(lines) => lines.next_line().await,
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
                match stderr_lines.as_mut() {
                    Some(lines) => lines.next_line().await,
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

    if cancelled || cancel.is_cancelled() {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            unsafe {
                kill(-(pid as i32), 9);
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        if cleanup_build_dir {
            let _ = fs::remove_dir_all(&build_dir);
        }
        return Ok(CompileResult {
            success: false,
            cancelled: true,
            exit_code: None,
            pdf_path: None,
            log,
        });
    }

    let status = match child.wait().await {
        Ok(status) => status,
        Err(err) => {
            if cleanup_build_dir {
                let _ = fs::remove_dir_all(&build_dir);
            }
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

    if cleanup_build_dir {
        let _ = fs::remove_dir_all(&build_dir);
    }
    if let Some(err) = finalize_error {
        return Err(CompileError::Finalize(err));
    }

    Ok(CompileResult {
        success,
        cancelled: false,
        exit_code: status.code(),
        pdf_path: final_pdf_path,
        log,
    })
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

    #[test]
    fn copy_file_atomic_replaces_destination() {
        let dir = temp_build_dir().unwrap();
        let source = dir.join("source.pdf");
        let destination = dir.join("dest.pdf");
        fs::write(&source, b"new").unwrap();
        fs::write(&destination, b"old").unwrap();
        copy_file_atomic(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }
}
