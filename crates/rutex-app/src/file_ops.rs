#[cfg(test)]
use std::fs;
use std::path::Path;

use crate::persist;

#[cfg(test)]
pub fn write_file_atomically(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    persist::write_atomic(path, None, write)
}

pub fn write_text_atomically(path: &Path, text: &str, mode: Option<u32>) -> std::io::Result<()> {
    persist::write_text_atomic(path, text, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rutex-atomic-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_replaces_file_contents() {
        let dir = temp_dir("success");
        let path = dir.join("document.tex");
        fs::write(&path, "old").unwrap();

        write_file_atomically(&path, |file| file.write_all(b"new content")).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new content");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_text_write_replaces_contents() {
        let dir = temp_dir("text");
        let path = dir.join("document.tex");
        fs::write(&path, "old").unwrap();

        write_text_atomically(&path, "new text", None).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new text");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_keeps_old_file_on_failure() {
        let dir = temp_dir("failure");
        let path = dir.join("document.tex");
        fs::write(&path, "old").unwrap();

        let result = write_file_atomically(&path, |file| {
            file.write_all(b"partial")?;
            Err(std::io::Error::other("simulated failure"))
        });

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("document.tex")]);
        let _ = fs::remove_dir_all(&dir);
    }
}
