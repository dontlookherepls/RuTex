use std::path::{Path, PathBuf};
use std::process::Stdio;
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

    let read_stdout = async {
        let mut out_log = String::new();
        if let Some(stdout) = stdout {
            let mut lines = BufReader::new(stdout).lines();
            while let Some(line) = lines.next_line().await? {
                on_line(&line);
                out_log.push_str(&line);
                out_log.push('\n');
            }
        }
        Ok::<String, std::io::Error>(out_log)
    };

    let read_stderr = async {
        let mut err_lines = Vec::new();
        if let Some(stderr) = stderr {
            let mut lines = BufReader::new(stderr).lines();
            while let Some(line) = lines.next_line().await? {
                err_lines.push(line);
            }
        }
        Ok::<Vec<String>, std::io::Error>(err_lines)
    };

    let (stdout_res, stderr_res) = tokio::join!(read_stdout, read_stderr);
    let mut log = stdout_res?;
    for line in stderr_res? {
        on_line(&line);
        log.push_str(&line);
        log.push('\n');
    }

    let status = child.wait().await?;
    let success = status.success();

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
