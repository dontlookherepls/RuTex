use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::i18n::tr;

pub const SYNCTEX_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SYNCTEX_OUTPUT_BYTES: usize = 1024 * 1024;
const READER_GRACE: Duration = Duration::from_millis(400);

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

#[derive(Clone, Default)]
pub struct SyncTexCancel {
    cancelled: Arc<AtomicBool>,
}

impl SyncTexCancel {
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

#[derive(Clone, Debug, PartialEq)]
pub struct SyncTexView {
    pub page: usize,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncTexEdit {
    pub input: PathBuf,
    pub line: usize,
    pub column: usize,
}

pub fn forward_search_cancellable(
    pdf_path: &Path,
    source_path: &Path,
    line: usize,
    column: usize,
    cancel: &SyncTexCancel,
) -> Result<SyncTexView, String> {
    let source = source_path
        .canonicalize()
        .unwrap_or_else(|_| source_path.to_path_buf());
    let pdf = pdf_path
        .canonicalize()
        .unwrap_or_else(|_| pdf_path.to_path_buf());
    let mut command = Command::new("synctex");
    command
        .arg("view")
        .arg("-i")
        .arg(format!("{line}:{column}:{}", source.display()))
        .arg("-o")
        .arg(&pdf)
        .current_dir(pdf.parent().unwrap_or_else(|| Path::new(".")));
    let output = run_synctex_command(command, cancel, SYNCTEX_TIMEOUT)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        return Err(if detail.is_empty() {
            tr("synctex view failed")
        } else {
            format!("{}: {detail}", tr("synctex view failed"))
        });
    }
    parse_view_output(&stdout).ok_or_else(|| tr("No SyncTeX result for this position"))
}

pub fn inverse_search_cancellable(
    pdf_path: &Path,
    page: usize,
    x: f64,
    y: f64,
    cancel: &SyncTexCancel,
) -> Result<SyncTexEdit, String> {
    let pdf = pdf_path
        .canonicalize()
        .unwrap_or_else(|_| pdf_path.to_path_buf());
    let mut command = Command::new("synctex");
    command
        .arg("edit")
        .arg("-o")
        .arg(format!("{page}:{x}:{y}:{}", pdf.display()))
        .current_dir(pdf.parent().unwrap_or_else(|| Path::new(".")));
    let output = run_synctex_command(command, cancel, SYNCTEX_TIMEOUT)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        return Err(if detail.is_empty() {
            tr("synctex edit failed")
        } else {
            format!("{}: {detail}", tr("synctex edit failed"))
        });
    }
    parse_edit_output(&stdout).ok_or_else(|| tr("No SyncTeX result for this position"))
}

fn run_synctex_command(
    mut command: Command,
    cancel: &SyncTexCancel,
    timeout: Duration,
) -> Result<Output, String> {
    if cancel.is_cancelled() {
        return Err(tr("SyncTeX cancelled"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            tr("synctex is not installed or not available on PATH.")
        } else {
            format!("{}: {err}", tr("Failed to run synctex"))
        }
    })?;
    let stdout = child.stdout.take().map(spawn_limited_reader);
    let stderr = child.stderr.take().map(spawn_limited_reader);
    let deadline = Instant::now() + timeout;

    loop {
        if cancel.is_cancelled() {
            terminate_synctex_child(&mut child);
            collect_readers(stdout, stderr, Instant::now() + READER_GRACE);
            return Err(tr("SyncTeX cancelled"));
        }
        if Instant::now() >= deadline {
            terminate_synctex_child(&mut child);
            collect_readers(stdout, stderr, Instant::now() + READER_GRACE);
            return Err(tr("SyncTeX timed out"));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let reader_deadline = deadline.min(Instant::now() + READER_GRACE);
                let (stdout, stderr) = collect_readers(stdout, stderr, reader_deadline);
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(err) => {
                terminate_synctex_child(&mut child);
                collect_readers(stdout, stderr, Instant::now() + READER_GRACE);
                return Err(format!("{}: {err}", tr("Failed to run synctex")));
            }
        }
    }
}

type Reader = (JoinHandle<()>, Receiver<Vec<u8>>);

fn spawn_limited_reader<R>(mut pipe: R) -> Reader
where
    R: Read + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut data = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let remaining = MAX_SYNCTEX_OUTPUT_BYTES.saturating_sub(data.len());
                    if remaining > 0 {
                        let take = read.min(remaining);
                        data.extend_from_slice(&chunk[..take]);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send(data);
    });
    (handle, rx)
}

