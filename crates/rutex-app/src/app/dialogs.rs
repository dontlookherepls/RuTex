use super::helpers::*;
use super::*;

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use crate::i18n::tr;
use crate::recovery;
use crate::safe_send::SafeSender;
use relm4::adw::prelude::*;
use relm4::gtk::gio;
use relm4::{ComponentSender, adw, gtk};

fn dialog_is_presented(dialog: &impl IsA<gtk::Widget>) -> bool {
    dialog.parent().is_some()
}

pub(super) fn build_shortcuts_dialog() -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::new();
    dialog.set_search_enabled(false);
    dialog.set_content_width(520);
    dialog.set_content_height(620);
    dialog.set_can_close(true);

    let page = adw::PreferencesPage::builder()
        .title(tr("Keyboard Shortcuts"))
        .icon_name("preferences-desktop-keyboard-symbolic")
        .build();

    let file_group = adw::PreferencesGroup::builder().title(tr("File")).build();
    add_shortcut_row(&file_group, &tr("New Document"), "<Primary>n");
    add_shortcut_row(&file_group, &tr("Open"), "<Primary>o");
    add_shortcut_row(&file_group, &tr("Save"), "<Primary>s");
    add_shortcut_row(&file_group, &tr("Save As"), "<Primary><Shift>s");

    let editor_group = adw::PreferencesGroup::builder().title(tr("Editor")).build();
    add_shortcut_row(&editor_group, &tr("Find in document"), "<Primary>f");
    add_shortcut_row(&editor_group, &tr("Bold"), "<Primary><Alt>b");
    add_shortcut_row(&editor_group, &tr("Italic"), "<Primary><Alt>i");
    add_shortcut_row(&editor_group, &tr("Underline"), "<Primary><Alt>u");
    add_shortcut_row(&editor_group, &tr("Toggle word wrap"), "<Alt>z");
    add_shortcut_row(&editor_group, &tr("Close search or dialog"), "Escape");

    let view_group = adw::PreferencesGroup::builder().title(tr("View")).build();
    add_shortcut_row(
        &view_group,
        &tr("Toggle project files"),
        "<Primary><Shift>e",
    );
    add_shortcut_row(
        &view_group,
        &tr("Toggle source control"),
        "<Primary><Shift>g",
    );
    add_shortcut_row(
        &view_group,
        &tr("SyncTeX forward search"),
        "<Primary><Shift>j",
    );
    add_shortcut_row(
        &view_group,
        &tr("Toggle document outline"),
        "<Primary><Shift>o",
    );
    add_shortcut_row(&view_group, &tr("Zoom In"), "<Primary>plus");
    add_shortcut_row(&view_group, &tr("Zoom Out"), "<Primary>minus");
    add_shortcut_row(&view_group, &tr("Zoom to 100%"), "<Primary>0");

    let compile_group = adw::PreferencesGroup::builder()
        .title(tr("Compilation"))
        .build();
    add_shortcut_row(&compile_group, &tr("Compile"), "<Primary>b");
    add_shortcut_row(&compile_group, &tr("Compile"), "F5");

    let other_group = adw::PreferencesGroup::builder().title(tr("Other")).build();
    add_shortcut_row(&other_group, &tr("Keyboard shortcuts"), "<Primary>question");

    page.add(&file_group);
    page.add(&editor_group);
    page.add(&view_group);
    page.add(&compile_group);
    page.add(&other_group);
    dialog.add(&page);
    dialog
}

fn add_shortcut_row(group: &adw::PreferencesGroup, title: &str, accelerator: &str) {
    let row = adw::ActionRow::builder().title(title).build();
    let shortcut = gtk::ShortcutLabel::new(accelerator);
    shortcut.set_valign(gtk::Align::Center);
    row.add_suffix(&shortcut);
    group.add(&row);
}

pub(super) fn build_about_dialog() -> adw::AboutDialog {
    let dialog = adw::AboutDialog::new();
    dialog.set_application_icon("org.rutex.RuTex");
    dialog.set_application_name("RuTex");
    dialog.set_version(APP_VERSION);
    dialog.set_developer_name(&tr("RuTex Contributors"));
    dialog.set_comments(&tr("A GNOME-native LaTeX editor written in Rust."));
    dialog.set_website("https://github.com/dontlookherepls/RuTex");
    dialog.set_issue_url("https://github.com/dontlookherepls/RuTex/issues");
    dialog.set_copyright(&tr("© 2026 RuTex Contributors"));
    dialog.set_license_type(gtk::License::Gpl30);
    dialog.set_release_notes_version(APP_VERSION);
    let release_notes = gtk::glib::markup_escape_text(&tr(
        "Added New Document (Ctrl+N), improved find bar and LaTeX completion, master document detection with cache, per-file cursor restore and recent files, PDF zoom/fit/page navigation with stale badge, outline hierarchy with active tracking, wider accessible editor split with resize actions, Adwaita UI refinements, expanded bundled TeX packages, and keyboard, recovery and performance fixes.",
    ));
    dialog.set_release_notes(&format!("<p>{release_notes}</p>"));
    dialog
}

