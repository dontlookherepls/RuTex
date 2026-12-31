use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const RECOVERY_DIR: &str = "recovery";
const CONTENT_FILE: &str = "document.tex";
const META_FILE: &str = "meta.txt";

#[derive(Clone, Debug)]
pub struct PendingRecovery {
    pub content_path: PathBuf,
    pub original_path: Option<PathBuf>,
}

fn recovery_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("state"))
        })?;
    Some(base.join("rutex").join(RECOVERY_DIR))
}

pub fn prepare() -> Option<(PathBuf, PathBuf)> {
    let dir = recovery_dir()?;
    fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Some((dir.join(CONTENT_FILE), dir.join(META_FILE)))
}

pub fn restrict_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn write_snapshot_text(text: &str, original_path: Option<&Path>) -> bool {
    let Some((content_path, _)) = prepare() else {
        return false;
    };
    if crate::file_ops::write_text_atomically(&content_path, text, Some(0o600)).is_err() {
        return false;
    }
    restrict_file_permissions(&content_path);
    write_meta(original_path).is_ok()
}

pub fn write_meta(original_path: Option<&Path>) -> std::io::Result<()> {
    let Some((_, meta_path)) = prepare() else {
        return Err(std::io::Error::other("recovery directory unavailable"));
    };
    let text = original_path
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = meta_path.with_file_name(format!("meta.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        use std::io::Write as _;
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.flush()?;
    }
    restrict_file_permissions(&temp);
    if let Err(err) = fs::rename(&temp, &meta_path) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    restrict_file_permissions(&meta_path);
    Ok(())
}

pub fn pending() -> Option<PendingRecovery> {
    let dir = recovery_dir()?;
    let content_path = dir.join(CONTENT_FILE);
    let meta_path = dir.join(META_FILE);
    if !content_path.is_file() || !meta_path.is_file() {
        return None;
    }
    if fs::metadata(&content_path).ok()?.len() == 0 {
        clear();
        return None;
    }
    let meta = fs::read_to_string(&meta_path).ok().unwrap_or_default();
    let trimmed = meta.trim();
    let original_path = if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    };
    if let Some(original) = &original_path
        && let (Ok(recovery_meta), Ok(original_meta)) =
            (fs::metadata(&content_path), fs::metadata(original))
        && let (Ok(recovery_time), Ok(original_time)) =
            (recovery_meta.modified(), original_meta.modified())
        && original_is_newer(original_time, recovery_time)
    {
        clear();
        return None;
    }
    Some(PendingRecovery {
        content_path,
        original_path,
    })
}

fn original_is_newer(original: SystemTime, recovery: SystemTime) -> bool {
    original > recovery
}

pub fn clear() {
    if let Some(dir) = recovery_dir() {
        let _ = fs::remove_file(dir.join(CONTENT_FILE));
        let _ = fs::remove_file(dir.join(META_FILE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn original_newer_than_recovery_invalidates_stale_snapshot() {
        let recovery = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let newer = recovery + Duration::from_secs(5);
        let older = recovery - Duration::from_secs(5);
        assert!(!original_is_newer(recovery, recovery));
        assert!(original_is_newer(newer, recovery));
        assert!(!original_is_newer(older, recovery));
    }

    #[cfg(unix)]
    #[test]
    fn restrict_file_permissions_sets_owner_only_mode() {
        use std::os::unix::fs::PermissionsExt;
        let path =
            std::env::temp_dir().join(format!("rutex-recovery-perm-{}.txt", std::process::id()));
        fs::write(&path, "secret").unwrap();
        restrict_file_permissions(&path);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_file(path);
    }
}
