use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use relm4::gtk::glib;

use crate::persist;

const SETTINGS_DIR: &str = "rutex";
const SETTINGS_FILE: &str = "settings.conf";
const SAVE_DEBOUNCE_MS: u64 = 250;

pub const MIN_PDF_ZOOM: f64 = 0.25;
pub const MAX_PDF_ZOOM: f64 = 4.0;
pub const DEFAULT_PDF_ZOOM: f64 = 1.25;

pub const MAX_RECENT_FILES: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub dark_editor: bool,
    pub word_wrap: bool,
    pub match_theme: bool,
    pub compile_on_save: bool,
    pub spell_check_enabled: bool,
    pub spell_check_italian: bool,
    pub spell_check_english: bool,
    pub pdf_zoom: f64,
    pub pdf_fit_width: bool,
    pub paned_position: i32,
    pub window_width: i32,
    pub window_height: i32,
    pub window_maximized: bool,
    pub last_cursor_line: i32,
    pub last_cursor_col: i32,
    pub last_file: String,
    pub last_folder: String,
    pub recent_files: Vec<String>,
}

impl AppSettings {
    pub fn default_with_dark(dark_editor: bool) -> Self {
        Self {
            dark_editor,
            word_wrap: true,
            match_theme: true,
            compile_on_save: false,
            spell_check_enabled: true,
            spell_check_italian: true,
            spell_check_english: true,
            pdf_zoom: DEFAULT_PDF_ZOOM,
            pdf_fit_width: true,
            paned_position: 0,
            window_width: 1100,
            window_height: 720,
            window_maximized: false,
            last_cursor_line: 1,
            last_cursor_col: 1,
            last_file: String::new(),
            last_folder: String::new(),
            recent_files: Vec::new(),
        }
    }

    pub fn parse(text: &str, default_dark_editor: bool) -> Self {
        let mut settings = Self::default_with_dark(default_dark_editor);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "dark_editor" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.dark_editor = parsed;
                    }
                }
                "word_wrap" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.word_wrap = parsed;
                    }
                }
                "match_theme" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.match_theme = parsed;
                    }
                }
                "compile_on_save" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.compile_on_save = parsed;
                    }
                }
                "spell_check_enabled" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.spell_check_enabled = parsed;
                    }
                }
                "spell_check_italian" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.spell_check_italian = parsed;
                    }
                }
                "spell_check_english" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.spell_check_english = parsed;
                    }
                }
                "pdf_zoom" => {
                    if let Ok(parsed) = value.parse::<f64>()
                        && parsed.is_finite()
                    {
                        settings.pdf_zoom = parsed.clamp(MIN_PDF_ZOOM, MAX_PDF_ZOOM);
                    }
                }
                "pdf_fit_width" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.pdf_fit_width = parsed;
                    }
                }
                "paned_position" => {
                    if let Ok(parsed) = value.parse::<i32>()
                        && parsed >= 0
                    {
                        settings.paned_position = parsed;
                    }
                }
                "window_width" => {
                    if let Ok(parsed) = value.parse::<i32>()
                        && parsed >= 320
                    {
                        settings.window_width = parsed.min(8192);
                    }
                }
                "window_height" => {
                    if let Ok(parsed) = value.parse::<i32>()
                        && parsed >= 240
                    {
                        settings.window_height = parsed.min(8192);
                    }
                }
                "window_maximized" => {
                    if let Ok(parsed) = value.parse::<bool>() {
                        settings.window_maximized = parsed;
                    }
                }
                "last_cursor_line" => {
                    if let Ok(parsed) = value.parse::<i32>()
                        && parsed > 0
                    {
                        settings.last_cursor_line = parsed;
                    }
                }
                "last_cursor_col" => {
                    if let Ok(parsed) = value.parse::<i32>()
                        && parsed > 0
                    {
                        settings.last_cursor_col = parsed;
                    }
                }
                "last_file" => {
                    settings.last_file = value.to_string();
                }
                "last_folder" => {
                    settings.last_folder = value.to_string();
                }
                "recent_file"
                    if !value.is_empty()
                        && !settings.recent_files.iter().any(|item| item == value)
                        && settings.recent_files.len() < MAX_RECENT_FILES =>
                {
                    settings.recent_files.push(value.to_string());
                }
                _ => {}
            }
        }
        settings
    }

    pub fn serialize(&self) -> String {
        let mut text = format!(
            "dark_editor={}\nword_wrap={}\nmatch_theme={}\ncompile_on_save={}\nspell_check_enabled={}\nspell_check_italian={}\nspell_check_english={}\npdf_zoom={:.4}\npdf_fit_width={}\npaned_position={}\nwindow_width={}\nwindow_height={}\nwindow_maximized={}\nlast_cursor_line={}\nlast_cursor_col={}\nlast_file={}\nlast_folder={}\n",
            self.dark_editor,
            self.word_wrap,
            self.match_theme,
            self.compile_on_save,
            self.spell_check_enabled,
            self.spell_check_italian,
            self.spell_check_english,
            self.pdf_zoom.clamp(MIN_PDF_ZOOM, MAX_PDF_ZOOM),
            self.pdf_fit_width,
            self.paned_position.max(0),
            self.window_width.max(320),
            self.window_height.max(240),
            self.window_maximized,
            self.last_cursor_line.max(1),
            self.last_cursor_col.max(1),
            self.last_file.replace('\n', " "),
            self.last_folder.replace('\n', " "),
        );
        for recent in self.recent_files.iter().take(MAX_RECENT_FILES) {
            text.push_str("recent_file=");
            text.push_str(&recent.replace('\n', " "));
            text.push('\n');
        }
        text
    }
}