impl App {
    pub(super) fn show_loading_dialog(&mut self, path: &Path, root: &adw::ApplicationWindow) {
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

        let spinner = gtk::Spinner::new();
        spinner.set_margin_top(6);
        spinner.set_halign(gtk::Align::Center);
        spinner.set_size_request(24, 24);
        if animations_enabled() {
            spinner.start();
        }

        content.append(&title);
        content.append(&file_label);
        content.append(&spinner);

        let dialog = adw::Dialog::builder()
            .title(tr("Opening File"))
            .content_width(380)
            .can_close(false)
            .child(&content)
            .build();
        dialog.present(Some(root));

        self.loading_dialog = Some(LoadingDialog { dialog });
    }

    pub(super) fn close_loading_dialog(&mut self) {
        if let Some(loading) = self.loading_dialog.take() {
            loading.dialog.force_close();
        }
    }

    pub(super) fn confirm_push(
        &self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let changes = self.git_status.changes.clone();
        let ahead = self.git_status.ahead;
        let message_entry = gtk::Entry::builder()
            .text("Update from RuTex")
            .hexpand(true)
            .build();
        let files = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let mut selections = Vec::new();
        let mut checkbuttons = Vec::new();
        for change in &changes {
            let label = change.path.to_string_lossy();
            let check = gtk::CheckButton::with_label(&label);
            check.set_active(true);
            files.append(&check);
            selections.push((change.path.clone(), check.clone()));
            checkbuttons.push(check);
        }
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_min_content_height((changes.len() as i32 * 26).clamp(52, 180));
        scrolled.set_max_content_height(220);
        scrolled.set_propagate_natural_height(true);
        scrolled.set_child(Some(&files));

        let form = gtk::Box::new(gtk::Orientation::Vertical, 8);
        form.append(&entry_field(&tr("Commit message"), &message_entry));
        form.append(&scrolled);
        let dialog = adw::AlertDialog::builder()
            .heading(tr("Commit and Push?"))
            .body(tr("Select the files to include in the commit and push:"))
            .extra_child(&form)
            .close_response("cancel")
            .default_response("push")
            .build();
        dialog.add_response("cancel", &tr("Cancel"));
        dialog.add_response("push", &tr("Commit and Push"));
        dialog.set_response_appearance("push", adw::ResponseAppearance::Suggested);

        for check in checkbuttons {
            let dialog_for_toggle = dialog.clone();
            let selections_for_toggle: Vec<_> =
                selections.iter().map(|(_, check)| check.clone()).collect();
            check.connect_toggled(move |_| {
                let has_selection = selections_for_toggle.iter().any(|check| check.is_active());
                dialog_for_toggle.set_response_enabled("push", has_selection || ahead > 0);
            });
        }

        let response_sender = sender.clone();
        dialog.connect_response(None, move |_dialog, response| {
            if response == "push" {
                let selected: Vec<_> = selections
                    .iter()
                    .filter(|(_, check)| check.is_active())
                    .map(|(path, _)| path.clone())
                    .collect();
                let paths = if selected.len() == selections.len() {
                    None
                } else {
                    Some(selected)
                };
                response_sender.send_or_ignore(AppMsg::GitPushConfirmed {
                    message: message_entry.text().to_string(),
                    paths,
                });
            }
        });
        dialog.present(Some(root));
    }

