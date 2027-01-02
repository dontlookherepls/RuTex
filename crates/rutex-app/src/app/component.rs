use super::helpers::*;
use super::*;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use super::writer::WriteWorker;
use crate::diagnostics::parse_latex_diagnostic_with_fallback;
use crate::file_load::PendingFileLoad;
use crate::file_tree::FileTree;
use crate::i18n::tr;
use crate::latex_completion::LatexCompletionController;
use crate::menu::build_primary_menu;
use crate::open_queue::drain_open_files;
use crate::pdf_preview::PdfPreviewMsg;
use crate::recovery;
use crate::safe_send::SafeSender;
use crate::selection_toolbar::install_selection_toolbar;
use crate::settings_dialog::ModalHost;
use crate::smooth_caret::install_smooth_caret;
use crate::smooth_scroll::install_smooth_scrolling;
use crate::source_control::SourceControl;
use crate::spellcheck::{PersonalDictionary, SpellOptions, SpellcheckController};
use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::{
    Component, ComponentController, ComponentParts, ComponentSender, RelmWidgetExt, adw, gtk,
};
use sourceview5::prelude::*;

#[relm4::component(pub)]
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
                #[name = "new_document_button"]
                pack_start = &gtk::Button {
                    set_icon_name: "document-new-symbolic",
                    set_tooltip_text: Some(&tr("New Document (Ctrl+N)")),
                    add_css_class: "flat",
                    connect_clicked => AppMsg::NewDocument,
                },

                #[name = "folder_toggle"]
                pack_start = &gtk::ToggleButton {
                    set_icon_name: "folder-symbolic",
                    set_tooltip_text: Some(&tr("Toggle Project Files (Ctrl+Shift+E)")),
                    add_css_class: "flat",
                    #[watch]
                    set_active: model.sidebar_visible,
                    connect_clicked => AppMsg::ToggleSidebar,
                },

                #[name = "git_toggle"]
                pack_start = &gtk::ToggleButton {
                    set_tooltip_text: Some(&tr("Toggle Git / Source Control (Ctrl+Shift+G)")),
                    add_css_class: "flat",
                    #[watch]
                    set_active: model.source_control_visible,
                    connect_clicked => AppMsg::ToggleSourceControl,

                    #[wrap(Some)]
                    set_child = &gtk::Overlay {
                        #[wrap(Some)]
                        set_child = &gtk::Image {
                            set_icon_name: Some("rutex-git-branch-symbolic"),
                            set_pixel_size: 16,
                        },

                        #[name = "git_indicator"]
                        add_overlay = &gtk::Box {
                            set_width_request: 8,
                            set_height_request: 8,
                            set_halign: gtk::Align::End,
                            set_valign: gtk::Align::Start,
                            set_margin_top: 2,
                            set_margin_end: 1,
                            set_can_target: false,
                            set_focusable: false,
                        },
                    },
                },

                #[name = "outline_toggle"]
                pack_start = &gtk::ToggleButton {
                    set_icon_name: "view-list-symbolic",
                    set_tooltip_text: Some(&tr("Toggle Document Outline (Ctrl+Shift+O)")),
                    add_css_class: "flat",
                    #[watch]
                    set_active: model.outline_visible,
                    connect_clicked => AppMsg::ToggleOutline,
                },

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
            #[name = "split_view"]
            set_content = &adw::OverlaySplitView {
                set_sidebar: Some(&model.sidebar_stack),
                set_collapsed: true,
                set_min_sidebar_width: 230.0,
                set_max_sidebar_width: 380.0,
                set_sidebar_width_fraction: 0.28,
                set_enable_hide_gesture: true,
                set_enable_show_gesture: true,

                #[wrap(Some)]
                #[name = "main_overlay"]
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
                    #[name = "editor_overlay"]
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
                            #[watch]
                            set_hscrollbar_policy: if model.word_wrap {
                                gtk::PolicyType::Never
                            } else {
                                gtk::PolicyType::Automatic
                            },
                            set_vscrollbar_policy: gtk::PolicyType::Automatic,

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

                    add_overlay = &model.log_revealer.clone() {
                    set_halign: gtk::Align::End,
                    set_valign: gtk::Align::End,
                    set_margin_end: 12,
                    set_margin_bottom: 12,
                    #[wrap(Some)]
                    set_child = &model.log_droplet.clone() {
                    set_orientation: gtk::Orientation::Vertical,
                    set_width_request: 660,
                    set_height_request: 340,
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

                        #[name = "log_close_button"]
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
                },
                },

            add_bottom_bar = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 6,
                add_css_class: "toolbar",
                add_css_class: "rutex-bottom-bar",

                #[name = "status_box"]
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

                    gtk::Label {
                        #[watch]
                        set_label: &model.word_count_text,
                        #[watch]
                        set_visible: !model.word_count_text.is_empty(),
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

                #[name = "terminal_toggle"]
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
                    add_css_class: "pill",
                    set_valign: gtk::Align::Center,
                    connect_clicked => AppMsg::Compile,

                    #[wrap(Some)]
                    set_child = &gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 4,
                        set_halign: gtk::Align::Center,
                        set_valign: gtk::Align::Center,

                        gtk::Spinner {
                            #[watch]
                            set_spinning: model.is_compiling,
                            #[watch]
                            set_visible: model.is_compiling,
                            set_size_request: (16, 16),
                            set_valign: gtk::Align::Center,
                        },

                        gtk::Image {
                            #[watch]
                            set_visible: !model.is_compiling,
                            set_icon_name: Some("media-playback-start-symbolic"),
                            set_pixel_size: 16,
                        },

                        gtk::Label {
                            #[watch]
                            set_label: &if model.is_compiling {
                                tr("Cancel compilation")
                            } else {
                                tr("Compile")
                            },
                        },
                    },
                },
            },
            },
        },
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
        let personal_dictionary = Rc::new(RefCell::new(PersonalDictionary::load()));
        let initial_dark_editor = initial_settings.dark_editor;
        root.set_default_size(
            initial_settings.window_width.max(320),
            initial_settings.window_height.max(240),
        );
        apply_editor_style_scheme(&buffer, initial_dark_editor);

        let theme_sender = sender.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| {
            theme_sender.send_or_ignore(AppMsg::EditorThemeChanged);
        });

        let last_cursor = Rc::new(Cell::new(cursor_line_col(&buffer)));
        let content_revision = Rc::new(Cell::new(0u64));
        let change_sender = sender.clone();
        let change_cursor = Rc::clone(&last_cursor);
        let change_revision = Rc::clone(&content_revision);
        buffer.connect_changed(move |buf| {
            change_revision.set(change_revision.get().wrapping_add(1));
            let pos = cursor_line_col(buf);
            if change_cursor.replace(pos) != pos {
                change_sender.send_or_ignore(AppMsg::CursorMoved(pos.0, pos.1));
            }
            change_sender.send_or_ignore(AppMsg::ScheduleWordCount);
            change_sender.send_or_ignore(AppMsg::ScheduleOutline);
            if buf.is_modified() {
                change_sender.send_or_ignore(AppMsg::ScheduleAutoSave);
            }
        });

        let word_count_mark_sender = sender.clone();
        buffer.connect_mark_set(move |_, _, mark| {
            if mark
                .name()
                .is_some_and(|name| matches!(name.as_str(), "insert" | "selection_bound"))
            {
                word_count_mark_sender.send_or_ignore(AppMsg::ScheduleWordCount);
            }
        });

        let suppress_modified_notify = Rc::new(Cell::new(false));
        let modified_suppress = Rc::clone(&suppress_modified_notify);
        let modified_sender = sender.clone();
        buffer.connect_modified_changed(move |_| {
            if modified_suppress.get() {
                return;
            }
            modified_sender.send_or_ignore(AppMsg::ModifiedChanged);
        });

        let cursor_sender = sender.clone();
        let notify_cursor = Rc::clone(&last_cursor);
        buffer.connect_cursor_position_notify(move |buf| {
            let pos = cursor_line_col(buf);
            if notify_cursor.replace(pos) != pos {
                cursor_sender.send_or_ignore(AppMsg::CursorMoved(pos.0, pos.1));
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
            click_log_sender.send_or_ignore(AppMsg::OpenLogLine(line));
        });
        log_view.add_controller(log_click);
        let log_droplet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let caret_layer = gtk::Fixed::new();

        let tree_file_sender = sender.clone();
        let tree_folder_sender = sender.clone();
        let file_tree = FileTree::new(
            move |path| {
                tree_file_sender.send_or_ignore(AppMsg::TreeFileClicked(path));
            },
            move || {
                tree_folder_sender.send_or_ignore(AppMsg::OpenFolderDialog);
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
        let sc_cancel_sender = sender.clone();
        let sc_file_sender = sender.clone();
        let source_control = SourceControl::new(
            move || {
                sc_connect_sender.send_or_ignore(AppMsg::GitConnectRequested);
            },
            move || {
                sc_disconnect_sender.send_or_ignore(AppMsg::GitDisconnectRequested);
            },
            move || {
                sc_pull_sender.send_or_ignore(AppMsg::GitPullRequested);
            },
            move || {
                sc_push_sender.send_or_ignore(AppMsg::GitPushRequested);
            },
            move || {
                sc_refresh_sender.send_or_ignore(AppMsg::GitRefreshRequested);
            },
            move || {
                sc_cancel_sender.send_or_ignore(AppMsg::GitCancelRequested);
            },
            move |path| {
                sc_file_sender.send_or_ignore(AppMsg::GitFileClicked(path));
            },
        );

        let outline_sender = sender.clone();
        let outline =
            Outline::new(move |line| outline_sender.send_or_ignore(AppMsg::OutlineJump(line)));

        let sidebar_stack = adw::ViewStack::new();
        sidebar_stack.set_vexpand(true);
        sidebar_stack.set_hexpand(true);
        sidebar_stack.add_named(file_tree.widget(), Some("files"));
        sidebar_stack.add_named(source_control.widget(), Some("git"));
        sidebar_stack.add_named(outline.widget(), Some("outline"));

        let pdf_preview = PdfPreview::builder()
            .launch(settings.clone())
            .forward(sender.input_sender(), AppMsg::PdfPreviewOutput);

        let actions = gio::SimpleActionGroup::new();

        let open_action = gio::SimpleAction::new("open", None);
        let new_document_action = gio::SimpleAction::new("new-document", None);
        let new_document_sender = sender.clone();
        new_document_action.connect_activate(move |_, _| {
            new_document_sender.send_or_ignore(AppMsg::NewDocument);
        });
        actions.add_action(&new_document_action);
        let toggle_outline_action = gio::SimpleAction::new("toggle-outline", None);
        let outline_sender = sender.clone();
        toggle_outline_action.connect_activate(move |_, _| {
            outline_sender.send_or_ignore(AppMsg::ToggleOutline);
        });
        actions.add_action(&toggle_outline_action);

        let open_sender = sender.clone();
        open_action.connect_activate(move |_, _| {
            open_sender.send_or_ignore(AppMsg::OpenDialog);
        });
        actions.add_action(&open_action);

        let open_recent_action =
            gio::SimpleAction::new("open-recent", Some(glib::VariantTy::STRING));
        let open_recent_sender = sender.clone();
        open_recent_action.connect_activate(move |_, value| {
            if let Some(path) = value.and_then(|value| value.str()) {
                open_recent_sender.send_or_ignore(AppMsg::OpenRecent(PathBuf::from(path)));
            }
        });
        actions.add_action(&open_recent_action);

        let noop_action = gio::SimpleAction::new("noop", None);
        noop_action.set_enabled(false);
        actions.add_action(&noop_action);

        let save_action = gio::SimpleAction::new("save", None);
        let save_sender = sender.clone();
        save_action.connect_activate(move |_, _| {
            save_sender.send_or_ignore(AppMsg::Save);
        });
        actions.add_action(&save_action);

        let find_action = gio::SimpleAction::new("find", None);
        let find_sender = sender.clone();
        find_action.connect_activate(move |_, _| {
            find_sender.send_or_ignore(AppMsg::ShowFind);
        });
        actions.add_action(&find_action);

        let save_as_action = gio::SimpleAction::new("save-as", None);
        let save_as_sender = sender.clone();
        save_as_action.connect_activate(move |_, _| {
            save_as_sender.send_or_ignore(AppMsg::SaveAsDialog);
        });
        actions.add_action(&save_as_action);

        let compile_action = gio::SimpleAction::new("compile", None);
        let compile_sender = sender.clone();
        compile_action.connect_activate(move |_, _| {
            compile_sender.send_or_ignore(AppMsg::Compile);
        });
        actions.add_action(&compile_action);

        let pdf_zoom_in_action = gio::SimpleAction::new("pdf-zoom-in", None);
        let pdf_zoom_in_sender = sender.clone();
        pdf_zoom_in_action.connect_activate(move |_, _| {
            pdf_zoom_in_sender.send_or_ignore(AppMsg::PdfZoomIn);
        });
        actions.add_action(&pdf_zoom_in_action);

        let pdf_zoom_out_action = gio::SimpleAction::new("pdf-zoom-out", None);
        let pdf_zoom_out_sender = sender.clone();
        pdf_zoom_out_action.connect_activate(move |_, _| {
            pdf_zoom_out_sender.send_or_ignore(AppMsg::PdfZoomOut);
        });
        actions.add_action(&pdf_zoom_out_action);

        let pdf_zoom_reset_action = gio::SimpleAction::new("pdf-zoom-reset", None);
        let pdf_zoom_reset_sender = sender.clone();
        pdf_zoom_reset_action.connect_activate(move |_, _| {
            pdf_zoom_reset_sender.send_or_ignore(AppMsg::PdfZoomReset);
        });
        actions.add_action(&pdf_zoom_reset_action);

        let pdf_fit_width_action = gio::SimpleAction::new("pdf-fit-width", None);
        let pdf_fit_width_sender = sender.clone();
        pdf_fit_width_action.connect_activate(move |_, _| {
            pdf_fit_width_sender.send_or_ignore(AppMsg::PdfFitWidth);
        });
        actions.add_action(&pdf_fit_width_action);

        let pdf_fit_page_action = gio::SimpleAction::new("pdf-fit-page", None);
        let pdf_fit_page_sender = sender.clone();
        pdf_fit_page_action.connect_activate(move |_, _| {
            pdf_fit_page_sender.send_or_ignore(AppMsg::PdfFitPage);
        });
        actions.add_action(&pdf_fit_page_action);

        let set_main_document_action = gio::SimpleAction::new("set-main-document", None);
        let set_main_document_sender = sender.clone();
        set_main_document_action.connect_activate(move |_, _| {
            set_main_document_sender.send_or_ignore(AppMsg::SetMainDocument);
        });
        actions.add_action(&set_main_document_action);

        let clear_main_document_action = gio::SimpleAction::new("clear-main-document", None);
        let clear_main_document_sender = sender.clone();
        clear_main_document_action.connect_activate(move |_, _| {
            clear_main_document_sender.send_or_ignore(AppMsg::ClearMainDocument);
        });
        actions.add_action(&clear_main_document_action);

        let toggle_bold_action = gio::SimpleAction::new("toggle-bold", None);
        let toggle_bold_sender = sender.clone();
        toggle_bold_action.connect_activate(move |_, _| {
            toggle_bold_sender.send_or_ignore(AppMsg::ToggleBold);
        });
        actions.add_action(&toggle_bold_action);

        let toggle_italic_action = gio::SimpleAction::new("toggle-italic", None);
        let toggle_italic_sender = sender.clone();
        toggle_italic_action.connect_activate(move |_, _| {
            toggle_italic_sender.send_or_ignore(AppMsg::ToggleItalic);
        });
        actions.add_action(&toggle_italic_action);

        let toggle_underline_action = gio::SimpleAction::new("toggle-underline", None);
        let toggle_underline_sender = sender.clone();
        toggle_underline_action.connect_activate(move |_, _| {
            toggle_underline_sender.send_or_ignore(AppMsg::ToggleUnderline);
        });
        actions.add_action(&toggle_underline_action);

        let open_pdf_action = gio::SimpleAction::new("open-pdf", None);
        let open_pdf_sender = sender.clone();
        open_pdf_action.connect_activate(move |_, _| {
            open_pdf_sender.send_or_ignore(AppMsg::OpenPdfExternal);
        });
        actions.add_action(&open_pdf_action);

        let show_folder_action = gio::SimpleAction::new("show-folder", None);
        let show_folder_sender = sender.clone();
        show_folder_action.connect_activate(move |_, _| {
            show_folder_sender.send_or_ignore(AppMsg::ShowPdfInFolder);
        });
        actions.add_action(&show_folder_action);

        let reload_pdf_action = gio::SimpleAction::new("reload-pdf", None);
        let reload_pdf_sender = sender.clone();
        reload_pdf_action.connect_activate(move |_, _| {
            reload_pdf_sender.send_or_ignore(AppMsg::ReloadPdf);
        });
        actions.add_action(&reload_pdf_action);

        let toggle_sidebar_action = gio::SimpleAction::new("toggle-sidebar", None);
        let sidebar_sender = sender.clone();
        toggle_sidebar_action.connect_activate(move |_, _| {
            sidebar_sender.send_or_ignore(AppMsg::ToggleSidebar);
        });
        actions.add_action(&toggle_sidebar_action);

        let toggle_source_control_action = gio::SimpleAction::new("toggle-source-control", None);
        let source_control_sender = sender.clone();
        toggle_source_control_action.connect_activate(move |_, _| {
            source_control_sender.send_or_ignore(AppMsg::ToggleSourceControl);
        });
        actions.add_action(&toggle_source_control_action);

        let settings_action = gio::SimpleAction::new("settings", None);
        let settings_sender = sender.clone();
        settings_action.connect_activate(move |_, _| {
            settings_sender.send_or_ignore(AppMsg::ShowSettings);
        });
        actions.add_action(&settings_action);

        let shortcuts_action = gio::SimpleAction::new("shortcuts", None);
        let shortcuts_sender = sender.clone();
        shortcuts_action.connect_activate(move |_, _| {
            shortcuts_sender.send_or_ignore(AppMsg::ShowShortcuts);
        });
        actions.add_action(&shortcuts_action);

        let synctex_action = gio::SimpleAction::new("synctex-forward", None);
        let synctex_sender = sender.clone();
        synctex_action.connect_activate(move |_, _| {
            synctex_sender.send_or_ignore(AppMsg::SyncTexForward);
        });
        actions.add_action(&synctex_action);

        let about_action = gio::SimpleAction::new("about", None);
        let about_sender = sender.clone();
        about_action.connect_activate(move |_, _| {
            about_sender.send_or_ignore(AppMsg::ShowAbout);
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
                wrap_sender.send_or_ignore(AppMsg::SetWordWrap(active));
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
                dark_sender.send_or_ignore(AppMsg::SetDarkEditor(active));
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
                theme_sender.send_or_ignore(AppMsg::SetThemeMatch(active));
            }
        });
        actions.add_action(&match_theme_action);

        root.insert_action_group("win", Some(&actions));

        let app = relm4::main_adw_application();
        app.set_accels_for_action("win.new-document", &["<Primary>n"]);
        app.set_accels_for_action("win.open", &["<Primary>o"]);
        app.set_accels_for_action("win.save", &["<Primary>s"]);
        app.set_accels_for_action("win.find", &["<Primary>f"]);
        app.set_accels_for_action("win.save-as", &["<Primary><Shift>s"]);
        app.set_accels_for_action("win.compile", &["<Primary>b", "F5"]);
        app.set_accels_for_action("win.pdf-zoom-in", &["<Primary>plus", "<Primary>equal"]);
        app.set_accels_for_action("win.pdf-zoom-out", &["<Primary>minus"]);
        app.set_accels_for_action("win.pdf-zoom-reset", &["<Primary>0"]);
        app.set_accels_for_action("win.toggle-bold", &["<Primary><Alt>b"]);
        app.set_accels_for_action("win.toggle-italic", &["<Primary><Alt>i"]);
        app.set_accels_for_action("win.toggle-underline", &["<Primary><Alt>u"]);
        app.set_accels_for_action("win.toggle-sidebar", &["<Primary><Shift>e"]);
        app.set_accels_for_action("win.toggle-source-control", &["<Primary><Shift>g"]);
        app.set_accels_for_action("win.synctex-forward", &["<Primary><Shift>j"]);
        app.set_accels_for_action("win.word-wrap", &["<Alt>z"]);
        app.set_accels_for_action("win.shortcuts", &["<Primary>question"]);
        app.set_accels_for_action("win.toggle-outline", &["<Primary><Shift>o"]);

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
                close_sender.send_or_ignore(AppMsg::CloseRequested);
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
        let activation_sender = sender.clone();
        root.connect_notify_local(Some("is-active"), move |window, _| {
            if window.is_active() {
                activation_sender.send_or_ignore(AppMsg::CheckExternalFile);
            }
        });

        log_droplet.set_overflow(gtk::Overflow::Hidden);
        let log_revealer = gtk::Revealer::new();
        configure_revealer(&log_revealer, gtk::RevealerTransitionType::SlideUp);

        let primary_menu = build_primary_menu(sender.clone());
        let modal_host = ModalHost::new(sender.clone());
        let project_index = Rc::new(RefCell::new(ProjectIndex::default()));
        let startup_open_requested = Rc::new(Cell::new(false));

        let mut model = App {
            buffer,
            source_view: None,
            find_bar: None,
            selection_toolbar: None,
            spellcheck: None,
            latex_completion: None,
            personal_dictionary: Rc::clone(&personal_dictionary),
            active_pane: ActivePane::Editor,
            log_buffer,
            log_end_mark,
            log_view: log_view.clone(),
            log_droplet,
            caret_layer,
            file_tree,
            outline,
            outline_visible: false,
            outline_generation: 0,
            project_index,
            project_index_generation: 0,
            project_index_schedule_generation: 0,
            project_index_cancel: None,
            pdf_preview,
            current_file: None,
            current_file_key: None,
            file_stamp: None,
            is_dirty: false,
            pdf_stale: false,
            close_dirty,
            suppress_modified_notify,
            allow_close,
            is_compiling: false,
            compile_gen: 0,
            status_text: tr("Ready"),
            word_count_text: String::new(),
            word_count_generation: 0,
            pdf_page_count: 0,
            cursor_line,
            cursor_col,
            sidebar_visible: false,
            sidebar_stack,
            sidebar_split_view: None,
            sidebar_transition_gen: 0,
            sidebar_syncing: Rc::new(Cell::new(false)),
            main_overlay: None,
            toast_overlay: None,
            toast_generation: Rc::new(Cell::new(0)),
            word_wrap: initial_settings.word_wrap,
            wrap_width: None,
            dark_editor: initial_dark_editor,
            match_theme: initial_settings.match_theme,
            compile_on_save: initial_settings.compile_on_save,
            spell_options: SpellOptions {
                enabled: initial_settings.spell_check_enabled,
                italian: initial_settings.spell_check_italian,
                english: initial_settings.spell_check_english,
            },
            settings: settings.clone(),
            primary_menu,
            word_wrap_action: word_wrap_action.clone(),
            dark_editor_action: dark_editor_action.clone(),
            match_theme_action: match_theme_action.clone(),
            log_visible: false,
            log_revealer,
            compile_after_save: false,
            compile_cancel: None,
            compile_master: None,
            write_worker: Rc::new(RefCell::new(WriteWorker::new())),
            pending_saves: Default::default(),
            content_revision,
            auto_save_in_flight: false,
            auto_save_generation: 0,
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
            unsaved_prompt_open: false,
            pending_push: None,
            file_monitor: None,
            external_check_generation: 0,
            pending_external_conflict: None,
            external_conflict_dialog: None,
            external_conflict_generation: 0,
            startup_open_requested: Rc::clone(&startup_open_requested),
            open_generation: 0,
            pending_open: None,
            file_loader: None,
            file_load_restore_highlighting: None,
            loading_dialog: None,
            file_dialog: None,
            modal_host,
            about_dialog: Some(super::dialogs::build_about_dialog()),
            shortcuts_dialog: Some(super::dialogs::build_shortcuts_dialog()),
            source_control,
            source_control_visible: false,
            git_busy: false,
            git_cancel: None,
            git_refresh_cancel: None,
            git_auth: None,
            git_status: GitStatus::default(),
            git_op_gen: 0,
            git_refresh_gen: 0,
            git_debounce_gen: 0,
            git_refresh_pending: false,
            git_need_fetch: false,
            git_preserved_error: None,
            synctex_generation: 0,
            synctex_cancel: None,
            pending_recovery: std::collections::VecDeque::new(),
            master_cache: RefCell::new(master::MasterCache::default()),
        };

        let widgets = view_output!();
        model.sidebar_split_view = Some(widgets.split_view.clone());
        model.main_overlay = Some(widgets.main_overlay.clone());
        install_file_drop_target(&root, sender.clone());
        let toast_overlay = adw::ToastOverlay::new();
        toast_overlay.set_halign(gtk::Align::Fill);
        toast_overlay.set_valign(gtk::Align::Fill);
        toast_overlay.set_hexpand(true);
        toast_overlay.set_vexpand(true);
        toast_overlay.set_can_target(false);
        toast_overlay.set_visible(false);
        widgets.main_overlay.add_overlay(&toast_overlay);
        widgets
            .main_overlay
            .set_measure_overlay(&toast_overlay, false);
        model.toast_overlay = Some(toast_overlay);
        let compact_breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            560.0,
            adw::LengthUnit::Sp,
        ));
        compact_breakpoint.add_setter(
            &widgets.status_box,
            "visible",
            Some(&glib::Value::from(false)),
        );
        root.add_breakpoint(compact_breakpoint);
        widgets
            .main_overlay
            .set_measure_overlay(&model.log_revealer, false);
        attach_log_panel_resize(
            &widgets.main_overlay,
            &model.log_revealer,
            &model.log_droplet,
        );
        let main_menu_label = tr("Main Menu");
        widgets
            .menu_button
            .update_property(&[gtk::accessible::Property::Label(&main_menu_label)]);
        let new_document_label = tr("New Document");
        widgets
            .new_document_button
            .update_property(&[gtk::accessible::Property::Label(&new_document_label)]);
        let folder_toggle_label = tr("Toggle Project Files (Ctrl+Shift+E)");
        widgets
            .folder_toggle
            .update_property(&[gtk::accessible::Property::Label(&folder_toggle_label)]);
        let outline_toggle_label = tr("Toggle Document Outline (Ctrl+Shift+O)");
        widgets
            .outline_toggle
            .update_property(&[gtk::accessible::Property::Label(&outline_toggle_label)]);
        let git_toggle_label = tr("Toggle Git / Source Control (Ctrl+Shift+G)");
        widgets
            .git_toggle
            .update_property(&[gtk::accessible::Property::Label(&git_toggle_label)]);
        set_git_badge_state(&widgets.git_indicator, "clean");
        let split_visibility_sender = sender.clone();
        let split_visibility_syncing = Rc::clone(&model.sidebar_syncing);
        widgets
            .split_view
            .connect_show_sidebar_notify(move |split_view| {
                if split_visibility_syncing.get() {
                    return;
                }
                split_visibility_sender
                    .send_or_ignore(AppMsg::SidebarVisibilityChanged(split_view.shows_sidebar()));
            });
        let close_terminal_label = tr("Close Terminal");
        widgets
            .log_close_button
            .update_property(&[gtk::accessible::Property::Label(&close_terminal_label)]);
        let terminal_toggle_label = tr("Toggle Terminal");
        widgets
            .terminal_toggle
            .update_property(&[gtk::accessible::Property::Label(&terminal_toggle_label)]);
        widgets
            .menu_button
            .set_popover(Some(model.primary_menu.popover()));
        model.refresh_recent_menu();
        let menu_dismiss_sender = sender.clone();
        widgets.menu_button.connect_active_notify(move |button| {
            if button.is_active() {
                menu_dismiss_sender.send_or_ignore(AppMsg::DismissModals);
            }
        });
        model.source_view = Some(widgets.source_view.clone());
        model.find_bar = Some(FindBar::install(
            &widgets.editor_overlay,
            &widgets.source_view,
            &model.buffer,
        ));
        let find_bar_for_keys = model.find_bar.clone();

        let editor_focus_sender = sender.clone();
        widgets.source_view.connect_has_focus_notify(move |view| {
            if view.has_focus() {
                editor_focus_sender.send_or_ignore(AppMsg::SetActivePane(ActivePane::Editor));
            }
        });

        let pdf_widget = model.pdf_preview.widget().clone();
        pdf_widget.set_focusable(true);
        let pdf_focus_sender = sender.clone();
        pdf_widget.connect_has_focus_notify(move |widget| {
            if widget.has_focus() {
                pdf_focus_sender.send_or_ignore(AppMsg::SetActivePane(ActivePane::Pdf));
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

        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let escape_sender = sender.clone();
        let arrow_view = widgets.source_view.clone();
        let key_root = root.clone();
        key_controller.connect_key_pressed(move |_, key, _, modifiers| {
            if key == gdk::Key::Escape {
                let focus = gtk::prelude::GtkWindowExt::focus(&key_root);
                if let (Some(find_bar), Some(focus)) = (&find_bar_for_keys, focus.as_ref())
                    && find_bar.owns_widget(focus)
                {
                    return glib::Propagation::Proceed;
                }
                escape_sender.send_or_ignore(AppMsg::EscapePressed);
                return glib::Propagation::Stop;
            }
            let arrow = matches!(
                key,
                gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down
            );
            if !arrow || gtk::prelude::GtkWindowExt::focus(&key_root).is_some() {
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
        model.wrap_width = Some(WrapWidthQuantizer::install(
            &widgets.source_view,
            model.word_wrap,
        ));
        install_smooth_caret(&widgets.source_view, &model.caret_layer);
        model.selection_toolbar = Some(install_selection_toolbar(
            &widgets.editor_overlay,
            &widgets.source_view,
            &model.buffer,
        ));
        let dictionary_added_sender = sender.clone();
        let dictionary_error_sender = sender.clone();
        model.spellcheck = Some(SpellcheckController::install(
            &widgets.source_view,
            &model.buffer,
            model.spell_options,
            Rc::clone(&model.personal_dictionary),
            move |word| {
                dictionary_added_sender.send_or_ignore(AppMsg::PersonalDictionaryChanged(word));
            },
            move |error| {
                dictionary_error_sender.send_or_ignore(AppMsg::SpellDictionaryError(error));
            },
        ));
        model.latex_completion = Some(LatexCompletionController::install(
            &widgets.source_view,
            &widgets.editor_overlay,
            &model.buffer,
            Rc::clone(&model.project_index),
        ));
        if initial_settings.window_maximized {
            let maximize_root = root.clone();
            glib::idle_add_local_once(move || {
                maximize_root.maximize();
            });
        }
        let open_sender = sender.clone();
        relm4::main_adw_application().connect_open(move |_, _files, _| {
            let paths = drain_open_files();
            if paths.is_empty() {
                return;
            }
            startup_open_requested.set(true);
            open_sender.send_or_ignore(AppMsg::OpenPaths(paths));
        });
        let startup_sender = sender.clone();
        glib::idle_add_local_once(move || {
            startup_sender.send_or_ignore(AppMsg::StartupRestore);
        });
        let word_count_sender = sender.clone();
        glib::idle_add_local_once(move || {
            word_count_sender.send_or_ignore(AppMsg::ScheduleWordCount);
        });
        let outline_schedule_sender = sender.clone();
        glib::idle_add_local_once(move || {
            outline_schedule_sender.send_or_ignore(AppMsg::ScheduleOutline);
        });
        let project_index_sender = sender.clone();
        glib::idle_add_local_once(move || {
            project_index_sender.send_or_ignore(AppMsg::ScheduleProjectIndex);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match msg {
            AppMsg::ModifiedChanged => {
                let dirty = self.buffer.is_modified();
                self.is_dirty = dirty;
                self.close_dirty.set(dirty);
                if dirty {
                    self.set_pdf_stale(true);
                }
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
            AppMsg::UnsavedResponse { action, choice } => {
                self.unsaved_prompt_open = false;
                match choice.as_str() {
                    "discard" => {
                        self.buffer.set_modified(false);
                        self.is_dirty = false;
                        self.close_dirty.set(false);
                        recovery::clear_document(self.current_file.as_deref());
                        self.run_pending_action(action, &sender, root);
                    }
                    "save" => {
                        if let Some(path) = self.current_file.clone() {
                            let request = ExplicitSaveRequest {
                                path,
                                remember_recent: false,
                                pending_action: Some(action),
                                compile_after_save: false,
                                push_after_save: self.pending_push.take(),
                            };
                            let _ = self.request_explicit_save(request, &sender, root);
                        } else {
                            self.pending_action = Some(action);
                            sender.send_or_ignore(AppMsg::SaveAsDialog);
                        }
                    }
                    _ => {
                        self.pending_action = None;
                        self.pending_jump = None;
                    }
                }
            }
            AppMsg::ToggleSidebar => {
                if self.sidebar_visible {
                    self.hide_sidebar(&sender);
                } else {
                    self.show_sidebar(&sender);
                }
            }
            AppMsg::ToggleOutline => {
                if self.outline_visible {
                    self.hide_outline(&sender);
                } else {
                    self.show_outline(&sender);
                }
            }
            AppMsg::OutlineJump(line) => {
                self.jump_to_line(line, 1);
            }
            AppMsg::ScheduleOutline => {
                self.schedule_outline_update(&sender);
            }
            AppMsg::UpdateOutline(generation) => {
                if generation != self.outline_generation {
                    return;
                }
                let source = buffer_text_prefix(&self.buffer, MAX_LIVE_STATS_CHARS);
                self.outline.set_entries(parse_outline(&source));
            }
            AppMsg::ScheduleProjectIndex => {
                self.schedule_project_index_refresh(&sender);
            }
            AppMsg::StartProjectIndex(generation) => {
                if generation != self.project_index_schedule_generation {
                    return;
                }
                self.start_project_index_refresh(&sender);
            }
            AppMsg::ProjectIndexFinished { generation, index } => {
                if generation == self.project_index_generation {
                    *self.project_index.borrow_mut() = index;
                }
            }
            AppMsg::SidebarVisibilityChanged(showing) => {
                let desired_visible = self.sidebar_any_visible();
                if showing == desired_visible {
                    return;
                }
                trace_folder(&format!("sidebar visibility changed: {showing}"));
                if showing {
                    if self.sidebar_stack.visible_child_name().as_deref() == Some("git") {
                        if !self.source_control_visible {
                            self.show_source_control(&sender);
                        }
                    } else if self.sidebar_stack.visible_child_name().as_deref() == Some("outline")
                    {
                        if !self.outline_visible {
                            self.show_outline(&sender);
                        }
                    } else if !self.sidebar_visible {
                        self.show_sidebar(&sender);
                    }
                } else {
                    self.begin_sidebar_transition(&sender);
                    self.sidebar_visible = false;
                    self.source_control_visible = false;
                    self.outline_visible = false;
                    self.cancel_git_debounce();
                    self.focus_editor();
                }
            }
            AppMsg::SidebarTransitionSettled(generation) => {
                self.finish_sidebar_transition(generation);
            }
            AppMsg::SetWordWrap(active) => {
                self.word_wrap = active;
                if let Some(wrap_width) = &self.wrap_width {
                    wrap_width.set_enabled(active);
                }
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
            AppMsg::SetCompileOnSave(active) => {
                self.compile_on_save = active;
                self.settings
                    .update(|settings| settings.compile_on_save = active);
                self.settings.save_now();
            }
            AppMsg::ScheduleWordCount => {
                self.word_count_generation = self.word_count_generation.wrapping_add(1);
                let generation = self.word_count_generation;
                let sender = sender.clone();
                glib::timeout_add_local_once(
                    Duration::from_millis(WORD_COUNT_DEBOUNCE_MS),
                    move || {
                        sender.send_or_ignore(AppMsg::WordCount(generation));
                    },
                );
            }
            AppMsg::WordCount(generation) => {
                if generation != self.word_count_generation {
                    return;
                }
                self.word_count_text = word_count_text(&self.buffer);
            }
            AppMsg::ShowShortcuts => {
                self.show_shortcuts_dialog(root);
            }
            AppMsg::DroppedPaths(paths) => {
                self.request_open_paths(
                    paths,
                    &tr("Only the first dropped item was opened"),
                    &sender,
                    root,
                );
            }
            AppMsg::OpenPaths(paths) => {
                self.request_open_paths(
                    paths,
                    &tr("Only the first opened item was loaded"),
                    &sender,
                    root,
                );
            }
            AppMsg::FileMonitorEvent(path) => {
                self.handle_file_monitor_event(path, &sender);
            }
            AppMsg::MasterCacheInvalidated => {
                self.master_cache.borrow_mut().clear();
            }
            AppMsg::DelayedExternalCheck { generation, path } => {
                self.handle_delayed_external_check(generation, path, &sender, root);
            }
            AppMsg::CheckExternalFile => {
                self.check_external_file_on_activation(&sender, root);
            }
            AppMsg::ExternalConflictResponse { generation, choice } => {
                self.handle_external_conflict_response(generation, choice, &sender, root);
            }
            AppMsg::SetActivePane(pane) => {
                self.active_pane = pane;
            }
            AppMsg::ScheduleAutoSave => {
                self.auto_save_generation = self.auto_save_generation.wrapping_add(1);
                let generation = self.auto_save_generation;
                let auto_save_sender = sender.clone();
                glib::timeout_add_local_once(
                    Duration::from_millis(AUTO_SAVE_DELAY_MS),
                    move || {
                        auto_save_sender.send_or_ignore(AppMsg::AutoSave(generation));
                    },
                );
            }
            AppMsg::AutoSave(generation) => {
                if generation != self.auto_save_generation {
                    return;
                }
                if !self.is_dirty || self.pending_open.is_some() {
                    return;
                }
                if self.is_compiling || self.auto_save_in_flight {
                    sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                    return;
                }
                self.start_auto_save(&sender, root);
            }
            AppMsg::OpenLogLine(line) => {
                let fallback = self.compile_master.as_ref().or(self.current_file.as_ref());
                if let Some(diagnostic) = parse_latex_diagnostic_with_fallback(&line, fallback) {
                    self.open_diagnostic(diagnostic, &sender, root);
                }
            }
            AppMsg::StartupRestore => {
                if self.startup_open_requested.replace(false) {
                    return;
                }
                let pending = recovery::pending_all();
                if pending.is_empty() {
                    if self.pending_open.is_none() && self.current_file.is_none() {
                        self.restore_session_file(&sender, root);
                    }
                } else {
                    self.pending_recovery = pending.into();
                    self.show_next_recovery_dialog(&sender, root);
                }
            }
            AppMsg::RecoveryResponse {
                recover,
                content_path,
                original_path,
            } => {
                if recover {
                    self.recover_document(content_path, original_path, &sender);
                } else {
                    recovery::clear_document(original_path.as_deref());
                    if !self.show_next_recovery_dialog(&sender, root)
                        && self.pending_open.is_none()
                        && self.current_file.is_none()
                    {
                        self.restore_session_file(&sender, root);
                    }
                }
            }
            AppMsg::OpenRecent(path) => {
                if !path.is_file() {
                    self.set_status_with_toast(tr("File not found"));
                    return;
                }
                self.request_open_path(path, &sender, root);
            }
            AppMsg::SyncTexForward => {
                self.start_synctex_forward(&sender);
            }
            AppMsg::ShowSettings => {
                self.show_settings_dialog(root);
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
                if self.pending_open.is_none() {
                    self.store_current_cursor(line, col);
                }
            }
            AppMsg::FileDialogFinished => {
                self.file_dialog = None;
            }
            AppMsg::FolderDialogResult(path) => {
                trace_folder("folder dialog result received");
                self.file_dialog = None;
                trace_folder("folder dialog released");
                if let Some(path) = path {
                    trace_folder(&format!("folder selected: {}", path.display()));
                    sender.send_or_ignore(AppMsg::FolderOpened(path));
                } else {
                    trace_folder("folder selection cancelled or unavailable");
                }
            }
            AppMsg::OpenFolderDialog => {
                trace_folder("open folder dialog requested");
                self.dismiss_active_modal();
                let dialog = gtk::FileDialog::builder()
                    .title(tr("Open Project Folder"))
                    .modal(true)
                    .build();
                trace_folder("folder dialog built");

                if let Some(dir) = self.file_tree.current_root().or_else(|| {
                    self.current_file
                        .as_ref()
                        .and_then(|p| p.parent().map(Path::to_path_buf))
                }) {
                    trace_folder(&format!("setting initial folder: {}", dir.display()));
                    dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
                }

                self.file_dialog = Some(dialog.clone());
                let folder_sender = sender.clone();
                trace_folder("calling select_folder");
                dialog.select_folder(Some(root), gio::Cancellable::NONE, move |res| {
                    match &res {
                        Ok(file) => trace_folder(&format!(
                            "folder dialog callback: selected {}",
                            file.path()
                                .map(|path| path.display().to_string())
                                .unwrap_or_else(|| "<no path>".to_string())
                        )),
                        Err(err) => trace_folder(&format!("folder dialog callback error: {err}")),
                    }
                    let chosen = res.ok().and_then(|file| file.path());
                    // Deliver the result outside the portal callback and keep
                    // the FileDialog alive until the idle runs.
                    glib::idle_add_local_once(move || {
                        trace_folder("folder dialog result dispatched");
                        folder_sender.send_or_ignore(AppMsg::FolderDialogResult(chosen));
                    });
                });
                trace_folder("select_folder returned");
            }
            AppMsg::FolderOpened(dir) => {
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
                self.schedule_project_index_refresh(&sender);
                self.show_sidebar(&sender);
                trace_folder("open end");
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
                } else {
                    self.request_open_path(path, &sender, root);
                }
            }
            AppMsg::EscapePressed => {
                let state = EscapeState {
                    conflict_dialog: self
                        .external_conflict_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.is_visible()),
                    modal_dialog: self.modal_host.is_visible(),
                    about_dialog: self
                        .about_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.is_visible()),
                    shortcuts_dialog: self
                        .shortcuts_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.is_visible()),
                    completion: self
                        .latex_completion
                        .as_ref()
                        .is_some_and(LatexCompletionController::is_active),
                    find_bar: self
                        .find_bar
                        .as_ref()
                        .is_some_and(FindBar::is_open_or_visible),
                    file_tree_search: self.file_tree.has_search(),
                    selection_toolbar: self
                        .selection_toolbar
                        .as_ref()
                        .is_some_and(SelectionToolbarHandle::is_active),
                    log: self.log_visible,
                    source_control: self.source_control_visible,
                    outline: self.outline_visible,
                    sidebar: self.sidebar_visible,
                };
                match escape_target(state) {
                    EscapeTarget::ConflictDialog => {
                        self.dismiss_external_conflict_dialog();
                    }
                    EscapeTarget::ModalDialog => {
                        self.dismiss_active_modal();
                    }
                    EscapeTarget::AboutDialog => {
                        self.dismiss_about_dialog();
                    }
                    EscapeTarget::ShortcutsDialog => {
                        self.dismiss_shortcuts_dialog();
                    }
                    EscapeTarget::Completion => {
                        if let Some(completion) = &self.latex_completion {
                            completion.close();
                        }
                    }
                    EscapeTarget::FindBar => {
                        if let Some(find_bar) = &self.find_bar {
                            find_bar.close();
                        }
                    }
                    EscapeTarget::FileTreeSearch => {
                        self.file_tree.clear_search();
                    }
                    EscapeTarget::SelectionToolbar => {
                        if let Some(toolbar) = &self.selection_toolbar {
                            toolbar.hide();
                        }
                    }
                    EscapeTarget::Log => {
                        self.hide_log();
                    }
                    EscapeTarget::SourceControl => {
                        self.hide_source_control(&sender);
                    }
                    EscapeTarget::Outline => {
                        self.hide_outline(&sender);
                    }
                    EscapeTarget::Sidebar => {
                        self.hide_sidebar(&sender);
                    }
                    EscapeTarget::None => {}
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
            AppMsg::SetSpellCheck(active) => {
                self.spell_options.enabled = active;
                self.settings
                    .update(|settings| settings.spell_check_enabled = active);
                self.settings.save_now();
                if let Some(spellcheck) = &self.spellcheck {
                    spellcheck.set_options(self.spell_options);
                }
            }
            AppMsg::SetSpellItalian(active) => {
                self.spell_options.italian = active;
                self.settings
                    .update(|settings| settings.spell_check_italian = active);
                self.settings.save_now();
                if let Some(spellcheck) = &self.spellcheck {
                    spellcheck.set_options(self.spell_options);
                }
            }
            AppMsg::SetSpellEnglish(active) => {
                self.spell_options.english = active;
                self.settings
                    .update(|settings| settings.spell_check_english = active);
                self.settings.save_now();
                if let Some(spellcheck) = &self.spellcheck {
                    spellcheck.set_options(self.spell_options);
                }
            }
            AppMsg::ShowPersonalDictionary => {
                self.show_personal_dictionary(root);
            }
            AppMsg::RemovePersonalWord(word) => {
                let removal = self.personal_dictionary.borrow_mut().remove(&word);
                match removal {
                    Ok(true) => {
                        self.set_status_with_toast(format!(
                            "{}: {word}",
                            tr("Removed from personal dictionary")
                        ));
                        self.modal_host
                            .update_dictionary(self.personal_dictionary.borrow().words());
                        if let Some(spellcheck) = &self.spellcheck {
                            spellcheck.recheck_all();
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        self.set_status_with_toast(format!(
                            "{}: {error}",
                            tr("Could not update personal dictionary")
                        ));
                    }
                }
            }
            AppMsg::PersonalDictionaryChanged(word) => {
                self.set_status_with_toast(format!(
                    "{}: {word}",
                    tr("Added to personal dictionary")
                ));
                self.modal_host
                    .update_dictionary(self.personal_dictionary.borrow().words());
                if let Some(spellcheck) = &self.spellcheck {
                    spellcheck.recheck_all();
                }
            }
            AppMsg::SpellDictionaryError(error) => {
                self.set_status_with_toast(format!(
                    "{}: {error}",
                    tr("Could not update personal dictionary")
                ));
            }
            AppMsg::PdfPreviewOutput(output) => match output {
                PdfPreviewOutput::PageCount(count) => {
                    self.pdf_page_count = count;
                }
                PdfPreviewOutput::InverseSearch { path, page, x, y } => {
                    self.start_inverse_synctex(path, page, x, y, &sender);
                }
            },
            AppMsg::NewDocument => {
                if self.file_dialog.is_some() || self.unsaved_prompt_open {
                    return;
                }
                self.dismiss_active_modal();
                if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::NewDocument, &sender, root);
                } else {
                    self.create_new_document(&sender);
                }
            }
            AppMsg::OpenDialog => {
                self.dismiss_active_modal();
                if self.is_dirty {
                    self.confirm_unsaved_changes(PendingAction::OpenDialog, &sender, root);
                    return;
                }
                self.show_open_dialog(&sender, root);
            }
            AppMsg::FileOpened(path) => {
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
                glib::timeout_add_local_once(
                    Duration::from_millis(OPEN_LOADING_DELAY_MS),
                    move || {
                        loading_sender.send_or_ignore(AppMsg::ShowLoading(generation, path));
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
                    let request = ExplicitSaveRequest {
                        path,
                        remember_recent: false,
                        pending_action: None,
                        compile_after_save: self.compile_on_save,
                        push_after_save: None,
                    };
                    let _ = self.request_explicit_save(request, &sender, root);
                } else {
                    self.compile_after_save = self.compile_on_save;
                    sender.send_or_ignore(AppMsg::SaveAsDialog);
                }
            }
            AppMsg::ShowFind => {
                if let Some(completion) = &self.latex_completion {
                    completion.close();
                }
                if let Some(toolbar) = &self.selection_toolbar {
                    toolbar.hide();
                }
                if let Some(find_bar) = &self.find_bar {
                    find_bar.open();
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
                    if let Some(folder) = self.file_tree.current_root().or_else(|| {
                        let last_folder = self.settings.last_folder();
                        (!last_folder.is_empty()).then(|| PathBuf::from(last_folder))
                    }) {
                        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
                    }
                    dialog.set_initial_name(Some("Untitled.tex"));
                }

                self.file_dialog = Some(dialog.clone());
                let save_sender = sender.clone();
                dialog.save(Some(root), gio::Cancellable::NONE, move |res| {
                    save_sender.send_or_ignore(AppMsg::FileDialogFinished);
                    let path = res.ok().and_then(|file| file.path());
                    if let Some(path) = path {
                        save_sender.send_or_ignore(AppMsg::FileSaved(path));
                    } else {
                        save_sender.send_or_ignore(AppMsg::SaveAsCancelled);
                    }
                });
            }
            AppMsg::SaveAsCancelled => {
                self.pending_action = None;
                self.pending_push = None;
                self.pending_jump = None;
                self.compile_after_save = false;
            }
            AppMsg::FileSaved(path) => {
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
                let _ = self.request_explicit_save(request, &sender, root);
            }
            AppMsg::WriteFinished(outcome) => {
                self.handle_write_finished(outcome, &sender, root);
            }
            AppMsg::Compile => {
                let Some(source_file) = self.current_file.clone() else {
                    self.compile_after_save = true;
                    self.status_text = tr("Save file before compiling…");
                    sender.send_or_ignore(AppMsg::SaveAsDialog);
                    return;
                };

                if self.is_compiling {
                    if let Some(cancel) = self.compile_cancel.clone() {
                        cancel.cancel();
                        self.status_text = tr("Cancelling compilation…");
                    }
                    return;
                }

                if self.is_dirty {
                    let request = ExplicitSaveRequest {
                        path: source_file,
                        remember_recent: false,
                        pending_action: None,
                        compile_after_save: true,
                        push_after_save: None,
                    };
                    let _ = self.request_explicit_save(request, &sender, root);
                    return;
                }
                if let Some(changed) = self.external_changed_path_for(&source_file) {
                    self.show_external_conflict(
                        changed,
                        ExternalConflictIntent::Review,
                        &sender,
                        root,
                    );
                    return;
                }
                let target = self.compile_target_for(&source_file);
                self.start_compile(target, &sender);
            }
            AppMsg::PdfZoomIn => {
                self.pdf_preview.emit(PdfPreviewMsg::ZoomIn);
            }
            AppMsg::PdfZoomOut => {
                self.pdf_preview.emit(PdfPreviewMsg::ZoomOut);
            }
            AppMsg::PdfZoomReset => {
                self.pdf_preview.emit(PdfPreviewMsg::ZoomReset);
            }
            AppMsg::PdfFitWidth => {
                self.pdf_preview.emit(PdfPreviewMsg::ZoomFitWidth);
            }
            AppMsg::PdfFitPage => {
                self.pdf_preview.emit(PdfPreviewMsg::ZoomFitPage);
            }
            AppMsg::SetMainDocument => {
                self.use_current_as_main_document();
            }
            AppMsg::ClearMainDocument => {
                self.clear_main_document();
            }
            AppMsg::ToggleBold => {
                if let Some(toolbar) = &self.selection_toolbar {
                    toolbar.toggle_bold();
                }
            }
            AppMsg::ToggleItalic => {
                if let Some(toolbar) = &self.selection_toolbar {
                    toolbar.toggle_italic();
                }
            }
            AppMsg::ToggleUnderline => {
                if let Some(toolbar) = &self.selection_toolbar {
                    toolbar.toggle_underline();
                }
            }
            AppMsg::ToggleSourceControl => {
                if self.source_control_visible {
                    self.hide_source_control(&sender);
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
                    root,
                    &tr("Disconnecting…"),
                    None,
                    None,
                );
            }
            AppMsg::GitPullRequested => {
                self.start_git_op(
                    GitTaskKind::Pull,
                    &sender,
                    root,
                    &tr("Pulling changes…"),
                    None,
                    None,
                );
            }
            AppMsg::GitPushRequested => {
                if self.git_status.changes.is_empty() {
                    self.start_git_op(
                        GitTaskKind::Push,
                        &sender,
                        root,
                        &tr("Pushing changes…"),
                        None,
                        None,
                    );
                } else {
                    self.confirm_push(&sender, root);
                }
            }
            AppMsg::GitPushConfirmed { message, paths } => {
                self.start_git_op(
                    GitTaskKind::Push,
                    &sender,
                    root,
                    &tr("Pushing changes…"),
                    Some(message),
                    paths,
                );
            }
            AppMsg::GitRefreshRequested => {
                self.git_need_fetch = true;
                self.refresh_git_status(&sender, false);
            }
            AppMsg::GitCancelRequested => {
                self.cancel_git_operation();
            }
            AppMsg::GitFileClicked(path) => {
                sender.send_or_ignore(AppMsg::TreeFileClicked(path));
            }
            AppMsg::GitDebouncedRefresh(generation) => {
                if generation == self.git_debounce_gen && self.source_control_visible {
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
                self.append_log(&text, true);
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
                self.primary_menu.set_compiling(false);
                self.status_text = if cancelled {
                    tr("Compilation cancelled")
                } else if success {
                    message.clone()
                } else {
                    tr("Compilation failed")
                };
                if self.log_buffer.char_count() > 0 {
                    self.append_log(&format!("\n{message}\n"), false);
                } else {
                    self.append_log(&format!("{message}\n"), false);
                }

                if !success && !cancelled {
                    self.show_log();
                    self.show_toast(&self.status_text.clone());
                }

                if let Some(pdf_path) = pdf_path {
                    self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
                }
                if !cancelled {
                    self.set_pdf_stale(!success || self.is_dirty);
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
                    sender.send_or_ignore(AppMsg::ScheduleAutoSave);
                }
            }
            AppCmdMsg::SyncTexForwardFinished {
                generation,
                pdf_path,
                result,
            } => {
                if generation != self.synctex_generation {
                    return;
                }
                self.synctex_cancel = None;
                let current_pdf = self
                    .current_file
                    .as_ref()
                    .map(|path| self.master_document_for(path).with_extension("pdf"));
                if current_pdf.as_deref() != Some(pdf_path.as_path()) {
                    return;
                }
                match result {
                    Ok(view) => {
                        self.pdf_preview.emit(PdfPreviewMsg::SyncTexForward {
                            path: pdf_path,
                            page: view.page,
                            x: view.x,
                            y: view.y,
                        });
                    }
                    Err(err) => {
                        self.set_status_with_toast(format!("{}: {err}", tr("SyncTeX error")));
                    }
                }
            }
            AppCmdMsg::SyncTexInverseFinished { generation, result } => {
                if generation != self.synctex_generation {
                    return;
                }
                self.synctex_cancel = None;
                match result {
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
                        self.set_status_with_toast(format!("{}: {err}", tr("SyncTeX error")));
                    }
                }
            }
            AppCmdMsg::RecoveryLoaded {
                content_path,
                original_path,
                result,
            } => {
                match result {
                    Ok(contents) => {
                        if original_path.is_none() {
                            let _ = recovery::adopt_untitled_snapshot(&content_path);
                        }
                        self.apply_recovered_document(contents, original_path, &sender);
                    }
                    Err(err) => {
                        recovery::clear_document(original_path.as_deref());
                        self.set_status_with_toast(format!(
                            "{}: {err}",
                            tr("Failed to recover document")
                        ));
                    }
                }
                self.show_next_recovery_dialog(&sender, root);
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
                self.git_refresh_cancel = None;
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
                self.git_cancel = None;
                let queued_refresh = std::mem::take(&mut self.git_refresh_pending);
                let project = self.git_project_dir();
                match result {
                    Ok(status) => {
                        self.git_status = status;
                        if !queued_refresh {
                            self.git_need_fetch = false;
                        }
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
                        if err.is_cancelled() {
                            let message = tr("Git operation cancelled");
                            self.status_text = message.clone();
                            self.append_log(&format!("\n{message}\n"), false);
                            if project.is_some() {
                                self.git_preserved_error = None;
                                self.refresh_git_status(&sender, false);
                            }
                        } else {
                            let reported = if err.is_timeout() {
                                tr("Git operation timed out")
                            } else {
                                super::git::describe_git_error(&err)
                            };
                            self.source_control.set_error(&reported);
                            self.status_text = if err.is_timeout() {
                                tr("Git operation timed out")
                            } else {
                                format!("{} {} {}", tr("Git"), kind.label(), tr("failed"))
                            };
                            self.append_log(
                                &format!("\nGit {} failed:\n{reported}\n", kind.label()),
                                false,
                            );
                            if project.is_some() {
                                // A failed push/pull/connect may still have changed
                                // the repository (e.g. a local commit), so refresh
                                // the status while keeping the operation error.
                                self.git_preserved_error = None;
                                self.refresh_git_status(&sender, false);
                                self.git_preserved_error = Some(reported);
                            }
                        }
                    }
                }
                if queued_refresh
                    && self.source_control_visible
                    && self.git_refresh_cancel.is_none()
                {
                    self.refresh_git_status(&sender, false);
                }
            }
        }
    }
}
