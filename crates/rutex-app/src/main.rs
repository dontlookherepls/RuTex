mod diagnostics;
mod file_load;
mod file_ops;
mod file_tree;
mod i18n;
mod menu;
mod open_queue;
mod pdf_preview;
mod recovery;
mod selection_toolbar;
mod settings;
mod smooth_caret;
mod smooth_scroll;
mod source_control;
mod style;
mod synctex;

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use diagnostics::{Diagnostic, parse_latex_diagnostic_with_fallback};
use file_load::{FileLoadStep, PendingFileLoad};
use file_ops::{write_buffer_to_file, write_buffer_to_recovery_file};
use file_tree::FileTree;
use i18n::tr;
use menu::{build_primary_menu, menu_file_row, menu_separator};
use open_queue::{drain_open_files, enqueue_open_file};
use pdf_preview::{PdfPreview, PdfPreviewMsg, PdfPreviewOutput};
use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::{
    Component, ComponentController, ComponentParts, ComponentSender, Controller, RelmApp,
    RelmWidgetExt, adw, gtk,
};
use rutex_compiler::{CompileCancel, CompileOptions, compile_with_latexmk};
use rutex_git::{GitAuth, GitStatus};
use selection_toolbar::install_selection_toolbar;
use settings::SettingsStore;
use smooth_caret::install_smooth_caret;
use smooth_scroll::install_smooth_scrolling;
use source_control::{GitConnectRequest, SourceControl};
use sourceview5::prelude::*;
use style::load_app_css;
use synctex::{SyncTexEdit, SyncTexView};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PANEL_ANIMATION_MS: u32 = 220;
const OPEN_LOADING_DELAY_MS: u64 = 300;
const LOG_FLUSH_INTERVAL_MS: u64 = 40;
const LOG_FLUSH_MAX_BYTES: usize = 4096;
const AUTO_SAVE_DELAY_MS: u64 = 900;
const MAX_LOG_CHARS: i32 = 200_000;
const FILE_LOAD_MAX_STEPS_PER_TICK: usize = 16;
const FILE_LOAD_TICK_BUDGET_MS: u64 = 6;
const SIDEBAR_WIDTH: i32 = 300;
const SIDEBAR_EDGE_MARGIN: i32 = 10;
const PANED_HANDLE_WIDTH: i32 = 6;

fn initial_paned_position(width: i32, saved_position: i32) -> i32 {
    let max = (width - PANED_HANDLE_WIDTH).max(1);
    if saved_position > 0 {
        saved_position.clamp(1, max)
    } else {
        ((width - PANED_HANDLE_WIDTH).max(0) + 1) / 2
    }
}

const SAMPLE_DOCUMENT: &str = r#"\documentclass{article}
\usepackage[utf8]{inputenc}

\title{Welcome to RuTex}
\author{Your Name}

\begin{document}
\maketitle

\section{Introduction}
Start editing your LaTeX document here and press \textbf{Compile} to run \texttt{latexmk}.

\end{document}
"#;

struct LoadingDialog {
    dialog: adw::Dialog,
    pulse_source: glib::SourceId,
}

enum ActiveModal {
    Settings(adw::Dialog),
    About(adw::AboutDialog),
}

impl ActiveModal {
    fn is_visible(&self) -> bool {
        match self {
            Self::Settings(dialog) => dialog.is_visible(),
            Self::About(dialog) => dialog.is_visible(),
        }
    }

    fn close(&self) {
        match self {
            Self::Settings(dialog) => {
                dialog.force_close();
            }
            Self::About(dialog) => {
                dialog.force_close();
            }
        }
    }
}

