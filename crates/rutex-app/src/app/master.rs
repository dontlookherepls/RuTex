use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const ROOT_MARKER_SCAN_BYTES: u64 = 256 * 1024;

pub(super) fn is_tex_source(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("tex")
                || extension.eq_ignore_ascii_case("latex")
                || extension.eq_ignore_ascii_case("ltx")
        })
}

fn starts_with_at(bytes: &[u8], offset: usize, needle: &[u8]) -> bool {
    bytes
        .get(offset..)
        .is_some_and(|tail| tail.starts_with(needle))
}

fn skip_whitespace(bytes: &[u8], mut offset: usize) -> usize {
    while bytes
        .get(offset)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        offset += 1;
    }
    offset
}

/// Returns true when the file contains `\documentclass` or `\begin{document}`
/// outside comments. The scan works on bytes so large documents are cheap and
/// no temporary strings are allocated.
pub(super) fn contains_document_root(bytes: &[u8]) -> bool {
    let mut offset = 0;
    while offset < bytes.len() {
        match bytes[offset] {
            b'%' => {
                while offset < bytes.len() && bytes[offset] != b'\n' {
                    offset += 1;
                }
            }
            b'\\' => {
                match bytes.get(offset + 1) {
                    Some(&b'\\') => {
                        offset += 2;
                        continue;
                    }
                    Some(&next) if !next.is_ascii_alphabetic() => {
                        offset += 2;
                        continue;
                    }
                    _ => {}
                }
                let command_start = offset + 1;
                if starts_with_at(bytes, command_start, b"documentclass") {
                    let after = command_start + b"documentclass".len();
                    if !bytes
                        .get(after)
                        .is_some_and(|byte| byte.is_ascii_alphabetic())
                    {
                        return true;
                    }
                } else if starts_with_at(bytes, command_start, b"begin") {
                    let after = command_start + b"begin".len();
                    if !bytes
                        .get(after)
                        .is_some_and(|byte| byte.is_ascii_alphabetic())
                    {
                        let brace = skip_whitespace(bytes, after);
                        if bytes.get(brace) == Some(&b'{') {
                            let name = skip_whitespace(bytes, brace + 1);
                            if starts_with_at(bytes, name, b"document") {
                                let close = skip_whitespace(bytes, name + b"document".len());
                                if bytes.get(close) == Some(&b'}') {
                                    return true;
                                }
                            }
                        }
                    }
                }
                offset += 1;
            }
            _ => offset += 1,
        }
    }
    false
}

fn file_contains_document_root(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file
        .take(ROOT_MARKER_SCAN_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return false;
    }
    contains_document_root(&bytes)
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Detects a LaTeX root document in `dir`.
///
/// A file named `main.tex` always wins. Otherwise an explicitly active file
/// that declares a document root is preferred, followed by the remaining
/// candidates in deterministic alphabetical order.
pub(super) fn detect_master_in_dir(dir: &Path, current: Option<&Path>) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_tex_source(path))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if let Some(main) = candidates
        .iter()
        .find(|path| file_name_lower(path) == "main.tex")
    {
        return Some(main.clone());
    }
    candidates.sort_by_key(|path| file_name_lower(path));
    if let Some(current) = current {
        let current_name = current.file_name();
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| *candidate == current || candidate.file_name() == current_name)
            && file_contains_document_root(candidate)
        {
            return Some(candidate.clone());
        }
    }
    candidates
        .into_iter()
        .find(|candidate| file_contains_document_root(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_document_root_and_skips_comments() {
        assert!(contains_document_root(b"\\documentclass{article}"));
        assert!(contains_document_root(b"\\begin{document}\nhello"));
        assert!(contains_document_root(b"\\begin { document }\n"));
        assert!(!contains_document_root(
            b"% \\documentclass{article}\n% \\begin{document}"
        ));
        assert!(contains_document_root(b"50\\% \\documentclass{article}"));
        assert!(!contains_document_root(b"50\\\\% \\documentclass{article}"));
        assert!(!contains_document_root(b"plain text"));
        assert!(!contains_document_root(b"\\\\documentclass{article}"));
        assert!(!contains_document_root(b"\\documentclassx{article}"));
    }

    #[test]
    fn detects_main_document_and_prefers_explicit_main_file() {
        let base = std::env::temp_dir().join(format!("rutex-master-detect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("chapters")).unwrap();
        fs::write(base.join("zeta.tex"), "\\documentclass{article}").unwrap();
        fs::write(base.join("alpha.tex"), "just a chapter").unwrap();
        fs::write(base.join("main.tex"), "\\documentclass{article}").unwrap();
        assert_eq!(
            detect_master_in_dir(&base, Some(&base.join("chapters").join("intro.tex"))),
            Some(base.join("main.tex"))
        );
        fs::remove_file(base.join("main.tex")).unwrap();
        assert_eq!(
            detect_master_in_dir(&base, None),
            Some(base.join("zeta.tex"))
        );
        assert_eq!(detect_master_in_dir(&base.join("chapters"), None), None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prefers_current_file_when_it_is_also_a_root_candidate() {
        let base =
            std::env::temp_dir().join(format!("rutex-master-current-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("alpha.tex"), "\\documentclass{article}").unwrap();
        fs::write(base.join("zeta.tex"), "\\documentclass{book}").unwrap();
        assert_eq!(
            detect_master_in_dir(&base, Some(&base.join("zeta.tex"))),
            Some(base.join("zeta.tex"))
        );
        let _ = fs::remove_dir_all(&base);
    }
}
