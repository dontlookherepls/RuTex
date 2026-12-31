use super::helpers::*;
use super::*;

use std::path::Path;
use std::time::Duration;

use crate::i18n::tr;
use crate::recovery;
use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::{ComponentSender, adw, gtk};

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

    pub(super) fn close_loading_dialog(&mut self) {
        if let Some(loading) = self.loading_dialog.take() {
            loading.pulse_source.remove();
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
                response_sender.input(AppMsg::GitPushConfirmed {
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
                response_sender.input(AppMsg::GitDisconnectConfirmed);
            }
        });
        dialog.present(Some(root));
    }

    pub(super) fn show_settings_dialog(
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

    pub(super) fn dismiss_active_modal(&mut self) -> bool {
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

    pub(super) fn show_about_dialog(&mut self, root: &adw::ApplicationWindow) {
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
            .release_notes(tr(
                "<p>Added desktop and command-line file opening, durable atomic saves and per-document recovery, cancellable Git operations with safer credentials and selective commit/push, SyncTeX search, responsive PDF fit-width, clickable diagnostics, Italian translations, and automated tests.</p>",
            ))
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

    pub(super) fn show_open_dialog(
        &self,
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

        let open_sender = sender.clone();
        dialog.open(Some(root), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                open_sender.input(AppMsg::FileOpened(path));
            }
        });
    }

    pub(super) fn confirm_unsaved_changes(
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
            response_sender.input(AppMsg::RecoveryResponse {
                recover: response == "recover",
                content_path: content_path.clone(),
                original_path: original_path.clone(),
            });
        });
        dialog.present(Some(root));
    }
}