#[derive(Debug, Clone)]
enum PendingAction {
    OpenDialog,
    OpenFile(PathBuf),
    CloseWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePane {
    Editor,
    Pdf,
}

struct App {
    buffer: sourceview5::Buffer,
    source_view: Option<sourceview5::View>,
    active_pane: ActivePane,
    log_buffer: gtk::TextBuffer,
    log_end_mark: gtk::TextMark,
    log_view: gtk::TextView,
    log_droplet: gtk::Box,
    caret_layer: gtk::Fixed,
    file_tree: FileTree,
    pdf_preview: Controller<PdfPreview>,
    current_file: Option<PathBuf>,
    file_mtime: Option<SystemTime>,
    is_dirty: bool,
    close_dirty: Rc<Cell<bool>>,
    allow_close: Rc<Cell<bool>>,
    is_compiling: bool,
    compile_gen: u64,
    status_text: String,
    pdf_page_count: usize,
    cursor_line: usize,
    cursor_col: usize,
    sidebar_visible: bool,
    sidebar_box: gtk::Box,
    sidebar_anim: Option<adw::TimedAnimation>,
    word_wrap: bool,
    dark_editor: bool,
    match_theme: bool,
    settings: SettingsStore,
    recent_menu_box: gtk::Box,
    word_wrap_action: gio::SimpleAction,
    dark_editor_action: gio::SimpleAction,
    match_theme_action: gio::SimpleAction,
    log_visible: bool,
    log_anim: Option<adw::TimedAnimation>,
    compile_after_save: bool,
    compile_cancel: Option<CompileCancel>,
    auto_save_source: Option<glib::SourceId>,
    pending_jump: Option<Diagnostic>,
    restore_cursor_for: Option<(PathBuf, usize, usize)>,
    pending_action: Option<PendingAction>,
    open_generation: u64,
    pending_open: Option<u64>,
    file_loader: Option<PendingFileLoad>,
    file_load_restore_highlighting: Option<bool>,
    loading_dialog: Option<LoadingDialog>,
    active_modal: Option<ActiveModal>,
    source_control: SourceControl,
    source_control_visible: bool,
    source_control_anim: Option<adw::TimedAnimation>,
    git_busy: bool,
    git_auth: Option<GitAuth>,
    git_status: GitStatus,
    git_op_gen: u64,
    git_refresh_gen: u64,
    git_debounce_gen: u64,
    git_need_fetch: bool,
    git_preserved_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitTaskKind {
    Connect,
    Disconnect,
    Pull,
    Push,
}

impl GitTaskKind {
    fn label(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Disconnect => "disconnect",
            Self::Pull => "pull",
            Self::Push => "push",
        }
    }
}

#[derive(Debug)]
enum AppCmdMsg {
    CompileLogChunk {
        generation: u64,
        text: String,
    },
    CompileFinished {
        generation: u64,
        success: bool,
        cancelled: bool,
        message: String,
        pdf_path: Option<PathBuf>,
    },
    GitRefreshFinished {
        generation: u64,
        fetched: bool,
        result: Result<GitStatus, String>,
        warning: Option<String>,
    },
    GitOpFinished {
        generation: u64,
        kind: GitTaskKind,
        result: Result<GitStatus, String>,
    },
    SyncTexForwardFinished {
        pdf_path: PathBuf,
        result: Result<SyncTexView, String>,
    },
    SyncTexInverseFinished {
        result: Result<SyncTexEdit, String>,
    },
}

#[derive(Debug)]
enum AppMsg {
    OpenDialog,
    OpenFolderDialog,
    FolderOpened(PathBuf),
    TreeFileClicked(PathBuf),
    ToggleSidebar,
    OpenRecent(PathBuf),
    OpenLogLine(String),
    StartupRestore,
    RecoveryResponse {
        recover: bool,
        content_path: PathBuf,
        original_path: Option<PathBuf>,
    },
    SyncTexForward,
    SetWordWrap(bool),
    SetDarkEditor(bool),
    SetActivePane(ActivePane),
    ScheduleAutoSave,
    AutoSave,
    ShowSettings,
    DismissModals,
    EditorThemeChanged,
    CursorMoved(usize, usize),
    FileOpened(PathBuf),
    FileLoadTick(u64),
    ShowLoading(u64, PathBuf),
    Save,
    SaveAsDialog,
    SaveAsCancelled,
    FileSaved(PathBuf),
    ModifiedChanged(bool),
    CloseRequested,
    UnsavedResponse {
        action: PendingAction,
        choice: String,
    },
    Compile,
    ToggleLog,
    EscapePressed,
    OpenPdfExternal,
    ShowPdfInFolder,
    ReloadPdf,
    SetThemeMatch(bool),
    PdfPreviewOutput(PdfPreviewOutput),
    ToggleSourceControl,
    ShowAbout,
    GitConnectRequested,
    GitConnectConfirmed(GitConnectRequest),
    GitDisconnectRequested,
    GitDisconnectConfirmed,
    GitPullRequested,
    GitPushRequested,
    GitPushConfirmed(String),
    GitRefreshRequested,
    GitFileClicked(PathBuf),
    GitDebouncedRefresh(u64),
}

fn tex_file_filters() -> gio::ListStore {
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

fn entry_field(title: &str, entry: &gtk::Entry) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let label = gtk::Label::new(Some(title));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    label.set_halign(gtk::Align::Start);
    container.append(&label);
    container.append(entry);
    container
}

fn schedule_file_load_tick(sender: ComponentSender<App>, generation: u64) {
    glib::idle_add_local_once(move || {
        sender.input(AppMsg::FileLoadTick(generation));
    });
}

fn window_title(current_file: &Option<PathBuf>, is_dirty: bool) -> String {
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

fn cursor_synctex_position(buffer: &sourceview5::Buffer) -> (usize, usize) {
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

fn synctex_column_from_prefix(prefix: &str) -> usize {
    prefix.len() + 1
}

fn char_steps_for_byte_column(line: &str, column: usize) -> usize {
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

fn cursor_line_col(buffer: &sourceview5::Buffer) -> (usize, usize) {
    let Some(mark) = buffer.mark("insert") else {
        return (1, 1);
    };
    let iter = buffer.iter_at_mark(&mark);
    (
        iter.line().max(0) as usize + 1,
        iter.line_offset().max(0) as usize + 1,
    )
}

fn is_binary_file(path: &Path) -> bool {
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

fn page_count_text(page_count: usize) -> String {
    match page_count {
        0 => String::new(),
        1 => "1 page".to_string(),
        n => format!("{n} pages"),
    }
}

fn animate_panel<T: IsA<gtk::Widget>>(
    widget: &T,
    show: bool,
    rest_margin: i32,
    slot: &mut Option<adw::TimedAnimation>,
) {
    if show && widget.is_visible() && widget.opacity() >= 0.999 {
        widget.set_margin_bottom(rest_margin);
        return;
    }
    if !show && !widget.is_visible() {
        return;
    }

    if let Some(previous) = slot.take() {
        previous.pause();
    }

    let widget = widget.clone().upcast::<gtk::Widget>();
    if show {
        if !widget.is_visible() {
            widget.set_opacity(0.0);
            widget.set_margin_bottom(0);
        }
        widget.set_visible(true);
    }

    let from = widget.opacity().clamp(0.0, 1.0);
    let to = if show { 1.0 } else { 0.0 };
    let target_widget = widget.clone();
    let target = adw::CallbackAnimationTarget::new(move |value| {
        let value = value.clamp(0.0, 1.0);
        target_widget.set_opacity(value);
        target_widget.set_margin_bottom((value * rest_margin as f64).round() as i32);
    });

    let animation = adw::TimedAnimation::new(&widget, from, to, PANEL_ANIMATION_MS, target);
    animation.set_easing(if show {
        adw::Easing::EaseOutCubic
    } else {
        adw::Easing::EaseInCubic
    });
    let finish_widget = widget.clone();
    animation.connect_done(move |_| {
        if show {
            finish_widget.set_opacity(1.0);
            finish_widget.set_margin_bottom(rest_margin);
        } else {
            finish_widget.set_visible(false);
            finish_widget.set_opacity(0.0);
            finish_widget.set_margin_bottom(0);
        }
    });
    animation.play();
    *slot = Some(animation);
}

fn animate_sidebar(
    widget: &gtk::Box,
    show: bool,
    rest_margin: i32,
    slot: &mut Option<adw::TimedAnimation>,
) {
    if show && widget.is_visible() && widget.opacity() >= 0.999 {
        widget.set_margin_start(rest_margin);
        return;
    }
    if !show && !widget.is_visible() {
        return;
    }

    if let Some(previous) = slot.take() {
        previous.pause();
    }

    if show {
        if !widget.is_visible() {
            widget.set_opacity(0.0);
            widget.set_margin_start(0);
        }
        widget.set_visible(true);
    }

    let from = widget.opacity().clamp(0.0, 1.0);
    let to = if show { 1.0 } else { 0.0 };
    let target_widget = widget.clone();
    let rest_margin = f64::from(rest_margin);
    let target = adw::CallbackAnimationTarget::new(move |value| {
        let value = value.clamp(0.0, 1.0);
        target_widget.set_opacity(value);
        target_widget.set_margin_start((value * rest_margin).round() as i32);
    });

    let animation = adw::TimedAnimation::new(widget, from, to, PANEL_ANIMATION_MS, target);
    animation.set_easing(if show {
        adw::Easing::EaseOutCubic
    } else {
        adw::Easing::EaseInCubic
    });
    let finish_widget = widget.clone();
    animation.connect_done(move |_| {
        if show {
            finish_widget.set_opacity(1.0);
            finish_widget.set_margin_start(rest_margin.round() as i32);
        } else {
            finish_widget.set_visible(false);
            finish_widget.set_opacity(0.0);
            finish_widget.set_margin_start(0);
        }
    });
    animation.play();
    *slot = Some(animation);
}

fn make_git_button() -> gtk::ToggleButton {
    let button = gtk::ToggleButton::new();

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);

    let glyph = gtk::DrawingArea::new();
    glyph.set_content_width(16);
    glyph.set_content_height(16);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    glyph.set_draw_func(|area, cr, _width, height| {
        let color = area.color();
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        cr.set_line_width(1.6);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        let top = 3.0_f64;
        let bottom = height as f64 - 3.0;
        let stem_x = 5.0_f64;

        // Main branch.
        cr.move_to(stem_x, top);
        cr.line_to(stem_x, bottom);
        let _ = cr.stroke();

        // Side branch curving out from the main branch.
        cr.move_to(stem_x, 8.5);
        cr.curve_to(stem_x + 3.4, 8.5, 11.0, 7.6, 11.0, 5.0);
        let _ = cr.stroke();

        // Commit nodes.
        for (x, y) in [(stem_x, top), (stem_x, bottom), (11.0, 4.5)] {
            cr.arc(x, y, 1.7, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    });

    let label = gtk::Label::new(Some(&tr("git")));
    label.add_css_class("panel-pill-label");

    content.append(&glyph);
    content.append(&label);
    button.set_child(Some(&content));
    button
}

#[relm4::component]
impl Component for App {
    type Init = ();
    type Input = AppMsg;
    type Output = ();
    type CommandOutput = AppCmdMsg;

    view! {
        adw::ApplicationWindow {
            set_title: Some("RuTex"),
            set_default_width: 1100,
            set_default_height: 720,

            #[wrap(Some)]
            set_content = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    #[wrap(Some)]
                    set_title_widget = &adw::WindowTitle {
                        #[watch]
                        set_title: &window_title(&model.current_file, model.is_dirty),
                    },

                    #[name = "menu_button"]
                    pack_end = &gtk::MenuButton {
                        set_icon_name: "open-menu-symbolic",
                        set_tooltip_text: Some(&tr("Main Menu")),
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::Overlay {
                    #[wrap(Some)]
                    #[name = "editor_paned"]
                    set_child = &gtk::Paned::new(gtk::Orientation::Horizontal) {
                        set_wide_handle: true,
                        set_position: 542,
                        set_hexpand: true,
                        set_vexpand: true,
                        set_margin_all: 8,

                        #[wrap(Some)]
                        set_start_child = &gtk::Overlay {
                            add_css_class: "rutex-pane",
                            add_css_class: "rutex-editor",
                            #[watch]
                            set_class_active: ("rutex-editor-dark", model.dark_editor),
                            #[watch]
                            set_class_active: ("pane-active", model.active_pane == ActivePane::Editor),
                            set_overflow: gtk::Overflow::Hidden,
                            set_margin_end: 0,

                            #[wrap(Some)]
                            set_child = &gtk::ScrolledWindow {
                                set_vexpand: true,
                                set_hexpand: true,

                                #[name = "source_view"]
                                sourceview5::View::with_buffer(&model.buffer) {
                                    set_monospace: true,
                                    set_show_line_numbers: false,
                                    set_highlight_current_line: true,
                                    set_cursor_visible: true,
                                    set_auto_indent: true,
                                    set_insert_spaces_instead_of_tabs: true,
                                    set_tab_width: 2,
                                    set_margin_all: 0,
                                    #[watch]
                                    set_wrap_mode: if model.word_wrap {
                                        gtk::WrapMode::WordChar
                                    } else {
                                        gtk::WrapMode::None
                                    },
                                },
                            },

                            add_overlay = &model.caret_layer.clone() {
                                set_can_target: false,
                                set_hexpand: true,
                                set_vexpand: true,
                                set_halign: gtk::Align::Fill,
                                set_valign: gtk::Align::Fill,
                            },
                        },

                        #[wrap(Some)]
                        set_end_child = &gtk::Box {
                            add_css_class: "rutex-pane",
                            #[watch]
                            set_class_active: ("pane-active", model.active_pane == ActivePane::Pdf),
                            set_overflow: gtk::Overflow::Hidden,
                            set_margin_start: 0,
                            set_hexpand: true,
                            set_vexpand: true,

                            append = model.pdf_preview.widget(),
                        },
                    },

                    add_overlay = &model.sidebar_box.clone() {
                        set_halign: gtk::Align::Start,
                        set_valign: gtk::Align::Fill,
                        set_margin_top: SIDEBAR_EDGE_MARGIN,
                        set_margin_bottom: SIDEBAR_EDGE_MARGIN,
                        set_margin_start: 0,
                    },

                    add_overlay = &model.source_control.widget().clone() {
                        set_halign: gtk::Align::Start,
                        set_valign: gtk::Align::End,
                        set_margin_start: 14,
                        set_margin_bottom: 14,
                    },

                    add_overlay = &model.log_droplet.clone() {
                        set_orientation: gtk::Orientation::Vertical,
                        set_halign: gtk::Align::End,
                        set_valign: gtk::Align::End,
                        set_margin_end: 12,
                        set_margin_bottom: 12,
                        set_width_request: 660,
                        set_height_request: 340,
                        set_visible: false,
                        add_css_class: "log-droplet",

                        gtk::Box {
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 6,
                            set_margin_start: 12,
                            set_margin_end: 6,
                            set_margin_top: 8,
                            set_margin_bottom: 8,
                            add_css_class: "log-header",

                            gtk::Label {
                                set_label: "● ● ●",
                                add_css_class: "log-dots",
                                set_valign: gtk::Align::Center,
                            },

                            gtk::Image {
                                set_icon_name: Some("utilities-terminal-symbolic"),
                                add_css_class: "dim-label",
                            },

                            gtk::Label {
                                set_label: &tr("Terminal"),
                                add_css_class: "heading",
                                add_css_class: "log-title",
                                set_hexpand: true,
                                set_halign: gtk::Align::Start,
                            },

                            gtk::Button {
                                set_icon_name: "window-close-symbolic",
                                set_tooltip_text: Some(&tr("Close Terminal")),
                                add_css_class: "flat",
                                add_css_class: "terminal-close",
                                connect_clicked => AppMsg::ToggleLog,
                            },
                        },

                        gtk::ScrolledWindow {
                            set_vexpand: true,
                            set_hexpand: true,
                            set_policy: (gtk::PolicyType::Automatic, gtk::PolicyType::Automatic),

                            #[local_ref]
                            log_view -> gtk::TextView {
                                set_editable: false,
                                set_cursor_visible: false,
                                set_monospace: true,
                                set_wrap_mode: gtk::WrapMode::None,
                                set_margin_all: 12,
                                set_left_margin: 14,
                                set_right_margin: 14,
                                set_pixels_below_lines: 2,
                                add_css_class: "terminal-view",
                            },
                        },
                    },
                },

                add_bottom_bar = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 6,
                    add_css_class: "rutex-bottom-bar",

                    gtk::ToggleButton {
                        set_tooltip_text: Some(&tr("Toggle Project Files (Ctrl+Shift+E)")),
                        add_css_class: "flat",
                        add_css_class: "panel-pill",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_active: model.sidebar_visible,
                        connect_clicked => AppMsg::ToggleSidebar,

                        #[wrap(Some)]
                        set_child = &gtk::Box {
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 4,
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,

                            gtk::Image {
                                #[watch]
                                set_icon_name: Some(if model.sidebar_visible {
                                    "folder-open-symbolic"
                                } else {
                                    "folder-symbolic"
                                }),
                                set_pixel_size: 16,
                            },

                            gtk::Label {
                                set_label: &tr("folder"),
                                add_css_class: "panel-pill-label",
                            },
                        },
                    },

                    #[local_ref]
                    git_button -> gtk::ToggleButton {
                        set_tooltip_text: Some(&tr("Toggle Git / Source Control (Ctrl+Shift+G)")),
                        add_css_class: "flat",
                        add_css_class: "panel-pill",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_active: model.source_control_visible,
                        connect_clicked => AppMsg::ToggleSourceControl,
                    },

                    gtk::Label {
                        set_label: "|",
                        add_css_class: "bottom-bar-separator",
                        add_css_class: "dim-label",
                        set_valign: gtk::Align::Center,
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_hexpand: true,
                        set_halign: gtk::Align::Start,

                        gtk::Label {
                            #[watch]
                            set_label: &model.status_text,
                            add_css_class: "dim-label",
                            add_css_class: "caption",
                            add_css_class: "status-indicator",
                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                            set_margin_start: 2,
                            set_halign: gtk::Align::Start,
                        },

                        gtk::Label {
                            #[watch]
                            set_label: &page_count_text(model.pdf_page_count),
                            #[watch]
                            set_visible: model.pdf_page_count > 0,
                            add_css_class: "dim-label",
                            add_css_class: "caption",
                            set_halign: gtk::Align::Start,
                        },
                    },

                    gtk::Label {
                        #[watch]
                        set_label: &format!(
                            "{} {}, {} {}",
                            tr("Ln"),
                            model.cursor_line,
                            tr("Col"),
                            model.cursor_col
                        ),
                        add_css_class: "dim-label",
                        add_css_class: "caption",
                        add_css_class: "numeric",
                        set_margin_end: 6,
                    },

                    gtk::ToggleButton {
                        set_icon_name: "utilities-terminal-symbolic",
                        set_tooltip_text: Some(&tr("Toggle Terminal")),
                        add_css_class: "flat",
                        #[watch]
                        set_active: model.log_visible,
                        connect_clicked => AppMsg::ToggleLog,
                    },

                    gtk::Button {
                        #[watch]
                        set_tooltip_text: Some(&if model.is_compiling {
                            tr("Cancel compilation")
                        } else {
                            tr("Compile (Ctrl+B / F5)")
                        }),
                        add_css_class: "flat",
                        add_css_class: "panel-pill",
                        set_valign: gtk::Align::Center,
                        connect_clicked => AppMsg::Compile,

                        #[wrap(Some)]
                        set_child = &gtk::Box {
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 4,
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,

                            gtk::Image {
                                #[watch]
                                set_icon_name: Some(if model.is_compiling {
                                    "media-playback-stop-symbolic"
                                } else {
                                    "media-playback-start-symbolic"
                                }),
                                set_pixel_size: 16,
                            },

                            gtk::Label {
                                #[watch]
                                set_label: &if model.is_compiling {
                                    tr("cancel")
                                } else {
                                    tr("compile")
                                },
                                add_css_class: "panel-pill-label",
                            },
                        },
                    },
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let lang_manager = sourceview5::LanguageManager::default();
        let buffer = match lang_manager.language("latex") {
            Some(lang) => sourceview5::Buffer::with_language(&lang),
            None => sourceview5::Buffer::new(None),
        };
        buffer.set_highlight_matching_brackets(true);
        buffer.set_text(SAMPLE_DOCUMENT);
        buffer.set_modified(false);
        let initial_dark_editor = adw::StyleManager::default().is_dark();
        let settings = SettingsStore::load(initial_dark_editor);
        let initial_settings = settings.get();
        let initial_dark_editor = initial_settings.dark_editor;
        root.set_default_size(
            initial_settings.window_width.max(320),
            initial_settings.window_height.max(240),
        );
        apply_editor_style_scheme(&buffer, initial_dark_editor);

        let theme_sender = sender.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| {
            theme_sender.input(AppMsg::EditorThemeChanged);
        });

        let last_cursor = Rc::new(Cell::new(cursor_line_col(&buffer)));
        let change_sender = sender.clone();
        let change_cursor = Rc::clone(&last_cursor);
        buffer.connect_changed(move |buf| {
            let pos = cursor_line_col(buf);
            if change_cursor.replace(pos) != pos {
                change_sender.input(AppMsg::CursorMoved(pos.0, pos.1));
            }
            if buf.is_modified() {
                change_sender.input(AppMsg::ScheduleAutoSave);
            }
        });

        let modified_sender = sender.clone();
        buffer.connect_modified_changed(move |buf| {
            modified_sender.input(AppMsg::ModifiedChanged(buf.is_modified()));
        });

        let cursor_sender = sender.clone();
        let notify_cursor = Rc::clone(&last_cursor);
        buffer.connect_cursor_position_notify(move |buf| {
            let pos = cursor_line_col(buf);
            if notify_cursor.replace(pos) != pos {
                cursor_sender.input(AppMsg::CursorMoved(pos.0, pos.1));
            }
        });

        let log_buffer = gtk::TextBuffer::new(None);
        let diagnostic_tag = gtk::TextTag::new(Some("diagnostic"));
        diagnostic_tag.set_underline(gtk::pango::Underline::Single);
        log_buffer.tag_table().add(&diagnostic_tag);
        let log_end_iter = log_buffer.end_iter();
        let log_end_mark = log_buffer.create_mark(Some("log-end"), &log_end_iter, false);
        let log_view = gtk::TextView::with_buffer(&log_buffer);
        let log_click = gtk::GestureClick::new();
        log_click.set_button(1);
        let click_log_view = log_view.clone();
        let click_log_sender = sender.clone();
        log_click.connect_pressed(move |_, _, x, y| {
            let Some(iter) = click_log_view.iter_at_location(x as i32, y as i32) else {
                return;
            };
            let mut line_start = iter;
            line_start.set_line_offset(0);
            let mut line_end = line_start;
            line_end.forward_to_line_end();
            let line = click_log_view
                .buffer()
                .text(&line_start, &line_end, true)
                .to_string();
            click_log_sender.input(AppMsg::OpenLogLine(line));
        });
        log_view.add_controller(log_click);
        let log_droplet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let caret_layer = gtk::Fixed::new();

        let tree_file_sender = sender.clone();
        let tree_folder_sender = sender.clone();
        let file_tree = FileTree::new(
            move |path| {
                tree_file_sender.input(AppMsg::TreeFileClicked(path));
            },
            move || {
                tree_folder_sender.input(AppMsg::OpenFolderDialog);
            },
        );
        if !initial_settings.last_folder.is_empty() {
            let folder = PathBuf::from(&initial_settings.last_folder);
            if folder.is_dir() {
                file_tree.set_root_dir(folder);
            }
        }

        let sc_connect_sender = sender.clone();
        let sc_disconnect_sender = sender.clone();
        let sc_pull_sender = sender.clone();
        let sc_push_sender = sender.clone();
        let sc_refresh_sender = sender.clone();
        let sc_file_sender = sender.clone();
        let source_control = SourceControl::new(
            move || {
                sc_connect_sender.input(AppMsg::GitConnectRequested);
            },
            move || {
                sc_disconnect_sender.input(AppMsg::GitDisconnectRequested);
            },
            move || {
                sc_pull_sender.input(AppMsg::GitPullRequested);
            },
            move || {
                sc_push_sender.input(AppMsg::GitPushRequested);
            },
            move || {
                sc_refresh_sender.input(AppMsg::GitRefreshRequested);
            },
            move |path| {
                sc_file_sender.input(AppMsg::GitFileClicked(path));
            },
        );

        let pdf_preview = PdfPreview::builder()
            .launch(settings.clone())
            .forward(sender.input_sender(), AppMsg::PdfPreviewOutput);

        let actions = gio::SimpleActionGroup::new();

        let open_action = gio::SimpleAction::new("open", None);
        let open_sender = sender.clone();
        open_action.connect_activate(move |_, _| {
            open_sender.input(AppMsg::OpenDialog);
        });
        actions.add_action(&open_action);

        let save_action = gio::SimpleAction::new("save", None);
        let save_sender = sender.clone();
        save_action.connect_activate(move |_, _| {
            save_sender.input(AppMsg::Save);
        });
        actions.add_action(&save_action);

        let save_as_action = gio::SimpleAction::new("save-as", None);
        let save_as_sender = sender.clone();
        save_as_action.connect_activate(move |_, _| {
            save_as_sender.input(AppMsg::SaveAsDialog);
        });
        actions.add_action(&save_as_action);

        let compile_action = gio::SimpleAction::new("compile", None);
        let compile_sender = sender.clone();
        compile_action.connect_activate(move |_, _| {
            compile_sender.input(AppMsg::Compile);
        });
        actions.add_action(&compile_action);

        let open_pdf_action = gio::SimpleAction::new("open-pdf", None);
        let open_pdf_sender = sender.clone();
        open_pdf_action.connect_activate(move |_, _| {
            open_pdf_sender.input(AppMsg::OpenPdfExternal);
        });
        actions.add_action(&open_pdf_action);

        let show_folder_action = gio::SimpleAction::new("show-folder", None);
        let show_folder_sender = sender.clone();
        show_folder_action.connect_activate(move |_, _| {
            show_folder_sender.input(AppMsg::ShowPdfInFolder);
        });
        actions.add_action(&show_folder_action);

        let reload_pdf_action = gio::SimpleAction::new("reload-pdf", None);
        let reload_pdf_sender = sender.clone();
        reload_pdf_action.connect_activate(move |_, _| {
            reload_pdf_sender.input(AppMsg::ReloadPdf);
        });
        actions.add_action(&reload_pdf_action);

        let toggle_sidebar_action = gio::SimpleAction::new("toggle-sidebar", None);
        let sidebar_sender = sender.clone();
        toggle_sidebar_action.connect_activate(move |_, _| {
            sidebar_sender.input(AppMsg::ToggleSidebar);
        });
        actions.add_action(&toggle_sidebar_action);

        let toggle_source_control_action = gio::SimpleAction::new("toggle-source-control", None);
        let source_control_sender = sender.clone();
        toggle_source_control_action.connect_activate(move |_, _| {
            source_control_sender.input(AppMsg::ToggleSourceControl);
        });
        actions.add_action(&toggle_source_control_action);

        let settings_action = gio::SimpleAction::new("settings", None);
        let settings_sender = sender.clone();
        settings_action.connect_activate(move |_, _| {
            settings_sender.input(AppMsg::ShowSettings);
        });
        actions.add_action(&settings_action);

        let synctex_action = gio::SimpleAction::new("synctex-forward", None);
        let synctex_sender = sender.clone();
        synctex_action.connect_activate(move |_, _| {
            synctex_sender.input(AppMsg::SyncTexForward);
        });
        actions.add_action(&synctex_action);

        let about_action = gio::SimpleAction::new("about", None);
        let about_sender = sender.clone();
        about_action.connect_activate(move |_, _| {
            about_sender.input(AppMsg::ShowAbout);
        });
        actions.add_action(&about_action);

        let word_wrap_action = gio::SimpleAction::new_stateful(
            "word-wrap",
            None,
            &glib::Variant::from(initial_settings.word_wrap),
        );
        let wrap_sender = sender.clone();
        word_wrap_action.connect_change_state(move |action, value| {
            if let Some(active) = value.and_then(|v| v.get::<bool>()) {
                action.set_state(&glib::Variant::from(active));
                wrap_sender.input(AppMsg::SetWordWrap(active));
            }
        });
        actions.add_action(&word_wrap_action);

        let dark_editor_action = gio::SimpleAction::new_stateful(
            "dark-editor",
            None,
            &glib::Variant::from(initial_dark_editor),
        );
        let dark_sender = sender.clone();
        dark_editor_action.connect_change_state(move |action, value| {
            if let Some(active) = value.and_then(|v| v.get::<bool>()) {
                action.set_state(&glib::Variant::from(active));
                dark_sender.input(AppMsg::SetDarkEditor(active));
            }
        });
        actions.add_action(&dark_editor_action);

        let match_theme_action = gio::SimpleAction::new_stateful(
            "match-theme",
            None,
            &glib::Variant::from(initial_settings.match_theme),
        );
        let theme_sender = sender.clone();
        match_theme_action.connect_change_state(move |action, value| {
            if let Some(active) = value.and_then(|v| v.get::<bool>()) {
                action.set_state(&glib::Variant::from(active));
                theme_sender.input(AppMsg::SetThemeMatch(active));
            }
        });
        actions.add_action(&match_theme_action);

        root.insert_action_group("win", Some(&actions));

        let app = relm4::main_adw_application();
        app.set_accels_for_action("win.open", &["<Primary>o"]);
        app.set_accels_for_action("win.save", &["<Primary>s"]);
        app.set_accels_for_action("win.save-as", &["<Primary><Shift>s"]);
        app.set_accels_for_action("win.compile", &["<Primary>b", "F5"]);
        app.set_accels_for_action("win.toggle-sidebar", &["<Primary><Shift>e"]);
        app.set_accels_for_action("win.toggle-source-control", &["<Primary><Shift>g"]);
        app.set_accels_for_action("win.synctex-forward", &["<Primary><Shift>j"]);
        app.set_accels_for_action("win.word-wrap", &["<Alt>z"]);

        let (cursor_line, cursor_col) = cursor_line_col(&buffer);
        let close_dirty = Rc::new(Cell::new(false));
        let allow_close = Rc::new(Cell::new(false));

        let close_dirty_check = Rc::clone(&close_dirty);
        let allow_close_check = Rc::clone(&allow_close);
        let close_sender = sender.clone();
        let close_settings = settings.clone();
        root.connect_close_request(move |window| {
            close_settings.update(|settings| {
                settings.window_width = window.width().max(320);
                settings.window_height = window.height().max(240);
                settings.window_maximized = window.is_maximized();
            });
            close_settings.save_now();
            if !allow_close_check.get() && close_dirty_check.get() {
                close_sender.input(AppMsg::CloseRequested);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });

        let width_settings = settings.clone();
        root.connect_notify_local(Some("default-width"), move |window, _| {
            let width = window.width();
            if width >= 320 {
                width_settings.update(|settings| settings.window_width = width);
                width_settings.schedule_save();
            }
        });
        let height_settings = settings.clone();
        root.connect_notify_local(Some("default-height"), move |window, _| {
            let height = window.height();
            if height >= 240 {
                height_settings.update(|settings| settings.window_height = height);
                height_settings.schedule_save();
            }
        });
        let maximized_settings = settings.clone();
        root.connect_notify_local(Some("maximized"), move |window, _| {
            let maximized = window.is_maximized();
            maximized_settings.update(|settings| settings.window_maximized = maximized);
            maximized_settings.schedule_save();
        });

        let sidebar_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sidebar_box.set_overflow(gtk::Overflow::Hidden);
        sidebar_box.set_hexpand(false);
        sidebar_box.set_vexpand(true);
        sidebar_box.set_size_request(SIDEBAR_WIDTH, -1);
        sidebar_box.set_opacity(0.0);
        sidebar_box.set_visible(false);
        sidebar_box.add_css_class("folder-droplet");
        sidebar_box.add_css_class("git-droplet");
        sidebar_box.add_css_class("rutex-folder-view");
        sidebar_box.append(file_tree.widget());

        let (menu_popover, recent_menu_box) = build_primary_menu(sender.clone());

        let mut model = App {
            buffer,
            source_view: None,
            active_pane: ActivePane::Editor,
            log_buffer,
            log_end_mark,
            log_view: log_view.clone(),
            log_droplet,
            caret_layer,
            file_tree,
            pdf_preview,
            current_file: None,
            file_mtime: None,
            is_dirty: false,
            close_dirty,
            allow_close,
            is_compiling: false,
            compile_gen: 0,
            status_text: tr("Ready"),
            pdf_page_count: 0,
            cursor_line,
            cursor_col,
            sidebar_visible: false,
            sidebar_box: sidebar_box.clone(),
            sidebar_anim: None,
            word_wrap: initial_settings.word_wrap,
            dark_editor: initial_dark_editor,
            match_theme: initial_settings.match_theme,
            settings: settings.clone(),
            recent_menu_box,
            word_wrap_action: word_wrap_action.clone(),
            dark_editor_action: dark_editor_action.clone(),
            match_theme_action: match_theme_action.clone(),
            log_visible: false,
            log_anim: None,
            compile_after_save: false,
            compile_cancel: None,
            auto_save_source: None,
            pending_jump: None,
            restore_cursor_for: if initial_settings.last_file.is_empty() {
                None
            } else {
                Some((
                    PathBuf::from(&initial_settings.last_file),
                    initial_settings.last_cursor_line.max(1) as usize,
                    initial_settings.last_cursor_col.max(1) as usize,
                ))
            },
            pending_action: None,
            open_generation: 0,
            pending_open: None,
            file_loader: None,
            file_load_restore_highlighting: None,
            loading_dialog: None,
            active_modal: None,
            source_control,
            source_control_visible: false,
            source_control_anim: None,
            git_busy: false,
            git_auth: None,
            git_status: GitStatus::default(),
            git_op_gen: 0,
            git_refresh_gen: 0,
            git_debounce_gen: 0,
            git_need_fetch: false,
            git_preserved_error: None,
        };

        let git_button = make_git_button();
        let widgets = view_output!();
        widgets.menu_button.set_popover(Some(&menu_popover));
        model.refresh_recent_menu(&sender);
        let menu_dismiss_sender = sender.clone();
        widgets.menu_button.connect_active_notify(move |button| {
            if button.is_active() {
                menu_dismiss_sender.input(AppMsg::DismissModals);
            }
        });
        model.source_view = Some(widgets.source_view.clone());

        let editor_focus_sender = sender.clone();
        widgets.source_view.connect_has_focus_notify(move |view| {
            if view.has_focus() {
                editor_focus_sender.input(AppMsg::SetActivePane(ActivePane::Editor));
            }
        });

        let pdf_widget = model.pdf_preview.widget().clone();
        pdf_widget.set_focusable(true);
        let pdf_focus_sender = sender.clone();
        pdf_widget.connect_has_focus_notify(move |widget| {
            if widget.has_focus() {
                pdf_focus_sender.input(AppMsg::SetActivePane(ActivePane::Pdf));
            }
        });
        let pdf_click_widget = pdf_widget.clone();
        let pdf_click_controller = gtk::EventControllerLegacy::new();
        pdf_click_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        pdf_click_controller.connect_event(move |_, event| {
            if let Some(button) = event.downcast_ref::<gdk::ButtonEvent>()
                && button.event_type() == gdk::EventType::ButtonPress
            {
                let _ = pdf_click_widget.grab_focus();
            }
            glib::Propagation::Proceed
        });
        pdf_widget.add_controller(pdf_click_controller);

        let paned = widgets.editor_paned.clone();
        let saved_paneda_position = initial_settings.paned_position;
        let paned_settings = settings.clone();
        paned.connect_position_notify(move |paned| {
            let position = paned.position();
            if position <= 0 {
                return;
            }
            paned_settings.update(|settings| settings.paned_position = position);
            paned_settings.schedule_save();
        });
        let paned_initialized = Rc::new(Cell::new(false));
        let notify_initialized = Rc::clone(&paned_initialized);
        paned.connect_notify_local(Some("width"), move |paned, _| {
            if notify_initialized.get() {
                return;
            }
            let width = paned.width();
            if width <= 0 {
                return;
            }
            notify_initialized.set(true);
            paned.set_position(initial_paned_position(width, saved_paneda_position));
        });
        let map_initialized = Rc::clone(&paned_initialized);
        paned.connect_map(move |paned| {
            let paned = paned.clone();
            let initialized = Rc::clone(&map_initialized);
            glib::idle_add_local_once(move || {
                if initialized.get() {
                    return;
                }
                let width = paned.width();
                if width <= 0 {
                    return;
                }
                initialized.set(true);
                paned.set_position(initial_paned_position(width, saved_paneda_position));
            });
        });

        let compact_panel = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 720sp")
                .expect("valid breakpoint condition"),
        );
        let source_panel = model.source_control.widget();
        let compact_width = glib::Value::from(320i32);
        let compact_height = glib::Value::from(360i32);
        let compact_margin_start = glib::Value::from(8i32);
        let compact_margin_bottom = glib::Value::from(8i32);
        compact_panel.add_setter(source_panel, "width-request", Some(&compact_width));
        compact_panel.add_setter(source_panel, "height-request", Some(&compact_height));
        compact_panel.add_setter(source_panel, "margin-start", Some(&compact_margin_start));
        compact_panel.add_setter(source_panel, "margin-bottom", Some(&compact_margin_bottom));
        root.add_breakpoint(compact_panel);

        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let escape_sender = sender.clone();
        let arrow_view = widgets.source_view.clone();
        let arrow_root = root.clone();
        key_controller.connect_key_pressed(move |_, key, _, modifiers| {
            if key == gdk::Key::Escape {
                escape_sender.input(AppMsg::EscapePressed);
                return glib::Propagation::Proceed;
            }
            let arrow = matches!(
                key,
                gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down
            );
            if !arrow || arrow_view.has_focus() {
                return glib::Propagation::Proceed;
            }
            if let Some(focus) = gtk::prelude::GtkWindowExt::focus(&arrow_root)
                && (focus.is::<gtk::Entry>()
                    || focus.is::<gtk::PasswordEntry>()
                    || focus.is::<gtk::SearchEntry>()
                    || focus.is::<gtk::SpinButton>()
                    || focus.is::<gtk::Text>()
                    || focus.is::<gtk::TextView>())
            {
                return glib::Propagation::Proceed;
            }

            let extend = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            let word = modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                || modifiers.contains(gdk::ModifierType::ALT_MASK);
            let (step, count) = match key {
                gdk::Key::Left => (
                    if word {
                        gtk::MovementStep::Words
                    } else {
                        gtk::MovementStep::LogicalPositions
                    },
                    -1,
                ),
                gdk::Key::Right => (
                    if word {
                        gtk::MovementStep::Words
                    } else {
                        gtk::MovementStep::LogicalPositions
                    },
                    1,
                ),
                gdk::Key::Up => (gtk::MovementStep::DisplayLines, -1),
                gdk::Key::Down => (gtk::MovementStep::DisplayLines, 1),
                _ => return glib::Propagation::Proceed,
            };
            arrow_view.grab_focus();
            arrow_view.emit_move_cursor(step, count, extend);
            glib::Propagation::Stop
        });
        root.add_controller(key_controller);

        let focus_view = widgets.source_view.clone();
        root.connect_map(move |_| {
            focus_view.grab_focus();
        });
        gtk::prelude::GtkWindowExt::set_focus(&root, Some(&widgets.source_view));

        if let Some(scrolled) = widgets
            .source_view
            .parent()
            .and_then(|parent| parent.downcast::<gtk::ScrolledWindow>().ok())
        {
            install_smooth_scrolling(&scrolled);
        }
        install_smooth_caret(&widgets.source_view, &model.caret_layer);
        install_selection_toolbar(&widgets.source_view, &model.buffer);
        if initial_settings.window_maximized {
            let maximize_root = root.clone();
            glib::idle_add_local_once(move || {
                maximize_root.maximize();
            });
        }
        let open_sender = sender.clone();
        relm4::main_adw_application().connect_open(move |_, _files, _| {
            for path in drain_open_files() {
                open_sender.input(AppMsg::FileOpened(path));
            }
        });
        let startup_sender = sender.clone();
        glib::idle_add_local_once(move || {
            startup_sender.input(AppMsg::StartupRestore);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match msg {
            AppMsg::ModifiedChanged(dirty) => {
                self.is_dirty = dirty;
                self.close_dirty.set(dirty);
                if !dirty && self.source_control_visible {
                    self.schedule_git_refresh(&sender);
                }
            }
            AppMsg::CloseRequested => {
                if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::CloseWindow, &sender, root);
                } else {
                    self.allow_close.set(true);
                    root.close();
                }
            }
            AppMsg::UnsavedResponse { action, choice } => match choice.as_str() {
                "discard" => {
                    self.buffer.set_modified(false);
                    self.is_dirty = false;
                    self.close_dirty.set(false);
                    recovery::clear();
                    self.run_pending_action(action, &sender, root);
                }
                "save" => {
                    if let Some(path) = self.current_file.clone() {
                        if self.save_to_path(path) {
                            self.run_pending_action(action, &sender, root);
                        }
                    } else {
                        self.pending_action = Some(action);
                        sender.input(AppMsg::SaveAsDialog);
                    }
                }
                _ => {
                    self.pending_action = None;
                    self.pending_jump = None;
                }
            },
            AppMsg::ToggleSidebar => {
                if self.sidebar_visible {
                    self.hide_sidebar();
                } else {
                    self.show_sidebar(&sender);
                }
            }
            AppMsg::SetWordWrap(active) => {
                self.word_wrap = active;
                self.word_wrap_action
                    .set_state(&glib::Variant::from(active));
                self.settings.update(|settings| settings.word_wrap = active);
                self.settings.save_now();
            }
            AppMsg::SetDarkEditor(active) => {
                self.dark_editor = active;
                self.dark_editor_action
                    .set_state(&glib::Variant::from(active));
                self.settings
                    .update(|settings| settings.dark_editor = active);
                self.settings.save_now();
                self.apply_editor_style_scheme();
            }
            AppMsg::SetActivePane(pane) => {
                self.active_pane = pane;
            }
            AppMsg::ScheduleAutoSave => {
                if let Some(source) = self.auto_save_source.take() {
                    source.remove();
                }
                let auto_save_sender = sender.clone();
                let source = glib::timeout_add_local_once(
                    Duration::from_millis(AUTO_SAVE_DELAY_MS),
                    move || {
                        auto_save_sender.input(AppMsg::AutoSave);
                    },
                );
                self.auto_save_source = Some(source);
            }
            AppMsg::AutoSave => {
                self.auto_save_source = None;
                if !self.is_dirty || self.pending_open.is_some() {
                    return;
                }
                if self.is_compiling {
                    sender.input(AppMsg::ScheduleAutoSave);
                    return;
                }
                if let Some(path) = self.current_file.clone() {
                    let _ = self.write_recovery_snapshot(Some(&path));
                    self.auto_save_to_path(path);
                } else if self.write_recovery_snapshot(None) {
                    self.status_text = tr("Recovery snapshot saved");
                }
            }
            AppMsg::OpenLogLine(line) => {
                if let Some(diagnostic) =
                    parse_latex_diagnostic_with_fallback(&line, self.current_file.as_ref())
                {
                    self.open_diagnostic(diagnostic, &sender, root);
                }
            }
            AppMsg::StartupRestore => {
                if let Some(pending) = recovery::pending() {
                    self.show_recovery_dialog(pending, &sender, root);
                } else if self.pending_open.is_none() && self.current_file.is_none() {
                    self.restore_session_file(&sender);
                }
            }
            AppMsg::RecoveryResponse {
                recover,
                content_path,
                original_path,
            } => {
                if recover {
                    self.recover_document(&content_path, original_path);
                } else {
                    recovery::clear();
                    self.restore_session_file(&sender);
                }
            }
            AppMsg::OpenRecent(path) => {
                if self.current_file.as_ref() == Some(&path) {
                    self.focus_editor();
                    return;
                }
                if !path.is_file() {
                    self.status_text = tr("File not found");
                    return;
                }
                if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::OpenFile(path), &sender, root);
                } else {
                    sender.input(AppMsg::FileOpened(path));
                }
            }
            AppMsg::SyncTexForward => {
                self.start_synctex_forward(&sender);
            }
            AppMsg::ShowSettings => {
                self.show_settings_dialog(&sender, root);
            }
            AppMsg::DismissModals => {
                self.dismiss_active_modal();
            }
            AppMsg::EditorThemeChanged => {
                self.apply_editor_style_scheme();
            }
            AppMsg::CursorMoved(line, col) => {
                self.cursor_line = line;
                self.cursor_col = col;
                self.settings.update(|settings| {
                    settings.last_cursor_line = line.max(1).min(i32::MAX as usize) as i32;
                    settings.last_cursor_col = col.max(1).min(i32::MAX as usize) as i32;
                });
            }
            AppMsg::OpenFolderDialog => {
                self.dismiss_active_modal();
                let dialog = gtk::FileDialog::builder()
                    .title(tr("Open Project Folder"))
                    .modal(true)
                    .build();

                if let Some(dir) = self.file_tree.current_root().or_else(|| {
                    self.current_file
                        .as_ref()
                        .and_then(|p| p.parent().map(Path::to_path_buf))
                }) {
                    dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
                }

                let folder_sender = sender.clone();
                dialog.select_folder(Some(root), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res
                        && let Some(path) = file.path()
                    {
                        folder_sender.input(AppMsg::FolderOpened(path));
                    }
                });
            }
            AppMsg::FolderOpened(dir) => {
                let folder_string = dir.to_string_lossy().into_owned();
                self.settings
                    .update(|settings| settings.last_folder = folder_string);
                self.settings.save_now();
                self.file_tree.set_root_dir(dir);
                // Cancel any in-flight Git work from the previously open folder.
                self.git_busy = false;
                self.git_auth = None;
                self.git_preserved_error = None;
                self.git_op_gen = self.git_op_gen.wrapping_add(1);
                self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
                self.git_debounce_gen = self.git_debounce_gen.wrapping_add(1);
                self.git_status = GitStatus::default();
                let project = self.git_project_dir();
                self.source_control.set_busy(false, "");
                self.source_control.set_status_ready(true);
                self.source_control
                    .set_status(&self.git_status, project.as_deref(), None);
                self.show_sidebar(&sender);
            }
            AppMsg::TreeFileClicked(path) => {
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
                } else if self.current_file.as_ref() == Some(&path) {
                    self.focus_editor();
                } else if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::OpenFile(path), &sender, root);
                } else {
                    sender.input(AppMsg::FileOpened(path));
                }
            }
            AppMsg::EscapePressed => {
                if self.dismiss_active_modal() {
                    return;
                }
                if self.source_control_visible {
                    self.hide_source_control();
                }
                if self.sidebar_visible {
                    self.hide_sidebar();
                }
                if self.log_visible {
                    self.hide_log();
                }
            }
            AppMsg::ToggleLog => {
                if self.log_visible {
                    self.hide_log();
                } else {
                    self.show_log();
                }
            }
            AppMsg::OpenPdfExternal => {
                self.pdf_preview.emit(PdfPreviewMsg::OpenExternal);
            }
            AppMsg::ShowPdfInFolder => {
                self.pdf_preview.emit(PdfPreviewMsg::ShowInFolder);
            }
            AppMsg::ReloadPdf => {
                self.pdf_preview.emit(PdfPreviewMsg::Reload);
            }
            AppMsg::SetThemeMatch(active) => {
                self.match_theme = active;
                self.match_theme_action
                    .set_state(&glib::Variant::from(active));
                self.settings
                    .update(|settings| settings.match_theme = active);
                self.settings.save_now();
                self.pdf_preview.emit(PdfPreviewMsg::SetThemeMatch(active));
            }
            AppMsg::PdfPreviewOutput(output) => match output {
                PdfPreviewOutput::PageCount(count) => {
                    self.pdf_page_count = count;
                }
                PdfPreviewOutput::InverseSearch { path, page, x, y } => {
                    self.start_inverse_synctex(path, page, x, y, &sender);
                }
            },
            AppMsg::OpenDialog => {
                self.dismiss_active_modal();
                if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::OpenDialog, &sender, root);
                    return;
                }
                self.show_open_dialog(&sender, root);
            }
            AppMsg::FileOpened(path) => {
                if self.file_load_restore_highlighting.is_some() {
                    self.finish_file_load();
                    self.clear_buffer_irreversibly();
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
                glib::timeout_add_local_once(
                    Duration::from_millis(OPEN_LOADING_DELAY_MS),
                    move || {
                        loading_sender.input(AppMsg::ShowLoading(generation, path));
                    },
                );
            }
            AppMsg::FileLoadTick(generation) => {
                if self.pending_open != Some(generation) {
                    return;
                }
                self.process_file_load_tick(generation, &sender);
            }
            AppMsg::ShowLoading(generation, path) => {
                if self.pending_open == Some(generation) && self.loading_dialog.is_none() {
                    self.dismiss_active_modal();
                    self.show_loading_dialog(&path, root);
                }
            }
            AppMsg::Save => {
                if let Some(path) = self.current_file.clone() {
                    self.save_to_path(path);
                } else {
                    sender.input(AppMsg::SaveAsDialog);
                }
            }
            AppMsg::SaveAsDialog => {
                self.dismiss_active_modal();
                let dialog = gtk::FileDialog::builder()
                    .title(tr("Save LaTeX Document"))
                    .filters(&tex_file_filters())
                    .modal(true)
                    .build();

                if let Some(ref path) = self.current_file {
                    if let Some(dir) = path.parent() {
                        dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
                    }
                    if let Some(name) = path.file_name() {
                        dialog.set_initial_name(Some(&name.to_string_lossy()));
                    }
                } else {
                    dialog.set_initial_name(Some("Untitled.tex"));
                }

                let save_sender = sender.clone();
                dialog.save(Some(root), gio::Cancellable::NONE, move |res| {
                    let path = res.ok().and_then(|file| file.path());
                    if let Some(path) = path {
                        save_sender.input(AppMsg::FileSaved(path));
                    } else {
                        save_sender.input(AppMsg::SaveAsCancelled);
                    }
                });
            }
            AppMsg::SaveAsCancelled => {
                self.pending_action = None;
                self.pending_jump = None;
                self.compile_after_save = false;
            }
            AppMsg::FileSaved(path) => {
                let saved = self.save_to_path(path.clone());
                if saved {
                    self.remember_recent_file(&path, &sender);
                }
                let pending = self.pending_action.take();
                if saved && self.compile_after_save {
                    self.compile_after_save = false;
                    sender.input(AppMsg::Compile);
                } else {
                    self.compile_after_save = false;
                }
                if saved && let Some(action) = pending {
                    self.run_pending_action(action, &sender, root);
                }
            }
            AppMsg::Compile => {
                let Some(tex_file) = self.current_file.clone() else {
                    self.compile_after_save = true;
                    self.status_text = tr("Save file before compiling…");
                    sender.input(AppMsg::SaveAsDialog);
                    return;
                };

                if self.is_compiling {
                    if let Some(cancel) = self.compile_cancel.clone() {
                        cancel.cancel();
                        self.status_text = tr("Cancelling compilation…");
                    }
                    return;
                }

                self.start_compile(tex_file, &sender);
            }
            AppMsg::ToggleSourceControl => {
                if self.source_control_visible {
                    self.hide_source_control();
                } else {
                    self.show_source_control(&sender);
                }
            }
            AppMsg::ShowAbout => {
                self.show_about_dialog(root);
            }
            AppMsg::GitConnectRequested => {
                self.dismiss_active_modal();
                self.show_connect_dialog(&sender, root);
            }
            AppMsg::GitConnectConfirmed(request) => {
                self.start_connect(request, &sender);
            }
            AppMsg::GitDisconnectRequested => {
                self.dismiss_active_modal();
                self.confirm_disconnect(&sender, root);
            }
            AppMsg::GitDisconnectConfirmed => {
                self.start_git_op(
                    GitTaskKind::Disconnect,
                    &sender,
                    &tr("Disconnecting…"),
                    None,
                );
            }
            AppMsg::GitPullRequested => {
                self.start_git_op(GitTaskKind::Pull, &sender, &tr("Pulling changes…"), None);
            }
            AppMsg::GitPushRequested => {
                if self.git_status.changes.is_empty() {
                    self.start_git_op(GitTaskKind::Push, &sender, &tr("Pushing changes…"), None);
                } else {
                    self.confirm_push(&sender, root);
                }
            }
            AppMsg::GitPushConfirmed(message) => {
                self.start_git_op(
                    GitTaskKind::Push,
                    &sender,
                    &tr("Pushing changes…"),
                    Some(message),
                );
            }
            AppMsg::GitRefreshRequested => {
                self.git_need_fetch = true;
                self.refresh_git_status(&sender, false);
            }
            AppMsg::GitFileClicked(path) => {
                sender.input(AppMsg::TreeFileClicked(path));
            }
            AppMsg::GitDebouncedRefresh(generation) => {
                if generation == self.git_debounce_gen
                    && self.source_control_visible
                    && !self.git_busy
                {
                    self.refresh_git_status(&sender, false);
                }
            }
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        match msg {
            AppCmdMsg::CompileLogChunk { generation, text } => {
                if generation != self.compile_gen {
                    return;
                }
                self.append_log(&text);
            }
            AppCmdMsg::CompileFinished {
                generation,
                success,
                cancelled,
                message,
                pdf_path,
            } => {
                if generation != self.compile_gen {
                    return;
                }
                self.is_compiling = false;
                self.compile_cancel = None;
                self.status_text = if cancelled {
                    tr("Compilation cancelled")
                } else if success {
                    message.clone()
                } else {
                    tr("Compilation failed")
                };
                if self.log_buffer.char_count() > 0 {
                    self.append_log(&format!("\n{message}\n"));
                } else {
                    self.append_log(&format!("{message}\n"));
                }

                if !success && !cancelled {
                    self.show_log();
                }

                if let Some(pdf_path) = pdf_path {
                    self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
                }

                // Notify via GNOME / Notification portal when the window is unfocused.
                if !root.is_active() && !cancelled {
                    let title = if success {
                        tr("Compilation Succeeded")
                    } else {
                        tr("Compilation Failed")
                    };
                    let notification = gio::Notification::new(&title);
                    notification.set_body(Some(&self.status_text));
                    let icon = gio::ThemedIcon::new(if success {
                        "emblem-ok-symbolic"
                    } else {
                        "dialog-error-symbolic"
                    });
                    notification.set_icon(&icon);
                    relm4::main_adw_application()
                        .send_notification(Some("compile-status"), &notification);
                }

                if self.source_control_visible && !self.git_busy {
                    self.schedule_git_refresh(&sender);
                }
                if self.is_dirty {
                    sender.input(AppMsg::ScheduleAutoSave);
                }
            }
            AppCmdMsg::SyncTexForwardFinished { pdf_path, result } => match result {
                Ok(view) => {
                    self.pdf_preview.emit(PdfPreviewMsg::SyncTexForward {
                        path: pdf_path,
                        page: view.page,
                        x: view.x,
                        y: view.y,
                    });
                }
                Err(err) => {
                    self.status_text = format!("SyncTeX: {err}");
                }
            },
            AppCmdMsg::SyncTexInverseFinished { result } => match result {
                Ok(edit) => {
                    self.open_diagnostic(
                        Diagnostic {
                            path: edit.input,
                            line: edit.line,
                            column: Some(edit.column),
                        },
                        &sender,
                        root,
                    );
                }
                Err(err) => {
                    self.status_text = format!("SyncTeX: {err}");
                }
            },
            AppCmdMsg::GitRefreshFinished {
                generation,
                fetched,
                result,
                warning,
            } => {
                if self.git_busy || generation != self.git_refresh_gen {
                    return;
                }
                let preserved_error = self.git_preserved_error.take();
                self.source_control.set_status_ready(true);
                match result {
                    Ok(status) => {
                        let has_remote = status.remote_url.is_some();
                        self.git_status = status;
                        let project = self.git_project_dir();
                        self.source_control.set_status(
                            &self.git_status,
                            project.as_deref(),
                            warning.as_deref(),
                        );
                        if let Some(err) = preserved_error {
                            self.source_control.set_error(&err);
                        }
                        if !has_remote {
                            self.git_need_fetch = false;
                        } else if !fetched && self.git_need_fetch && self.source_control_visible {
                            self.git_need_fetch = false;
                            self.refresh_git_status(&sender, true);
                        }
                    }
                    Err(err) => {
                        let project = self.git_project_dir();
                        self.source_control
                            .set_status(&self.git_status, project.as_deref(), None);
                        let reported = preserved_error.unwrap_or(err);
                        self.source_control.set_error(&reported);
                    }
                }
            }
            AppCmdMsg::GitOpFinished {
                generation,
                kind,
                result,
            } => {
                if generation != self.git_op_gen {
                    return;
                }
                self.git_busy = false;
                let project = self.git_project_dir();
                match result {
                    Ok(status) => {
                        self.git_status = status;
                        self.git_need_fetch = false;
                        self.source_control.set_status_ready(true);
                        self.source_control
                            .set_status(&self.git_status, project.as_deref(), None);
                        self.source_control.set_busy(false, "");
                        match kind {
                            GitTaskKind::Connect => {
                                self.status_text = tr("Connected to Git repository");
                            }
                            GitTaskKind::Disconnect => {
                                self.git_auth = None;
                                self.status_text = tr("Disconnected from Git remote");
                            }
                            GitTaskKind::Pull => {
                                self.status_text = tr("Pulled changes from origin");
                            }
                            GitTaskKind::Push => {
                                self.status_text = tr("Pushed changes to origin");
                            }
                        }
                        if matches!(kind, GitTaskKind::Connect | GitTaskKind::Pull) {
                            self.reload_file_after_git(&sender, kind.label());
                        }
                    }
                    Err(err) => {
                        if kind == GitTaskKind::Connect {
                            self.git_auth = None;
                        }
                        self.source_control.set_status_ready(true);
                        self.source_control
                            .set_status(&self.git_status, project.as_deref(), None);
                        self.source_control.set_busy(false, "");
                        self.source_control.set_error(&err);
                        self.status_text =
                            format!("{} {} {}", tr("Git"), kind.label(), tr("failed"));
                        self.append_log(&format!("\nGit {} failed:\n{err}\n", kind.label()));
                        if project.is_some() {
                            // A failed push/pull/connect may still have changed
                            // the repository (e.g. a local commit), so refresh
                            // the status while keeping the operation error.
                            self.git_preserved_error = None;
                            self.refresh_git_status(&sender, false);
                            self.git_preserved_error = Some(err);
                        }
                    }
                }
            }
        }
    }
}

impl App {
    fn show_loading_dialog(&mut self, path: &Path, root: &adw::ApplicationWindow) {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(24);
        content.set_margin_bottom(24);
        content.set_margin_start(24);
        content.set_margin_end(24);

        let title = gtk::Label::new(Some(&tr("Opening File…")));
        title.add_css_class("title-4");
        title.set_halign(gtk::Align::Start);

        let file_label = gtk::Label::new(Some(&file_name));
        file_label.add_css_class("dim-label");
        file_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        file_label.set_halign(gtk::Align::Start);

        let progress = gtk::ProgressBar::new();
        progress.set_pulse_step(0.08);
        progress.set_margin_top(6);

        content.append(&title);
        content.append(&file_label);
        content.append(&progress);

        let dialog = adw::Dialog::builder()
            .title(tr("Opening File"))
            .content_width(380)
            .can_close(false)
            .child(&content)
            .build();
        dialog.present(Some(root));

        let pulse_progress = progress.clone();
        let pulse_source = glib::timeout_add_local(Duration::from_millis(80), move || {
            pulse_progress.pulse();
            glib::ControlFlow::Continue
        });

        self.loading_dialog = Some(LoadingDialog {
            dialog,
            pulse_source,
        });
    }

