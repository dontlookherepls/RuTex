use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::{adw, gtk};

use crate::app::helpers::{animations_enabled, trace_folder};
use crate::i18n::{tr, tr_plural_count};

const TREE_ANIMATION_MS: u32 = 180;
const FOLDER_ICON_ANIMATION_MS: u32 = 140;
const SEARCH_DEBOUNCE_MS: u64 = 160;
const TREE_RENDER_BATCH_SIZE: usize = 24;
const TREE_RENDER_BUDGET_MS: u64 = 4;
const TREE_RENDER_YIELD_MS: u64 = 1;
const GUIDE_CELL_WIDTH: i32 = 18;
const TREE_ROW_HEIGHT: i32 = 28;
const TREE_ICON_SIZE: i32 = 18;
const SCAN_POLL_INTERVAL_MS: u64 = 16;
const SEARCH_RESULT_LIMIT: usize = 200;

#[derive(Clone)]
struct ScannedEntry {
    path: PathBuf,
    is_dir: bool,
    children: Option<Vec<ScannedEntry>>,
}

enum ScanResult {
    Tree(Vec<ScannedEntry>),
    Search(Vec<PathBuf>),
}

#[derive(Clone)]
pub struct FileTree {
    root_widget: gtk::Box,
    list_box: gtk::Box,
    path_label: gtk::Label,
    search_entry: gtk::SearchEntry,
    footer_label: gtk::Label,
    pdf_toggle_btn: gtk::ToggleButton,
    open_folder_btn: gtk::Button,
    refresh_btn: gtk::Button,
    search_generation: Rc<Cell<u64>>,
    scan_generation: Rc<Cell<u64>>,
    scan_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    root_dir: Rc<RefCell<Option<PathBuf>>>,
    active_file: Rc<RefCell<Option<PathBuf>>>,
    expanded_dirs: Rc<RefCell<HashSet<PathBuf>>>,
    file_buttons: Rc<RefCell<HashMap<PathBuf, gtk::Button>>>,
    show_pdf_files: Rc<Cell<bool>>,
    on_open_file: Rc<dyn Fn(PathBuf)>,
    on_open_folder: Rc<dyn Fn()>,
}

impl FileTree {
    pub fn new(
        on_open_file: impl Fn(PathBuf) + 'static,
        on_open_folder: impl Fn() + 'static,
    ) -> Self {
        let on_open_file: Rc<dyn Fn(PathBuf)> = Rc::new(on_open_file);
        let on_open_folder: Rc<dyn Fn()> = Rc::new(on_open_folder);
        let root_dir: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
        let active_file: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
        let expanded_dirs: Rc<RefCell<HashSet<PathBuf>>> = Rc::new(RefCell::new(HashSet::new()));
        let file_buttons: Rc<RefCell<HashMap<PathBuf, gtk::Button>>> =
            Rc::new(RefCell::new(HashMap::new()));

        let root_widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root_widget.set_hexpand(true);
        root_widget.set_vexpand(true);
        root_widget.set_overflow(gtk::Overflow::Hidden);
        root_widget.add_css_class("rutex-sidebar");

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("rutex-sidebar-header");
        header.add_css_class("rutex-panel-header");

        let folder_icon = gtk::Image::from_icon_name("folder-open-symbolic");
        folder_icon.add_css_class("dim-label");
        folder_icon.set_valign(gtk::Align::Center);

        let title_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
        title_col.set_hexpand(true);
        title_col.set_valign(gtk::Align::Center);

        let title_label = gtk::Label::new(Some(&tr("Files")));
        title_label.add_css_class("rutex-panel-title");
        title_label.set_halign(gtk::Align::Start);

        let path_label = gtk::Label::new(Some(&tr("No folder selected")));
        path_label.add_css_class("file-tree-path");
        path_label.add_css_class("rutex-panel-subtitle");
        path_label.set_halign(gtk::Align::Fill);
        path_label.set_xalign(0.0);
        path_label.set_hexpand(true);
        path_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        title_col.append(&title_label);
        title_col.append(&path_label);

        let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
        let refresh_label = tr("Refresh Folder");
        refresh_btn.set_tooltip_text(Some(&refresh_label));
        refresh_btn.update_property(&[gtk::accessible::Property::Label(&refresh_label)]);
        refresh_btn.add_css_class("flat");
        refresh_btn.add_css_class("circular");
        refresh_btn.set_valign(gtk::Align::Center);

        let pdf_toggle_btn = gtk::ToggleButton::new();
        pdf_toggle_btn.set_icon_name("application-pdf-symbolic");
        let pdf_label = tr("Hide PDF Files");
        pdf_toggle_btn.set_tooltip_text(Some(&pdf_label));
        pdf_toggle_btn.update_property(&[gtk::accessible::Property::Label(&pdf_label)]);
        pdf_toggle_btn.add_css_class("flat");
        pdf_toggle_btn.add_css_class("circular");
        pdf_toggle_btn.set_valign(gtk::Align::Center);
        pdf_toggle_btn.set_active(true);

        let open_folder_btn = gtk::Button::from_icon_name("folder-open-symbolic");
        let open_folder_label = tr("Open Folder");
        open_folder_btn.set_tooltip_text(Some(&open_folder_label));
        open_folder_btn.update_property(&[gtk::accessible::Property::Label(&open_folder_label)]);
        open_folder_btn.add_css_class("flat");
        open_folder_btn.add_css_class("circular");
        open_folder_btn.set_valign(gtk::Align::Center);
        let open_cb = Rc::clone(&on_open_folder);
        open_folder_btn.connect_clicked(move |_| {
            open_cb();
        });

        header.append(&folder_icon);
        header.append(&title_col);
        header.append(&pdf_toggle_btn);
        header.append(&refresh_btn);
        header.append(&open_folder_btn);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some(&tr("Filter files…")));
        search_entry.add_css_class("file-tree-search");