fn collect_readers(
    stdout: Option<Reader>,
    stderr: Option<Reader>,
    deadline: Instant,
) -> (Vec<u8>, Vec<u8>) {
    let stdout = collect_reader(stdout, deadline);
    let stderr = collect_reader(stderr, deadline);
    (stdout, stderr)
}

fn collect_reader(reader: Option<Reader>, deadline: Instant) -> Vec<u8> {
    let Some((handle, rx)) = reader else {
        return Vec::new();
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(remaining) {
        Ok(data) => {
            let _ = handle.join();
            data
        }
        Err(_) => Vec::new(),
    }
}

fn terminate_synctex_child(child: &mut std::process::Child) {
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

pub fn parse_view_output(text: &str) -> Option<SyncTexView> {
    let mut page = None;
    let mut x = None;
    let mut y = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("Page:") {
            page = value.trim().parse::<usize>().ok();
        } else if let Some(value) = line.strip_prefix("x:") {
            x = value.trim().parse::<f64>().ok();
        } else if let Some(value) = line.strip_prefix("y:") {
            y = value.trim().parse::<f64>().ok();
        }
        if page.is_some() && x.is_some() && y.is_some() {
            break;
        }
    }
    Some(SyncTexView {
        page: page?,
        x: x?,
        y: y?,
    })
}

pub fn parse_edit_output(text: &str) -> Option<SyncTexEdit> {
    let mut input = None;
    let mut line = None;
    let mut column = None;
    for line_text in text.lines() {
        let trimmed = line_text.trim();
        if let Some(value) = trimmed.strip_prefix("Input:") {
            let path = value.trim();
            if !path.is_empty() {
                input = Some(PathBuf::from(path));
            }
        } else if let Some(value) = trimmed.strip_prefix("Line:") {
            line = value.trim().parse::<usize>().ok();
        } else if let Some(value) = trimmed.strip_prefix("Column:") {
            column = value.trim().parse::<i32>().ok();
        }
        if input.is_some() && line.is_some() {
            break;
        }
    }
    Some(SyncTexEdit {
        input: input?,
        line: line?,
        column: column.unwrap_or(1).max(1) as usize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synctex_view_output() {
        let output = "This is SyncTeX command line utility, version 1.5\n\
SyncTeX result begin\n\
Output:test.pdf\n\
Page:2\n\
x:179.153778\n\
y:146.719788\n\
h:133.768356\n\
v:148.656967\n\
SyncTeX result end\n";
        let parsed = parse_view_output(output).unwrap();
        assert_eq!(parsed.page, 2);
        assert!((parsed.x - 179.153778).abs() < f64::EPSILON);
        assert!((parsed.y - 146.719788).abs() < f64::EPSILON);
    }

    #[test]
    fn parses_synctex_edit_output() {
        let output = "SyncTeX result begin\n\
Output:test.pdf\n\
Input:/tmp/project/./main.tex\n\
Line:6\n\
Column:-1\n\
SyncTeX result end\n";
        let parsed = parse_edit_output(output).unwrap();
        assert_eq!(parsed.input, PathBuf::from("/tmp/project/./main.tex"));
        assert_eq!(parsed.line, 6);
        assert_eq!(parsed.column, 1);
    }

    #[test]
    fn rejects_missing_synctex_fields() {
        assert_eq!(parse_view_output("SyncTeX result begin\nPage:1\n"), None);
        assert_eq!(parse_edit_output("Line:3\n"), None);
    }

    #[test]
    fn synctex_command_times_out() {
        let command = Command::new("sh");
        let mut command = command;
        command.args(["-c", "sleep 5"]);
        let started = Instant::now();
        let err = run_synctex_command(command, &SyncTexCancel::new(), Duration::from_millis(120))
            .unwrap_err();
        assert!(err.contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn synctex_command_can_be_cancelled() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 5"]);
        let cancel = SyncTexCancel::new();
        let cancel_thread = cancel.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            cancel_thread.cancel();
        });
        let started = Instant::now();
        let err = run_synctex_command(command, &cancel, Duration::from_secs(5)).unwrap_err();
        handle.join().unwrap();
        assert!(err.contains("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn synctex_output_is_bounded() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 1500000 /dev/zero"]);
        let output =
            run_synctex_command(command, &SyncTexCancel::new(), Duration::from_secs(5)).unwrap();
        assert!(output.status.success());
        assert!(output.stdout.len() <= MAX_SYNCTEX_OUTPUT_BYTES);
    }
}