struct SettingsWriter {
    tx: RefCell<Option<Sender<String>>>,
    handle: RefCell<Option<JoinHandle<()>>>,
}

impl SettingsWriter {
    fn spawn(path: Option<PathBuf>) -> Rc<Self> {
        let (tx, rx) = mpsc::channel::<String>();
        let handle = thread::Builder::new()
            .name("rutex-settings-writer".to_string())
            .spawn(move || settings_writer_loop(rx, path))
            .ok();
        Rc::new(Self {
            tx: RefCell::new(Some(tx)),
            handle: RefCell::new(handle),
        })
    }

    fn submit(&self, text: String) {
        if let Some(tx) = self.tx.borrow().as_ref() {
            let _ = tx.send(text);
        }
    }
}

impl Drop for SettingsWriter {
    fn drop(&mut self) {
        self.tx.borrow_mut().take();
        if let Some(handle) = self.handle.borrow_mut().take() {
            let _ = handle.join();
        }
    }
}

fn settings_writer_loop(rx: Receiver<String>, path: Option<PathBuf>) {
    while let Ok(mut text) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            text = newer;
        }
        if let Some(path) = &path {
            write_settings_text_to(path, &text);
        }
    }
}

#[derive(Clone)]
pub struct SettingsStore {
    inner: Rc<RefCell<AppSettings>>,
    save_source: Rc<RefCell<Option<glib::SourceId>>>,
    writer: Rc<SettingsWriter>,
}

impl SettingsStore {
    pub fn load(default_dark_editor: bool) -> Self {
        let path = config_path();
        if let Some(parent) = path.as_ref().and_then(|path| path.parent()) {
            persist::cleanup_stale_temps(parent, persist::STALE_TEMP_AGE);
        }
        let settings = path
            .as_ref()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|text| AppSettings::parse(&text, default_dark_editor))
            .unwrap_or_else(|| AppSettings::default_with_dark(default_dark_editor));
        Self {
            inner: Rc::new(RefCell::new(settings)),
            save_source: Rc::new(RefCell::new(None)),
            writer: SettingsWriter::spawn(path),
        }
    }

    pub fn get(&self) -> AppSettings {
        self.inner.borrow().clone()
    }

    pub fn update(&self, update: impl FnOnce(&mut AppSettings)) {
        update(&mut self.inner.borrow_mut());
    }

    pub fn save_now(&self) {
        if let Some(source) = self.save_source.borrow_mut().take() {
            source.remove();
        }
        self.writer.submit(self.inner.borrow().serialize());
    }

    pub fn schedule_save(&self) {
        if let Some(source) = self.save_source.borrow_mut().take() {
            source.remove();
        }
        let inner = Rc::clone(&self.inner);
        let writer = Rc::clone(&self.writer);
        let source_slot = Rc::clone(&self.save_source);
        let source =
            glib::timeout_add_local_once(Duration::from_millis(SAVE_DEBOUNCE_MS), move || {
                source_slot.borrow_mut().take();
                writer.submit(inner.borrow().serialize());
            });
        *self.save_source.borrow_mut() = Some(source);
    }
}

