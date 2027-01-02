use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::i18n::{tr, tr_plural_count};
use crate::pdf_preview::PdfPreviewMsg;
use crate::project_index::{ProjectIndex, scan_project};
use crate::safe_send::SafeSender;
use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::{ComponentController, ComponentSender, gtk};
use sourceview5::prelude::*;

pub(super) fn set_git_badge_state(widget: &impl IsA<gtk::Widget>, state: &str) {
    for class in ["git-badge-clean", "git-badge-modified", "git-badge-error"] {
        widget.remove_css_class(class);
    }

    widget.add_css_class(match state {
        "modified" => "git-badge-modified",
        "error" => "git-badge-error",
        _ => "git-badge-clean",
    });
}

const PANED_CONTEXT_TOLERANCE: f64 = 8.0;

pub(super) fn clamp_paned_position(position: i32, width: i32) -> i32 {
    if width <= PANED_HANDLE_WIDTH + 1 {
        return 0;
    }
    let max = width - PANED_HANDLE_WIDTH;
    let min_pane = (width / 5).clamp(140, 280);
    if max <= min_pane * 2 {
        return max / 2;
    }
    position.clamp(min_pane, max - min_pane)
}

pub(super) fn paned_center_position(width: i32) -> i32 {
    if width <= PANED_HANDLE_WIDTH {
        0
    } else {
        (width - PANED_HANDLE_WIDTH) / 2
    }
}

pub(super) fn paned_resize_step(width: i32) -> i32 {
    (width.max(0) / 8).max(32)
}

pub(super) fn is_near_paned_handle(x: f64, position: i32, handle_width: i32) -> bool {
    let left = f64::from(position) - PANED_CONTEXT_TOLERANCE;
    let right = f64::from(position + handle_width) + PANED_CONTEXT_TOLERANCE;
    x >= left && x <= right
}

pub(super) fn initial_paned_position(width: i32, saved_position: i32) -> i32 {
    if saved_position > 0 {
        clamp_paned_position(saved_position, width)
    } else {
        paned_center_position(width)
    }
}

pub(super) fn install_paned_context_menu(paned: &gtk::Paned) {
    let menu = gio::Menu::new();
    menu.append(Some(&tr("Widen Editor Pane")), Some("win.widen-editor"));
    menu.append(Some(&tr("Widen PDF Preview Pane")), Some("win.widen-pdf"));
    menu.append(Some(&tr("Balance Panes")), Some("win.balance-panes"));
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_has_arrow(false);
    popover.set_parent(paned);

    let paned_weak = paned.downgrade();
    let popover_weak = popover.downgrade();
    let gesture = gtk::GestureClick::new();
    gesture.set_button(3);
    gesture.connect_pressed(move |_, _, x, y| {
        let Some(paned) = paned_weak.upgrade() else {
            return;
        };
        if !is_near_paned_handle(x, paned.position(), PANED_HANDLE_WIDTH) {
            return;
        }
        let Some(popover) = popover_weak.upgrade() else {
            return;
        };
        let rect = gdk::Rectangle::new(x as i32 - 2, y as i32 - 2, 4, 4);
        popover.set_pointing_to(Some(&rect));
        popover.popup();
    });
    paned.add_controller(gesture);
}

pub(super) fn tex_file_filters() -> gio::ListStore {
    let filters = gio::ListStore::new::<gtk::FileFilter>();

    let tex_filter = gtk::FileFilter::new();
    tex_filter.set_name(Some(&tr("LaTeX Files (*.tex)")));
    tex_filter.add_pattern("*.tex");
    tex_filter.add_pattern("*.latex");
    tex_filter.add_pattern("*.ltx");
    filters.append(&tex_filter);

    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some(&tr("All Files")));
    all_filter.add_pattern("*");
    filters.append(&all_filter);

    filters
}

pub(super) fn entry_field(title: &str, entry: &gtk::Entry) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let label = gtk::Label::new(Some(title));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    label.set_halign(gtk::Align::Start);
    container.append(&label);
    container.append(entry);
    container
}