    fn close_loading_dialog(&mut self) {
        if let Some(loading) = self.loading_dialog.take() {
            loading.pulse_source.remove();
            loading.dialog.force_close();
        }
    }

    fn focus_editor(&self) {
        if let Some(view) = &self.source_view {
            view.grab_focus();
        }
    }

    fn process_file_load_tick(&mut self, generation: u64, sender: &ComponentSender<Self>) {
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

    fn finish_file_open(&mut self, path: &Path, sender: &ComponentSender<Self>) {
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

    fn report_file_open_error(&mut self, _path: &Path, err: std::io::Error) {
        self.status_text = if err.kind() == std::io::ErrorKind::InvalidData {
            tr("Cannot open binary file as text")
        } else {
            format!("{}: {err}", tr("Failed to open file"))
        };
    }

    fn begin_file_load(&mut self) {
        if self.file_load_restore_highlighting.is_some() {
            return;
        }
        let highlighting_enabled = self.buffer.is_highlight_syntax();
        self.buffer.set_highlight_syntax(false);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text("");
        self.file_load_restore_highlighting = Some(highlighting_enabled);
    }

    fn finish_file_load(&mut self) {
        if let Some(highlighting_enabled) = self.file_load_restore_highlighting.take() {
            self.buffer.end_irreversible_action();
            self.buffer.set_highlight_syntax(highlighting_enabled);
        }
    }

    fn clear_buffer_irreversibly(&mut self) {
        self.buffer.begin_irreversible_action();
        self.buffer.set_text("");
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
    }

    fn append_log(&self, text: &str) {
        let insert_offset = self.log_buffer.end_iter().offset();
        let mut end = self.log_buffer.end_iter();
        self.log_buffer.insert(&mut end, text);

        let mut line_start = self.log_buffer.iter_at_offset(insert_offset);
        let insert_end = self.log_buffer.end_iter();
        while line_start < insert_end {
            let mut line_end = line_start;
            if !line_end.forward_to_line_end() {
                break;
            }
            let line = self.log_buffer.text(&line_start, &line_end, true);
            if parse_latex_diagnostic_with_fallback(&line, self.current_file.as_ref()).is_some() {
                self.log_buffer
                    .apply_tag_by_name("diagnostic", &line_start, &line_end);
            }
            if !line_start.forward_line() {
                break;
            }
        }

        // Build logs can be very long. Trim the oldest output so RAM use stays
        // bounded while the most recent diagnostics remain visible.
        let count = self.log_buffer.char_count();
        if count > MAX_LOG_CHARS {
            let excess = count - MAX_LOG_CHARS;
            let mut start = self.log_buffer.start_iter();
            let mut trim_end = self.log_buffer.start_iter();
            trim_end.forward_chars(excess);
            self.log_buffer.delete(&mut start, &mut trim_end);
        }

        let end = self.log_buffer.end_iter();
        self.log_buffer.move_mark(&self.log_end_mark, &end);
        if self.log_visible {
            self.log_view.scroll_mark_onscreen(&self.log_end_mark);
        }
    }

    fn start_compile(&mut self, tex_file: PathBuf, sender: &ComponentSender<Self>) {
        if self.is_dirty && !self.save_to_path(tex_file.clone()) {
            return;
        }

        self.compile_gen = self.compile_gen.wrapping_add(1);
        let generation = self.compile_gen;
        self.is_compiling = true;
        let cancel = CompileCancel::new();
        self.compile_cancel = Some(cancel.clone());
        self.status_text = tr("Compiling with latexmk…");
        self.log_buffer.set_text("");

        let options = CompileOptions::new(tex_file);
        sender.command(move |out, _shutdown| async move {
            let mut chunk = String::new();
            let mut last_flush = Instant::now();
            let flush_interval = Duration::from_millis(LOG_FLUSH_INTERVAL_MS);

            let result = compile_with_latexmk(&options, &cancel, |line| {
                chunk.push_str(line);
                chunk.push('\n');
                if chunk.len() >= LOG_FLUSH_MAX_BYTES || last_flush.elapsed() >= flush_interval {
                    let text = std::mem::take(&mut chunk);
                    let _ = out.send(AppCmdMsg::CompileLogChunk { generation, text });
                    last_flush = Instant::now();
                }
            })
            .await;

            if !chunk.is_empty() {
                let _ = out.send(AppCmdMsg::CompileLogChunk {
                    generation,
                    text: chunk,
                });
            }

            let finished = match result {
                Ok(res) if res.cancelled => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: true,
                    message: tr("Compilation cancelled"),
                    pdf_path: None,
                },
                Ok(res) if res.success => AppCmdMsg::CompileFinished {
                    generation,
                    success: true,
                    cancelled: false,
                    message: tr("Compilation succeeded"),
                    pdf_path: res.pdf_path,
                },
                Ok(res) => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: false,
                    message: format!("{} {:?}", tr("latexmk failed (exit code)"), res.exit_code),
                    pdf_path: None,
                },
                Err(err) => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: false,
                    message: format!("{}: {err}", tr("Compile error")),
                    pdf_path: None,
                },
            };
            let _ = out.send(finished);
        });
    }

