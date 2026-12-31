use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const STALE_TEMP_AGE: Duration = Duration::from_secs(24 * 60 * 60);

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

/// Writes a file atomically, durably, and with explicit permissions.
pub fn write_atomic(
    path: &Path,
    mode: Option<u32>,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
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
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some((temp_path, mut file)) = temp_file else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create temporary file",
        ));
    };

    let result = (|| -> io::Result<()> {
        write(&mut file)?;
        file.flush()?;
        file.sync_all()?;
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
        fs::rename(&temp_path, path)?;
        #[cfg(unix)]
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

pub fn write_text_atomic(path: &Path, text: &str, mode: Option<u32>) -> io::Result<()> {
    write_atomic(path, mode, |file| file.write_all(text.as_bytes()))
}

pub fn cleanup_stale_temps(dir: &Path, max_age: Duration) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.ends_with(".tmp") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let stale = metadata
            .modified()
            .ok()
            .is_none_or(|modified| now.duration_since(modified).is_ok_and(|age| age >= max_age));
        if stale {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rutex-persist-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_text_write_durably_replaces_contents() {
        let dir = temp_dir("write");
        let path = dir.join("document.tex");
        fs::write(&path, "old").unwrap();
        write_text_atomic(&path, "new", Some(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_keeps_old_file_and_removes_temp() {
        let dir = temp_dir("failure");
        let path = dir.join("document.tex");
        fs::write(&path, "old").unwrap();
        let result = write_atomic(&path, Some(0o600), |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated failure"))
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

    #[test]
    fn cleanup_removes_only_stale_temp_files() {
        let dir = temp_dir("cleanup");
        let stale = dir.join(".old.123.tmp");
        let recent = dir.join(".recent.tmp");
        let regular = dir.join("document.tex");
        fs::write(&stale, "stale").unwrap();
        fs::write(&recent, "recent").unwrap();
        fs::write(&regular, "keep").unwrap();
        let file = fs::OpenOptions::new().write(true).open(&stale).unwrap();
        file.set_times(
            fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        )
        .unwrap();

        cleanup_stale_temps(&dir, STALE_TEMP_AGE);

        assert!(!stale.exists());
        assert!(recent.exists());
        assert!(regular.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
