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
}
