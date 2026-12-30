mod file_tree;
mod pdf_preview;
mod smooth_caret;
mod smooth_scroll;
mod source_control;
mod style;

use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use file_tree::FileTree;
use pdf_preview::{PdfPreview, PdfPreviewMsg};
use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::{
    Component, ComponentController, ComponentParts, ComponentSender, Controller, RelmApp,
    RelmWidgetExt, adw, gtk,
};
use rutex_compiler::{CompileOptions, compile_with_latexmk};
use rutex_git::{GitAuth, GitStatus};
use smooth_caret::install_smooth_caret;
use smooth_scroll::install_smooth_scrolling;
use source_control::{GitConnectRequest, SourceControl};
use sourceview5::prelude::*;
use style::load_app_css;

const APP_VERSION: &str = "alpha 0.1.2";
const PANEL_ANIMATION_MS: u32 = 220;
const OPEN_LOADING_DELAY_MS: u64 = 300;
const LOG_FLUSH_INTERVAL_MS: u64 = 40;
const LOG_FLUSH_MAX_BYTES: usize = 4096;
const SAVE_CHUNK_CHARS: i32 = 64 * 1024;
const MAX_LOG_CHARS: i32 = 200_000;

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

#[derive(Debug, Clone)]
enum PendingAction {
    OpenDialog,
    OpenFile(PathBuf),
    CloseWindow,
}

