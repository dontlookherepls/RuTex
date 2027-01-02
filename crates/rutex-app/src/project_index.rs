use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_SCAN_FILES: usize = 2000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INDEX_ENTRIES: usize = 5000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectIndex {
    pub labels: Vec<String>,
    pub citations: Vec<String>,
}

pub fn scan_project(root: &Path, cancel: &AtomicBool) -> ProjectIndex {
    let mut scanner = IndexScanner {
        cancel,
        files_scanned: 0,
        labels: Vec::new(),
        citations: Vec::new(),
        seen_labels: HashSet::new(),
        seen_citations: HashSet::new(),
    };
    scanner.scan_directory(root, 0);
    scanner.labels.sort();
    scanner.citations.sort();
    ProjectIndex {
        labels: scanner.labels,
        citations: scanner.citations,
    }
}

struct IndexScanner<'a> {
    cancel: &'a AtomicBool,
    files_scanned: usize,
    labels: Vec<String>,
    citations: Vec<String>,
    seen_labels: HashSet<String>,
    seen_citations: HashSet<String>,
}

impl IndexScanner<'_> {
    fn scan_directory(&mut self, dir: &Path, depth: usize) {
        if depth > 8 || self.files_scanned >= MAX_SCAN_FILES || self.cancel.load(Ordering::Relaxed)
        {
            return;
        }
        let Ok(read_dir) = fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = read_dir
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().and_then(|n| n.to_str()) != Some(".git"))
            .collect();
        entries.sort();
        for path in entries {
            if self.cancel.load(Ordering::Relaxed) || self.files_scanned >= MAX_SCAN_FILES {
                return;
            }
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                self.scan_directory(&path, depth + 1);
                continue;
            }
            if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
                continue;
            }
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_ascii_lowercase());
            match extension.as_deref() {
                Some("tex" | "ltx") => {
                    let Ok(source) = fs::read_to_string(&path) else {
                        continue;
                    };
                    self.files_scanned += 1;
                    for label in extract_labels(&source) {
                        if self.labels.len() >= MAX_INDEX_ENTRIES {
                            return;
                        }
                        if self.seen_labels.insert(label.clone()) {
                            self.labels.push(label);
                        }
                    }
                }
                Some("bib") => {
                    let Ok(source) = fs::read_to_string(&path) else {
                        continue;
                    };
                    self.files_scanned += 1;
                    for key in extract_bib_keys(&source) {
                        if self.citations.len() >= MAX_INDEX_ENTRIES {
                            return;
                        }
                        if self.seen_citations.insert(key.clone()) {
                            self.citations.push(key);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

pub fn extract_labels(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut labels = Vec::new();
    let mut index = 0;
    let mut in_comment = false;
    let mut verbatim: Option<&str> = None;
    while index < bytes.len() {
        if in_comment {
            if bytes[index] == b'\n' {
                in_comment = false;
            }
            index += 1;
            continue;
        }
        if let Some(environment) = verbatim {
            if bytes[index] == b'\\'
                && let Some(end_len) = verbatim_end_len(bytes, index, environment.as_bytes())
            {
                index += end_len;
                verbatim = None;
            } else {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'%' && !escaped(bytes, index) {
            in_comment = true;
            index += 1;
            continue;
        }
        if bytes[index] != b'\\' {
            index += 1;
            continue;
        }
        index += 1;
        let name_start = index;
        while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
            index += 1;
        }
        if name_start == index {
            continue;
        }
        let command = &bytes[name_start..index];
        if command == b"verb" {
            if bytes.get(index) == Some(&b'*') {
                index += 1;
            }
            if let Some(delimiter) = char_at(source, index) {
                index += delimiter.len_utf8();
                while let Some(ch) = char_at(source, index) {
                    if ch == delimiter || ch == '\n' {
                        break;
                    }
                    index += ch.len_utf8();
                }
                if char_at(source, index) == Some(delimiter) {
                    index += delimiter.len_utf8();
                }
            }
            continue;
        }
        if command == b"begin" || command == b"end" {
            skip_whitespace(source, &mut index);
            if bytes.get(index) == Some(&b'{')
                && let Some(close) = bytes[index + 1..].iter().position(|byte| *byte == b'}')
            {
                let env_start = index + 1;
                let env_end = env_start + close;
                let environment = &source[env_start..env_end];
                index = env_end + 1;
                if is_verbatim_environment(environment) {
                    if command == b"begin" {
                        verbatim = Some(environment);
                    } else {
                        verbatim = None;
                    }
                }
                continue;
            }
        }
        if command == b"label" {
            skip_whitespace(source, &mut index);
            if bytes.get(index) == Some(&b'{')
                && let Some(close) = bytes[index + 1..].iter().position(|byte| *byte == b'}')
            {
                let label_start = index + 1;
                let label_end = label_start + close;
                let label = source[label_start..label_end].trim();
                index = label_end + 1;
                if !label.is_empty() && !label.contains('\n') {
                    labels.push(label.to_string());
                }
                continue;
            }
        }
    }
    labels
}

pub fn extract_bib_keys(source: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in source.lines() {
        let line = raw_line.trim_start();
        let Some(rest) = line.strip_prefix('@') else {
            continue;
        };
        let name_end = rest
            .find(|ch: char| !ch.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let entry_type = rest[..name_end].to_ascii_lowercase();
        if matches!(entry_type.as_str(), "comment" | "preamble" | "string") {
            continue;
        }
        let rest = rest[name_end..].trim_start();
        let Some(rest) = rest.strip_prefix('{').or_else(|| rest.strip_prefix('(')) else {
            continue;
        };
        let key: String = rest
            .chars()
            .take_while(|ch| !matches!(ch, ',' | '}' | ')' | '=') && !ch.is_whitespace())
            .collect();
        if !key.is_empty() && seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    keys
}

fn char_at(source: &str, index: usize) -> Option<char> {
    source.get(index..)?.chars().next()
}

fn skip_whitespace(source: &str, index: &mut usize) {
    while let Some(ch) = char_at(source, *index) {
        if !ch.is_whitespace() {
            break;
        }
        *index += ch.len_utf8();
    }
}

fn verbatim_end_len(bytes: &[u8], index: usize, environment: &[u8]) -> Option<usize> {
    let rest = bytes.get(index..)?.strip_prefix(b"\\end{")?;
    if !rest.starts_with(environment) || rest.get(environment.len()) != Some(&b'}') {
        return None;
    }
    Some(5 + environment.len() + 1)
}

fn escaped(bytes: &[u8], index: usize) -> bool {
    let mut count = 0;
    let mut cursor = index;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        count += 1;
        cursor -= 1;
    }
    count % 2 == 1
}

fn is_verbatim_environment(environment: &str) -> bool {
    matches!(
        environment,
        "verbatim" | "verbatim*" | "lstlisting" | "minted" | "alltt"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_labels_ignoring_comments_and_verbatim() {
        let source = "\\label{sec:intro}\n% \\label{commented}\n\\begin{verbatim}\n\\label{hidden}\n\\end{verbatim}\n\\label{eq:main}\n";
        assert_eq!(extract_labels(source), vec!["sec:intro", "eq:main"]);
    }

    #[test]
    fn verbatim_scanner_preserves_unicode_labels_and_escaped_percent() {
        let source = "\\label{sec:à}\n\\% \\label{visible}\n\\begin{lstlisting}\n\\label{hidden}\n\\end{lstlisting}\n\\verb|\\label{skipped}|\\label{fig:end}\n";
        assert_eq!(extract_labels(source), vec!["sec:à", "visible", "fig:end"]);
    }

    #[test]
    fn skips_all_verbatim_environment_variants() {
        for environment in ["verbatim", "verbatim*", "lstlisting", "minted", "alltt"] {
            let source = format!(
                "\\begin{{{environment}}}\n\\label{{hidden}}\n\\end{{{environment}}}\n\\label{{shown}}"
            );
            assert_eq!(extract_labels(&source), vec!["shown"]);
        }
        let mut large = String::from("\\begin{minted}{rust}\n");
        large.push_str(&"x".repeat(20_000));
        large.push_str("\\end{minted}\n\\label{after}");
        assert_eq!(extract_labels(&large), vec!["after"]);
    }

    #[test]
    fn extracts_bib_keys_and_skips_metadata_entries() {
        let source = "@comment{ignored,}\n@article{knuth1984,\n title={TeX}\n}\n@string{foo = \"bar\"}\n@book{lamport1994,}\n";
        assert_eq!(extract_bib_keys(source), vec!["knuth1984", "lamport1994"]);
    }

    #[test]
    fn scans_project_files_and_deduplicates() {
        let base = std::env::temp_dir().join(format!("rutex-project-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join(".git")).unwrap();
        fs::create_dir_all(base.join("chapters")).unwrap();
        fs::write(
            base.join("main.tex"),
            "\\label{sec:intro}\n\\label{sec:shared}\n",
        )
        .unwrap();
        fs::write(
            base.join("chapters").join("one.tex"),
            "\\label{sec:shared}\n\\label{fig:one}\n",
        )
        .unwrap();
        fs::write(base.join(".git").join("ignored.tex"), "\\label{hidden}").unwrap();
        fs::write(base.join("refs.bib"), "@article{knuth,}\n@book{lamport,}\n").unwrap();
        let index = scan_project(&base, &AtomicBool::new(false));
        assert_eq!(index.labels, vec!["fig:one", "sec:intro", "sec:shared"]);
        assert_eq!(index.citations, vec!["knuth", "lamport"]);
        let _ = fs::remove_dir_all(&base);
    }
}