    pub(super) fn show_connect_dialog(
        &self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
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
                response_sender.send_or_ignore(AppMsg::GitConnectConfirmed(GitConnectRequest {
                    url: url_entry.text().to_string(),
                    branch: branch_entry.text().to_string(),
                    username: user_entry.text().to_string(),
                    token: token_entry.text().to_string(),
                }));
            }
        });
        dialog.present(Some(root));
    }

    pub(super) fn confirm_disconnect(
        &self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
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
                response_sender.send_or_ignore(AppMsg::GitDisconnectConfirmed);
            }
        });
        dialog.present(Some(root));
    }

    pub(super) fn show_settings_dialog(&mut self, root: &adw::ApplicationWindow) {
        self.modal_host.show_settings(
            root,
            self.dark_editor,
            self.word_wrap,
            self.match_theme,
            self.compile_on_save,
            self.spell_options,
        );
    }

    pub(super) fn show_personal_dictionary(&self, root: &adw::ApplicationWindow) {
        self.modal_host
            .show_dictionary(root, self.personal_dictionary.borrow().words());
    }

    pub(super) fn dismiss_active_modal(&mut self) -> bool {
        let hidden = self.modal_host.hide();
        if hidden {
            self.focus_editor();
        }
        hidden
    }

    pub(super) fn dismiss_about_dialog(&mut self) -> bool {
        let Some(dialog) = self.about_dialog.as_ref() else {
            return false;
        };
        if dialog_is_presented(dialog) {
            dialog.close();
            true
        } else {
            false
        }
    }

    pub(super) fn dismiss_shortcuts_dialog(&mut self) -> bool {
        let Some(dialog) = self.shortcuts_dialog.as_ref() else {
            return false;
        };
        if dialog_is_presented(dialog) {
            dialog.close();
            true
        } else {
            false
        }
    }

    pub(super) fn show_shortcuts_dialog(&mut self, root: &adw::ApplicationWindow) {
        let _ = self.modal_host.hide();
        if let Some(dialog) = &self.shortcuts_dialog {
            dialog.present(Some(root));
        }
    }

    pub(super) fn show_about_dialog(&mut self, root: &adw::ApplicationWindow) {
        let _ = self.modal_host.hide();
        if let Some(dialog) = &self.about_dialog {
            dialog.present(Some(root));
        }
    }

    pub(super) fn show_external_conflict(
        &mut self,
        path: PathBuf,
        intent: ExternalConflictIntent,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if let Some(pending) = self.pending_external_conflict.as_mut() {
            if pending.path == path
                && matches!(&pending.intent, ExternalConflictIntent::Review)
                && matches!(&intent, ExternalConflictIntent::Save(_))
            {
                pending.intent = intent;
            }
            return;
        }
        self.external_conflict_generation = self.external_conflict_generation.wrapping_add(1);
        let generation = self.external_conflict_generation;
        self.pending_external_conflict = Some(PendingExternalConflict {
            generation,
            path: path.clone(),
            intent,
        });
        self.status_text = tr("File changed on disk");

        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let body_text = if self.is_dirty {
            format!(
                "{} {file_name}\n{}",
                tr("The file was modified outside RuTex:"),
                tr(
                    "Reloading from disk discards your unsaved changes. Save a copy preserves the editor contents under another name."
                )
            )
        } else {
            format!("{} {file_name}", tr("The file was modified outside RuTex:"))
        };

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(24);
        content.set_margin_bottom(24);
        content.set_margin_start(24);
        content.set_margin_end(24);

        let heading = gtk::Label::new(Some(&tr("File changed on disk")));
        heading.add_css_class("title-4");
        heading.set_halign(gtk::Align::Start);
        heading.set_wrap(true);

        let body = gtk::Label::new(Some(&body_text));
        body.add_css_class("dim-label");
        body.set_halign(gtk::Align::Start);
        body.set_xalign(0.0);
        body.set_wrap(true);
        body.set_max_width_chars(55);

        let buttons = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let responded = Rc::new(Cell::new(false));
        let dialog = adw::Dialog::builder()
            .title(tr("File changed on disk"))
            .content_width(440)
            .can_close(true)
            .child(&content)
            .build();

        let responder = ConflictDialogResponder {
            dialog: dialog.clone(),
            sender: sender.clone(),
            responded: Rc::clone(&responded),
            generation,
        };
        let reload_style = (!self.is_dirty).then_some("suggested-action");
        let copy_style = self.is_dirty.then_some("suggested-action");
        responder.add_button(
            &buttons,
            &tr("Reload from Disk"),
            ExternalConflictChoice::Reload,
            reload_style,
        );
        responder.add_button(
            &buttons,
            &tr("Save a Copy…"),
            ExternalConflictChoice::SaveCopy,
            copy_style,
        );
        responder.add_button(
            &buttons,
            &tr("Overwrite Anyway"),
            ExternalConflictChoice::Overwrite,
            Some("destructive-action"),
        );
        let cancel = responder.add_button(
            &buttons,
            &tr("Cancel"),
            ExternalConflictChoice::Cancel,
            None,
        );
        cancel.set_margin_top(4);

        content.append(&heading);
        content.append(&body);
        content.append(&buttons);

        let closed_sender = sender.clone();
        let closed_responded = Rc::clone(&responded);
        dialog.connect_closed(move |_| {
            if !closed_responded.get() {
                closed_responded.set(true);
                closed_sender.send_or_ignore(AppMsg::ExternalConflictResponse {
                    generation,
                    choice: ExternalConflictChoice::Cancel,
                });
            }
        });

        self.external_conflict_dialog = Some(dialog.clone());
        dialog.present(Some(root));
    }

    pub(super) fn dismiss_external_conflict_dialog(&mut self) -> bool {
        let Some(dialog) = self.external_conflict_dialog.as_ref() else {
            return false;
        };
        if !dialog_is_presented(dialog) {
            return false;
        }
        if let Some(dialog) = self.external_conflict_dialog.take() {
            self.pending_external_conflict = None;
            self.external_conflict_generation = self.external_conflict_generation.wrapping_add(1);
            dialog.close();
            true
        } else {
            false
        }
    }

    pub(super) fn show_open_dialog(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let dialog = gtk::FileDialog::builder()
            .title(tr("Open LaTeX Document"))
            .filters(&tex_file_filters())
            .modal(true)
            .build();

        if let Some(dir) = self.current_file.as_ref().and_then(|p| p.parent()) {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }

        self.file_dialog = Some(dialog.clone());
        let open_sender = sender.clone();
        dialog.open(Some(root), gio::Cancellable::NONE, move |res| {
            open_sender.send_or_ignore(AppMsg::FileDialogFinished);
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                open_sender.send_or_ignore(AppMsg::OpenPaths(vec![path]));
            }
        });
    }

    pub(super) fn confirm_unsaved_changes(
        &mut self,
        action: PendingAction,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if self.unsaved_prompt_open {
            return;
        }
        self.unsaved_prompt_open = true;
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
            response_sender.send_or_ignore(AppMsg::UnsavedResponse {
                action: action.clone(),
                choice: response.to_string(),
            });
        });
        dialog.present(Some(root));
    }

    pub(super) fn show_next_recovery_dialog(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) -> bool {
        let Some(pending) = self.pending_recovery.pop_front() else {
            return false;
        };
        self.show_recovery_dialog(pending, sender, root);
        true
    }

    pub(super) fn show_recovery_dialog(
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
            response_sender.send_or_ignore(AppMsg::RecoveryResponse {
                recover: response == "recover",
                content_path: content_path.clone(),
                original_path: original_path.clone(),
            });
        });
        dialog.present(Some(root));
    }
    pub(super) fn handle_escape_pressed(&mut self, sender: &ComponentSender<Self>) {
        let state = EscapeState {
            conflict_dialog: self
                .external_conflict_dialog
                .as_ref()
                .is_some_and(dialog_is_presented),
            modal_dialog: self.modal_host.is_visible(),
            about_dialog: self.about_dialog.as_ref().is_some_and(dialog_is_presented),
            shortcuts_dialog: self
                .shortcuts_dialog
                .as_ref()
                .is_some_and(dialog_is_presented),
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
                self.hide_source_control(sender);
            }
            EscapeTarget::Outline => {
                self.hide_outline(sender);
            }
            EscapeTarget::Sidebar => {
                self.hide_sidebar(sender);
            }
            EscapeTarget::None => {}
        }
    }

    pub(super) fn handle_folder_dialog_result(
        &mut self,
        path: Option<PathBuf>,
        sender: &ComponentSender<Self>,
    ) {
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

    pub(super) fn handle_open_folder_dialog_request(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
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

    pub(super) fn handle_save_as_dialog_request(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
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
}

struct ConflictDialogResponder {
    dialog: adw::Dialog,
    sender: ComponentSender<App>,
    responded: Rc<Cell<bool>>,
    generation: u64,
}

impl ConflictDialogResponder {
    fn add_button(
        &self,
        container: &gtk::Box,
        label: &str,
        choice: ExternalConflictChoice,
        style: Option<&str>,
    ) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        button.set_halign(gtk::Align::Fill);
        if let Some(style) = style {
            button.add_css_class(style);
        }
        let dialog = self.dialog.clone();
        let sender = self.sender.clone();
        let responded = Rc::clone(&self.responded);
        let generation = self.generation;
        button.connect_clicked(move |_| {
            responded.set(true);
            sender.send_or_ignore(AppMsg::ExternalConflictResponse { generation, choice });
            dialog.close();
        });
        container.append(&button);
        button
    }
}
