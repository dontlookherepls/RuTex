use std::collections::HashMap;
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
#[cfg(test)]
fn detect_master_in_dir(dir: &Path, current: Option<&Path>) -> Option<PathBuf> {
    let mut scan = DirectoryScan::load(dir);
    scan.resolve(current)
}

#[derive(Default)]
pub(super) struct MasterCache {
    scans: HashMap<PathBuf, DirectoryScan>,
    resolved: HashMap<ResolveKey, PathBuf>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ResolveKey {
    root: PathBuf,
    override_document: String,
    current: PathBuf,
}

#[derive(Default)]
struct DirectoryScan {
    main: Option<PathBuf>,
    candidates: Vec<PathBuf>,
    has_root: HashMap<PathBuf, bool>,
}

impl DirectoryScan {
    fn load(dir: &Path) -> Self {
        let Ok(entries) = fs::read_dir(dir) else {
            return Self::default();
        };
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && is_tex_source(path))
            .collect();
        candidates.sort_by_key(|path| file_name_lower(path));
        let main = candidates
            .iter()
            .find(|path| file_name_lower(path) == "main.tex")
            .cloned();
        Self {
            main,
            candidates,
            has_root: HashMap::new(),
        }
    }

    fn declares_root(&mut self, path: &Path) -> bool {
        if let Some(&known) = self.has_root.get(path) {
            return known;
        }
        let flag = file_contains_document_root(path);
        self.has_root.insert(path.to_path_buf(), flag);
        flag
    }

    fn resolve(&mut self, current: Option<&Path>) -> Option<PathBuf> {
        if let Some(main) = &self.main {
            return Some(main.clone());
        }
        if let Some(current) = current {
            let current_name = current.file_name();
            if let Some(index) = self
                .candidates
                .iter()
                .position(|candidate| candidate == current || candidate.file_name() == current_name)
            {
                let candidate = self.candidates[index].clone();
                if self.declares_root(&candidate) {
                    return Some(candidate);
                }
            }
        }
        for index in 0..self.candidates.len() {
            let candidate = self.candidates[index].clone();
            if self.declares_root(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

impl MasterCache {
    pub(super) fn clear(&mut self) {
        self.scans.clear();
        self.resolved.clear();
    }

    pub(super) fn resolve(
        &mut self,
        root: &Path,
        override_document: &str,
        current: &Path,
    ) -> PathBuf {
        let key = ResolveKey {
            root: root.to_path_buf(),
            override_document: override_document.to_string(),
            current: current.to_path_buf(),
        };
        if let Some(path) = self.resolved.get(&key) {
            return path.clone();
        }
        let resolved = self.resolve_uncached(root, override_document, current);
        self.resolved.insert(key, resolved.clone());
        resolved
    }

    fn resolve_uncached(
        &mut self,
        root: &Path,
        override_document: &str,
        current: &Path,
    ) -> PathBuf {
        if !override_document.is_empty() {
            let override_path = PathBuf::from(override_document);
            if override_path.is_file() {
                let canonical = override_path
                    .canonicalize()
                    .unwrap_or_else(|_| override_path.clone());
                if canonical.starts_with(root) {
                    return canonical;
                }
            }
        }
        let canonical_current = current
            .canonicalize()
            .unwrap_or_else(|_| current.to_path_buf());
        let scan = self
            .scans
            .entry(root.to_path_buf())
            .or_insert_with(|| DirectoryScan::load(root));
        scan.resolve(Some(&canonical_current))
            .unwrap_or_else(|| current.to_path_buf())
    }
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

    #[test]
    fn cache_resolves_override_and_invalidates_after_clear() {
        let base = std::env::temp_dir().join(format!("rutex-master-cache-{}", std::process::id()));
        let outside =
            std::env::temp_dir().join(format!("rutex-master-cache-outside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(base.join("alpha.tex"), "\\documentclass{article}").unwrap();
        fs::write(base.join("chapter.tex"), "no root").unwrap();
        fs::write(outside.join("other.tex"), "\\documentclass{article}").unwrap();

        let canonical_base = base.canonicalize().unwrap();
        let alpha = base.join("alpha.tex");
        let mut cache = MasterCache::default();
        assert_eq!(
            cache.resolve(&canonical_base, "", &base.join("chapter.tex")),
            alpha
        );
        let override_path = base.join("chapter.tex");
        assert_eq!(
            cache.resolve(
                &canonical_base,
                override_path.to_string_lossy().as_ref(),
                &base.join("chapter.tex")
            ),
            override_path.canonicalize().unwrap()
        );
        assert_eq!(
            cache.resolve(
                &canonical_base,
                outside.join("other.tex").to_string_lossy().as_ref(),
                &base.join("chapter.tex")
            ),
            alpha
        );

        fs::write(base.join("main.tex"), "not even a root").unwrap();
        cache.clear();
        assert_eq!(
            cache.resolve(&canonical_base, "", &base.join("chapter.tex")),
            base.join("main.tex")
        );
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn cache_falls_back_to_current_when_no_candidate_declares_a_root() {
        let base =
            std::env::temp_dir().join(format!("rutex-master-fallback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("plain.tex"), "just text").unwrap();
        let current = base.join("plain.tex");
        let mut cache = MasterCache::default();
        assert_eq!(
            cache.resolve(&base.canonicalize().unwrap(), "", &current),
            current
        );
        let _ = fs::remove_dir_all(&base);
    }
}
