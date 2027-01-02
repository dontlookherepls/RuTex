use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::persist;

const RECOVERY_DIR: &str = "recovery";
const OVERWRITE_BACKUP_DIR: &str = "backups";
const LEGACY_CONTENT_FILE: &str = "document.tex";
const LEGACY_META_FILE: &str = "meta.txt";
static OVERWRITE_BACKUP_COUNTER: AtomicU64 = AtomicU64::new(0);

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

fn prepare_dir() -> Option<PathBuf> {
    let dir = recovery_dir()?;
    fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

fn normalized_original(path: Option<&Path>) -> Option<PathBuf> {
    path.map(|path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn untitled_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        format!("untitled-{}-{nonce}", std::process::id())
    })
}

fn document_key(original_path: Option<&Path>) -> String {
    match normalized_original(original_path) {
        Some(path) => {
            let hash = fnv1a(path.to_string_lossy().as_bytes());
            format!("doc-{hash:016x}")
        }
        None => untitled_key().to_string(),
    }
}

fn snapshot_paths_for_dir(dir: &Path, original_path: Option<&Path>) -> (PathBuf, PathBuf) {
    let key = document_key(original_path);
    (
        dir.join(format!("{key}.tex")),
        dir.join(format!("{key}.meta")),
    )
}

fn write_snapshot_in_dir(dir: &Path, text: &str, original_path: Option<&Path>) -> bool {
    let (content_path, meta_path) = snapshot_paths_for_dir(dir, original_path);
    let stored_path = normalized_original(original_path)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    if persist::write_text_atomic(&content_path, text, Some(0o600)).is_err() {
        return false;
    }
    if persist::write_text_atomic(&meta_path, &stored_path, Some(0o600)).is_err() {
        let _ = fs::remove_file(&content_path);
        return false;
    }
    true
}

pub fn write_snapshot_text(text: &str, original_path: Option<&Path>) -> bool {
    let Some(dir) = prepare_dir() else {
        return false;
    };
    write_snapshot_in_dir(&dir, text, original_path)
}

fn backup_before_overwrite_in_dir(
    backup_dir: &Path,
    path: &Path,
) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let mut source = fs::File::open(path).map_err(|err| err.to_string())?;
    fs::create_dir_all(backup_dir).map_err(|err| err.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(backup_dir, fs::Permissions::from_mode(0o700));
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "document.tex".to_string());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let id = OVERWRITE_BACKUP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let backup_path = backup_dir.join(format!("{file_name}.{nonce}.{id}.bak"));
    persist::write_atomic(&backup_path, Some(0o600), |file| {
        std::io::copy(&mut source, file).map(|_| ())
    })
    .map_err(|err| err.to_string())?;
    Ok(Some(backup_path))
}

pub fn backup_before_overwrite(path: &Path) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let dir = prepare_dir().ok_or_else(|| "recovery directory unavailable".to_string())?;
    backup_before_overwrite_in_dir(&dir.join(OVERWRITE_BACKUP_DIR), path)
}

fn read_pending_snapshot(content_path: &Path, meta_path: &Path) -> Option<PendingRecovery> {
    if !content_path.is_file() || !meta_path.is_file() {
        return None;
    }
    if fs::metadata(content_path).ok()?.len() == 0 {
        let _ = fs::remove_file(content_path);
        let _ = fs::remove_file(meta_path);
        return None;
    }
    let meta = fs::read_to_string(meta_path).ok().unwrap_or_default();
    let trimmed = meta.trim();
    let original_path = if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    };
    if let Some(original) = &original_path
        && let (Ok(recovery_meta), Ok(original_meta)) =
            (fs::metadata(content_path), fs::metadata(original))
        && let (Ok(recovery_time), Ok(original_time)) =
            (recovery_meta.modified(), original_meta.modified())
        && original_is_newer(original_time, recovery_time)
    {
        let _ = fs::remove_file(content_path);
        let _ = fs::remove_file(meta_path);
        return None;
    }
    Some(PendingRecovery {
        content_path: content_path.to_path_buf(),
        original_path,
    })
}

