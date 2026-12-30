use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const MAX_RETAINED_LOG_BYTES: usize = 128 * 1024;
const GENERATED_EXTENSIONS: &[&str] = &[
    "aux",
    "log",
    "out",
    "toc",
    "lof",
    "lot",
    "fls",
    "fdb_latexmk",
    "synctex.gz",
    "synctex(busy)",
    "bbl",
    "blg",
    "bcf",
    "run.xml",
    "xdv",
    "nav",
    "snm",
    "idx",
    "ind",
    "ilg",
    "glo",
    "gls",
    "glg",
    "glsdefs",
    "spl",
    "brf",
    "vrb",
    "thm",
    "loa",
    "mlf",
    "mlt",
    "pyg",
    "hg",
    "acn",
    "acr",
    "alg",
    "bbl-SAVE-ERROR",
];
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

#[derive(Debug, Clone)]
pub struct CompileResult {
    pub success: bool,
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
}

/// Runs `latexmk` asynchronously on the given `.tex` file and streams output lines to `on_line`.
pub async fn compile_with_latexmk<F>(
    options: &CompileOptions,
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
        });

    if let Some(ref out_dir) = options.output_dir {
        cmd.arg(format!("-outdir={}", out_dir.display()));
    }

    cmd.arg(file_name)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let mut stdout_lines = stdout.map(|stream| BufReader::new(stream).lines());
    let mut stderr_lines = stderr.map(|stream| BufReader::new(stream).lines());
    let mut stdout_open = stdout_lines.is_some();
    let mut stderr_open = stderr_lines.is_some();
    let mut log = String::new();

    // Stream both pipes line-by-line into one bounded buffer. This keeps the
    // callback ordering deterministic and avoids collecting unbounded stderr.
    while stdout_open || stderr_open {
        let next = tokio::select! {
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

    let status = child.wait().await?;
    let success = status.success();

    // Keep the project folder free of LaTeX auxiliary files. Only the final PDF
    // is kept next to the source; everything else is temporary build output.
    cleanup_generated_files(&options.tex_file, options.output_dir.as_deref());

    let pdf_path = success
        .then(|| expected_pdf_path(&options.tex_file, options.output_dir.as_deref()))
        .flatten()
        .filter(|p| p.exists());

    Ok(CompileResult {
        success,
        exit_code: status.code(),
        pdf_path,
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

fn cleanup_generated_files(tex_file: &Path, output_dir: Option<&Path>) {
    let Some(stem) = tex_file.file_stem() else {
        return;
    };
    let work_dir = tex_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_dir_buf;
    let base_dir = match output_dir {
        Some(dir) if dir.is_absolute() => dir,
        Some(dir) => {
            base_dir_buf = work_dir.join(dir);
            &base_dir_buf
        }
        None => work_dir,
    };

    for ext in GENERATED_EXTENSIONS {
        let path = base_dir.join(format!("{}.{ext}", stem.to_string_lossy()));
        let _ = fs::remove_file(path);
    }
}
