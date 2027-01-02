use super::helpers::*;
use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::writer::{WriteOutcome, WriteRequest};
use crate::diagnostics::Diagnostic;
use crate::file_load::FileLoadStep;
use crate::i18n::tr;
use crate::open_queue::{drain_open_files, select_open_path};
use crate::pdf_preview::PdfPreviewMsg;
use crate::safe_send::SafeSender;
use crate::settings;
use relm4::adw::prelude::*;
use relm4::gtk::{gio, glib};
use relm4::{ComponentController, ComponentSender, adw};
use sourceview5::prelude::*;

const EXTERNAL_CHANGE_DEBOUNCE_MS: u64 = 350;
const NEW_DOCUMENT_TEMPLATE: &str =
    "\\documentclass{article}\n\n\\begin{document}\n\n\\mbox{}\n\n\\end{document}\n";

fn recent_file_label(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .map(|folder| folder.to_string_lossy().into_owned())
        .filter(|folder| !folder.is_empty());
    match parent {
        Some(folder) => format!("{name} — {folder}"),
        None => name,
    }
}

fn remember_recent_entry(settings: &mut settings::AppSettings, path_string: &str) {
    settings.last_file = path_string.to_string();
    settings.recent_files.retain(|item| item != path_string);
    settings.recent_files.insert(0, path_string.to_string());
    settings.recent_files.truncate(settings::MAX_RECENT_FILES);
}