        let list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_box.set_vexpand(true);
        list_box.set_margin_top(4);
        list_box.set_margin_bottom(8);
        list_box.set_margin_start(4);
        list_box.set_margin_end(4);

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_vexpand(true);
        scrolled.set_hexpand(true);
        scrolled.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        scrolled.set_child(Some(&list_box));

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        footer.add_css_class("file-tree-footer");

        let footer_label = gtk::Label::new(Some(&tr("Ready")));
        footer_label.add_css_class("dim-label");
        footer_label.add_css_class("caption");
        footer_label.set_halign(gtk::Align::Start);
        footer.append(&footer_label);

        root_widget.append(&header);
        root_widget.append(&search_entry);
        root_widget.append(&scrolled);
        root_widget.append(&footer);

        let show_pdf_files = Rc::new(Cell::new(true));
        let search_generation = Rc::new(Cell::new(0u64));
        let tree = Self {
            root_widget,
            list_box,
            path_label,
            search_entry: search_entry.clone(),
            footer_label,
            pdf_toggle_btn: pdf_toggle_btn.clone(),
            open_folder_btn,
            refresh_btn: refresh_btn.clone(),
            search_generation: Rc::clone(&search_generation),
            scan_generation: Rc::new(Cell::new(0)),
            scan_cancel: Rc::new(RefCell::new(None)),
            root_dir,
            active_file,
            expanded_dirs,
            file_buttons,
            show_pdf_files: Rc::clone(&show_pdf_files),
            on_open_file,
            on_open_folder,
        };

        let refresh_tree = tree.clone();
        refresh_btn.connect_clicked(move |_| {
            refresh_tree.refresh();
        });

        let toggle_tree = tree.clone();
        pdf_toggle_btn.connect_toggled(move |btn| {
            let show = btn.is_active();
            toggle_tree.show_pdf_files.set(show);
            let label = if show {
                tr("Hide PDF Files")
            } else {
                tr("Show PDF Files")
            };
            btn.set_tooltip_text(Some(&label));
            btn.update_property(&[gtk::accessible::Property::Label(&label)]);
            toggle_tree.refresh();
        });