pub(super) fn schedule_file_load_tick(sender: ComponentSender<App>, generation: u64) {
    glib::idle_add_local_once(move || {
        sender.send_or_ignore(AppMsg::FileLoadTick(generation));
    });
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct EscapeState {
    pub(super) conflict_dialog: bool,
    pub(super) modal_dialog: bool,
    pub(super) about_dialog: bool,
    pub(super) shortcuts_dialog: bool,
    pub(super) completion: bool,
    pub(super) find_bar: bool,
    pub(super) file_tree_search: bool,
    pub(super) selection_toolbar: bool,
    pub(super) log: bool,
    pub(super) source_control: bool,
    pub(super) outline: bool,
    pub(super) sidebar: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EscapeTarget {
    None,
    ConflictDialog,
    ModalDialog,
    AboutDialog,
    ShortcutsDialog,
    Completion,
    FindBar,
    FileTreeSearch,
    SelectionToolbar,
    Log,
    SourceControl,
    Outline,
    Sidebar,
}

pub(super) fn escape_target(state: EscapeState) -> EscapeTarget {
    if state.conflict_dialog {
        EscapeTarget::ConflictDialog
    } else if state.modal_dialog {
        EscapeTarget::ModalDialog
    } else if state.about_dialog {
        EscapeTarget::AboutDialog
    } else if state.shortcuts_dialog {
        EscapeTarget::ShortcutsDialog
    } else if state.completion {
        EscapeTarget::Completion
    } else if state.find_bar {
        EscapeTarget::FindBar
    } else if state.file_tree_search {
        EscapeTarget::FileTreeSearch
    } else if state.selection_toolbar {
        EscapeTarget::SelectionToolbar
    } else if state.log {
        EscapeTarget::Log
    } else if state.source_control {
        EscapeTarget::SourceControl
    } else if state.outline {
        EscapeTarget::Outline
    } else if state.sidebar {
        EscapeTarget::Sidebar
    } else {
        EscapeTarget::None
    }
}

pub(super) const MAX_LIVE_STATS_CHARS: i32 = 1_000_000;
const PROJECT_INDEX_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) fn word_char_counts(text: &str) -> (usize, usize) {
    (text.split_whitespace().count(), text.chars().count())
}

pub(super) fn buffer_text_prefix(buffer: &sourceview5::Buffer, max_chars: i32) -> String {
    let start = buffer.start_iter();
    let mut end = start;
    end.forward_chars(buffer.char_count().clamp(0, max_chars.max(0)));
    buffer.text(&start, &end, true).to_string()
}

pub(super) fn word_count_text(buffer: &sourceview5::Buffer) -> String {
    let (text, is_selection) = if let Some((start, end)) = buffer.selection_bounds() {
        if end.offset() - start.offset() > MAX_LIVE_STATS_CHARS {
            return tr("Document too large");
        }
        (buffer.text(&start, &end, true).to_string(), true)
    } else {
        if buffer.char_count() > MAX_LIVE_STATS_CHARS {
            return tr("Document too large");
        }
        let start = buffer.start_iter();
        let end = buffer.end_iter();
        (buffer.text(&start, &end, true).to_string(), false)
    };
    let (words, chars) = word_char_counts(&text);
    let words_label = tr_plural_count("{count} word", "{count} words", words);
    let chars_label = tr_plural_count("{count} char", "{count} chars", chars);
    if is_selection {
        format!("{}: {words_label} · {chars_label}", tr("Selection"))
    } else {
        format!("{words_label} · {chars_label}")
    }
}

pub(super) fn install_file_drop_target(
    root: &adw::ApplicationWindow,
    sender: ComponentSender<App>,
) {
    let drop_target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop_target.connect_drop(move |_, value, _, _| {
        let Ok(file_list) = value.get::<gdk::FileList>() else {
            return false;
        };
        let paths: Vec<PathBuf> = file_list
            .files()
            .into_iter()
            .filter_map(|file| file.path())
            .collect();
        if paths.is_empty() {
            return false;
        }
        sender.send_or_ignore(AppMsg::DroppedPaths(paths));
        true
    });
    root.add_controller(drop_target);
}

pub(super) fn window_title(current_file: &Option<PathBuf>, is_dirty: bool) -> String {
    let name = current_file
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| tr("Untitled.tex"));

    if is_dirty {
        format!("• {name}")
    } else {
        name
    }
}

pub(super) fn cursor_synctex_position(buffer: &sourceview5::Buffer) -> (usize, usize) {
    let Some(mark) = buffer.mark("insert") else {
        return (1, 1);
    };
    let iter = buffer.iter_at_mark(&mark);
    let line = iter.line().max(0) as usize + 1;
    let mut line_start = iter;
    line_start.set_line_offset(0);
    let prefix = buffer.text(&line_start, &iter, true);
    (line, synctex_column_from_prefix(&prefix))
}

