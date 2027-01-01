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
    let chars: Vec<char> = source.chars().collect();
    let mut labels = Vec::new();
    let mut index = 0;
    let mut in_comment = false;
    let mut verbatim: Option<String> = None;
    while index < chars.len() {
        if in_comment {
            if chars[index] == '\n' {
                in_comment = false;
            }
            index += 1;
            continue;
        }
        if let Some(environment) = verbatim.as_ref() {
            let end: Vec<char> = format!("\\end{{{environment}}}").chars().collect();
            if chars[index..].starts_with(&end) {
                index += end.len();
                verbatim = None;
            } else {
                index += 1;
            }
            continue;
        }
        if chars[index] == '%' && !escaped(&chars, index) {
            in_comment = true;
            index += 1;
            continue;
        }
        if chars[index] != '\\' {
            index += 1;
            continue;
        }
        index += 1;
        let name_start = index;
        while index < chars.len() && chars[index].is_ascii_alphabetic() {
            index += 1;
        }
        if name_start == index {
            continue;
        }
        let command: String = chars[name_start..index].iter().collect();
        if command == "verb" {
            if chars.get(index) == Some(&'*') {
                index += 1;
            }
            if let Some(delimiter) = chars.get(index).copied() {
                index += 1;
                while index < chars.len() && chars[index] != delimiter && chars[index] != '\n' {
                    index += 1;
                }
                if chars.get(index) == Some(&delimiter) {
                    index += 1;
                }
            }
            continue;
        }
        if matches!(command.as_str(), "begin" | "end") {
            while chars.get(index).is_some_and(|ch| ch.is_whitespace()) {
                index += 1;
            }
            if chars.get(index) == Some(&'{')
                && let Some(close) = chars[index + 1..].iter().position(|ch| *ch == '}')
            {
                let environment: String = chars[index + 1..index + 1 + close].iter().collect();
                index += close + 2;
                if is_verbatim_environment(&environment) {
                    if command == "begin" {
                        verbatim = Some(environment);
                    } else {
                        verbatim = None;
                    }
                }
                continue;
            }
        }
        if command == "label" {
            while chars.get(index).is_some_and(|ch| ch.is_whitespace()) {
                index += 1;
            }
            if chars.get(index) == Some(&'{')
                && let Some(close) = chars[index + 1..].iter().position(|ch| *ch == '}')
            {
                let label: String = chars[index + 1..index + 1 + close]
                    .iter()
                    .collect::<String>()
                    .trim()
                    .to_string();
                index += close + 2;
                if !label.is_empty() && !label.contains('\n') {
                    labels.push(label);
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

fn escaped(chars: &[char], index: usize) -> bool {
    let mut count = 0;
    let mut cursor = index;
    while cursor > 0 && chars[cursor - 1] == '\\' {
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