fn migrate_legacy_snapshot(dir: &Path) {
    let content = dir.join(LEGACY_CONTENT_FILE);
    let meta = dir.join(LEGACY_META_FILE);
    if !content.is_file() && !meta.is_file() {
        return;
    }
    if content.is_file() && meta.is_file() {
        let text = fs::read_to_string(&content).ok();
        let meta_text = fs::read_to_string(&meta).ok();
        if let (Some(text), Some(meta_text)) = (text, meta_text)
            && !text.is_empty()
        {
            let trimmed = meta_text.trim();
            let original_path = if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            };
            if write_snapshot_in_dir(dir, &text, original_path.as_deref()) {
                let _ = fs::remove_file(content);
                let _ = fs::remove_file(meta);
                return;
            }
        }
    }
    // Incomplete or empty legacy snapshot: leave a valid migrated file alone
    // and clean up the legacy pair only if content and metadata are unusable.
    if !content.is_file()
        || fs::metadata(&content).is_ok_and(|meta| meta.len() == 0)
        || !meta.is_file()
    {
        let _ = fs::remove_file(content);
        let _ = fs::remove_file(meta);
    }
}

fn pending_in_dir(dir: &Path) -> Vec<PendingRecovery> {
    if !dir.is_dir() {
        return Vec::new();
    }
    persist::cleanup_stale_temps(dir, persist::STALE_TEMP_AGE);
    migrate_legacy_snapshot(dir);

    let mut pending = Vec::new();
    if let Ok(read_dir) = fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let content_path = entry.path();
            if content_path.extension().and_then(|ext| ext.to_str()) != Some("tex") {
                continue;
            }
            let meta_path = content_path.with_extension("meta");
            if let Some(snapshot) = read_pending_snapshot(&content_path, &meta_path) {
                pending.push(snapshot);
            }
        }
    }
    let legacy_content = dir.join(LEGACY_CONTENT_FILE);
    let legacy_meta = dir.join(LEGACY_META_FILE);
    if let Some(snapshot) = read_pending_snapshot(&legacy_content, &legacy_meta) {
        pending.push(snapshot);
    }
    pending.sort_by(|left, right| {
        let left_time = fs::metadata(&left.content_path)
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let right_time = fs::metadata(&right.content_path)
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        right_time.cmp(&left_time)
    });
    pending
}

#[cfg(test)]
pub fn pending() -> Option<PendingRecovery> {
    pending_all().into_iter().next()
}

pub fn pending_all() -> Vec<PendingRecovery> {
    let Some(dir) = recovery_dir() else {
        return Vec::new();
    };
    pending_in_dir(&dir)
}

pub fn adopt_untitled_snapshot(content_path: &Path) -> bool {
    let Some(dir) = recovery_dir() else {
        return false;
    };
    adopt_untitled_snapshot_in_dir(&dir, content_path)
}

fn adopt_untitled_snapshot_in_dir(dir: &Path, content_path: &Path) -> bool {
    let (new_content, new_meta) = snapshot_paths_for_dir(dir, None);
    if content_path == new_content {
        return true;
    }
    let old_meta = content_path.with_extension("meta");
    if !content_path.is_file() || !old_meta.is_file() {
        return false;
    }
    let _ = fs::remove_file(&new_content);
    let _ = fs::remove_file(&new_meta);
    if fs::rename(&old_meta, &new_meta).is_err() {
        return false;
    }
    if fs::rename(content_path, &new_content).is_err() {
        let _ = fs::rename(&new_meta, &old_meta);
        return false;
    }
    true
}

fn original_is_newer(original: SystemTime, recovery: SystemTime) -> bool {
    original > recovery
}

pub fn clear_document(original_path: Option<&Path>) {
    let Some(dir) = recovery_dir() else {
        return;
    };
    clear_document_in_dir(&dir, original_path);
}