    fn show_sidebar(&mut self, sender: &ComponentSender<Self>) {
        let _ = sender;
        if self.source_control_visible {
            self.hide_source_control();
        }
        self.sidebar_visible = true;
        animate_sidebar(
            &self.sidebar_box,
            true,
            SIDEBAR_EDGE_MARGIN,
            &mut self.sidebar_anim,
        );
    }

    fn hide_sidebar(&mut self) {
        if !self.sidebar_visible {
            return;
        }
        self.sidebar_visible = false;
        animate_sidebar(
            &self.sidebar_box,
            false,
            SIDEBAR_EDGE_MARGIN,
            &mut self.sidebar_anim,
        );
        self.focus_editor();
    }

    fn git_project_dir(&self) -> Option<PathBuf> {
        self.file_tree.current_root().or_else(|| {
            self.current_file
                .as_ref()
                .and_then(|path| path.parent().map(Path::to_path_buf))
        })
    }

    fn show_source_control(&mut self, sender: &ComponentSender<Self>) {
        if self.sidebar_visible {
            self.hide_sidebar();
        }
        self.source_control_visible = true;
        animate_panel(
            self.source_control.widget(),
            true,
            14,
            &mut self.source_control_anim,
        );
        self.git_need_fetch = true;
        self.source_control.set_status_ready(false);
        self.refresh_git_status(sender, false);
    }

