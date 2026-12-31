use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sourceview5::prelude::*;

const SAVE_CHUNK_CHARS: i32 = 64 * 1024;

fn temporary_sibling(parent: &Path, file_name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".{file_name}.{}.{nonce}.{id}.tmp",
        std::process::id()
    ))
}

#[cfg(test)]
pub fn write_file_atomically(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    write_file_atomically_with_mode(path, None, write)
}

fn write_file_atomically_with_mode(
    path: &Path,
    mode: Option<u32>,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "untitled".to_string());
    let mut temp_file = None;
    for _ in 0..16 {
        let temp_path = temporary_sibling(parent, &file_name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        match options.open(&temp_path) {
            Ok(file) => {
                temp_file = Some((temp_path, file));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some((temp_path, mut file)) = temp_file else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not create temporary file",
        ));
    };

    let result = (|| -> std::io::Result<()> {
        write(&mut file)?;
        file.flush()?;
        drop(file);
        if let Some(mode) = mode {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&temp_path, fs::Permissions::from_mode(mode));
            }
            #[cfg(not(unix))]
            let _ = mode;
        } else if let Ok(metadata) = fs::metadata(path) {
            let _ = fs::set_permissions(&temp_path, metadata.permissions());
        }
        fs::rename(&temp_path, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

pub fn write_buffer_to_file(buffer: &sourceview5::Buffer, path: &Path) -> std::io::Result<()> {
    write_buffer_to_file_with_mode(buffer, path, None)
}

pub fn write_buffer_to_recovery_file(
    buffer: &sourceview5::Buffer,
    path: &Path,
) -> std::io::Result<()> {
    write_buffer_to_file_with_mode(buffer, path, Some(0o600))
}

fn write_buffer_to_file_with_mode(
    buffer: &sourceview5::Buffer,
    path: &Path,
    mode: Option<u32>,
) -> std::io::Result<()> {
    // Stream to a temporary sibling file and atomically rename it into place so
    // an interrupted save never truncates an existing document.
    write_file_atomically_with_mode(path, mode, |file| {
        let end_offset = buffer.end_iter().offset();
        let mut offset = buffer.start_iter().offset();
        while offset < end_offset {
            let next_offset = (offset + SAVE_CHUNK_CHARS).min(end_offset);
            let start = buffer.iter_at_offset(offset);
            let end = buffer.iter_at_offset(next_offset);
            let chunk = buffer.text(&start, &end, true);
            file.write_all(chunk.as_bytes())?;
            offset = next_offset;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