fn clear_document_in_dir(dir: &Path, original_path: Option<&Path>) {
    let (content_path, meta_path) = snapshot_paths_for_dir(dir, original_path);
    let _ = fs::remove_file(content_path);
    let _ = fs::remove_file(meta_path);

    let legacy_content = dir.join(LEGACY_CONTENT_FILE);
    let legacy_meta = dir.join(LEGACY_META_FILE);
    if legacy_meta.is_file() {
        let stored = fs::read_to_string(&legacy_meta).unwrap_or_default();
        let stored_trimmed = stored.trim();
        let stored_path = if stored_trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(stored_trimmed))
        };
        if normalized_original(stored_path.as_deref()) == normalized_original(original_path) {
            let _ = fs::remove_file(legacy_content);
            let _ = fs::remove_file(legacy_meta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rutex-recovery-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn untitled_snapshots_use_session_key_and_can_be_adopted() {
        assert!(document_key(None).starts_with("untitled-"));
        assert_eq!(document_key(None), document_key(None));
        let dir = temp_dir("adopt");
        let old_content = dir.join("untitled.tex");
        let old_meta = dir.join("untitled.meta");
        fs::write(&old_content, "old untitled").unwrap();
        fs::write(&old_meta, "").unwrap();
        assert!(adopt_untitled_snapshot_in_dir(&dir, &old_content));
        let (new_content, new_meta) = snapshot_paths_for_dir(&dir, None);
        assert!(new_content.is_file());
        assert!(new_meta.is_file());
        assert!(!old_content.exists());
        assert!(!old_meta.exists());
        assert_eq!(fs::read_to_string(&new_content).unwrap(), "old untitled");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn original_newer_than_recovery_invalidates_stale_snapshot() {
        let recovery = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let newer = recovery + Duration::from_secs(5);
        let older = recovery - Duration::from_secs(5);
        assert!(!original_is_newer(recovery, recovery));
        assert!(original_is_newer(newer, recovery));
        assert!(!original_is_newer(older, recovery));
    }

    #[test]
    fn document_keys_are_stable_and_distinct() {
        assert_eq!(
            document_key(Some(Path::new("/tmp/a.tex"))),
            document_key(Some(Path::new("/tmp/a.tex")))
        );
        assert_ne!(
            document_key(Some(Path::new("/tmp/a.tex"))),
            document_key(Some(Path::new("/tmp/b.tex")))
        );
        assert_ne!(
            document_key(None),
            document_key(Some(Path::new("/tmp/a.tex")))
        );
    }

    #[test]
    fn snapshots_are_independent_per_document() {
        let dir = temp_dir("per-doc");
        let first = Path::new("/tmp/first-doc.tex");
        let second = Path::new("/tmp/second-doc.tex");
        assert!(write_snapshot_in_dir(&dir, "first content", Some(first)));
        assert!(write_snapshot_in_dir(&dir, "second content", Some(second)));
        assert!(write_snapshot_in_dir(&dir, "untitled content", None));

        let pending = pending_in_dir(&dir);
        assert_eq!(pending.len(), 3);
        assert!(
            pending
                .iter()
                .any(|item| item.original_path.as_deref() == Some(first))
        );
        assert!(
            pending
                .iter()
                .any(|item| item.original_path.as_deref() == Some(second))
        );
        assert!(pending.iter().any(|item| item.original_path.is_none()));

        clear_document_in_dir(&dir, Some(first));
        let pending = pending_in_dir(&dir);
        assert_eq!(pending.len(), 2);
        assert!(
            pending
                .iter()
                .all(|item| item.original_path.as_deref() != Some(first))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_reads_meta_and_cleans_legacy_and_stale_temps() {
        let dir = temp_dir("migrate");
        let original = Path::new("/tmp/legacy-doc.tex");
        fs::write(dir.join(LEGACY_CONTENT_FILE), "legacy body").unwrap();
        fs::write(
            dir.join(LEGACY_META_FILE),
            original.to_string_lossy().as_ref(),
        )
        .unwrap();
        let stale = dir.join(".old.123.tmp");
        fs::write(&stale, "stale").unwrap();
        let file = fs::OpenOptions::new().write(true).open(&stale).unwrap();
        file.set_times(
            fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        )
        .unwrap();

        let pending = pending_in_dir(&dir);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].original_path.as_deref(), Some(original));
        assert!(!stale.exists());
        assert!(!dir.join(LEGACY_CONTENT_FILE).exists());
        assert!(!dir.join(LEGACY_META_FILE).exists());
        let (content_path, meta_path) = snapshot_paths_for_dir(&dir, Some(original));
        assert!(content_path.is_file());
        assert_eq!(
            fs::read_to_string(&meta_path).unwrap(),
            original.to_string_lossy()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_snapshots_are_sorted_newest_first() {
        let dir = temp_dir("order");
        let older = Path::new("/tmp/older-doc.tex");
        let newer = Path::new("/tmp/newer-doc.tex");
        assert!(write_snapshot_in_dir(&dir, "older content", Some(older)));
        assert!(write_snapshot_in_dir(&dir, "newer content", Some(newer)));
        for (path, seconds) in [
            (snapshot_paths_for_dir(&dir, Some(older)).0, 100u64),
            (snapshot_paths_for_dir(&dir, Some(newer)).0, 200u64),
        ] {
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(
                fs::FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            )
            .unwrap();
        }
        let pending = pending_in_dir(&dir);
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].original_path.as_deref(), Some(newer));
        assert_eq!(pending[1].original_path.as_deref(), Some(older));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_discards_snapshot_when_original_is_newer() {
        let dir = temp_dir("stale");
        let original = dir.join("source.tex");
        fs::write(&original, "newer").unwrap();
        assert!(write_snapshot_in_dir(
            &dir,
            "older recovery",
            Some(&original)
        ));
        let (content_path, meta_path) = snapshot_paths_for_dir(&dir, Some(&original));
        let file = fs::OpenOptions::new().write(true).open(&original).unwrap();
        file.set_times(
            fs::FileTimes::new().set_modified(SystemTime::now() + Duration::from_secs(60)),
        )
        .unwrap();
        assert!(pending_in_dir(&dir).is_empty());
        assert!(!content_path.exists());
        assert!(!meta_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn public_recovery_api_writes_pending_and_clears() {
        let state_root = temp_dir("public");
        let previous = std::env::var_os("XDG_STATE_HOME");
        unsafe {
            std::env::set_var("XDG_STATE_HOME", &state_root);
        }
        assert!(write_snapshot_text("untitled body", None));
        let snapshot = pending().unwrap();
        assert!(snapshot.original_path.is_none());
        assert_eq!(
            fs::read_to_string(&snapshot.content_path).unwrap(),
            "untitled body"
        );
        clear_document(None);
        assert!(pending().is_none());
        unsafe {
            if let Some(previous) = previous {
                std::env::set_var("XDG_STATE_HOME", previous);
            } else {
                std::env::remove_var("XDG_STATE_HOME");
            }
        }
        let _ = fs::remove_dir_all(&state_root);
    }

    #[test]
    fn overwrite_backup_preserves_previous_disk_content() {
        let dir = temp_dir("backup");
        let source = dir.join("doc.tex");
        let backup_dir = dir.join("backups");
        fs::write(&source, "external version").unwrap();
        let backup = backup_before_overwrite_in_dir(&backup_dir, &source)
            .unwrap()
            .expect("existing file is backed up");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "external version");
        assert_eq!(fs::read_to_string(&source).unwrap(), "external version");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(
            backup_before_overwrite_in_dir(&backup_dir, &dir.join("missing.tex"))
                .unwrap()
                .is_none()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("private");
        assert!(write_snapshot_in_dir(
            &dir,
            "secret",
            Some(Path::new("/tmp/doc.tex"))
        ));
        let (content, meta) = snapshot_paths_for_dir(&dir, Some(Path::new("/tmp/doc.tex")));
        assert_eq!(
            fs::metadata(&content).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&meta).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