        let filter_tree = tree.clone();
        let filter_generation = Rc::clone(&search_generation);
        search_entry.connect_search_changed(move |_| {
            let generation = filter_generation.get().wrapping_add(1);
            filter_generation.set(generation);
            let refresh_tree = filter_tree.clone();
            let callback_generation = Rc::clone(&filter_generation);
            glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                if callback_generation.get() != generation {
                    return;
                }
                refresh_tree.refresh();
            });
        });

        let clear_tree = tree.clone();
        search_entry.connect_stop_search(move |_| {
            clear_tree.clear_search();
        });

        tree.refresh();
        tree
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root_widget
    }

    fn cancel_search_debounce(&self) {
        self.search_generation
            .set(self.search_generation.get().wrapping_add(1));
    }

    pub fn has_search(&self) -> bool {
        self.search_entry.is_visible() && !self.search_entry.text().trim().is_empty()
    }

    pub fn clear_search(&self) -> bool {
        if self.search_entry.text().is_empty() {
            return false;
        }
        self.cancel_search_debounce();
        self.search_entry.set_text("");
        self.cancel_search_debounce();
        self.refresh();
        true
    }

    pub fn current_root(&self) -> Option<PathBuf> {
        self.root_dir.borrow().clone()
    }

    pub fn set_root_dir(&self, dir: PathBuf) {
        if self.root_dir.borrow().as_ref() == Some(&dir) {
            return;
        }
        *self.root_dir.borrow_mut() = Some(dir);
        self.expanded_dirs.borrow_mut().clear();
        self.cancel_search_debounce();
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
            self.cancel_search_debounce();
        }
        self.refresh();
    }

    pub fn set_active_file(&self, path: Option<PathBuf>) {
        let prev = self.active_file.borrow().clone();
        let buttons = self.file_buttons.borrow();
        if let Some(prev_path) = prev
            && let Some(btn) = buttons.get(&prev_path)
        {
            btn.remove_css_class("file-tree-active");
        }
        if let Some(ref next_path) = path
            && let Some(btn) = buttons.get(next_path)
        {
            btn.add_css_class("file-tree-active");
        }
        drop(buttons);
        *self.active_file.borrow_mut() = path;
    }

    pub fn refresh(&self) {
        self.cancel_scan();
        self.clear_list();
        self.expanded_dirs.borrow_mut().retain(|p| p.is_dir());
        let dir = self.root_dir.borrow().clone();
        let Some(dir) = dir else {
            self.path_label.set_label(&tr("No folder selected"));
            self.path_label.set_tooltip_text(None);
            self.footer_label.set_label(&tr("No folder open"));
            self.search_entry.set_visible(false);
            self.pdf_toggle_btn.set_visible(false);
            self.open_folder_btn.set_visible(false);
            self.refresh_btn.set_visible(false);
            self.show_empty_state();
            return;
        };

        self.search_entry.set_visible(true);
        self.pdf_toggle_btn.set_visible(true);
        self.open_folder_btn.set_visible(true);
        self.refresh_btn.set_visible(true);

        // Show only the path (never a separate folder-name title). Long paths
        // are ellipsized in the middle and remain available as a tooltip.
        self.path_label.set_label(&display_path(&dir));
        self.path_label
            .set_tooltip_text(Some(&dir.display().to_string()));

        let query = self.search_entry.text().trim().to_ascii_lowercase();
        let show_pdf = self.show_pdf_files.get();
        let expanded = self.expanded_dirs.borrow().clone();
        let generation = self.scan_generation.get().wrapping_add(1);
        self.scan_generation.set(generation);
        let cancel = Arc::new(AtomicBool::new(false));
        *self.scan_cancel.borrow_mut() = Some(Arc::clone(&cancel));
        self.footer_label.set_label(&tr("Scanning…"));

        let (tx, rx) = mpsc::channel();
        let scan_dir = dir.clone();
        trace_folder("scan thread spawn");
        thread::spawn(move || {
            let result = if query.is_empty() {
                ScanResult::Tree(scan_directory(
                    &scan_dir, show_pdf, &expanded, true, &cancel,
                ))
            } else {
                let mut matches = Vec::new();
                collect_matching_files(
                    &scan_dir,
                    &query,
                    show_pdf,
                    &cancel,
                    &mut matches,
                    SEARCH_RESULT_LIMIT,
                );
                matches.sort_by_key(|path| file_sort_key(path));
                ScanResult::Search(matches)
            };
            trace_folder("scan thread finished");
            let _ = tx.send(result);
        });

        let tree = self.clone();
        glib::timeout_add_local(
            Duration::from_millis(SCAN_POLL_INTERVAL_MS),
            move || match rx.try_recv() {
                Ok(result) => {
                    if tree.scan_generation.get() != generation {
                        return glib::ControlFlow::Break;
                    }
                    trace_folder("scan result received");
                    match result {
                        ScanResult::Tree(entries) => {
                            let (dir_count, file_count) =
                                tree.populate_scanned_entries(&tree.list_box, entries, 0);
                            tree.footer_label
                                .set_label(&format_counts(dir_count, file_count));
                        }
                        ScanResult::Search(matches) => {
                            tree.render_search_matches(matches);
                        }
                    }
                    trace_folder("scan result rendered");
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
            },
        );
    }

    fn cancel_scan(&self) {
        if let Some(cancel) = self.scan_cancel.borrow_mut().take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn render_search_matches(&self, matches: Vec<PathBuf>) {
        if matches.is_empty() {
            let empty = gtk::Label::new(Some(&tr("No matching files")));
            empty.add_css_class("rutex-empty-message");
            empty.set_halign(gtk::Align::Center);
            empty.set_valign(gtk::Align::Center);
            empty.set_margin_top(28);
            empty.set_margin_bottom(28);
            self.list_box.append(&empty);
            self.footer_label.set_label(&tr("0 matches"));
        } else {
            let count = matches.len();
            self.footer_label.set_label(&tr_plural_count(
                "{count} match",
                "{count} matches",
                count,
            ));
            if matches.len() <= TREE_RENDER_BATCH_SIZE {
                for path in matches {
                    self.append_file_row(&self.list_box, path, 0);
                }
            } else {
                self.append_search_matches_chunked(matches);
            }
        }
    }

    fn append_search_matches_chunked(&self, matches: Vec<PathBuf>) {
        let generation = self.scan_generation.get();
        let queue = Rc::new(RefCell::new(VecDeque::from(matches)));
        let tree = self.clone();
        let container = self.list_box.clone();
        glib::timeout_add_local(Duration::from_millis(TREE_RENDER_YIELD_MS), move || {
            if tree.scan_generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            let started = Instant::now();
            let mut processed = 0;
            while processed < TREE_RENDER_BATCH_SIZE
                && started.elapsed() < Duration::from_millis(TREE_RENDER_BUDGET_MS)
            {
                let next = { queue.borrow_mut().pop_front() };
                let Some(path) = next else {
                    break;
                };
                tree.append_file_row(&container, path, 0);
                processed += 1;
            }
            if queue.borrow().is_empty() {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn clear_list(&self) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }
        self.file_buttons.borrow_mut().clear();
    }

    fn show_empty_state(&self) {
        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("folder-symbolic"));
        empty.set_title(&tr("No Folder Open"));
        empty.set_description(Some(&tr("Open a folder to browse its files.")));
        empty.set_vexpand(true);
        let btn = gtk::Button::with_label(&tr("Open Folder…"));
        btn.add_css_class("pill");
        btn.add_css_class("suggested-action");
        let open_cb = Rc::clone(&self.on_open_folder);
        btn.connect_clicked(move |_| {
            open_cb();
        });
        empty.set_child(Some(&btn));
        self.list_box.append(&empty);
    }

    fn populate_scanned_entries(
        &self,
        container: &gtk::Box,
        entries: Vec<ScannedEntry>,
        depth: i32,
    ) -> (usize, usize) {
        if entries.is_empty() {
            let empty = gtk::Label::new(Some(&tr("Empty folder")));
            empty.add_css_class("rutex-empty-message");
            empty.set_halign(gtk::Align::Start);
            empty.set_margin_top(4);
            empty.set_margin_bottom(4);
            container.append(&empty);
            return (0, 0);
        }
        let dir_count = entries.iter().filter(|entry| entry.is_dir).count();
        let file_count = entries.iter().filter(|entry| !entry.is_dir).count();
        if entries.len() <= TREE_RENDER_BATCH_SIZE {
            for entry in entries {
                self.append_scanned_entry(container, entry, depth);
            }
        } else {
            self.append_scanned_entries_chunked(container.clone(), entries, depth);
        }
        (dir_count, file_count)
    }

    fn append_scanned_entry(&self, container: &gtk::Box, entry: ScannedEntry, depth: i32) {
        if entry.is_dir {
            self.append_folder_row(container, entry.path, depth, entry.children);
        } else {
            self.append_file_row(container, entry.path, depth);
        }
    }

    fn append_scanned_entries_chunked(
        &self,
        container: gtk::Box,
        entries: Vec<ScannedEntry>,
        depth: i32,
    ) {
        let generation = self.scan_generation.get();
        let queue = Rc::new(RefCell::new(VecDeque::from(entries)));
        let tree = self.clone();
        glib::timeout_add_local(Duration::from_millis(TREE_RENDER_YIELD_MS), move || {
            if tree.scan_generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            let started = Instant::now();
            let mut processed = 0;
            while processed < TREE_RENDER_BATCH_SIZE
                && started.elapsed() < Duration::from_millis(TREE_RENDER_BUDGET_MS)
            {
                let next = { queue.borrow_mut().pop_front() };
                let Some(entry) = next else {
                    break;
                };
                tree.append_scanned_entry(&container, entry, depth);
                processed += 1;
            }
            if queue.borrow().is_empty() {
                trace_folder("chunked tree render finished");
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn load_children_async(&self, container: gtk::Box, dir: PathBuf, depth: i32) {
        let show_pdf = self.show_pdf_files.get();
        let generation = self.scan_generation.get();
        let (tx, rx) = mpsc::channel();
        let scan_dir = dir.clone();
        thread::spawn(move || {
            let entries = scan_directory(
                &scan_dir,
                show_pdf,
                &HashSet::new(),
                false,
                &AtomicBool::new(false),
            );
            let _ = tx.send(entries);
        });
        let tree = self.clone();
        glib::timeout_add_local(Duration::from_millis(SCAN_POLL_INTERVAL_MS), move || {
            if tree.scan_generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            match rx.try_recv() {
                Ok(entries) => {
                    let _ = tree.populate_scanned_entries(&container, entries, depth);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
            }
        });
    }

    fn append_folder_row(
        &self,
        container: &gtk::Box,
        dir: PathBuf,
        depth: i32,
        preloaded: Option<Vec<ScannedEntry>>,
    ) {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());

        let node_box = gtk::Box::new(gtk::Orientation::Vertical, 0);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.set_height_request(TREE_ROW_HEIGHT);
        append_indent_guides(&row, depth);

        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.set_hexpand(true);
        content.set_valign(gtk::Align::Center);
        content.set_margin_start(4);
        content.set_margin_end(8);

        let is_expanded = self.expanded_dirs.borrow().contains(&dir);

        let folder_icon = gtk::Stack::new();
        folder_icon.set_transition_type(gtk::StackTransitionType::Crossfade);
        folder_icon.set_transition_duration(if animations_enabled() {
            FOLDER_ICON_ANIMATION_MS
        } else {
            0
        });
        folder_icon.set_hhomogeneous(true);
        folder_icon.set_vhomogeneous(true);
        folder_icon.set_size_request(TREE_ICON_SIZE, TREE_ICON_SIZE);
        folder_icon.set_valign(gtk::Align::Center);

        let closed_icon = gtk::Image::from_icon_name("folder-symbolic");
        closed_icon.set_pixel_size(TREE_ICON_SIZE);
        closed_icon.add_css_class("file-tree-folder-icon");
        let open_icon = gtk::Image::from_icon_name("folder-open-symbolic");
        open_icon.set_pixel_size(TREE_ICON_SIZE);
        open_icon.add_css_class("file-tree-folder-icon");
        folder_icon.add_named(&closed_icon, Some("closed"));
        folder_icon.add_named(&open_icon, Some("open"));
        folder_icon.set_visible_child_name(if is_expanded { "open" } else { "closed" });

        let label = gtk::Label::new(Some(&name));
        label.add_css_class("file-tree-label");
        label.set_halign(gtk::Align::Fill);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_max_width_chars(1);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        content.append(&folder_icon);
        content.append(&label);
        row.append(&content);

        let btn = gtk::Button::new();
        btn.add_css_class("flat");
        btn.add_css_class("file-tree-row");
        btn.add_css_class("file-tree-folder");
        btn.set_child(Some(&row));

        let children_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(if animations_enabled() {
            TREE_ANIMATION_MS
        } else {
            0
        });
        revealer.set_child(Some(&children_box));

        let loaded = Rc::new(RefCell::new(is_expanded));
        if is_expanded {
            if let Some(entries) = preloaded {
                let _ = self.populate_scanned_entries(&children_box, entries, depth + 1);
            } else {
                self.load_children_async(children_box.clone(), dir.clone(), depth + 1);
            }
            revealer.set_reveal_child(true);
        } else {
            revealer.set_reveal_child(false);
        }

        let tree_clone = self.clone();
        let dir_clone = dir.clone();
        let expanded_dirs = Rc::clone(&self.expanded_dirs);
        let folder_icon_clone = folder_icon.clone();
        let revealer_clone = revealer.clone();
        let children_clone = children_box.clone();

        btn.connect_clicked(move |_| {
            let expand = !revealer_clone.reveals_child();
            if expand {
                expanded_dirs.borrow_mut().insert(dir_clone.clone());
                if !*loaded.borrow() {
                    *loaded.borrow_mut() = true;
                    tree_clone.load_children_async(
                        children_clone.clone(),
                        dir_clone.clone(),
                        depth + 1,
                    );
                }
                folder_icon_clone.set_visible_child_name("open");
            } else {
                expanded_dirs.borrow_mut().remove(&dir_clone);
                folder_icon_clone.set_visible_child_name("closed");
            }
            revealer_clone.set_reveal_child(expand);
        });

        node_box.append(&btn);
        node_box.append(&revealer);
        container.append(&node_box);
    }

    fn append_file_row(&self, container: &gtk::Box, path: PathBuf, depth: i32) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.set_height_request(TREE_ROW_HEIGHT);
        append_indent_guides(&row, depth);

        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.set_hexpand(true);
        content.set_valign(gtk::Align::Center);
        content.set_margin_start(4);
        content.set_margin_end(8);

        let icon = gtk::Image::from_icon_name(icon_for_file(&path));
        icon.add_css_class("file-tree-icon");
        icon.set_pixel_size(TREE_ICON_SIZE);

        let label = gtk::Label::new(Some(&name));
        label.add_css_class("file-tree-label");
        label.set_halign(gtk::Align::Fill);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_max_width_chars(1);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_tooltip_text(Some(&name));

        content.append(&icon);
        content.append(&label);
        row.append(&content);

        let btn = gtk::Button::new();
        btn.add_css_class("flat");
        btn.add_css_class("file-tree-row");
        btn.set_child(Some(&row));

        if self.active_file.borrow().as_ref() == Some(&path) {
            btn.add_css_class("file-tree-active");
        }

        let callback = Rc::clone(&self.on_open_file);
        let click_path = path.clone();
        btn.connect_clicked(move |_| {
            callback(click_path.clone());
        });

        self.file_buttons.borrow_mut().insert(path, btn.clone());
        container.append(&btn);
    }
}

fn append_indent_guides(row: &gtk::Box, depth: i32) {
    for _ in 0..=depth {
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 0);
        cell.set_width_request(GUIDE_CELL_WIDTH);
        cell.set_height_request(TREE_ROW_HEIGHT);
        cell.set_valign(gtk::Align::Fill);
        row.append(&cell);
    }
}

fn scan_directory(
    dir: &Path,
    show_pdf: bool,
    expanded: &HashSet<PathBuf>,
    include_expanded: bool,
    cancel: &AtomicBool,
) -> Vec<ScannedEntry> {
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in read_dir.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let is_dir = entry
            .file_type()
            .map(|ft| ft.is_dir())
            .unwrap_or_else(|_| path.is_dir());
        // Keep dotfiles like `.gitignore` visible, but never show Git's
        // internal metadata directory, `.gitkeep` placeholders, or PDFs
        // while the PDF toggle is off.
        if is_dir && name_str == ".git" {
            continue;
        }
        if !is_dir && (is_hidden_tree_file(&name_str) || (!show_pdf && is_pdf(&path))) {
            continue;
        }
        if is_dir {
            dirs.push(path);
        } else if !is_generated_artifact(&path) {
            files.push(path);
        }
    }

    let sort_key = |p: &PathBuf| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    dirs.sort_by_key(sort_key);
    files.sort_by_key(|path| file_sort_key(path));

    let mut entries = Vec::with_capacity(dirs.len() + files.len());
    for subdir in dirs {
        let children = if include_expanded && expanded.contains(&subdir) {
            Some(scan_directory(&subdir, show_pdf, expanded, true, cancel))
        } else {
            None
        };
        entries.push(ScannedEntry {
            path: subdir,
            is_dir: true,
            children,
        });
    }
    for file in files {
        entries.push(ScannedEntry {
            path: file,
            is_dir: false,
            children: None,
        });
    }
    entries
}

fn collect_matching_files(
    dir: &Path,
    query: &str,
    show_pdf: bool,
    cancel: &AtomicBool,
    out: &mut Vec<PathBuf>,
    limit: usize,
) {
    if out.len() >= limit || cancel.load(Ordering::Relaxed) {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.flatten().collect();
    entries.sort_by_key(|entry| {
        let path = entry.path();
        let is_dir = entry
            .file_type()
            .map(|file_type| file_type.is_dir())
            .unwrap_or_else(|_| path.is_dir());
        (
            u8::from(!is_dir),
            file_sort_key(&path),
            entry.file_name().to_string_lossy().to_lowercase(),
        )
    });
    for entry in entries {
        if out.len() >= limit || cancel.load(Ordering::Relaxed) {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let is_dir = entry
            .file_type()
            .map(|ft| ft.is_dir())
            .unwrap_or_else(|_| path.is_dir());
        if is_dir {
            if name_str != ".git" {
                collect_matching_files(&path, query, show_pdf, cancel, out, limit);
            }
        } else if !is_generated_artifact(&path)
            && !is_hidden_tree_file(&name_str)
            && (show_pdf || !is_pdf(&path))
            && name_str.to_ascii_lowercase().contains(query)
        {
            out.push(path);
        }
    }
}

fn is_hidden_tree_file(name: &str) -> bool {
    name.eq_ignore_ascii_case(".gitkeep")
}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

fn file_sort_key(path: &Path) -> (u8, String) {
    let rank = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("tex" | "latex" | "ltx") => 0,
        Some("pdf") => 1,
        _ => 2,
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    (rank, name)
}

fn is_generated_artifact(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lowercase = name.to_ascii_lowercase();
    const SUFFIXES: &[&str] = &[
        ".aux",
        ".log",
        ".out",
        ".toc",
        ".lof",
        ".lot",
        ".fls",
        ".fdb_latexmk",
        ".synctex.gz",
        ".synctex(busy)",
        ".bbl",
        ".blg",
        ".bcf",
        ".run.xml",
        ".xdv",
        ".nav",
        ".snm",
        ".vrb",
        ".idx",
        ".ind",
        ".ilg",
        ".glo",
        ".gls",
        ".glg",
        ".glsdefs",
        ".spl",
        ".brf",
        ".thm",
        ".loa",
        ".mlf",
        ".mlt",
        ".pyg",
        ".acn",
        ".acr",
        ".alg",
    ];
    SUFFIXES.iter().any(|suffix| lowercase.ends_with(suffix))
}

fn display_path(path: &Path) -> String {
    if let Ok(home) = std::env::var("HOME")
        && let Ok(rel) = path.strip_prefix(&home)
    {
        let rel = rel.display().to_string();
        if rel.is_empty() {
            return "~".to_string();
        }
        return format!("~/{rel}");
    }
    path.display().to_string()
}

fn format_counts(dirs: usize, files: usize) -> String {
    let dir_part = (dirs > 0).then(|| tr_plural_count("{count} folder", "{count} folders", dirs));
    let file_part = (files > 0).then(|| tr_plural_count("{count} file", "{count} files", files));
    match (file_part, dir_part) {
        (Some(f), Some(d)) => format!("{f} · {d}"),
        (Some(f), None) => f,
        (None, Some(d)) => d,
        (None, None) => tr("Empty"),
    }
}

fn icon_for_file(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pdf") => "application-pdf-symbolic",
        Some("png" | "jpg" | "jpeg" | "svg" | "webp" | "eps" | "gif" | "bmp" | "ico") => {
            "image-x-generic-symbolic"
        }
        Some("tex" | "latex" | "ltx") => "x-office-document-symbolic",
        Some("bib") => "x-office-address-book-symbolic",
        Some("rs" | "sh" | "py" | "js" | "ts" | "c" | "cpp" | "h") => {
            "application-x-executable-symbolic"
        }
        Some("toml" | "lock" | "nix" | "json" | "yaml" | "yml" | "md" | "txt") => {
            "text-x-generic-symbolic"
        }
        Some("sty" | "cls" | "bst") => "text-x-script-symbolic",
        _ => "text-x-generic-symbolic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitkeep_is_hidden_case_insensitively() {
        assert!(is_hidden_tree_file(".gitkeep"));
        assert!(is_hidden_tree_file(".GITKEEP"));
        assert!(!is_hidden_tree_file(".gitignore"));
    }

    #[test]
    fn pdf_detection_is_case_insensitive() {
        assert!(is_pdf(Path::new("Manuale.pdf")));
        assert!(is_pdf(Path::new("Manuale.PDF")));
        assert!(!is_pdf(Path::new("Manuale.tex")));
    }

    #[test]
    fn tex_files_sort_before_pdfs_and_other_files() {
        let mut files = vec![
            PathBuf::from("notes.txt"),
            PathBuf::from("Manuale.pdf"),
            PathBuf::from("Zeta.tex"),
            PathBuf::from("alfa.tex"),
            PathBuf::from("Appendice.PDF"),
        ];
        files.sort_by_key(|path| file_sort_key(path));
        assert_eq!(
            files,
            vec![
                PathBuf::from("alfa.tex"),
                PathBuf::from("Zeta.tex"),
                PathBuf::from("Appendice.PDF"),
                PathBuf::from("Manuale.pdf"),
                PathBuf::from("notes.txt"),
            ]
        );
    }

    #[test]
    fn generated_latex_artifacts_are_filtered() {
        assert!(is_generated_artifact(Path::new("main.aux")));
        assert!(is_generated_artifact(Path::new("main.synctex.gz")));
        assert!(is_generated_artifact(Path::new("main.fdb_latexmk")));
        assert!(!is_generated_artifact(Path::new("main.tex")));
        assert!(!is_generated_artifact(Path::new("main.pdf")));
    }

    #[test]
    fn scan_directory_sorts_and_includes_expanded_children() {
        let base =
            std::env::temp_dir().join(format!("rutex-file-tree-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("sub")).unwrap();
        fs::create_dir_all(base.join(".git")).unwrap();
        fs::write(base.join("zeta.tex"), "z").unwrap();
        fs::write(base.join("alfa.tex"), "a").unwrap();
        fs::write(base.join("main.aux"), "aux").unwrap();
        fs::write(base.join("sub").join("inside.tex"), "i").unwrap();
        fs::write(base.join(".git").join("config"), "git").unwrap();

        let mut expanded = HashSet::new();
        expanded.insert(base.join("sub"));
        let entries = scan_directory(&base, true, &expanded, true, &AtomicBool::new(false));
        let names: Vec<_> = entries
            .iter()
            .map(|entry| {
                entry
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["sub", "alfa.tex", "zeta.tex"]);
        assert!(entries[0].is_dir);
        assert_eq!(
            entries[0]
                .children
                .as_ref()
                .unwrap()
                .iter()
                .map(|entry| entry
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned())
                .collect::<Vec<_>>(),
            vec!["inside.tex"]
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn search_scan_is_deterministic_and_skips_git_metadata() {
        let base =
            std::env::temp_dir().join(format!("rutex-file-tree-search-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("chapters")).unwrap();
        fs::create_dir_all(base.join(".git")).unwrap();
        fs::write(base.join("main.tex"), "m").unwrap();
        fs::write(base.join("chapters").join("intro.tex"), "i").unwrap();
        fs::write(base.join(".git").join("intro.tex"), "hidden").unwrap();
        fs::write(base.join("intro.aux"), "aux").unwrap();

        let mut matches = Vec::new();
        collect_matching_files(
            &base,
            "intro",
            true,
            &AtomicBool::new(false),
            &mut matches,
            10,
        );
        assert_eq!(matches, vec![base.join("chapters").join("intro.tex")]);
        let _ = fs::remove_dir_all(&base);
    }
}