fn pdf_is_older_than_sources<'a>(
    pdf_path: &Path,
    sources: impl IntoIterator<Item = &'a PathBuf>,
) -> bool {
    let Ok(pdf_time) = fs::metadata(pdf_path).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    sources.into_iter().any(|source| {
        fs::metadata(source)
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|source_time| pdf_time < source_time)
    })
}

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
            self.suppress_modified_notify.set(false);
            self.pending_open = None;
            self.report_file_open_error(&path, err);
            self.close_loading_dialog();
            return;
        }

        if finished {
            self.finish_file_open(&path, sender);
            self.schedule_outline_update(sender);
            self.schedule_project_index_refresh(sender);
            return;
        }

        self.file_loader = Some(loader);
        schedule_file_load_tick(sender.clone(), generation);
    }

    pub(super) fn finish_file_open(&mut self, path: &Path, sender: &ComponentSender<Self>) {
        self.dismiss_external_conflict_dialog();
        self.pending_open = None;
        self.file_loader = None;
        self.cancel_synctex();
        self.finish_file_load();
        self.settings.save_now();
        if let Some(cancel) = self.compile_cancel.take() {
            cancel.cancel();
        }
        self.compile_gen = self.compile_gen.wrapping_add(1);
        self.is_compiling = false;
        self.compile_master = None;
        self.primary_menu.set_compiling(false);
        self.buffer.set_modified(false);
        self.suppress_modified_notify.set(false);
        self.current_file = Some(path.to_path_buf());
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.current_file_key = Some(canonical.to_string_lossy().into_owned());
        self.file_stamp = read_file_stamp(path);
        self.install_file_monitor(path, sender);
        self.is_dirty = false;
        self.close_dirty.set(false);
        self.status_text = tr("Opened file");

        if self.file_tree.current_root().is_none()
            && let Some(parent) = path.parent()
        {
            self.settings.update(|settings| {
                settings.last_folder = parent.to_string_lossy().into_owned();
            });
            self.file_tree.set_root_dir(parent.to_path_buf());
        }
        let path = path.to_path_buf();
        self.file_tree.set_active_file(Some(path.clone()));
        self.remember_recent_file(&path);

        let master = self.master_document_for(&path);
        let pdf_path = master.with_extension("pdf");
        let stale = pdf_path.is_file() && pdf_is_older_than_sources(&pdf_path, [&path, &master]);
        self.set_pdf_stale(stale);
        if pdf_path.exists() {
            self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
        }
        self.close_loading_dialog();
        let key = self.current_file_key.clone();
        let saved_cursor = key
            .as_deref()
            .and_then(|key| self.settings.cursor_position(key));
        if let Some(diagnostic) = self.pending_jump.take()
            && diagnostic.path == path
        {
            self.jump_to_line(diagnostic.line, diagnostic.column.unwrap_or(1));
        } else if let Some((line, column)) = saved_cursor {
            if self
                .restore_cursor_for
                .as_ref()
                .is_some_and(|(restore_path, _, _)| {
                    restore_path
                        .canonicalize()
                        .unwrap_or_else(|_| restore_path.clone())
                        == canonical
                })
            {
                self.restore_cursor_for = None;
            }
            self.jump_to_line(line, column);
        } else if let Some((restore_path, line, column)) = self.restore_cursor_for.clone()
            && restore_path == path
        {
            self.restore_cursor_for = None;
            self.jump_to_line(line, column);
        } else {
            self.focus_editor();
        }
    }

    pub(super) fn store_current_cursor(&self, line: usize, column: usize) {
        if let Some(key) = self.current_file_key.as_deref() {
            self.settings
                .update(|settings| settings.set_cursor_position(key, line, column));
        }
    }

    pub(super) fn set_pdf_stale(&mut self, stale: bool) {
        if self.pdf_stale == stale {
            return;
        }
        self.pdf_stale = stale;
        self.pdf_preview.emit(PdfPreviewMsg::SetStale(stale));
    }

    pub(super) fn project_root_for(&self, current: &Path) -> PathBuf {
        let canonical_current = current
            .canonicalize()
            .unwrap_or_else(|_| current.to_path_buf());
        if let Some(root) = self.file_tree.current_root() {
            let canonical_root = root.canonicalize().unwrap_or(root);
            if canonical_current.starts_with(&canonical_root) {
                return canonical_root;
            }
        }
        canonical_current
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub(super) fn master_document_for(&self, current: &Path) -> PathBuf {
        let root = self.project_root_for(current);
        let override_document = self.settings.main_document();
        self.master_cache
            .borrow_mut()
            .resolve(&root, &override_document, current)
    }

    pub(super) fn compile_target_for(&self, source: &Path) -> PathBuf {
        self.master_document_for(source)
    }

    pub(super) fn use_current_as_main_document(&mut self) {
        let Some(path) = self.current_file.clone() else {
            self.set_status_with_toast(tr("Save the file before choosing it as main document"));
            return;
        };
        let canonical = path.canonicalize().unwrap_or(path);
        let filename = canonical
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| canonical.display().to_string());
        let path_string = canonical.to_string_lossy().into_owned();
        self.settings.update(|settings| {
            settings.main_document = path_string;
        });
        self.settings.save_now();
        self.master_cache.borrow_mut().clear();
        self.set_status_with_toast(format!("{} {filename}", tr("Main document:")));
    }

    pub(super) fn clear_main_document(&mut self) {
        self.settings
            .update(|settings| settings.main_document.clear());
        self.settings.save_now();
        self.master_cache.borrow_mut().clear();
        self.set_status_with_toast(tr("Using automatic main document"));
    }

    pub(super) fn report_file_open_error(&mut self, _path: &Path, err: std::io::Error) {
        let message = if err.kind() == std::io::ErrorKind::InvalidData {
            tr("Cannot open binary file as text")
        } else {
            format!("{}: {err}", tr("Failed to open file"))
        };
        self.set_status_with_toast(message);
    }

    pub(super) fn begin_file_load(&mut self) {
        if self.file_load_restore_highlighting.is_some() {
            return;
        }
        self.suppress_modified_notify.set(true);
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

    pub(super) fn create_new_document(&mut self, sender: &ComponentSender<Self>) {
        self.finish_file_load();
        self.file_loader = None;
        self.open_generation = self.open_generation.wrapping_add(1);
        self.pending_open = None;
        self.close_loading_dialog();

        self.cancel_synctex();
        if let Some(cancel) = self.compile_cancel.take() {
            cancel.cancel();
        }
        self.compile_gen = self.compile_gen.wrapping_add(1);
        self.is_compiling = false;
        self.compile_master = None;
        self.primary_menu.set_compiling(false);

        self.dismiss_active_modal();
        self.dismiss_external_conflict_dialog();
        self.pending_external_conflict = None;
        self.external_conflict_dialog = None;
        self.external_conflict_generation = self.external_conflict_generation.wrapping_add(1);
        self.cancel_file_monitor();
        self.pending_jump = None;
        self.restore_cursor_for = None;
        self.pending_action = None;
        self.pending_push = None;
        self.compile_after_save = false;
        self.pending_saves.clear();
        self.auto_save_in_flight = false;

        if let Some(previous) = self.current_file.clone() {
            recovery::clear_document(Some(&previous));
        } else {
            recovery::clear_document(None);
        }
        self.current_file = None;
        self.current_file_key = None;
        self.file_stamp = None;

        self.suppress_modified_notify.set(true);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(NEW_DOCUMENT_TEMPLATE);
        self.buffer.end_irreversible_action();
        if let Some(cursor) = self.buffer.iter_at_line(4) {
            self.buffer.place_cursor(&cursor);
        }
        self.buffer.set_modified(false);
        self.suppress_modified_notify.set(false);
        self.is_dirty = false;
        self.close_dirty.set(false);

        self.file_tree.set_active_file(None);
        if let Some(find_bar) = &self.find_bar {
            find_bar.close();
        }
        if let Some(completion) = &self.latex_completion {
            completion.close();
        }
        if let Some(toolbar) = &self.selection_toolbar {
            toolbar.hide();
        }
        self.set_pdf_stale(false);
        self.pdf_preview.emit(PdfPreviewMsg::Clear);
        self.pdf_page_count = 0;
        self.status_text = tr("New document");
        let (line, column) = cursor_line_col(&self.buffer);
        self.cursor_line = line;
        self.cursor_col = column;
        self.focus_editor();
        sender.send_or_ignore(AppMsg::ScheduleWordCount);
        self.schedule_outline_update(sender);
        self.schedule_project_index_refresh(sender);
    }

    pub(super) fn run_pending_action(
        &mut self,
        action: PendingAction,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        match action {
            PendingAction::NewDocument => self.create_new_document(sender),
            PendingAction::OpenDialog => self.show_open_dialog(sender, root),
            PendingAction::OpenFile(path) => sender.send_or_ignore(AppMsg::FileOpened(path)),
            PendingAction::CloseWindow => {
                self.allow_close.set(true);
                root.close();
            }
        }
    }

    pub(super) fn request_open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        multiple_message: &str,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let Some(selection) = select_open_path(paths) else {
            return;
        };
        if selection.multiple {
            self.show_toast(multiple_message);
        }
        self.request_open_path(selection.path, sender, root);
    }

    pub(super) fn request_open_path(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if self.current_file.as_ref() != Some(&path) {
            self.settings.save_now();
        }
        if path.is_dir() {
            sender.send_or_ignore(AppMsg::FolderOpened(path));
        } else if self.current_file.as_ref() == Some(&path) {
            self.focus_editor();
        } else if self.is_dirty {
            self.confirm_unsaved_changes(PendingAction::OpenFile(path), sender, root);
        } else {
            sender.send_or_ignore(AppMsg::FileOpened(path));
        }
    }

    fn cancel_file_monitor(&mut self) {
        if let Some(monitor) = self.file_monitor.take() {
            monitor.cancel();
        }
    }

    fn install_file_monitor(&mut self, path: &Path, sender: &ComponentSender<Self>) {
        self.cancel_file_monitor();
        let Some(parent) = path.parent() else {
            return;
        };
        let Some(file_name) = path.file_name().map(|name| name.to_os_string()) else {
            return;
        };
        let monitor = match gio::File::for_path(parent)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => monitor,
            Err(_) => return,
        };
        let event_path = path.to_path_buf();
        let monitor_sender = sender.clone();
        monitor.connect_changed(move |_, file, other_file, event| {
            use gio::FileMonitorEvent::{
                Changed, ChangesDoneHint, Created, Deleted, Moved, MovedIn, MovedOut, Renamed,
            };
            if !matches!(
                event,
                Changed
                    | ChangesDoneHint
                    | Deleted
                    | Created
                    | Moved
                    | Renamed
                    | MovedIn
                    | MovedOut
            ) {
                return;
            }
            let target_name = file_name.as_os_str();
            let file_path = file.path();
            let other_path = other_file.and_then(|file| file.path());
            let matches_file = file_path
                .as_ref()
                .is_some_and(|path| path.file_name().is_some_and(|name| name == target_name));
            let matches_other = other_path
                .as_ref()
                .is_some_and(|path| path.file_name().is_some_and(|name| name == target_name));
            if matches_file || matches_other {
                monitor_sender.send_or_ignore(AppMsg::FileMonitorEvent(event_path.clone()));
            } else if file_path
                .as_deref()
                .is_some_and(super::master::is_tex_source)
                || other_path
                    .as_deref()
                    .is_some_and(super::master::is_tex_source)
            {
                monitor_sender.send_or_ignore(AppMsg::MasterCacheInvalidated);
            }
        });
        self.file_monitor = Some(monitor);
    }

    pub(super) fn handle_file_monitor_event(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        if self.current_file.as_deref() != Some(path.as_path()) || self.pending_open.is_some() {
            return;
        }
        self.master_cache.borrow_mut().clear();
        self.external_check_generation = self.external_check_generation.wrapping_add(1);
        let generation = self.external_check_generation;
        let delayed_sender = sender.clone();
        glib::timeout_add_local_once(
            Duration::from_millis(EXTERNAL_CHANGE_DEBOUNCE_MS),
            move || {
                delayed_sender.send_or_ignore(AppMsg::DelayedExternalCheck { generation, path });
            },
        );
    }

    pub(super) fn handle_delayed_external_check(
        &mut self,
        generation: u64,
        path: PathBuf,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if generation != self.external_check_generation {
            return;
        }
        if self.current_file.as_deref() != Some(path.as_path()) || self.pending_open.is_some() {
            return;
        }
        if self.external_changed_path_for(&path).is_none() {
            return;
        }
        if !root.is_active() {
            self.status_text = tr("File changed on disk");
            return;
        }
        self.show_external_conflict(path, ExternalConflictIntent::Review, sender, root);
    }

    pub(super) fn check_external_file_on_activation(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let Some(path) = self
            .current_file
            .clone()
            .and_then(|path| self.external_changed_path_for(&path))
        else {
            return;
        };
        self.show_external_conflict(path, ExternalConflictIntent::Review, sender, root);
    }

    pub(super) fn external_changed_path_for(&self, path: &Path) -> Option<PathBuf> {
        if self.current_file.as_deref() != Some(path) || self.pending_open.is_some() {
            return None;
        }
        if self.pending_saves.values().any(|kind| {
            matches!(
                kind,
                PendingSaveKind::Explicit(_) | PendingSaveKind::AutoSave
            )
        }) {
            return None;
        }
        let known = self.file_stamp?;
        file_stamp_changed(read_file_stamp(path), known).then(|| path.to_path_buf())
    }

    pub(super) fn refresh_recent_menu(&self) {
        let recent_files = self.settings.recent_files();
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
        let entries: Vec<(String, String)> = existing
            .iter()
            .map(|recent| (recent_file_label(Path::new(recent)), recent.clone()))
            .collect();
        self.primary_menu.set_recent_files(&entries);
    }

    pub(super) fn remember_recent_file(&mut self, path: &Path) {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let path_string = canonical.to_string_lossy().into_owned();
        self.settings
            .update(|settings| remember_recent_entry(settings, &path_string));
        self.settings.save_now();
        self.refresh_recent_menu();
    }

    fn buffer_snapshot(&self) -> String {
        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.buffer.text(&start, &end, true).to_string()
    }

    fn submit_write_request(
        &mut self,
        request: WriteRequest,
        sender: &ComponentSender<Self>,
    ) -> Option<u64> {
        let id = self.write_worker.borrow().submit(request)?;
        self.write_worker.borrow().schedule_poll(sender.clone());
        Some(id)
    }

    pub(super) fn start_auto_save(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let revision = self.content_revision.get();
        if let Some(path) = self.current_file.clone() {
            if let Some(changed_path) = self.external_changed_path_for(&path) {
                let text = self.buffer_snapshot();
                if let Some(id) = self.submit_write_request(
                    WriteRequest::Recovery {
                        original_path: Some(changed_path.clone()),
                        text,
                    },
                    sender,
                ) {
                    self.pending_saves.insert(
                        id,
                        PendingSaveKind::Recovery {
                            revision,
                            notify_status: false,
                        },
                    );
                    self.auto_save_in_flight = true;
                    self.status_text = tr("File changed on disk; recovery snapshot saved");
                    if root.is_active() {
                        self.show_external_conflict(
                            changed_path,
                            ExternalConflictIntent::Review,
                            sender,
                            root,
                        );
                    }
                } else {
                    self.set_status_with_toast(tr("Failed to save file"));
                }
                return;
            }
            let text = self.buffer_snapshot();
            if let Some(id) = self.submit_write_request(
                WriteRequest::AutoSave {
                    path,
                    text,
                    revision,
                },
                sender,
            ) {
                self.pending_saves.insert(id, PendingSaveKind::AutoSave);
                self.auto_save_in_flight = true;
            } else {
                self.set_status_with_toast(tr("Failed to save file"));
            }
        } else {
            let text = self.buffer_snapshot();
            if let Some(id) = self.submit_write_request(
                WriteRequest::Recovery {
                    original_path: None,
                    text,
                },
                sender,
            ) {
                self.pending_saves.insert(
                    id,
                    PendingSaveKind::Recovery {
                        revision,
                        notify_status: true,
                    },
                );
                self.auto_save_in_flight = true;
            }
        }
    }

    pub(super) fn request_explicit_save(
        &mut self,
        request: ExplicitSaveRequest,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) -> SaveRequestResult {
        if self.external_changed_path_for(&request.path).is_some() {
            self.show_external_conflict(
                request.path.clone(),
                ExternalConflictIntent::Save(request),
                sender,
                root,
            );
            return SaveRequestResult::Conflict;
        }
        self.submit_explicit_save(request, false, sender)
    }

    fn submit_explicit_save(
        &mut self,
        request: ExplicitSaveRequest,
        backup_before_write: bool,
        sender: &ComponentSender<Self>,
    ) -> SaveRequestResult {
        let revision = self.content_revision.get();
        let text = self.buffer_snapshot();
        let Some(id) = self.submit_write_request(
            WriteRequest::Explicit {
                path: request.path,
                text,
                backup_before_write,
            },
            sender,
        ) else {
            self.set_status_with_toast(tr("Failed to save file"));
            return SaveRequestResult::Failed;
        };
        self.pending_saves.insert(
            id,
            PendingSaveKind::Explicit(PendingExplicitSave {
                revision,
                remember_recent: request.remember_recent,
                pending_action: request.pending_action,
                compile_after_save: request.compile_after_save,
                push_after_save: request.push_after_save,
            }),
        );
        self.status_text = tr("Saving…");
        SaveRequestResult::Submitted
    }

    pub(super) fn handle_write_finished(
        &mut self,
        outcome: WriteOutcome,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        match outcome {
            WriteOutcome::Explicit { id, path, result } => {
                let Some(PendingSaveKind::Explicit(context)) = self.pending_saves.remove(&id)
                else {
                    return;
                };
                match result {
                    Ok(modified) => {
                        let file_changed = self.current_file.as_ref() != Some(&path);
                        if file_changed {
                            if let Some(previous) = self.current_file.as_ref() {
                                recovery::clear_document(Some(previous));
                            } else {
                                recovery::clear_document(None);
                            }
                        }
                        self.current_file = Some(path.clone());
                        self.file_stamp = modified;
                        self.master_cache.borrow_mut().clear();
                        let revision_matches = self.content_revision.get() == context.revision;
                        if revision_matches {
                            self.buffer.set_modified(false);
                            self.is_dirty = false;
                            self.close_dirty.set(false);
                        }
                        self.status_text = tr("Saved");
                        if context.remember_recent {
                            self.remember_recent_file(&path);
                        }
                        self.schedule_project_index_refresh(sender);
                        if file_changed {
                            self.install_file_monitor(&path, sender);
                            if self.file_tree.current_root().is_none()
                                && let Some(parent) = path.parent()
                            {
                                self.settings.update(|settings| {
                                    settings.last_folder = parent.to_string_lossy().into_owned();
                                });
                                self.settings.schedule_save();
                                self.file_tree.set_root_dir(parent.to_path_buf());
                            }
                            self.file_tree.set_active_file(Some(path.clone()));
                            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
                            self.current_file_key = Some(canonical.to_string_lossy().into_owned());
                            let (line, column) = cursor_line_col(&self.buffer);
                            self.store_current_cursor(line, column);
                        }
                        if revision_matches {
                            if context.compile_after_save {
                                if let Some(cancel) = self.compile_cancel.take() {
                                    cancel.cancel();
                                }
                                let target = self.compile_target_for(&path);
                                self.start_compile(target, sender);
                            }
                            if let Some(action) = context.pending_action {
                                self.run_pending_action(action, sender, root);
                            }
                            if let Some(push) = context.push_after_save {
                                self.start_git_op(
                                    GitTaskKind::Push,
                                    sender,
                                    root,
                                    &tr("Pushing changes…"),
                                    Some(push.message),
                                    push.paths,
                                );
                            }
                        } else if self.is_dirty {
                            sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                        }
                    }
                    Err(err) => {
                        self.set_status_with_toast(format!("{}: {err}", tr("Failed to save file")));
                    }
                }
            }
            WriteOutcome::AutoSave {
                id,
                path,
                revision,
                result,
            } => {
                if !matches!(
                    self.pending_saves.remove(&id),
                    Some(PendingSaveKind::AutoSave)
                ) {
                    return;
                }
                self.auto_save_in_flight = false;
                match result {
                    Ok(modified) => {
                        if self.current_file.as_ref() == Some(&path) {
                            self.file_stamp = modified;
                            if self.content_revision.get() == revision {
                                self.buffer.set_modified(false);
                                self.is_dirty = false;
                                self.close_dirty.set(false);
                                self.status_text = tr("Auto-saved");
                            } else if self.is_dirty {
                                sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                            }
                        } else if self.is_dirty {
                            sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                        }
                    }
                    Err(_) => {
                        self.set_status_with_toast(tr("Auto-save failed; recovery snapshot saved"));
                        if self.content_revision.get() != revision {
                            sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                        }
                    }
                }
            }
            WriteOutcome::Recovery { id, success } => {
                let Some(PendingSaveKind::Recovery {
                    revision,
                    notify_status,
                }) = self.pending_saves.remove(&id)
                else {
                    if success && self.current_file.is_none() && !self.is_dirty {
                        recovery::clear_document(None);
                    }
                    return;
                };
                self.auto_save_in_flight = false;
                if success && notify_status {
                    self.status_text = tr("Recovery snapshot saved");
                }
                if self.content_revision.get() != revision && self.is_dirty {
                    sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                }
            }
        }
    }

    pub(super) fn recover_document(
        &mut self,
        content_path: PathBuf,
        original_path: Option<PathBuf>,
        sender: &ComponentSender<Self>,
    ) {
        let content_path_for_message = content_path.clone();
        sender.spawn_oneshot_command(move || {
            let result = fs::read_to_string(&content_path).map_err(|err| err.to_string());
            AppCmdMsg::RecoveryLoaded {
                content_path: content_path_for_message,
                original_path,
                result,
            }
        });
    }

    pub(super) fn apply_recovered_document(
        &mut self,
        contents: String,
        original_path: Option<PathBuf>,
        sender: &ComponentSender<Self>,
    ) {
        self.clear_buffer_irreversibly();
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(&contents);
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(true);
        self.is_dirty = true;
        self.close_dirty.set(true);
        self.current_file = original_path.clone();
        self.file_stamp = original_path.as_deref().and_then(read_file_stamp);
        if let Some(path) = original_path {
            self.install_file_monitor(&path, sender);
            if self.file_tree.current_root().is_none()
                && let Some(parent) = path.parent()
            {
                self.settings.update(|settings| {
                    settings.last_folder = parent.to_string_lossy().into_owned();
                });
                self.settings.schedule_save();
                self.file_tree.set_root_dir(parent.to_path_buf());
            }
            self.file_tree.set_active_file(Some(path));
        } else {
            self.cancel_file_monitor();
        }
        self.status_text = tr("Recovered unsaved document");
        self.restore_cursor_for = None;
        self.focus_editor();
    }

    pub(super) fn handle_external_conflict_response(
        &mut self,
        generation: u64,
        choice: ExternalConflictChoice,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if self
            .pending_external_conflict
            .as_ref()
            .is_none_or(|conflict| conflict.generation != generation)
        {
            return;
        }
        let Some(conflict) = self.pending_external_conflict.take() else {
            return;
        };
        self.external_conflict_dialog = None;
        if self.current_file.as_ref() != Some(&conflict.path) {
            return;
        }
        match choice {
            ExternalConflictChoice::Reload => {
                if !conflict.path.is_file() {
                    self.set_status_with_toast(tr("File not found"));
                    return;
                }
                recovery::clear_document(Some(&conflict.path));
                sender.send_or_ignore(AppMsg::FileOpened(conflict.path));
            }
            ExternalConflictChoice::Overwrite => {
                let request = match conflict.intent {
                    ExternalConflictIntent::Save(request) => request,
                    ExternalConflictIntent::Review => ExplicitSaveRequest {
                        path: conflict.path.clone(),
                        remember_recent: false,
                        pending_action: None,
                        compile_after_save: false,
                        push_after_save: None,
                    },
                };
                let _ = self.submit_explicit_save(request, true, sender);
            }
            ExternalConflictChoice::SaveCopy => {
                match conflict.intent {
                    ExternalConflictIntent::Save(request) => {
                        self.pending_action = request.pending_action;
                        self.pending_push = request.push_after_save;
                        self.compile_after_save = request.compile_after_save;
                    }
                    ExternalConflictIntent::Review => {
                        self.pending_action = None;
                        self.pending_push = None;
                        self.compile_after_save = false;
                    }
                }
                sender.send_or_ignore(AppMsg::SaveAsDialog);
            }
            ExternalConflictChoice::Cancel => {
                self.status_text = tr("File changed on disk");
            }
        }
        let _ = root;
    }

    pub(super) fn restore_session_file(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let queued = drain_open_files();
        if !queued.is_empty() {
            self.request_open_paths(
                queued,
                &tr("Only the first opened item was loaded"),
                sender,
                root,
            );
            return;
        }
        let mut candidates = Vec::new();
        let last_file = self.settings.last_file();
        if !last_file.is_empty() {
            candidates.push(PathBuf::from(last_file));
        }
        for recent in self.settings.recent_files() {
            let path = PathBuf::from(recent);
            if !candidates.iter().any(|candidate| candidate == &path) {
                candidates.push(path);
            }
        }
        if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
            self.request_open_path(path, sender, root);
        }
    }

    pub(super) fn resolve_diagnostic_path(&self, diagnostic: &Diagnostic) -> Option<PathBuf> {
        let candidate = if diagnostic.path.is_absolute() {
            diagnostic.path.clone()
        } else {
            let base = self
                .compile_master
                .as_ref()
                .and_then(|path| path.parent())
                .map(Path::to_path_buf)
                .or_else(|| {
                    self.current_file
                        .as_ref()
                        .map(|current| self.master_document_for(current))
                        .and_then(|master| master.parent().map(Path::to_path_buf))
                })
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
            self.set_status_with_toast(tr("Diagnostic file not found"));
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
        self.request_open_path(path, sender, root);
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
    pub(super) fn handle_new_document_request(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if self.file_dialog.is_some() || self.unsaved_prompt_open {
            return;
        }
        self.dismiss_active_modal();
        if self.is_dirty {
            self.confirm_unsaved_changes(PendingAction::NewDocument, sender, root);
        } else {
            self.create_new_document(sender);
        }
    }

    pub(super) fn handle_open_dialog_request(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        self.dismiss_active_modal();
        if self.is_dirty {
            self.confirm_unsaved_changes(PendingAction::OpenDialog, sender, root);
            return;
        }
        self.show_open_dialog(sender, root);
    }

    pub(super) fn handle_file_opened(&mut self, path: PathBuf, sender: &ComponentSender<Self>) {
        if path.is_dir() {
            let folder_sender = sender.clone();
            glib::idle_add_local_once(move || {
                folder_sender.send_or_ignore(AppMsg::FolderOpened(path));
            });
            return;
        }
        if self.file_load_restore_highlighting.is_some() {
            self.finish_file_load();
            self.clear_buffer_irreversibly();
            self.suppress_modified_notify.set(false);
        }
        self.file_loader = None;
        self.open_generation = self.open_generation.wrapping_add(1);
        let generation = self.open_generation;
        self.pending_open = Some(generation);
        self.close_loading_dialog();
        self.status_text = tr("Opening file…");

        match PendingFileLoad::open(path.clone()) {
            Ok(loader) => {
                self.file_loader = Some(loader);
                schedule_file_load_tick(sender.clone(), generation);
            }
            Err(err) => {
                self.pending_open = None;
                self.report_file_open_error(&path, err);
            }
        }

        let loading_sender = sender.clone();
        glib::timeout_add_local_once(Duration::from_millis(OPEN_LOADING_DELAY_MS), move || {
            loading_sender.send_or_ignore(AppMsg::ShowLoading(generation, path));
        });
    }

    pub(super) fn handle_save_request(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if let Some(path) = self.current_file.clone() {
            let request = ExplicitSaveRequest {
                path,
                remember_recent: false,
                pending_action: None,
                compile_after_save: self.compile_on_save,
                push_after_save: None,
            };
            let _ = self.request_explicit_save(request, sender, root);
        } else {
            self.compile_after_save = self.compile_on_save;
            sender.send_or_ignore(AppMsg::SaveAsDialog);
        }
    }

    pub(super) fn handle_save_as_cancelled(&mut self) {
        self.pending_action = None;
        self.pending_push = None;
        self.pending_jump = None;
        self.compile_after_save = false;
    }

    pub(super) fn handle_file_saved(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let pending = self.pending_action.take();
        let compile_after = self.compile_after_save;
        self.compile_after_save = false;
        let request = ExplicitSaveRequest {
            path,
            remember_recent: true,
            pending_action: pending,
            compile_after_save: compile_after,
            push_after_save: self.pending_push.take(),
        };
        let _ = self.request_explicit_save(request, sender, root);
    }

    pub(super) fn handle_tree_file_clicked(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let is_pdf = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if is_pdf {
            self.pdf_preview.emit(PdfPreviewMsg::LoadIfNeeded(path));
        } else if is_binary_file(&path) {
            let file = gio::File::for_path(&path);
            let launcher = gtk::FileLauncher::new(Some(&file));
            launcher.launch(Some(root), gio::Cancellable::NONE, |_| {});
        } else {
            self.request_open_path(path, sender, root);
        }
    }

    pub(super) fn handle_open_recent(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if !path.is_file() {
            self.set_status_with_toast(tr("File not found"));
            return;
        }
        self.request_open_path(path, sender, root);
    }

    pub(super) fn handle_recovery_response(
        &mut self,
        recover: bool,
        content_path: PathBuf,
        original_path: Option<PathBuf>,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if recover {
            self.recover_document(content_path, original_path, sender);
        } else {
            recovery::clear_document(original_path.as_deref());
            if !self.show_next_recovery_dialog(sender, root)
                && self.pending_open.is_none()
                && self.current_file.is_none()
            {
                self.restore_session_file(sender, root);
            }
        }
    }

    pub(super) fn handle_folder_opened(&mut self, dir: PathBuf, sender: &ComponentSender<Self>) {
        trace_folder(&format!("open start: {}", dir.display()));
        let folder_string = dir.to_string_lossy().into_owned();
        self.settings
            .update(|settings| settings.last_folder = folder_string);
        self.settings.schedule_save();
        trace_folder("settings updated");
        self.master_cache.borrow_mut().clear();
        self.file_tree.set_root_dir(dir);
        trace_folder("file tree refresh scheduled");
        // Cancel any in-flight Git work from the previously open folder.
        if let Some(cancel) = self.git_cancel.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.git_refresh_cancel.take() {
            cancel.cancel();
        }
        self.git_busy = false;
        self.git_auth = None;
        self.git_preserved_error = None;
        self.git_op_gen = self.git_op_gen.wrapping_add(1);
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        self.cancel_git_debounce();
        self.git_refresh_pending = false;
        self.git_status = GitStatus::default();
        let project = self.git_project_dir();
        self.source_control.set_busy(false, "");
        self.source_control.set_status_ready(true);
        self.source_control
            .set_status(&self.git_status, project.as_deref(), None);
        trace_folder("source control reset");
        self.schedule_project_index_refresh(sender);
        self.show_sidebar(sender);
        trace_folder("open end");
    }

    pub(super) fn handle_recovery_loaded(
        &mut self,
        content_path: PathBuf,
        original_path: Option<PathBuf>,
        result: Result<String, String>,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        match result {
            Ok(contents) => {
                if original_path.is_none() {
                    let _ = recovery::adopt_untitled_snapshot(&content_path);
                }
                self.apply_recovered_document(contents, original_path, sender);
            }
            Err(err) => {
                recovery::clear_document(original_path.as_deref());
                self.set_status_with_toast(format!("{}: {err}", tr("Failed to recover document")));
            }
        }
        self.show_next_recovery_dialog(sender, root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_file_labels_include_parent_folder() {
        assert_eq!(
            recent_file_label(Path::new("/home/user/tesi/main.tex")),
            "main.tex — tesi"
        );
        assert_eq!(recent_file_label(Path::new("main.tex")), "main.tex");
    }

    #[test]
    fn new_document_template_is_a_minimal_root() {
        assert!(crate::app::master::contains_document_root(
            NEW_DOCUMENT_TEMPLATE.as_bytes()
        ));
        assert!(!NEW_DOCUMENT_TEMPLATE.contains("\\usepackage"));
        assert!(NEW_DOCUMENT_TEMPLATE.contains("\\begin{document}"));
        assert!(NEW_DOCUMENT_TEMPLATE.contains("\\mbox{}"));
        assert!(NEW_DOCUMENT_TEMPLATE.contains("\\end{document}"));
    }

    #[test]
    fn remembering_recent_file_keeps_explicit_last_folder() {
        let mut settings = settings::AppSettings::default_with_dark(false);
        settings.last_folder = "/home/user/tesi".to_string();
        remember_recent_entry(&mut settings, "/home/user/tesi/chapters/intro.tex");
        assert_eq!(settings.last_file, "/home/user/tesi/chapters/intro.tex");
        assert_eq!(settings.last_folder, "/home/user/tesi");
        assert_eq!(
            settings.recent_files,
            vec!["/home/user/tesi/chapters/intro.tex".to_string()]
        );
    }
}
