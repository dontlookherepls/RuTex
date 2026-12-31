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
    Some((dir.join(CONTENT_FILE), dir.join(META_FILE)))
}

pub fn content_path() -> Option<PathBuf> {
    prepare().map(|(content, _)| content)
}

pub fn write_meta(original_path: Option<&Path>) -> std::io::Result<()> {
    let Some((_, meta_path)) = prepare() else {
        return Err(std::io::Error::other("recovery directory unavailable"));
    };
    let text = original_path
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = meta_path.with_extension("txt.tmp");
    fs::write(&temp, text)?;
    if let Err(err) = fs::rename(&temp, &meta_path) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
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
        && original_is_newer_or_equal(original_time, recovery_time)
    {
        clear();
        return None;
    }
    Some(PendingRecovery {
        content_path,
        original_path,
    })
}

fn original_is_newer_or_equal(original: SystemTime, recovery: SystemTime) -> bool {
    original.duration_since(recovery).is_ok()
}

pub fn clear() {
    if let Some(dir) = recovery_dir() {
        let _ = fs::remove_file(dir.join(CONTENT_FILE));
        let _ = fs::remove_file(dir.join(META_FILE));
    }
}