fn config_path() -> Option<PathBuf> {
    config_dir().map(|directory| directory.join(SETTINGS_FILE))
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join(SETTINGS_DIR))
}

#[cfg(test)]
fn write_settings_to(path: &Path, settings: &AppSettings) {
    write_settings_text_to(path, &settings.serialize());
}

fn write_settings_text_to(path: &Path, text: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let _ = persist::write_text_atomic(path, text, Some(0o600));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_settings_privately_and_atomically() {
        let dir = std::env::temp_dir().join(format!("rutex-settings-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.conf");
        let settings = AppSettings::default_with_dark(true);
        write_settings_to(&path, &settings);
        assert_eq!(
            AppSettings::parse(&fs::read_to_string(&path).unwrap(), false),
            settings
        );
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
    fn background_writer_flushes_latest_state_on_drop() {
        let dir = std::env::temp_dir().join(format!("rutex-settings-bg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.conf");
        let writer = SettingsWriter::spawn(Some(path.clone()));
        writer.submit("first\n".to_string());
        writer.submit("second\n".to_string());
        drop(writer);
        assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_roundtrips_serialized_settings() {
        let settings = AppSettings {
            dark_editor: true,
            word_wrap: false,
            match_theme: false,
            compile_on_save: true,
            spell_check_enabled: false,
            spell_check_italian: true,
            spell_check_english: false,
            pdf_zoom: 1.75,
            pdf_fit_width: false,
            paned_position: 420,
            window_width: 1400,
            window_height: 900,
            window_maximized: true,
            last_cursor_line: 18,
            last_cursor_col: 4,
            last_file: "/tmp/test.tex".to_string(),
            last_folder: "/tmp".to_string(),
            recent_files: vec!["/tmp/a.tex".to_string(), "/tmp/b.tex".to_string()],
        };
        let parsed = AppSettings::parse(&settings.serialize(), false);
        assert_eq!(parsed.dark_editor, settings.dark_editor);
        assert_eq!(parsed.word_wrap, settings.word_wrap);
        assert_eq!(parsed.match_theme, settings.match_theme);
        assert_eq!(parsed.compile_on_save, settings.compile_on_save);
        assert_eq!(parsed.spell_check_enabled, settings.spell_check_enabled);
        assert_eq!(parsed.spell_check_italian, settings.spell_check_italian);
        assert_eq!(parsed.spell_check_english, settings.spell_check_english);
        assert!((parsed.pdf_zoom - settings.pdf_zoom).abs() < 0.001);
        assert_eq!(parsed.pdf_fit_width, settings.pdf_fit_width);
        assert_eq!(parsed.paned_position, settings.paned_position);
        assert_eq!(parsed.window_width, settings.window_width);
        assert_eq!(parsed.window_height, settings.window_height);
        assert_eq!(parsed.window_maximized, settings.window_maximized);
        assert_eq!(parsed.last_cursor_line, settings.last_cursor_line);
        assert_eq!(parsed.last_cursor_col, settings.last_cursor_col);
        assert_eq!(parsed.last_file, settings.last_file);
        assert_eq!(parsed.last_folder, settings.last_folder);
        assert_eq!(parsed.recent_files, settings.recent_files);
    }

    #[test]
    fn parse_ignores_invalid_values_and_clamps_zoom() {
        let parsed = AppSettings::parse(
            "dark_editor=maybe\nword_wrap=false\npdf_zoom=-4\npaned_position=-2\n",
            true,
        );
        assert!(parsed.dark_editor);
        assert!(!parsed.word_wrap);
        assert!((parsed.pdf_zoom - MIN_PDF_ZOOM).abs() < f64::EPSILON);
        assert_eq!(parsed.paned_position, 0);
    }
}
