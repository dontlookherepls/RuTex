use std::path::{Path, PathBuf};
use std::process::Command;

use crate::i18n::tr;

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

pub fn forward_search(
    pdf_path: &Path,
    source_path: &Path,
    line: usize,
    column: usize,
) -> Result<SyncTexView, String> {
    let source = source_path
        .canonicalize()
        .unwrap_or_else(|_| source_path.to_path_buf());
    let pdf = pdf_path
        .canonicalize()
        .unwrap_or_else(|_| pdf_path.to_path_buf());
    let output = Command::new("synctex")
        .arg("view")
        .arg("-i")
        .arg(format!("{line}:{column}:{}", source.display()))
        .arg("-o")
        .arg(&pdf)
        .current_dir(pdf.parent().unwrap_or_else(|| Path::new(".")))
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                tr("synctex is not installed or not available on PATH.")
            } else {
                format!("{}: {err}", tr("Failed to run synctex"))
            }
        })?;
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

pub fn inverse_search(pdf_path: &Path, page: usize, x: f64, y: f64) -> Result<SyncTexEdit, String> {
    let pdf = pdf_path
        .canonicalize()
        .unwrap_or_else(|_| pdf_path.to_path_buf());
    let output = Command::new("synctex")
        .arg("edit")
        .arg("-o")
        .arg(format!("{page}:{x}:{y}:{}", pdf.display()))
        .current_dir(pdf.parent().unwrap_or_else(|| Path::new(".")))
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                tr("synctex is not installed or not available on PATH.")
            } else {
                format!("{}: {err}", tr("Failed to run synctex"))
            }
        })?;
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
}
