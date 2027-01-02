use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static PENDING_OPEN_FILES: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();

fn pending_open_files() -> &'static Mutex<Vec<PathBuf>> {
    PENDING_OPEN_FILES.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn enqueue_open_file(path: PathBuf) {
    if let Ok(mut queue) = pending_open_files().lock() {
        queue.push(path);
    }
}

pub fn drain_open_files() -> Vec<PathBuf> {
    pending_open_files()
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSelection {
    pub path: PathBuf,
    pub multiple: bool,
}

pub fn select_open_path(paths: Vec<PathBuf>) -> Option<OpenSelection> {
    let multiple = paths.len() > 1;
    let path = paths.into_iter().next()?;
    Some(OpenSelection { path, multiple })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_enqueues_and_drains_in_order() {
        let _ = drain_open_files();
        enqueue_open_file(PathBuf::from("/tmp/first.tex"));
        enqueue_open_file(PathBuf::from("/tmp/second.tex"));
        assert_eq!(
            drain_open_files(),
            vec![
                PathBuf::from("/tmp/first.tex"),
                PathBuf::from("/tmp/second.tex")
            ]
        );
        assert!(drain_open_files().is_empty());
    }

    #[test]
    fn selects_the_first_open_path_deterministically() {
        assert_eq!(select_open_path(Vec::new()), None);
        assert_eq!(
            select_open_path(vec![PathBuf::from("/tmp/first.tex")]),
            Some(OpenSelection {
                path: PathBuf::from("/tmp/first.tex"),
                multiple: false,
            })
        );
        assert_eq!(
            select_open_path(vec![
                PathBuf::from("/tmp/first.tex"),
                PathBuf::from("/tmp/second.tex"),
            ]),
            Some(OpenSelection {
                path: PathBuf::from("/tmp/first.tex"),
                multiple: true,
            })
        );
    }
}