    fn hide_source_control(&mut self) {
        if !self.source_control_visible && !self.source_control.widget().is_visible() {
            return;
        }
        self.source_control_visible = false;
        animate_panel(
            self.source_control.widget(),
            false,
            14,
            &mut self.source_control_anim,
        );
    }

    fn schedule_git_refresh(&mut self, sender: &ComponentSender<Self>) {
        if !self.source_control_visible {
            return;
        }
        self.git_debounce_gen = self.git_debounce_gen.wrapping_add(1);
        let generation = self.git_debounce_gen;
        let refresh_sender = sender.clone();
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            refresh_sender.input(AppMsg::GitDebouncedRefresh(generation));
        });
    }

    fn refresh_git_status(&mut self, sender: &ComponentSender<Self>, fetch: bool) {
        if self.git_busy {
            return;
        }
        let Some(dir) = self.git_project_dir() else {
            self.git_status = GitStatus::default();
            self.source_control.set_status_ready(true);
            self.source_control.set_status(&self.git_status, None, None);
            return;
        };
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        let generation = self.git_refresh_gen;
        let auth = self.git_auth.clone();
        sender.spawn_oneshot_command(move || {
            let mut warning = None;
            if fetch {
                match rutex_git::status(&dir) {
                    Ok(current) if current.remote_url.is_some() => {
                        if let Err(err) = rutex_git::fetch(&dir, auth.as_ref()) {
                            warning = Some(err.to_string());
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        return AppCmdMsg::GitRefreshFinished {
                            generation,
                            fetched: fetch,
                            result: Err(err.to_string()),
                            warning: None,
                        };
                    }
                }
            }
            match rutex_git::status(&dir) {
                Ok(status) => AppCmdMsg::GitRefreshFinished {
                    generation,
                    fetched: fetch,
                    result: Ok(status),
                    warning,
                },
                Err(err) => AppCmdMsg::GitRefreshFinished {
                    generation,
                    fetched: fetch,
                    result: Err(err.to_string()),
                    warning: None,
                },
            }
        });
    }

    fn reload_file_after_git(&mut self, sender: &ComponentSender<Self>, operation: &str) {
        let Some(path) = self.current_file.clone() else {
            return;
        };
        if !path.is_file() || self.pending_open.is_some() {
            return;
        }
        if self.is_dirty {
            let message = format!(
                "{} {operation}.",
                tr("Current file has unsaved changes and was not reloaded after")
            );
            self.status_text = message.clone();
            self.append_log(&format!("\n{message}\n"));
            return;
        }
        sender.input(AppMsg::FileOpened(path));
    }

    fn start_connect(&mut self, request: GitConnectRequest, sender: &ComponentSender<Self>) {
        if self.git_busy {
            return;
        }
        let Some(dir) = self.git_project_dir() else {
            let project = self.git_project_dir();
            self.source_control
                .set_status(&self.git_status, project.as_deref(), None);
            self.source_control
                .set_error(&tr("Open a project folder first."));
            return;
        };
        let url = request.url.trim().to_string();
        if url.is_empty() {
            self.source_control
                .set_error(&tr("Repository URL is required."));
            return;
        }
        let branch = request.branch.trim().to_string();
        let username = request.username.trim().to_string();
        let token = request.token.trim().to_string();
        self.git_auth = if token.is_empty() {
            None
        } else {
            Some(GitAuth { username, token })
        };
        self.git_busy = true;
        self.git_need_fetch = false;
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        self.source_control
            .set_busy(true, &tr("Connecting to repository…"));

        self.git_op_gen = self.git_op_gen.wrapping_add(1);
        let generation = self.git_op_gen;
        let auth = self.git_auth.clone();
        sender.spawn_oneshot_command(move || {
            let result = rutex_git::connect(&dir, &url, &branch, auth.as_ref())
                .map_err(|err| err.to_string());
            AppCmdMsg::GitOpFinished {
                generation,
                kind: GitTaskKind::Connect,
                result,
            }
        });
    }

    fn start_git_op(
        &mut self,
        kind: GitTaskKind,
        sender: &ComponentSender<Self>,
        label: &str,
        commit_message: Option<String>,
    ) {
        if self.git_busy {
            return;
        }
        let Some(dir) = self.git_project_dir() else {
            let project = self.git_project_dir();
            self.source_control
                .set_status(&self.git_status, project.as_deref(), None);
            self.source_control
                .set_error(&tr("Open a project folder first."));
            return;
        };
        if kind == GitTaskKind::Push
            && self.is_dirty
            && let Some(path) = self.current_file.clone()
            && !self.save_to_path(path)
        {
            self.source_control
                .set_error(&tr("Could not save the current file before pushing."));
            return;
        }

        self.git_busy = true;
        self.git_need_fetch = false;
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        self.source_control.set_busy(true, label);

        self.git_op_gen = self.git_op_gen.wrapping_add(1);
        let generation = self.git_op_gen;
        let auth = self.git_auth.clone();
        sender.spawn_oneshot_command(move || {
            let result = match kind {
                GitTaskKind::Disconnect => rutex_git::disconnect(&dir),
                GitTaskKind::Pull => rutex_git::pull(&dir, auth.as_ref()),
                GitTaskKind::Push => rutex_git::push_with_message(
                    &dir,
                    auth.as_ref(),
                    commit_message.as_deref().unwrap_or("Update from RuTex"),
                ),
                GitTaskKind::Connect => unreachable!(),
            }
            .map_err(|err| err.to_string());
            AppCmdMsg::GitOpFinished {
                generation,
                kind,
                result,
            }
        });
    }

    fn confirm_push(&self, sender: &ComponentSender<Self>, root: &adw::ApplicationWindow) {
        let changed = self.git_status.changes.len();
        let files = self
            .git_status
            .changes
            .iter()
            .take(5)
            .map(|change| change.path.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        let body = if changed > 5 {
            format!(
                "{}\n{files}\n…",
                tr("The following changes will be committed and pushed:")
            )
        } else {
            format!(
                "{}\n{files}",
                tr("The following changes will be committed and pushed:")
            )
        };
        let message_entry = gtk::Entry::builder()
            .text("Update from RuTex")
            .hexpand(true)
            .build();
        let form = gtk::Box::new(gtk::Orientation::Vertical, 8);
        form.append(&entry_field(&tr("Commit message"), &message_entry));
        let dialog = adw::AlertDialog::builder()
            .heading(tr("Commit and Push?"))
            .body(body)
            .extra_child(&form)
            .close_response("cancel")
            .default_response("push")
            .build();
        dialog.add_response("cancel", &tr("Cancel"));
        dialog.add_response("push", &tr("Commit and Push"));
        dialog.set_response_appearance("push", adw::ResponseAppearance::Suggested);
        let response_sender = sender.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if response == "push" {
                response_sender.input(AppMsg::GitPushConfirmed(message_entry.text().to_string()));
            }
        });
        dialog.present(Some(root));
    }

    fn show_connect_dialog(&self, sender: &ComponentSender<Self>, root: &adw::ApplicationWindow) {
        let default_branch = self
            .git_status
            .branch
            .clone()
            .filter(|branch| branch != "detached HEAD")
            .unwrap_or_else(|| "main".to_string());

        let url_entry = gtk::Entry::builder()
            .placeholder_text("https://github.com/user/repo.git")
            .hexpand(true)
            .build();
        let branch_entry = gtk::Entry::builder()
            .placeholder_text("main")
            .text(&default_branch)
            .build();
        let user_entry = gtk::Entry::builder()
            .placeholder_text(tr("Username (optional)"))
            .build();
        let token_entry = gtk::Entry::builder()
            .placeholder_text(tr("Personal access token / password (optional)"))
            .visibility(false)
            .input_purpose(gtk::InputPurpose::Password)
            .build();

        let form = gtk::Box::new(gtk::Orientation::Vertical, 8);
        form.append(&entry_field(&tr("Repository URL"), &url_entry));
        form.append(&entry_field(&tr("Branch"), &branch_entry));
        form.append(&entry_field(&tr("Username (optional)"), &user_entry));
        form.append(&entry_field(&tr("Access token (optional)"), &token_entry));

        let dialog = adw::AlertDialog::builder()
            .heading(tr("Connect Git Repository"))
            .body(tr("Enter the URL of your repository. For private repositories over HTTPS, add your username and a personal access token or app password."))
            .extra_child(&form)
            .close_response("cancel")
            .default_response("connect")
            .build();
        dialog.add_response("cancel", &tr("Cancel"));
        dialog.add_response("connect", &tr("Connect"));
        dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("connect", false);

        let dialog_for_text = dialog.clone();
        url_entry.connect_changed(move |entry| {
            dialog_for_text.set_response_enabled("connect", !entry.text().trim().is_empty());
        });

        let response_sender = sender.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if response == "connect" {
                response_sender.input(AppMsg::GitConnectConfirmed(GitConnectRequest {
                    url: url_entry.text().to_string(),
                    branch: branch_entry.text().to_string(),
                    username: user_entry.text().to_string(),
                    token: token_entry.text().to_string(),
                }));
            }
        });
        dialog.present(Some(root));
    }

    fn confirm_disconnect(&self, sender: &ComponentSender<Self>, root: &adw::ApplicationWindow) {
        let dialog = adw::AlertDialog::builder()
            .heading(tr("Disconnect Repository?"))
            .body(tr("This removes the origin remote from the project. Your local files and commit history are kept."))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_response("cancel", &tr("Cancel"));
        dialog.add_response("disconnect", &tr("Disconnect"));
        dialog.set_response_appearance("disconnect", adw::ResponseAppearance::Destructive);

        let response_sender = sender.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if response == "disconnect" {
                response_sender.input(AppMsg::GitDisconnectConfirmed);
            }
        });
        dialog.present(Some(root));
    }

    fn show_settings_dialog(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        self.dismiss_active_modal();

        let page = adw::PreferencesPage::new();

        let editor_group = adw::PreferencesGroup::builder()
            .title(tr("Editor"))
            .description(tr("Configure how LaTeX text is displayed in the editor."))
            .build();
        let dark_sender = sender.clone();
        add_settings_switch(
            &editor_group,
            &tr("Enable dark editor"),
            &tr("Use the dark editor color scheme."),
            self.dark_editor,
            move |active| dark_sender.input(AppMsg::SetDarkEditor(active)),
        );
        let wrap_sender = sender.clone();
        add_settings_switch(
            &editor_group,
            &tr("Word wrap"),
            &tr("Wrap long lines to fit the editor pane."),
            self.word_wrap,
            move |active| wrap_sender.input(AppMsg::SetWordWrap(active)),
        );

        let appearance_group = adw::PreferencesGroup::builder()
            .title(tr("Appearance"))
            .description(tr("Match the PDF preview to the system theme."))
            .build();
        let theme_sender = sender.clone();
        add_settings_switch(
            &appearance_group,
            &tr("Match GTK colors"),
            &tr("Tint the PDF preview using the current GTK theme colors."),
            self.match_theme,
            move |active| theme_sender.input(AppMsg::SetThemeMatch(active)),
        );

        page.add(&editor_group);
        page.add(&appearance_group);

        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        header.set_show_end_title_buttons(false);
        let title = adw::WindowTitle::builder().title(tr("Settings")).build();
        header.set_title_widget(Some(&title));
        let close_button = gtk::Button::from_icon_name("window-close-symbolic");
        close_button.set_tooltip_text(Some(&tr("Close")));
        close_button.add_css_class("flat");
        header.pack_end(&close_button);

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header);
        toolbar_view.set_content(Some(&page));

        let dialog = adw::Dialog::builder()
            .title(tr("Settings"))
            .content_width(460)
            .content_height(520)
            .can_close(true)
            .child(&toolbar_view)
            .build();
        let close_dialog = dialog.clone();
        close_button.connect_clicked(move |_| {
            close_dialog.close();
        });
        let escape_dialog = dialog.clone();
        let key_controller = gtk::EventControllerKey::new();
        key_controller.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                escape_dialog.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        dialog.add_controller(key_controller);
        self.active_modal = Some(ActiveModal::Settings(dialog.clone()));
        dialog.present(Some(root));
    }

    fn dismiss_active_modal(&mut self) -> bool {
        let Some(modal) = self.active_modal.take() else {
            return false;
        };
        if modal.is_visible() {
            modal.close();
            true
        } else {
            false
        }
    }

    fn show_about_dialog(&mut self, root: &adw::ApplicationWindow) {
        self.dismiss_active_modal();
        let dialog = adw::AboutDialog::builder()
            .application_name("RuTex")
            .application_icon("org.rutex.RuTex")
            .developer_name(tr("RuTex Contributors"))
            .version(APP_VERSION)
            .comments(tr("A GNOME-native LaTeX editor written in Rust."))
            .website("https://github.com/dontlookherepls/RuTex")
            .issue_url("https://github.com/dontlookherepls/RuTex/issues")
            .copyright(tr("© 2026 RuTex Contributors"))
            .license_type(gtk::License::Gpl30)
            .release_notes_version(APP_VERSION)
            .release_notes("<p>Added persistent settings and session restore, cancellable builds with temporary build directories, crash recovery snapshots, anchored PDF scrolling, SyncTeX forward and inverse search, clickable diagnostics, Italian translations, and additional automated regression tests.</p>")
            .build();
        let escape_dialog = dialog.clone();
        let key_controller = gtk::EventControllerKey::new();
        key_controller.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                escape_dialog.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        dialog.add_controller(key_controller);
        self.active_modal = Some(ActiveModal::About(dialog.clone()));
        dialog.present(Some(root));
    }

    fn show_log(&mut self) {
        self.log_visible = true;
        self.log_view.scroll_mark_onscreen(&self.log_end_mark);
        animate_panel(&self.log_droplet, true, 12, &mut self.log_anim);
    }

    fn apply_editor_style_scheme(&self) {
        apply_editor_style_scheme(&self.buffer, self.dark_editor);
    }

    fn hide_log(&mut self) {
        if !self.log_visible && !self.log_droplet.is_visible() {
            return;
        }
        self.log_visible = false;
        animate_panel(&self.log_droplet, false, 12, &mut self.log_anim);
    }

    fn show_open_dialog(&self, sender: &ComponentSender<Self>, root: &adw::ApplicationWindow) {
        let dialog = gtk::FileDialog::builder()
            .title(tr("Open LaTeX Document"))
            .filters(&tex_file_filters())
            .modal(true)
            .build();

        if let Some(dir) = self.current_file.as_ref().and_then(|p| p.parent()) {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }

        let open_sender = sender.clone();
        dialog.open(Some(root), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                open_sender.input(AppMsg::FileOpened(path));
            }
        });
    }

    fn confirm_unsaved_changes(
        &self,
        action: PendingAction,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let doc_name = self
            .current_file
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled.tex".to_string());

        let dialog = adw::AlertDialog::builder()
            .heading(tr("Save Changes?"))
            .body(format!("{}{}", tr("Unsaved changes in "), doc_name))
            .close_response("cancel")
            .default_response("save")
            .build();

        dialog.add_response("cancel", &tr("Cancel"));
        dialog.add_response("discard", &tr("Discard"));
        dialog.add_response("save", &tr("Save"));
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);

        let response_sender = sender.clone();
        dialog.connect_response(None, move |_dialog, response| {
            response_sender.input(AppMsg::UnsavedResponse {
                action: action.clone(),
                choice: response.to_string(),
            });
        });
        dialog.present(Some(root));
    }

    fn run_pending_action(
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

    fn refresh_recent_menu(&self, sender: &ComponentSender<Self>) {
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

    fn remember_recent_file(&mut self, path: &Path, sender: &ComponentSender<Self>) {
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

    fn start_synctex_forward(&mut self, sender: &ComponentSender<Self>) {
        let Some(tex_file) = self.current_file.clone() else {
            self.status_text = tr("Save the document before using SyncTeX");
            return;
        };
        let pdf_path = tex_file.with_extension("pdf");
        if !pdf_path.is_file() {
            self.status_text = tr("Compile the document before using SyncTeX");
            return;
        }
        let synctex_gz = tex_file.with_extension("synctex.gz");
        let synctex_plain = tex_file.with_extension("synctex");
        if !synctex_gz.is_file() && !synctex_plain.is_file() {
            self.status_text = tr("No SyncTeX data for this document; recompile it");
            return;
        }
        if let (Ok(pdf_time), Ok(tex_time)) = (
            fs::metadata(&pdf_path).and_then(|meta| meta.modified()),
            fs::metadata(&tex_file).and_then(|meta| meta.modified()),
        ) && pdf_time < tex_time
        {
            self.status_text =
                tr("The PDF is older than the source; recompile before using SyncTeX");
            return;
        }
        let (line, column) = cursor_synctex_position(&self.buffer);
        let result_pdf = pdf_path.clone();
        sender.spawn_oneshot_command(move || AppCmdMsg::SyncTexForwardFinished {
            pdf_path: result_pdf,
            result: synctex::forward_search(&pdf_path, &tex_file, line, column),
        });
    }

    fn start_inverse_synctex(
        &mut self,
        pdf_path: PathBuf,
        page: usize,
        x: f64,
        y: f64,
        sender: &ComponentSender<Self>,
    ) {
        sender.spawn_oneshot_command(move || AppCmdMsg::SyncTexInverseFinished {
            result: synctex::inverse_search(&pdf_path, page, x, y),
        });
    }

    fn auto_save_to_path(&mut self, path: PathBuf) {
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

    fn write_recovery_snapshot(&self, original_path: Option<&Path>) -> bool {
        let Some(content_path) = recovery::content_path() else {
            return false;
        };
        if write_buffer_to_recovery_file(&self.buffer, &content_path).is_err() {
            return false;
        }
        recovery::restrict_file_permissions(&content_path);
        recovery::write_meta(original_path).is_ok()
    }

    fn show_recovery_dialog(
        &self,
        pending: recovery::PendingRecovery,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let name = pending
            .original_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr("Untitled.tex"));
        let dialog = adw::AlertDialog::builder()
            .heading(tr("Recover unsaved document?"))
            .body(format!(
                "{}: {name}",
                tr("An unsaved recovery snapshot was found for")
            ))
            .close_response("discard")
            .default_response("recover")
            .build();
        dialog.add_response("discard", &tr("Discard"));
        dialog.add_response("recover", &tr("Recover"));
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("recover", adw::ResponseAppearance::Suggested);
        let response_sender = sender.clone();
        let content_path = pending.content_path;
        let original_path = pending.original_path;
        dialog.connect_response(None, move |_dialog, response| {
            response_sender.input(AppMsg::RecoveryResponse {
                recover: response == "recover",
                content_path: content_path.clone(),
                original_path: original_path.clone(),
            });
        });
        dialog.present(Some(root));
    }

    fn recover_document(&mut self, content_path: &Path, original_path: Option<PathBuf>) {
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

    fn restore_session_file(&mut self, sender: &ComponentSender<Self>) {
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

    fn resolve_diagnostic_path(&self, diagnostic: &Diagnostic) -> Option<PathBuf> {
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

    fn open_diagnostic(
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

    fn jump_to_line(&mut self, line: usize, column: usize) {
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

    fn save_to_path(&mut self, path: PathBuf) -> bool {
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

fn read_file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

fn file_mtime_is_newer(current: SystemTime, known: SystemTime) -> bool {
    current > known
}

fn add_settings_switch(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    active: bool,
    on_change: impl Fn(bool) + 'static,
) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let toggle = gtk::Switch::builder()
        .active(active)
        .valign(gtk::Align::Center)
        .build();
    toggle.connect_active_notify(move |toggle| on_change(toggle.is_active()));
    row.add_suffix(&toggle);
    row.set_activatable_widget(Some(&toggle));
    group.add(&row);
}

fn load_editor_style_schemes() {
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

fn apply_editor_style_scheme(buffer: &sourceview5::Buffer, dark_editor: bool) {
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

fn main() {
    if std::env::args().any(|arg| arg == "--check-i18n") {
        i18n::init();
        for message in ["Settings", "Open Folder", "Source Control"] {
            println!("{}", tr(message));
        }
        return;
    }
    let app = RelmApp::new("org.rutex.RuTex");
    let gapp = relm4::main_adw_application();
    gapp.set_flags(gio::ApplicationFlags::HANDLES_OPEN);
    gapp.connect_open(|app, files, _| {
        for file in files {
            if let Some(path) = file.path() {
                enqueue_open_file(path);
            }
        }
        app.activate();
    });
    relm4::main_adw_application().connect_startup(|_| {
        i18n::init();
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_cursor_blink(false);
        }
        load_app_css();
        load_editor_style_schemes();
    });
    gtk::Window::set_default_icon_name("org.rutex.RuTex");
    app.run::<App>(());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synctex_column_uses_utf8_bytes_and_handles_tabs() {
        assert_eq!(synctex_column_from_prefix(""), 1);
        assert_eq!(synctex_column_from_prefix("\té"), 4);
        assert_eq!(char_steps_for_byte_column("abc", 1), 0);
        assert_eq!(char_steps_for_byte_column("abc", 3), 2);
        assert_eq!(char_steps_for_byte_column("\té", 4), 2);
    }

    #[test]
    fn detects_external_file_changes() {
        let known = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        assert!(!file_mtime_is_newer(known, known));
        assert!(file_mtime_is_newer(known + Duration::from_secs(1), known));
        assert!(!file_mtime_is_newer(known - Duration::from_secs(1), known));
    }
}
