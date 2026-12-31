use super::helpers::*;
use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::diagnostics::Diagnostic;
use crate::file_load::FileLoadStep;
use crate::file_ops::{write_buffer_to_file, write_buffer_to_recovery_file};
use crate::i18n::tr;
use crate::menu::{menu_file_row, menu_separator};
use crate::open_queue::drain_open_files;
use crate::pdf_preview::PdfPreviewMsg;
use crate::recovery;
use crate::settings;
use relm4::adw::prelude::*;
use relm4::{ComponentController, ComponentSender, adw, gtk};
use sourceview5::prelude::*;

impl App {
    pub(super) fn process_file_load_tick(
        &mut self,
        generation: u64,
        sender: &ComponentSender<Self>,
    ) {
        let Some(mut loader) = self.file_loader.take() else {
            return;
        };
        let started = Instant::now();
        let mut finished = false;
        let mut failure = None;

        for _ in 0..FILE_LOAD_MAX_STEPS_PER_TICK {
            match loader.next_step() {
                Ok(FileLoadStep::Continue) => {}
                Ok(FileLoadStep::Validated) => self.begin_file_load(),
                Ok(FileLoadStep::Chunk(text)) => {
                    if self.file_load_restore_highlighting.is_some() {
                        let mut end = self.buffer.end_iter();
                        self.buffer.insert(&mut end, &text);
                    }
                }
                Ok(FileLoadStep::Finished) => {
                    finished = true;
                    break;
                }
                Err(err) => {
                    failure = Some(err);
                    break;
                }
            }
            if started.elapsed() >= Duration::from_millis(FILE_LOAD_TICK_BUDGET_MS) {
                break;
            }
        }

        let path = loader.path().to_path_buf();
        if let Some(err) = failure {
            let was_loading = self.file_load_restore_highlighting.is_some();
            self.finish_file_load();
            if was_loading {
                self.clear_buffer_irreversibly();
            }
            self.pending_open = None;
            self.report_file_open_error(&path, err);
            self.close_loading_dialog();
            return;
        }

        if finished {
            self.finish_file_open(&path, sender);
            return;
        }

        self.file_loader = Some(loader);
        schedule_file_load_tick(sender.clone(), generation);
    }

    pub(super) fn finish_file_open(&mut self, path: &Path, sender: &ComponentSender<Self>) {
        self.pending_open = None;
        self.file_loader = None;
        self.finish_file_load();
        if let Some(cancel) = self.compile_cancel.take() {
            cancel.cancel();
        }
        self.compile_gen = self.compile_gen.wrapping_add(1);
        self.is_compiling = false;
        self.buffer.set_modified(false);
        self.current_file = Some(path.to_path_buf());
        self.file_mtime = read_file_mtime(path);
        self.is_dirty = false;
        self.close_dirty.set(false);
        self.status_text = tr("Opened file");

        if self.file_tree.current_root().is_none()
            && let Some(parent) = path.parent()
        {
            self.file_tree.set_root_dir(parent.to_path_buf());
        }
        let path = path.to_path_buf();
        self.file_tree.set_active_file(Some(path.clone()));
        self.remember_recent_file(&path, sender);

        let pdf_path = path.with_extension("pdf");
        if pdf_path.exists() {
            self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
        }
        self.close_loading_dialog();
        if let Some(diagnostic) = self.pending_jump.take()
            && diagnostic.path == path
        {
            self.jump_to_line(diagnostic.line, diagnostic.column.unwrap_or(1));
        } else if let Some((restore_path, line, column)) = self.restore_cursor_for.clone()
            && restore_path == path
        {
            self.restore_cursor_for = None;
            self.jump_to_line(line, column);
        } else {
            self.focus_editor();
        }
    }

    pub(super) fn report_file_open_error(&mut self, _path: &Path, err: std::io::Error) {
        self.status_text = if err.kind() == std::io::ErrorKind::InvalidData {
            tr("Cannot open binary file as text")
        } else {
            format!("{}: {err}", tr("Failed to open file"))
        };
    }

    pub(super) fn begin_file_load(&mut self) {
        if self.file_load_restore_highlighting.is_some() {
            return;
        }
        let highlighting_enabled = self.buffer.is_highlight_syntax();
        self.buffer.set_highlight_syntax(false);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text("");
        self.file_load_restore_highlighting = Some(highlighting_enabled);
    }

