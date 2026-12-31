use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: PathBuf,
    pub line: usize,
    pub column: Option<usize>,
}

/// Parses the common `file:line: message` / `file:line:column: message`
/// diagnostics emitted by TeX engines with `-file-line-error`.
pub fn parse_latex_diagnostic(line: &str) -> Option<Diagnostic> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let first_colon = trimmed.find(':')?;
    let path = trimmed[..first_colon].trim();
    if path.is_empty()
        || path.starts_with('!')
        || path.eq_ignore_ascii_case("http")
        || path.eq_ignore_ascii_case("https")
        || !path.contains(['/', '\\', '.'])
    {
        return None;
    }

    let rest = &trimmed[first_colon + 1..];
    let line_digits = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if line_digits == 0 {
        return None;
    }
    let line_number = rest[..line_digits].parse::<usize>().ok()?;
    if line_number == 0 {
        return None;
    }

    let mut remaining = &rest[line_digits..];
    let mut column = None;
    if let Some(after) = remaining.strip_prefix(':') {
        let col_digits = after
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if col_digits > 0 {
            column = after[..col_digits].parse::<usize>().ok();
            remaining = &after[col_digits..];
        }
    }

    // Require a separator after the location so timestamps or other colon
    // containing text are not mistaken for diagnostics.
    if !remaining.is_empty()
        && !remaining.starts_with(':')
        && !remaining.starts_with(' ')
        && !remaining.starts_with('\t')
    {
        return None;
    }

    Some(Diagnostic {
        path: PathBuf::from(path),
        line: line_number,
        column: column.filter(|col| *col > 0),
    })
}

pub fn parse_latex_diagnostic_with_fallback(
    line: &str,
    fallback_path: Option<&PathBuf>,
) -> Option<Diagnostic> {
    if let Some(diagnostic) = parse_latex_diagnostic(line) {
        return Some(diagnostic);
    }
    let fallback = fallback_path?;
    let trimmed = line.trim();

    if let Some(rest) = trimmed.strip_prefix("l.") {
        let digits = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits > 0
            && let Ok(line_number) = rest[..digits].parse::<usize>()
            && line_number > 0
        {
            return Some(Diagnostic {
                path: fallback.clone(),
                line: line_number,
                column: None,
            });
        }
    }

    for marker in ["on input line ", "at line ", "at lines "] {
        if let Some(index) = line.find(marker) {
            let rest = &line[index + marker.len()..];
            let digits = rest
                .bytes()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits > 0
                && let Ok(line_number) = rest[..digits].parse::<usize>()
                && line_number > 0
            {
                return Some(Diagnostic {
                    path: fallback.clone(),
                    line: line_number,
                    column: None,
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_warning_with_fallback_path() {
        let fallback = PathBuf::from("/tmp/main.tex");
        let diagnostic = parse_latex_diagnostic_with_fallback(
            "LaTeX Warning: Reference `sec:intro' on page 1 undefined on input line 42.",
            Some(&fallback),
        )
        .unwrap();
        assert_eq!(diagnostic.path, fallback);
        assert_eq!(diagnostic.line, 42);
    }

    #[test]
    fn parses_classic_latex_error_line_with_fallback() {
        let fallback = PathBuf::from("/tmp/main.tex");
        let diagnostic =
            parse_latex_diagnostic_with_fallback("l.17 \\badcommand", Some(&fallback)).unwrap();
        assert_eq!(diagnostic.path, fallback);
        assert_eq!(diagnostic.line, 17);
    }

    #[test]
    fn parses_relative_file_line_message() {
        let diagnostic =
            parse_latex_diagnostic("./chapters/intro.tex:42: Undefined control sequence.").unwrap();
        assert_eq!(diagnostic.path, PathBuf::from("./chapters/intro.tex"));
        assert_eq!(diagnostic.line, 42);
        assert_eq!(diagnostic.column, None);
    }

    #[test]
    fn parses_absolute_file_line_column_message() {
        let diagnostic =
            parse_latex_diagnostic("/tmp/project/main.tex:12:7: Missing $ inserted.").unwrap();
        assert_eq!(diagnostic.path, PathBuf::from("/tmp/project/main.tex"));
        assert_eq!(diagnostic.line, 12);
        assert_eq!(diagnostic.column, Some(7));
    }

    #[test]
    fn ignores_non_diagnostic_lines() {
        assert_eq!(parse_latex_diagnostic("Latexmk: Nothing to do"), None);
        assert_eq!(
            parse_latex_diagnostic("! Undefined control sequence."),
            None
        );
        assert_eq!(parse_latex_diagnostic("https://example.com:80"), None);
        assert_eq!(parse_latex_diagnostic("file.tex:0: invalid"), None);
        assert_eq!(parse_latex_diagnostic("file.tex:abc"), None);
        assert_eq!(parse_latex_diagnostic("12:34:56"), None);
        assert_eq!(parse_latex_diagnostic("warning:42: ignored"), None);
    }

    #[test]
    fn parses_overfull_warning_line_range() {
        let fallback = PathBuf::from("/tmp/main.tex");
        let diagnostic = parse_latex_diagnostic_with_fallback(
            "Overfull \\hbox (12.0pt too wide) in paragraph at lines 10--12",
            Some(&fallback),
        )
        .unwrap();
        assert_eq!(diagnostic.path, fallback);
        assert_eq!(diagnostic.line, 10);
    }
}
