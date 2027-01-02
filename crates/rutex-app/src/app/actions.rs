use std::path::PathBuf;

use crate::app::{App, AppMsg};
use crate::safe_send::SafeSender;
use relm4::ComponentSender;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{gio, glib};

pub(super) struct AppActions {
    pub(super) word_wrap_action: gio::SimpleAction,
    pub(super) dark_editor_action: gio::SimpleAction,
    pub(super) match_theme_action: gio::SimpleAction,
}

pub(super) fn install_actions(
    root: &adw::ApplicationWindow,
    sender: ComponentSender<App>,
    word_wrap: bool,
    dark_editor: bool,
    match_theme: bool,
) -> AppActions {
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

    let widen_editor_action = gio::SimpleAction::new("widen-editor", None);
    let widen_editor_sender = sender.clone();
    widen_editor_action.connect_activate(move |_, _| {
        widen_editor_sender.send_or_ignore(AppMsg::WidenEditorPane);
    });
    actions.add_action(&widen_editor_action);

    let widen_pdf_action = gio::SimpleAction::new("widen-pdf", None);
    let widen_pdf_sender = sender.clone();
    widen_pdf_action.connect_activate(move |_, _| {
        widen_pdf_sender.send_or_ignore(AppMsg::WidenPdfPane);
    });
    actions.add_action(&widen_pdf_action);

    let balance_panes_action = gio::SimpleAction::new("balance-panes", None);
    let balance_panes_sender = sender.clone();
    balance_panes_action.connect_activate(move |_, _| {
        balance_panes_sender.send_or_ignore(AppMsg::BalancePanes);
    });
    actions.add_action(&balance_panes_action);

    let open_sender = sender.clone();
    open_action.connect_activate(move |_, _| {
        open_sender.send_or_ignore(AppMsg::OpenDialog);
    });
    actions.add_action(&open_action);

    let open_recent_action = gio::SimpleAction::new("open-recent", Some(glib::VariantTy::STRING));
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

    let word_wrap_action =
        gio::SimpleAction::new_stateful("word-wrap", None, &glib::Variant::from(word_wrap));
    let wrap_sender = sender.clone();
    word_wrap_action.connect_change_state(move |action, value| {
        if let Some(active) = value.and_then(|v| v.get::<bool>()) {
            action.set_state(&glib::Variant::from(active));
            wrap_sender.send_or_ignore(AppMsg::SetWordWrap(active));
        }
    });
    actions.add_action(&word_wrap_action);

    let dark_editor_action =
        gio::SimpleAction::new_stateful("dark-editor", None, &glib::Variant::from(dark_editor));
    let dark_sender = sender.clone();
    dark_editor_action.connect_change_state(move |action, value| {
        if let Some(active) = value.and_then(|v| v.get::<bool>()) {
            action.set_state(&glib::Variant::from(active));
            dark_sender.send_or_ignore(AppMsg::SetDarkEditor(active));
        }
    });
    actions.add_action(&dark_editor_action);

    let match_theme_action =
        gio::SimpleAction::new_stateful("match-theme", None, &glib::Variant::from(match_theme));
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

    AppActions {
        word_wrap_action,
        dark_editor_action,
        match_theme_action,
    }
}