    pub(super) fn finish_file_load(&mut self) {
        if let Some(highlighting_enabled) = self.file_load_restore_highlighting.take() {
            self.buffer.end_irreversible_action();
            self.buffer.set_highlight_syntax(highlighting_enabled);
        }
    }

    pub(super) fn clear_buffer_irreversibly(&mut self) {
        self.buffer.begin_irreversible_action();
        self.buffer.set_text("");
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
    }

    pub(super) fn run_pending_action(
        &mut self,
        action: PendingAction,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        match action {
            PendingAction::OpenDialog => self.show_open_dialog(sender, root),
            PendingAction::OpenFile(path) => sender.input(AppMsg::FileOpened(path)),
            PendingAction::CloseWindow => {
                self.allow_close.set(true);
                root.close();
            }
        }
    }

    pub(super) fn refresh_recent_menu(&self, sender: &ComponentSender<Self>) {
        while let Some(child) = self.recent_menu_box.first_child() {
            self.recent_menu_box.remove(&child);
        }
        let recent_files = self.settings.get().recent_files;
        let mut existing: Vec<String> = recent_files
            .iter()
            .filter(|path| Path::new(path).is_file())
            .cloned()
            .collect();
        if existing.len() != recent_files.len() {
            self.settings.update(|settings| {
                settings.recent_files = existing.clone();
            });
            self.settings.schedule_save();
        }
        existing.truncate(settings::MAX_RECENT_FILES);
        if existing.is_empty() {
            self.recent_menu_box.set_visible(false);
            return;
        }
        let recent_files = existing;
        let heading = gtk::Label::new(Some(&tr("Recent Files")));
        heading.add_css_class("dim-label");
        heading.add_css_class("caption");
        heading.set_halign(gtk::Align::Start);
        heading.set_margin_start(10);
        heading.set_margin_top(4);
        heading.set_margin_bottom(2);
        self.recent_menu_box.append(&heading);
        for recent in recent_files.iter().take(settings::MAX_RECENT_FILES) {
            let path = PathBuf::from(recent);
            let label = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| recent.clone());
            self.recent_menu_box
                .append(&menu_file_row(&label, path, sender.clone()));
        }
        self.recent_menu_box.append(&menu_separator());
        self.recent_menu_box.set_visible(true);
    }

    pub(super) fn remember_recent_file(&mut self, path: &Path, sender: &ComponentSender<Self>) {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let path_string = canonical.to_string_lossy().into_owned();
        let folder = canonical
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned());
        self.settings.update(|settings| {
            settings.last_file = path_string.clone();
            if let Some(folder) = &folder {
                settings.last_folder = folder.clone();
            }
            settings.recent_files.retain(|item| item != &path_string);
            settings.recent_files.insert(0, path_string.clone());
            settings.recent_files.truncate(settings::MAX_RECENT_FILES);
        });
        self.settings.save_now();
        self.refresh_recent_menu(sender);
    }

    pub(super) fn auto_save_to_path(&mut self, path: PathBuf) {
        if let (Some(known), Some(current)) = (self.file_mtime, read_file_mtime(&path))
            && file_mtime_is_newer(current, known)
        {
            let _ = self.write_recovery_snapshot(Some(&path));
            self.status_text = tr("File changed on disk; recovery snapshot saved");
            return;
        }
        if write_buffer_to_file(&self.buffer, &path).is_ok() {
            self.buffer.set_modified(false);
            self.is_dirty = false;
            self.close_dirty.set(false);
            self.file_mtime = read_file_mtime(&path);
            self.status_text = tr("Auto-saved");
            recovery::clear();
        } else {
            let _ = self.write_recovery_snapshot(Some(&path));
        }
    }

    pub(super) fn write_recovery_snapshot(&self, original_path: Option<&Path>) -> bool {
        let Some(content_path) = recovery::content_path() else {
            return false;
        };
        if write_buffer_to_recovery_file(&self.buffer, &content_path).is_err() {
            return false;
        }
        recovery::restrict_file_permissions(&content_path);
        recovery::write_meta(original_path).is_ok()
    }

    pub(super) fn recover_document(&mut self, content_path: &Path, original_path: Option<PathBuf>) {
        let Ok(contents) = fs::read_to_string(content_path) else {
            recovery::clear();
            return;
        };
        self.clear_buffer_irreversibly();
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(&contents);
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(true);
        self.is_dirty = true;
        self.close_dirty.set(true);
        self.current_file = original_path.clone();
        self.file_mtime = original_path.as_deref().and_then(read_file_mtime);
        if let Some(path) = original_path {
            if self.file_tree.current_root().is_none()
                && let Some(parent) = path.parent()
            {
                self.file_tree.set_root_dir(parent.to_path_buf());
            }
            self.file_tree.set_active_file(Some(path));
        }
        self.status_text = tr("Recovered unsaved document");
        self.restore_cursor_for = None;
        self.focus_editor();
    }

    pub(super) fn restore_session_file(&mut self, sender: &ComponentSender<Self>) {
        if let Some(path) = drain_open_files().into_iter().find(|path| path.is_file()) {
            sender.input(AppMsg::FileOpened(path));
            return;
        }
        let settings = self.settings.get();
        let mut candidates = Vec::new();
        if !settings.last_file.is_empty() {
            candidates.push(PathBuf::from(settings.last_file));
        }
        for recent in settings.recent_files {
            let path = PathBuf::from(recent);
            if !candidates.iter().any(|candidate| candidate == &path) {
                candidates.push(path);
            }
        }
        if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
            sender.input(AppMsg::FileOpened(path));
        }
    }

    pub(super) fn resolve_diagnostic_path(&self, diagnostic: &Diagnostic) -> Option<PathBuf> {
        let candidate = if diagnostic.path.is_absolute() {
            diagnostic.path.clone()
        } else {
            let base = self
                .current_file
                .as_ref()
                .and_then(|path| path.parent())
                .map(Path::to_path_buf)
                .or_else(|| self.file_tree.current_root())
                .unwrap_or_else(|| PathBuf::from("."));
            base.join(&diagnostic.path)
        };
        if candidate.is_file() {
            return Some(
                candidate
                    .canonicalize()
                    .unwrap_or_else(|_| candidate.clone()),
            );
        }
        None
    }

    pub(super) fn open_diagnostic(
        &mut self,
        mut diagnostic: Diagnostic,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let Some(path) = self.resolve_diagnostic_path(&diagnostic) else {
            self.status_text = tr("Diagnostic file not found");
            return;
        };
        diagnostic.path = path.clone();
        let current = self
            .current_file
            .as_ref()
            .map(|current| current.canonicalize().unwrap_or_else(|_| current.clone()));
        if current.as_deref() == Some(path.as_path()) {
            self.jump_to_line(diagnostic.line, diagnostic.column.unwrap_or(1));
            return;
        }
        self.pending_jump = Some(diagnostic);
        if self.is_dirty {
            self.confirm_unsaved_changes(PendingAction::OpenFile(path), sender, root);
        } else {
            sender.input(AppMsg::FileOpened(path));
        }
    }

    pub(super) fn jump_to_line(&mut self, line: usize, column: usize) {
        let line_index = line.saturating_sub(1).min(i32::MAX as usize) as i32;
        let Some(mut iter) = self.buffer.iter_at_line(line_index) else {
            return;
        };
        iter.set_line_offset(0);
        let mut line_end = iter;
        line_end.forward_to_line_end();
        let line_text = self.buffer.text(&iter, &line_end, true);
        for _ in 0..char_steps_for_byte_column(&line_text, column) {
            if !iter.forward_char() {
                break;
            }
        }
        self.buffer.place_cursor(&iter);
        if let Some(view) = &self.source_view {
            view.scroll_to_iter(&mut iter, 0.1, false, 0.0, 0.0);
        }
        self.focus_editor();
    }

    pub(super) fn save_to_path(&mut self, path: PathBuf) -> bool {
        match write_buffer_to_file(&self.buffer, &path) {
            Ok(()) => {
                let file_changed = self.current_file.as_ref() != Some(&path);
                self.buffer.set_modified(false);
                self.current_file = Some(path.clone());
                self.file_mtime = read_file_mtime(&path);
                self.is_dirty = false;
                self.close_dirty.set(false);
                self.status_text = tr("Saved");
                recovery::clear();
                if file_changed {
                    if self.file_tree.current_root().is_none()
                        && let Some(parent) = path.parent()
                    {
                        self.file_tree.set_root_dir(parent.to_path_buf());
                    }
                    self.file_tree.set_active_file(Some(path));
                }
                true
            }
            Err(err) => {
                self.status_text = format!("{}: {err}", tr("Failed to save file"));
                false
            }
        }
    }
}