struct App {
    buffer: sourceview5::Buffer,
    source_view: Option<sourceview5::View>,
    log_buffer: gtk::TextBuffer,
    log_end_mark: gtk::TextMark,
    log_view: gtk::TextView,
    log_droplet: gtk::Box,
    caret_layer: gtk::Fixed,
    file_tree: FileTree,
    pdf_preview: Controller<PdfPreview>,
    current_file: Option<PathBuf>,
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
    word_wrap: bool,
    beige_editor: bool,
    log_visible: bool,
    log_anim: Option<adw::TimedAnimation>,
    compile_after_save: bool,
    pending_action: Option<PendingAction>,
    open_generation: u64,
    pending_open: Option<u64>,
    loading_dialog: Option<LoadingDialog>,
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
    FileOpenFinished {
        generation: u64,
        path: PathBuf,
        result: Result<String, std::io::Error>,
    },
    CompileLogChunk {
        generation: u64,
        text: String,
    },
    CompileFinished {
        generation: u64,
        success: bool,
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
}

#[derive(Debug)]
enum AppMsg {
    OpenDialog,
    OpenFolderDialog,
    FolderOpened(PathBuf),
    TreeFileClicked(PathBuf),
    ToggleSidebar,
    SetWordWrap(bool),
    SetBeigeEditor(bool),
    CursorMoved(usize, usize),
    FileOpened(PathBuf),
    ShowLoading(u64, PathBuf),
    Save,
    SaveAsDialog,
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
    PdfPageCount(usize),
    ToggleSourceControl,
    ShowAbout,
    GitConnectRequested,
    GitConnectConfirmed(GitConnectRequest),
    GitDisconnectRequested,
    GitDisconnectConfirmed,
    GitPullRequested,
    GitPushRequested,
    GitRefreshRequested,
    GitFileClicked(PathBuf),
    GitDebouncedRefresh(u64),
}

fn tex_file_filters() -> gio::ListStore {
    let filters = gio::ListStore::new::<gtk::FileFilter>();

    let tex_filter = gtk::FileFilter::new();
    tex_filter.set_name(Some("LaTeX Files (*.tex)"));
    tex_filter.add_pattern("*.tex");
    tex_filter.add_pattern("*.latex");
    tex_filter.add_pattern("*.ltx");
    filters.append(&tex_filter);

    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some("All Files"));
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

fn write_buffer_to_file(buffer: &sourceview5::Buffer, path: &Path) -> std::io::Result<()> {
    // Stream the buffer in bounded chunks instead of materialising a second
    // full-file copy in memory. This keeps peak RAM low for very large files.
    let mut file = fs::File::create(path)?;
    let end_offset = buffer.end_iter().offset();
    let mut offset = buffer.start_iter().offset();
    while offset < end_offset {
        let next_offset = (offset + SAVE_CHUNK_CHARS).min(end_offset);
        let start = buffer.iter_at_offset(offset);
        let end = buffer.iter_at_offset(next_offset);
        let chunk = buffer.text(&start, &end, true);
        file.write_all(chunk.as_bytes())?;
        offset = next_offset;
    }
    file.flush()
}

fn window_title(current_file: &Option<PathBuf>, is_dirty: bool) -> String {
    let name = current_file
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Untitled.tex".to_string());

    if is_dirty {
        format!("• {name}")
    } else {
        name
    }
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

    let label = gtk::Label::new(Some("git"));
    label.add_css_class("git-pill-label");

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
                    pack_start = &gtk::ToggleButton {
                        #[watch]
                        set_icon_name: if model.sidebar_visible {
                            "folder-open-symbolic"
                        } else {
                            "folder-symbolic"
                        },
                        set_tooltip_text: Some("Toggle Project Files (Ctrl+Shift+E)"),
                        #[watch]
                        set_active: model.sidebar_visible,
                        connect_clicked => AppMsg::ToggleSidebar,
                    },

                    pack_start = &gtk::Button {
                        set_icon_name: "document-open-symbolic",
                        set_tooltip_text: Some("Open File (Ctrl+O)"),
                        connect_clicked => AppMsg::OpenDialog,
                    },

                    pack_start = &gtk::Button {
                        set_icon_name: "document-save-symbolic",
                        set_tooltip_text: Some("Save File (Ctrl+S)"),
                        #[watch]
                        set_sensitive: model.is_dirty || model.current_file.is_none(),
                        connect_clicked => AppMsg::Save,
                    },

                    #[wrap(Some)]
                    set_title_widget = &adw::WindowTitle {
                        #[watch]
                        set_title: &window_title(&model.current_file, model.is_dirty),
                        #[watch]
                        set_subtitle: &model.status_text,
                    },

                    pack_end = &gtk::MenuButton {
                        set_icon_name: "open-menu-symbolic",
                        set_tooltip_text: Some("Main Menu"),
                        set_menu_model: Some(&primary_menu),
                    },

                    pack_end = &gtk::Button {
                        set_label: "Compile",
                        set_icon_name: "media-playback-start-symbolic",
                        set_tooltip_text: Some("Compile (Ctrl+B / F5)"),
                        add_css_class: "suggested-action",
                        #[watch]
                        set_sensitive: !model.is_compiling,
                        connect_clicked => AppMsg::Compile,
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::Overlay {
                    #[wrap(Some)]
                    set_child = &gtk::Paned::new(gtk::Orientation::Horizontal) {
                        set_wide_handle: true,
                        set_position: 300,
                        set_hexpand: true,
                        set_vexpand: true,
                        set_margin_all: 8,

                        #[wrap(Some)]
                        set_start_child = &gtk::Box {
                            #[watch]
                            set_visible: model.sidebar_visible,
                            set_overflow: gtk::Overflow::Hidden,
                            set_hexpand: false,
                            set_vexpand: true,

                            append = model.file_tree.widget(),
                        },

                        #[wrap(Some)]
                        set_end_child = &gtk::Paned::new(gtk::Orientation::Horizontal) {
                            set_wide_handle: true,
                            set_position: 560,
                            set_hexpand: true,
                            set_vexpand: true,

                            #[wrap(Some)]
                            set_start_child = &gtk::Overlay {
                                add_css_class: "rutex-pane",
                                add_css_class: "rutex-editor",
                                #[watch]
                                set_class_active: ("rutex-editor-beige", model.beige_editor),
                                set_overflow: gtk::Overflow::Hidden,
                                set_margin_end: 4,

                                #[wrap(Some)]
                                set_child = &gtk::ScrolledWindow {
                                    set_vexpand: true,
                                    set_hexpand: true,

                                    #[name = "source_view"]
                                    sourceview5::View::with_buffer(&model.buffer) {
                                        set_monospace: true,
                                        set_show_line_numbers: false,
                                        set_highlight_current_line: true,
                                        set_auto_indent: true,
                                        set_insert_spaces_instead_of_tabs: true,
                                        set_tab_width: 2,
                                        set_margin_all: 4,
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
                                set_overflow: gtk::Overflow::Hidden,
                                set_margin_start: 4,
                                set_hexpand: true,
                                set_vexpand: true,

                                append = model.pdf_preview.widget(),
                            },
                        },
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
                                set_label: "Terminal",
                                add_css_class: "heading",
                                add_css_class: "log-title",
                                set_hexpand: true,
                                set_halign: gtk::Align::Start,
                            },

                            gtk::Button {
                                set_icon_name: "window-close-symbolic",
                                set_tooltip_text: Some("Close Terminal"),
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

                    #[local_ref]
                    git_button -> gtk::ToggleButton {
                        set_tooltip_text: Some("Toggle Git / Source Control (Ctrl+Shift+G)"),
                        add_css_class: "flat",
                        add_css_class: "git-pill",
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
                        set_label: &format!("Ln {}, Col {}", model.cursor_line, model.cursor_col),
                        add_css_class: "dim-label",
                        add_css_class: "caption",
                        add_css_class: "numeric",
                        set_margin_end: 6,
                    },

                    gtk::ToggleButton {
                        set_icon_name: "utilities-terminal-symbolic",
                        set_tooltip_text: Some("Toggle Terminal"),
                        add_css_class: "flat",
                        #[watch]
                        set_active: model.log_visible,
                        connect_clicked => AppMsg::ToggleLog,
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

        let last_cursor = Rc::new(Cell::new(cursor_line_col(&buffer)));
        let change_sender = sender.clone();
        let change_cursor = Rc::clone(&last_cursor);
        buffer.connect_changed(move |buf| {
            let pos = cursor_line_col(buf);
            if change_cursor.replace(pos) != pos {
                change_sender.input(AppMsg::CursorMoved(pos.0, pos.1));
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
        let log_end_iter = log_buffer.end_iter();
        let log_end_mark = log_buffer.create_mark(Some("log-end"), &log_end_iter, false);
        let log_view = gtk::TextView::with_buffer(&log_buffer);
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
            .launch(())
            .forward(sender.input_sender(), AppMsg::PdfPageCount);

        let primary_menu = gio::Menu::new();
        primary_menu.append(Some("Save As…"), Some("win.save-as"));

        let pdf_section = gio::Menu::new();
        pdf_section.append(Some("Word Wrap"), Some("win.word-wrap"));
        pdf_section.append(Some("Beige Editor Mode"), Some("win.beige-editor"));
        pdf_section.append(Some("Reload PDF"), Some("win.reload-pdf"));
        pdf_section.append(Some("Open PDF Externally"), Some("win.open-pdf"));
        pdf_section.append(Some("Show PDF in Folder"), Some("win.show-folder"));
        pdf_section.append(Some("Match GTK Theme Colors"), Some("win.match-theme"));
        primary_menu.append_section(None, &pdf_section);

        let about_section = gio::Menu::new();
        about_section.append(Some("About RuTex"), Some("win.about"));
        primary_menu.append_section(None, &about_section);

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

        let about_action = gio::SimpleAction::new("about", None);
        let about_sender = sender.clone();
        about_action.connect_activate(move |_, _| {
            about_sender.input(AppMsg::ShowAbout);
        });
        actions.add_action(&about_action);

        let word_wrap_action =
            gio::SimpleAction::new_stateful("word-wrap", None, &glib::Variant::from(true));
        let wrap_sender = sender.clone();
        word_wrap_action.connect_change_state(move |action, value| {
            if let Some(active) = value.and_then(|v| v.get::<bool>()) {
                action.set_state(&glib::Variant::from(active));
                wrap_sender.input(AppMsg::SetWordWrap(active));
            }
        });
        actions.add_action(&word_wrap_action);

        let beige_editor_action =
            gio::SimpleAction::new_stateful("beige-editor", None, &glib::Variant::from(false));
        let beige_sender = sender.clone();
        beige_editor_action.connect_change_state(move |action, value| {
            if let Some(active) = value.and_then(|v| v.get::<bool>()) {
                action.set_state(&glib::Variant::from(active));
                beige_sender.input(AppMsg::SetBeigeEditor(active));
            }
        });
        actions.add_action(&beige_editor_action);

        let match_theme_action =
            gio::SimpleAction::new_stateful("match-theme", None, &glib::Variant::from(true));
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
        app.set_accels_for_action("win.word-wrap", &["<Alt>z"]);

        let (cursor_line, cursor_col) = cursor_line_col(&buffer);
        let close_dirty = Rc::new(Cell::new(false));
        let allow_close = Rc::new(Cell::new(false));

        let close_dirty_check = Rc::clone(&close_dirty);
        let allow_close_check = Rc::clone(&allow_close);
        let close_sender = sender.clone();
        root.connect_close_request(move |_| {
            if !allow_close_check.get() && close_dirty_check.get() {
                close_sender.input(AppMsg::CloseRequested);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });

        let mut model = App {
            buffer,
            source_view: None,
            log_buffer,
            log_end_mark,
            log_view: log_view.clone(),
            log_droplet,
            caret_layer,
            file_tree,
            pdf_preview,
            current_file: None,
            is_dirty: false,
            close_dirty,
            allow_close,
            is_compiling: false,
            compile_gen: 0,
            status_text: "Ready".to_string(),
            pdf_page_count: 0,
            cursor_line,
            cursor_col,
            sidebar_visible: false,
            word_wrap: true,
            beige_editor: false,
            log_visible: false,
            log_anim: None,
            compile_after_save: false,
            pending_action: None,
            open_generation: 0,
            pending_open: None,
            loading_dialog: None,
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
        };

        let git_button = make_git_button();
        let widgets = view_output!();
        model.source_view = Some(widgets.source_view.clone());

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
            }
            AppMsg::SetBeigeEditor(active) => {
                self.beige_editor = active;
                let schemes = sourceview5::StyleSchemeManager::default();
                if active {
                    let light_scheme = schemes
                        .scheme("classic")
                        .or_else(|| schemes.scheme("Adwaita"))
                        .or_else(|| schemes.scheme("tango"));
                    self.buffer.set_style_scheme(light_scheme.as_ref());
                } else {
                    self.buffer.set_style_scheme(None);
                }
            }
            AppMsg::CursorMoved(line, col) => {
                self.cursor_line = line;
                self.cursor_col = col;
            }
            AppMsg::OpenFolderDialog => {
                let dialog = gtk::FileDialog::builder()
                    .title("Open Project Folder")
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
                self.file_tree.set_root_dir(dir);
                // Cancel any in-flight Git work from the previously open folder.
                self.git_busy = false;
                self.git_op_gen = self.git_op_gen.wrapping_add(1);
                self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
                self.git_debounce_gen = self.git_debounce_gen.wrapping_add(1);
                self.git_status = GitStatus::default();
                let project = self.git_project_dir();
                self.source_control.set_busy(false, "");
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
                    self.pdf_preview.emit(PdfPreviewMsg::Load(path));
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
                self.pdf_preview.emit(PdfPreviewMsg::SetThemeMatch(active));
            }
            AppMsg::PdfPageCount(count) => {
                self.pdf_page_count = count;
            }
            AppMsg::OpenDialog => {
                if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::OpenDialog, &sender, root);
                    return;
                }
                self.show_open_dialog(&sender, root);
            }
            AppMsg::FileOpened(path) => {
                self.open_generation = self.open_generation.wrapping_add(1);
                let generation = self.open_generation;
                self.pending_open = Some(generation);
                self.close_loading_dialog();
                self.status_text = format!("Opening {}…", path.display());

                let task_path = path.clone();
                sender.spawn_oneshot_command(move || {
                    let result = fs::read_to_string(&task_path);
                    AppCmdMsg::FileOpenFinished {
                        generation,
                        path: task_path,
                        result,
                    }
                });

                let loading_sender = sender.clone();
                glib::timeout_add_local_once(
                    Duration::from_millis(OPEN_LOADING_DELAY_MS),
                    move || {
                        loading_sender.input(AppMsg::ShowLoading(generation, path));
                    },
                );
            }
            AppMsg::ShowLoading(generation, path) => {
                if self.pending_open == Some(generation) && self.loading_dialog.is_none() {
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
                let dialog = gtk::FileDialog::builder()
                    .title("Save LaTeX Document")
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
                    if let Ok(file) = res
                        && let Some(path) = file.path()
                    {
                        save_sender.input(AppMsg::FileSaved(path));
                    }
                });
            }
            AppMsg::FileSaved(path) => {
                let saved = self.save_to_path(path);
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
                    self.status_text = "Save file before compiling…".to_string();
                    sender.input(AppMsg::SaveAsDialog);
                    return;
                };

                if self.is_compiling {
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
                let dialog = adw::AboutDialog::builder()
                    .application_name("RuTex")
                    .application_icon("org.rutex.RuTex")
                    .developer_name("RuTex Contributors")
                    .version(APP_VERSION)
                    .comments("A GNOME-native LaTeX editor written in Rust.")
                    .website("https://github.com/dontlookherepls/RuTex")
                    .issue_url("https://github.com/dontlookherepls/RuTex/issues")
                    .copyright("© 2026 RuTex Contributors")
                    .license_type(gtk::License::Gpl30)
                    .release_notes_version(APP_VERSION)
                    .release_notes("<p>Optimized memory use, removed printing, refreshed the terminal and file tree, and fixed arrow-key navigation.</p>")
                    .build();
                dialog.present(Some(root));
            }
            AppMsg::GitConnectRequested => {
                self.show_connect_dialog(&sender, root);
            }
            AppMsg::GitConnectConfirmed(request) => {
                self.start_connect(request, &sender);
            }
            AppMsg::GitDisconnectRequested => {
                self.confirm_disconnect(&sender, root);
            }
            AppMsg::GitDisconnectConfirmed => {
                self.start_git_op(GitTaskKind::Disconnect, &sender, "Disconnecting…");
            }
            AppMsg::GitPullRequested => {
                self.start_git_op(GitTaskKind::Pull, &sender, "Pulling changes…");
            }
            AppMsg::GitPushRequested => {
                self.start_git_op(GitTaskKind::Push, &sender, "Pushing changes…");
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
            AppCmdMsg::FileOpenFinished {
                generation,
                path,
                result,
            } => {
                if self.pending_open != Some(generation) {
                    return;
                }
                self.pending_open = None;

                match result {
                    Ok(contents) => {
                        self.compile_gen = self.compile_gen.wrapping_add(1);
                        self.is_compiling = false;
                        self.buffer.begin_irreversible_action();
                        self.buffer.set_text(&contents);
                        self.buffer.end_irreversible_action();
                        self.buffer.set_modified(false);
                        self.current_file = Some(path.clone());
                        self.is_dirty = false;
                        self.close_dirty.set(false);
                        self.status_text = format!("Opened {}", path.display());

                        if self.file_tree.current_root().is_none()
                            && let Some(parent) = path.parent()
                        {
                            self.file_tree.set_root_dir(parent.to_path_buf());
                        }
                        self.file_tree.set_active_file(Some(path.clone()));

                        let pdf_path = path.with_extension("pdf");
                        if pdf_path.exists() {
                            self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
                        }
                        self.focus_editor();
                    }
                    Err(err) => {
                        self.status_text = if err.kind() == std::io::ErrorKind::InvalidData {
                            format!("Cannot open binary file as text: {}", path.display())
                        } else {
                            format!("Failed to open file: {err}")
                        };
                        self.log_buffer.set_text(&self.status_text);
                        self.show_log();
                    }
                }

                self.close_loading_dialog();
            }
            AppCmdMsg::CompileLogChunk { generation, text } => {
                if generation != self.compile_gen {
                    return;
                }
                self.append_log(&text);
            }
            AppCmdMsg::CompileFinished {
                generation,
                success,
                message,
                pdf_path,
            } => {
                if generation != self.compile_gen {
                    return;
                }
                self.is_compiling = false;
                self.status_text = if success {
                    message.clone()
                } else {
                    "Compilation failed".to_string()
                };
                if self.log_buffer.char_count() > 0 {
                    self.append_log(&format!("\n{message}\n"));
                } else {
                    self.append_log(&format!("{message}\n"));
                }

                if let Some(pdf_path) = pdf_path {
                    self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
                }

                // Notify via GNOME / Notification portal when the window is unfocused.
                if !root.is_active() {
                    let title = if success {
                        "Compilation Succeeded"
                    } else {
                        "Compilation Failed"
                    };
                    let notification = gio::Notification::new(title);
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
            }
            AppCmdMsg::GitRefreshFinished {
                generation,
                fetched,
                result,
                warning,
            } => {
                if self.git_busy || generation != self.git_refresh_gen {
                    return;
                }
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
                        self.source_control.set_error(&err);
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
                        self.source_control
                            .set_status(&self.git_status, project.as_deref(), None);
                        self.source_control.set_busy(false, "");
                        match kind {
                            GitTaskKind::Connect => {
                                self.status_text = "Connected to Git repository".to_string();
                            }
                            GitTaskKind::Disconnect => {
                                self.git_auth = None;
                                self.status_text = "Disconnected from Git remote".to_string();
                            }
                            GitTaskKind::Pull => {
                                self.status_text = "Pulled changes from origin".to_string();
                            }
                            GitTaskKind::Push => {
                                self.status_text = "Pushed changes to origin".to_string();
                            }
                        }
                    }
                    Err(err) => {
                        if kind == GitTaskKind::Connect {
                            self.git_auth = None;
                        }
                        self.source_control
                            .set_status(&self.git_status, project.as_deref(), None);
                        self.source_control.set_busy(false, "");
                        self.source_control.set_error(&err);
                        self.status_text = format!("Git {} failed", kind.label());
                        self.append_log(&format!("\nGit {} failed:\n{err}\n", kind.label()));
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

        let title = gtk::Label::new(Some("Opening File…"));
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
            .title("Opening File")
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

    fn append_log(&self, text: &str) {
        let mut end = self.log_buffer.end_iter();
        self.log_buffer.insert(&mut end, text);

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
        self.log_view.scroll_mark_onscreen(&self.log_end_mark);
    }

    fn start_compile(&mut self, tex_file: PathBuf, sender: &ComponentSender<Self>) {
        if self.is_dirty && !self.save_to_path(tex_file.clone()) {
            return;
        }

        self.compile_gen = self.compile_gen.wrapping_add(1);
        let generation = self.compile_gen;
        self.is_compiling = true;
        self.status_text = "Compiling with latexmk…".to_string();
        self.log_buffer.set_text("");
        self.show_log();

        let options = CompileOptions::new(tex_file);
        sender.command(move |out, _shutdown| async move {
            let mut chunk = String::new();
            let mut last_flush = Instant::now();
            let flush_interval = Duration::from_millis(LOG_FLUSH_INTERVAL_MS);

            let result = compile_with_latexmk(&options, |line| {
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
                Ok(res) if res.success => AppCmdMsg::CompileFinished {
                    generation,
                    success: true,
                    message: res
                        .pdf_path
                        .as_ref()
                        .map(|p| format!("Built {}", p.display()))
                        .unwrap_or_else(|| "Compilation succeeded".to_string()),
                    pdf_path: res.pdf_path,
                },
                Ok(res) => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    message: format!("latexmk failed (exit code {:?})", res.exit_code),
                    pdf_path: None,
                },
                Err(err) => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    message: format!("Compile error: {err}"),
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
    }

    fn hide_sidebar(&mut self) {
        if !self.sidebar_visible {
            return;
        }
        self.sidebar_visible = false;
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

    fn start_connect(&mut self, request: GitConnectRequest, sender: &ComponentSender<Self>) {
        if self.git_busy {
            return;
        }
        let Some(dir) = self.git_project_dir() else {
            let project = self.git_project_dir();
            self.source_control
                .set_status(&self.git_status, project.as_deref(), None);
            self.source_control
                .set_error("Open a project folder first.");
            return;
        };
        let url = request.url.trim().to_string();
        if url.is_empty() {
            self.source_control.set_error("Repository URL is required.");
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
            .set_busy(true, "Connecting to repository…");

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

    fn start_git_op(&mut self, kind: GitTaskKind, sender: &ComponentSender<Self>, label: &str) {
        if self.git_busy {
            return;
        }
        let Some(dir) = self.git_project_dir() else {
            let project = self.git_project_dir();
            self.source_control
                .set_status(&self.git_status, project.as_deref(), None);
            self.source_control
                .set_error("Open a project folder first.");
            return;
        };
        if kind == GitTaskKind::Push
            && self.is_dirty
            && let Some(path) = self.current_file.clone()
            && !self.save_to_path(path)
        {
            self.source_control
                .set_error("Could not save the current file before pushing.");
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
                GitTaskKind::Push => rutex_git::push(&dir, auth.as_ref()),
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
            .placeholder_text("Username (optional)")
            .build();
        let token_entry = gtk::Entry::builder()
            .placeholder_text("Personal access token / password (optional)")
            .visibility(false)
            .input_purpose(gtk::InputPurpose::Password)
            .build();

        let form = gtk::Box::new(gtk::Orientation::Vertical, 8);
        form.append(&entry_field("Repository URL", &url_entry));
        form.append(&entry_field("Branch", &branch_entry));
        form.append(&entry_field("Username (optional)", &user_entry));
        form.append(&entry_field("Access token (optional)", &token_entry));

        let dialog = adw::AlertDialog::builder()
            .heading("Connect Git Repository")
            .body("Enter the URL of your repository. For private repositories over HTTPS, add your username and a personal access token or app password.")
            .extra_child(&form)
            .close_response("cancel")
            .default_response("connect")
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("connect", "Connect");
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
            .heading("Disconnect Repository?")
            .body("This removes the origin remote from the project. Your local files and commit history are kept.")
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("disconnect", "Disconnect");
        dialog.set_response_appearance("disconnect", adw::ResponseAppearance::Destructive);

        let response_sender = sender.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if response == "disconnect" {
                response_sender.input(AppMsg::GitDisconnectConfirmed);
            }
        });
        dialog.present(Some(root));
    }

    fn show_log(&mut self) {
        self.log_visible = true;
        animate_panel(&self.log_droplet, true, 12, &mut self.log_anim);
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
            .title("Open LaTeX Document")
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
            .heading("Save Changes?")
            .body(format!(
                "“{doc_name}” has unsaved changes. If you don't save, your changes will be lost."
            ))
            .close_response("cancel")
            .default_response("save")
            .build();

        dialog.add_response("cancel", "Cancel");
        dialog.add_response("discard", "Discard");
        dialog.add_response("save", "Save");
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

    fn save_to_path(&mut self, path: PathBuf) -> bool {
        match write_buffer_to_file(&self.buffer, &path) {
            Ok(()) => {
                let file_changed = self.current_file.as_ref() != Some(&path);
                self.buffer.set_modified(false);
                self.current_file = Some(path.clone());
                self.is_dirty = false;
                self.close_dirty.set(false);
                self.status_text = format!("Saved {}", path.display());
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
                self.status_text = format!("Failed to save file: {err}");
                self.log_buffer.set_text(&self.status_text);
                self.show_log();
                false
            }
        }
    }
}

fn main() {
    let app = RelmApp::new("org.rutex.RuTex");
    relm4::main_adw_application().connect_startup(|_| load_app_css());
    gtk::Window::set_default_icon_name("org.rutex.RuTex");
    app.run::<App>(());
}