pub(super) fn synctex_column_from_prefix(prefix: &str) -> usize {
    prefix.len() + 1
}

pub(super) fn char_steps_for_byte_column(line: &str, column: usize) -> usize {
    let target = column.saturating_sub(1);
    let mut bytes = 0;
    let mut steps = 0;
    for ch in line.chars() {
        if bytes >= target {
            break;
        }
        bytes += ch.len_utf8();
        steps += 1;
    }
    steps
}

pub(super) fn cursor_line_col(buffer: &sourceview5::Buffer) -> (usize, usize) {
    let Some(mark) = buffer.mark("insert") else {
        return (1, 1);
    };
    let iter = buffer.iter_at_mark(&mark);
    (
        iter.line().max(0) as usize + 1,
        iter.line_offset().max(0) as usize + 1,
    )
}

pub(super) fn is_binary_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "svg"
                | "eps"
                | "bmp"
                | "ico"
                | "dvi"
                | "ps"
                | "zip"
                | "gz"
                | "tar"
                | "xz"
                | "7z"
        )
    )
}

pub(super) fn page_count_text(page_count: usize) -> String {
    match page_count {
        0 => String::new(),
        1 => "1 page".to_string(),
        n => format!("{n} pages"),
    }
}

pub(crate) fn animations_enabled() -> bool {
    gtk::Settings::default()
        .map(|settings| settings.property::<bool>("gtk-enable-animations"))
        .unwrap_or(true)
}

pub(super) fn configure_revealer(
    revealer: &gtk::Revealer,
    transition_type: gtk::RevealerTransitionType,
) {
    revealer.set_transition_type(transition_type);
    revealer.set_transition_duration(if animations_enabled() {
        PANEL_SHOW_MS
    } else {
        0
    });
    revealer.set_reveal_child(false);
    revealer.set_can_target(false);
    revealer.set_visible(false);
    revealer.connect_child_revealed_notify(move |revealer| {
        if !revealer.reveals_child() && !revealer.is_child_revealed() {
            revealer.set_visible(false);
        }
    });
}

pub(super) fn animate_revealer(revealer: &gtk::Revealer, show: bool) {
    let duration = if !animations_enabled() {
        0
    } else if show {
        PANEL_SHOW_MS
    } else {
        PANEL_HIDE_MS
    };
    revealer.set_transition_duration(duration);
    if show {
        revealer.set_visible(true);
    }
    revealer.set_can_target(show);
    revealer.set_reveal_child(show);
    if !show && duration == 0 {
        revealer.set_visible(false);
    }
}

pub(crate) fn trace_folder(message: &str) {
    if std::env::var_os("RUTEX_TRACE_FOLDER").is_some() {
        eprintln!("[folder] {message}");
    }
}

pub(super) fn update_log_panel_size(overlay: &gtk::Overlay, droplet: &gtk::Box) {
    let overlay_width = overlay.width();
    let overlay_height = overlay.height();
    if overlay_width <= 0 || overlay_height <= 0 {
        return;
    }
    let width = (overlay_width - 24).clamp(1, 660);
    let height = (overlay_height - 24).clamp(1, 340);
    if droplet.width_request() != width || droplet.height_request() != height {
        droplet.set_size_request(width, height);
    }
}

pub(super) fn attach_log_panel_resize(
    overlay: &gtk::Overlay,
    revealer: &gtk::Revealer,
    droplet: &gtk::Box,
) {
    for property in ["width", "height"] {
        let overlay_weak = overlay.downgrade();
        let revealer_weak = revealer.downgrade();
        let droplet_weak = droplet.downgrade();
        overlay.connect_notify_local(Some(property), move |_, _| {
            let (Some(overlay), Some(revealer), Some(droplet)) = (
                overlay_weak.upgrade(),
                revealer_weak.upgrade(),
                droplet_weak.upgrade(),
            ) else {
                return;
            };
            if revealer.is_visible() || revealer.reveals_child() {
                update_log_panel_size(&overlay, &droplet);
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

pub(super) fn read_file_stamp(path: &Path) -> Option<FileStamp> {
    fs::metadata(path).ok().map(|meta| FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

pub(super) fn file_stamp_changed(current: Option<FileStamp>, known: FileStamp) -> bool {
    current != Some(known)
}

pub(crate) fn load_editor_style_schemes() {
    let manager = sourceview5::StyleSchemeManager::default();
    let dev_styles =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/gtksourceview-5/styles");
    if dev_styles.is_dir() {
        manager.prepend_search_path(dev_styles.to_string_lossy().as_ref());
    }
    let installed_styles = std::env::current_exe().ok().and_then(|exe| {
        let bin_dir = exe.parent()?;
        let prefix = bin_dir.parent()?;
        let styles = prefix.join("share/gtksourceview-5/styles");
        styles.is_dir().then_some(styles)
    });
    if let Some(installed_styles) = installed_styles {
        manager.prepend_search_path(installed_styles.to_string_lossy().as_ref());
    }
}

pub(super) fn apply_editor_style_scheme(buffer: &sourceview5::Buffer, dark_editor: bool) {
    let schemes = sourceview5::StyleSchemeManager::default();
    let scheme = if dark_editor {
        schemes
            .scheme("rutex-gtk-dark")
            .or_else(|| schemes.scheme("Adwaita-dark"))
            .or_else(|| schemes.scheme("Adwaita"))
    } else {
        schemes
            .scheme("rutex-gtk-light")
            .or_else(|| schemes.scheme("Adwaita"))
    };
    buffer.set_style_scheme(scheme.as_ref());
}

impl App {
    pub(super) fn show_toast(&self, message: &str) {
        let message = message.trim();
        if message.is_empty() {
            return;
        }
        if let Some(overlay) = &self.toast_overlay {
            let generation = self.toast_generation.get().wrapping_add(1);
            self.toast_generation.set(generation);
            let toast = adw::Toast::new(message);
            toast.set_timeout(3);
            overlay.add_toast(toast);
            overlay.set_visible(true);
            let overlay = overlay.downgrade();
            let generation_state = Rc::clone(&self.toast_generation);
            glib::timeout_add_local_once(Duration::from_millis(3500), move || {
                if generation_state.get() != generation {
                    return;
                }
                if let Some(overlay) = overlay.upgrade() {
                    overlay.set_visible(false);
                }
            });
        }
    }

    pub(super) fn set_status_with_toast(&mut self, message: String) {
        self.status_text = message.clone();
        self.show_toast(&message);
    }

    pub(super) fn focus_editor(&self) {
        if let Some(view) = &self.source_view {
            view.grab_focus();
        }
    }

    pub(super) fn begin_sidebar_transition(&mut self, sender: &ComponentSender<Self>) {
        trace_folder("sidebar transition begin");
        if let Some(completion) = &self.latex_completion {
            completion.close();
        }
        if let Some(toolbar) = &self.selection_toolbar {
            toolbar.set_transitioning(true);
        }
        self.sidebar_transition_gen = self.sidebar_transition_gen.wrapping_add(1);
        let generation = self.sidebar_transition_gen;
        if !animations_enabled() {
            self.finish_sidebar_transition(generation);
            return;
        }
        if let Some(wrap) = &self.wrap_width {
            wrap.set_suspended(true);
        }
        self.pdf_preview
            .emit(PdfPreviewMsg::SetViewportResizeDeferred(true));
        let transition_sender = sender.clone();
        glib::timeout_add_local_once(Duration::from_millis(SIDEBAR_TRANSITION_MS), move || {
            transition_sender.send_or_ignore(AppMsg::SidebarTransitionSettled(generation));
        });
    }

    pub(super) fn finish_sidebar_transition(&mut self, generation: u64) {
        if generation != self.sidebar_transition_gen {
            return;
        }
        if let Some(wrap) = &self.wrap_width {
            wrap.set_suspended(false);
        }
        self.pdf_preview
            .emit(PdfPreviewMsg::SetViewportResizeDeferred(false));
        if let Some(toolbar) = &self.selection_toolbar {
            toolbar.set_transitioning(false);
        }
        if let Some(overlay) = &self.main_overlay {
            update_log_panel_size(overlay, &self.log_droplet);
        }
        trace_folder("sidebar transition finished");
    }

    pub(super) fn sidebar_any_visible(&self) -> bool {
        self.sidebar_visible || self.source_control_visible || self.outline_visible
    }

    pub(super) fn set_split_sidebar_visible(&self, show: bool) {
        if let Some(split_view) = &self.sidebar_split_view
            && split_view.shows_sidebar() != show
        {
            self.sidebar_syncing.set(true);
            split_view.set_show_sidebar(show);
            self.sidebar_syncing.set(false);
        }
    }

    pub(super) fn show_sidebar(&mut self, sender: &ComponentSender<Self>) {
        let was_visible = self.sidebar_any_visible();
        if self.source_control_visible {
            self.source_control_visible = false;
            self.cancel_git_debounce();
        }
        self.sidebar_visible = true;
        self.outline_visible = false;
        self.sidebar_stack.set_visible_child_name("files");
        if !was_visible {
            self.begin_sidebar_transition(sender);
        }
        self.set_split_sidebar_visible(self.sidebar_any_visible());
    }

    pub(super) fn hide_sidebar(&mut self, sender: &ComponentSender<Self>) {
        if !self.sidebar_visible {
            return;
        }
        let was_visible = self.sidebar_any_visible();
        self.sidebar_visible = false;
        if was_visible && !self.source_control_visible && !self.outline_visible {
            self.begin_sidebar_transition(sender);
        }
        self.set_split_sidebar_visible(self.sidebar_any_visible());
        self.focus_editor();
    }

    pub(super) fn show_outline(&mut self, sender: &ComponentSender<Self>) {
        let was_visible = self.sidebar_any_visible();
        if self.source_control_visible {
            self.source_control_visible = false;
            self.cancel_git_debounce();
        }
        self.sidebar_visible = false;
        self.outline_visible = true;
        self.sidebar_stack.set_visible_child_name("outline");
        if !was_visible {
            self.begin_sidebar_transition(sender);
        }
        self.set_split_sidebar_visible(self.sidebar_any_visible());
    }

    pub(super) fn hide_outline(&mut self, sender: &ComponentSender<Self>) {
        if !self.outline_visible {
            return;
        }
        let was_visible = self.sidebar_any_visible();
        self.outline_visible = false;
        if was_visible && !self.sidebar_visible && !self.source_control_visible {
            self.begin_sidebar_transition(sender);
        }
        self.set_split_sidebar_visible(self.sidebar_any_visible());
        self.focus_editor();
    }

    pub(super) fn schedule_outline_update(&mut self, sender: &ComponentSender<Self>) {
        self.outline_generation = self.outline_generation.wrapping_add(1);
        let generation = self.outline_generation;
        let outline_sender = sender.clone();
        glib::timeout_add_local_once(Duration::from_millis(260), move || {
            outline_sender.send_or_ignore(AppMsg::UpdateOutline(generation));
        });
    }

    pub(super) fn schedule_project_index_refresh(&mut self, sender: &ComponentSender<Self>) {
        self.project_index_schedule_generation =
            self.project_index_schedule_generation.wrapping_add(1);
        let generation = self.project_index_schedule_generation;
        let index_sender = sender.clone();
        glib::timeout_add_local_once(Duration::from_millis(350), move || {
            index_sender.send_or_ignore(AppMsg::StartProjectIndex(generation));
        });
    }

    pub(super) fn start_project_index_refresh(&mut self, sender: &ComponentSender<Self>) {
        if let Some(cancel) = self.project_index_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.project_index_generation = self.project_index_generation.wrapping_add(1);
        let generation = self.project_index_generation;
        let root = self.file_tree.current_root().or_else(|| {
            self.current_file
                .as_ref()
                .and_then(|path| path.parent().map(Path::to_path_buf))
        });
        let Some(root) = root else {
            *self.project_index.borrow_mut() = ProjectIndex::default();
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.project_index_cancel = Some(Arc::clone(&cancel));
        let poll_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let index = scan_project(&root, &cancel);
            let _ = tx.send(index);
        });
        let index_sender = sender.clone();
        let started = Instant::now();
        glib::timeout_add_local(Duration::from_millis(30), move || {
            if poll_cancel.load(Ordering::Relaxed) {
                return glib::ControlFlow::Break;
            }
            if started.elapsed() >= PROJECT_INDEX_TIMEOUT {
                poll_cancel.store(true, Ordering::Relaxed);
                return glib::ControlFlow::Break;
            }
            match rx.try_recv() {
                Ok(index) => {
                    index_sender.send_or_ignore(AppMsg::ProjectIndexFinished { generation, index });
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
            }
        });
    }

    pub(super) fn apply_editor_style_scheme(&self) {
        apply_editor_style_scheme(&self.buffer, self.dark_editor);
    }

    pub(super) fn adjust_paned(&mut self, direction: i32) {
        let Some(paned) = &self.editor_paned else {
            return;
        };
        let width = paned.width();
        if width <= 0 {
            return;
        }
        let step = paned_resize_step(width);
        let target = clamp_paned_position(paned.position() + direction * step, width);
        paned.set_position(target);
    }

    pub(super) fn balance_panes(&self) {
        let Some(paned) = &self.editor_paned else {
            return;
        };
        let width = paned.width();
        if width <= 0 {
            return;
        }
        paned.set_position(clamp_paned_position(paned_center_position(width), width));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn synctex_column_uses_utf8_bytes_and_handles_tabs() {
        assert_eq!(synctex_column_from_prefix(""), 1);
        assert_eq!(synctex_column_from_prefix("\té"), 4);
        assert_eq!(char_steps_for_byte_column("abc", 1), 0);
        assert_eq!(char_steps_for_byte_column("abc", 3), 2);
        assert_eq!(char_steps_for_byte_column("\té", 4), 2);
    }

    #[test]
    fn counts_words_and_characters() {
        assert_eq!(word_char_counts("ciao mondo\n"), (2, 11));
        assert_eq!(word_char_counts(""), (0, 0));
        assert_eq!(word_char_counts("uno  due\ttre"), (3, 12));
    }

    #[test]
    fn escape_priority_closes_only_one_target() {
        let mut state = EscapeState {
            conflict_dialog: true,
            modal_dialog: true,
            about_dialog: true,
            shortcuts_dialog: true,
            completion: true,
            find_bar: true,
            file_tree_search: true,
            selection_toolbar: true,
            log: true,
            source_control: true,
            outline: true,
            sidebar: true,
        };
        assert_eq!(escape_target(state), EscapeTarget::ConflictDialog);
        state.conflict_dialog = false;
        assert_eq!(escape_target(state), EscapeTarget::ModalDialog);
        state.modal_dialog = false;
        assert_eq!(escape_target(state), EscapeTarget::AboutDialog);
        state.about_dialog = false;
        assert_eq!(escape_target(state), EscapeTarget::ShortcutsDialog);
        state.shortcuts_dialog = false;
        assert_eq!(escape_target(state), EscapeTarget::Completion);
        state.completion = false;
        assert_eq!(escape_target(state), EscapeTarget::FindBar);
        state.find_bar = false;
        assert_eq!(escape_target(state), EscapeTarget::FileTreeSearch);
        state.file_tree_search = false;
        assert_eq!(escape_target(state), EscapeTarget::SelectionToolbar);
        state.selection_toolbar = false;
        assert_eq!(escape_target(state), EscapeTarget::Log);
        state.log = false;
        assert_eq!(escape_target(state), EscapeTarget::SourceControl);
        state.source_control = false;
        assert_eq!(escape_target(state), EscapeTarget::Outline);
        state.outline = false;
        assert_eq!(escape_target(state), EscapeTarget::Sidebar);
        state.sidebar = false;
        assert_eq!(escape_target(state), EscapeTarget::None);
    }

    #[test]
    fn paned_positions_stay_within_usable_bounds() {
        assert_eq!(clamp_paned_position(10, 1000), 200);
        assert_eq!(clamp_paned_position(500, 1000), 500);
        assert_eq!(clamp_paned_position(990, 1000), 788);
        assert_eq!(clamp_paned_position(10, 300), 140);
        assert_eq!(initial_paned_position(1000, 0), paned_center_position(1000));
        assert_eq!(initial_paned_position(1000, 10), 200);
        assert_eq!(paned_resize_step(1000), 125);
        assert_eq!(paned_resize_step(100), 32);
    }

    #[test]
    fn paned_handle_hit_area_is_wide_and_centered_on_the_separator() {
        assert!(is_near_paned_handle(500.0, 500, 12));
        assert!(is_near_paned_handle(493.0, 500, 12));
        assert!(is_near_paned_handle(518.0, 500, 12));
        assert!(!is_near_paned_handle(480.0, 500, 12));
        assert!(!is_near_paned_handle(530.0, 500, 12));
    }

    #[test]
    fn detects_external_file_changes() {
        let known = FileStamp {
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100)),
            len: 12,
        };
        assert!(!file_stamp_changed(Some(known), known));
        assert!(file_stamp_changed(
            Some(FileStamp {
                modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(101)),
                len: 12,
            }),
            known
        ));
        assert!(file_stamp_changed(
            Some(FileStamp {
                modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100)),
                len: 13,
            }),
            known
        ));
        assert!(file_stamp_changed(None, known));
    }
}
