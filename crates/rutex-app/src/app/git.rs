use super::*;

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::i18n::tr;
use crate::safe_send::SafeSender;
use crate::source_control::GitConnectRequest;
use relm4::ComponentSender;
use rutex_git::{GitCancel, GitError, GitOptions};

pub(super) fn describe_git_error(err: &GitError) -> String {
    let text = err.to_string();
    let lower = text.to_ascii_lowercase();
    if lower.contains("please tell me who you are")
        || lower.contains("author identity unknown")
        || lower.contains("committer identity unknown")
    {
        return tr("Git identity not configured. Set user.name and user.email with git config.");
    }
    if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("invalid username or password")
        || lower.contains("permission denied")
        || lower.contains("access denied")
    {
        return tr("Git authentication failed. Check username, token and repository permissions.");
    }
    if lower.contains("conflict") {
        return tr("Git found merge conflicts. Resolve them before pulling or pushing.");
    }
    if lower.contains("not a git repository") {
        return tr("Not a Git repository.");
    }
    if lower.contains("connect a git repository first") {
        return tr("Connect a Git repository first.");
    }
    if lower.contains("no upstream branch yet") {
        return tr("No upstream branch yet. Push once to set it, then pull.");
    }
    if lower.contains("repository url is required") {
        return tr("Repository URL is required.");
    }
    if lower.contains("git is not installed or not available") {
        return tr("Git is not installed or not available on PATH.");
    }
    if lower.contains("token authentication is only supported") {
        return tr(
            "Token authentication is only supported for HTTP(S) repositories; use SSH keys or a credential helper for this remote.",
        );
    }
    if let Some(path) = text.trim().strip_prefix("Folder does not exist: ") {
        return format!("{}: {path}", tr("Folder does not exist"));
    }
    text
}

impl App {
    pub(super) fn git_project_dir(&self) -> Option<PathBuf> {
        self.file_tree.current_root().or_else(|| {
            self.current_file
                .as_ref()
                .and_then(|path| path.parent().map(Path::to_path_buf))
        })
    }

    pub(super) fn show_source_control(&mut self, sender: &ComponentSender<Self>) {
        let was_visible = self.sidebar_any_visible();
        self.sidebar_visible = false;
        self.outline_visible = false;
        self.source_control_visible = true;
        self.sidebar_stack.set_visible_child_name("git");
        if !was_visible {
            self.begin_sidebar_transition(sender);
        }
        self.set_split_sidebar_visible(self.sidebar_any_visible());
        self.git_need_fetch = true;
        self.source_control.set_status_ready(false);
        self.refresh_git_status(sender, false);
    }

    pub(super) fn hide_source_control(&mut self, sender: &ComponentSender<Self>) {
        if !self.source_control_visible {
            return;
        }
        let was_visible = self.sidebar_any_visible();
        self.source_control_visible = false;
        self.cancel_git_debounce();
        if was_visible && !self.sidebar_visible && !self.outline_visible {
            self.begin_sidebar_transition(sender);
        }
        self.set_split_sidebar_visible(self.sidebar_any_visible());
        self.focus_editor();
    }

    pub(super) fn cancel_git_debounce(&mut self) {
        self.git_debounce_gen = self.git_debounce_gen.wrapping_add(1);
    }

    pub(super) fn schedule_git_refresh(&mut self, sender: &ComponentSender<Self>) {
        if !self.source_control_visible {
            return;
        }
        self.git_debounce_gen = self.git_debounce_gen.wrapping_add(1);
        let generation = self.git_debounce_gen;
        let refresh_sender = sender.clone();
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            refresh_sender.send_or_ignore(AppMsg::GitDebouncedRefresh(generation));
        });
    }

    pub(super) fn refresh_git_status(&mut self, sender: &ComponentSender<Self>, fetch: bool) {
        if self.git_busy {
            self.git_refresh_pending = true;
            return;
        }
        if let Some(cancel) = self.git_refresh_cancel.take() {
            cancel.cancel();
        }
        let Some(dir) = self.git_project_dir() else {
            self.git_status = GitStatus::default();
            self.source_control.set_status_ready(true);
            self.source_control.set_status(&self.git_status, None, None);
            return;
        };
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        let generation = self.git_refresh_gen;
        let cancel = GitCancel::new();
        self.git_refresh_cancel = Some(cancel.clone());
        let auth = self.git_auth.clone();
        sender.spawn_oneshot_command(move || {
            let status_options = GitOptions::local(Some(cancel.clone()));
            let fetch_options = GitOptions::network(Some(cancel));
            let mut warning = None;
            if fetch {
                match rutex_git::with_options(status_options.clone(), || rutex_git::status(&dir)) {
                    Ok(current) if current.remote_url.is_some() => {
                        if let Err(err) = rutex_git::with_options(fetch_options, || {
                            rutex_git::fetch(&dir, auth.as_ref())
                        }) {
                            warning = Some(describe_git_error(&err));
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        return AppCmdMsg::GitRefreshFinished {
                            generation,
                            fetched: fetch,
                            result: Err(describe_git_error(&err)),
                            warning: None,
                        };
                    }
                }
            }
            match rutex_git::with_options(status_options, || rutex_git::status(&dir)) {
                Ok(status) => AppCmdMsg::GitRefreshFinished {
                    generation,
                    fetched: fetch,
                    result: Ok(status),
                    warning,
                },
                Err(err) => AppCmdMsg::GitRefreshFinished {
                    generation,
                    fetched: fetch,
                    result: Err(describe_git_error(&err)),
                    warning: None,
                },
            }
        });
    }

    pub(super) fn cancel_git_operation(&mut self) {
        let mut cancelled = false;
        if let Some(cancel) = &self.git_cancel {
            cancel.cancel();
            cancelled = true;
        }
        if let Some(cancel) = &self.git_refresh_cancel {
            cancel.cancel();
            cancelled = true;
        }
        if cancelled {
            self.status_text = tr("Cancelling Git operation…");
        }
    }

    pub(super) fn reload_file_after_git(
        &mut self,
        sender: &ComponentSender<Self>,
        operation: &str,
    ) {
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
            self.append_log(&format!("\n{message}\n"), false);
            return;
        }
        sender.send_or_ignore(AppMsg::FileOpened(path));
    }

    pub(super) fn start_connect(
        &mut self,
        request: GitConnectRequest,
        sender: &ComponentSender<Self>,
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
        if let Some(cancel) = self.git_refresh_cancel.take() {
            cancel.cancel();
        }
        self.git_busy = true;
        self.git_need_fetch = false;
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        let cancel = GitCancel::new();
        self.git_cancel = Some(cancel.clone());
        self.source_control
            .set_busy(true, &tr("Connecting to repository…"));

        self.git_op_gen = self.git_op_gen.wrapping_add(1);
        let generation = self.git_op_gen;
        let auth = self.git_auth.clone();
        sender.spawn_oneshot_command(move || {
            let options = GitOptions::network(Some(cancel));
            let result = rutex_git::with_options(options, || {
                rutex_git::connect(&dir, &url, &branch, auth.as_ref())
            });
            AppCmdMsg::GitOpFinished {
                generation,
                kind: GitTaskKind::Connect,
                result,
            }
        });
    }

    pub(super) fn start_git_op(
        &mut self,
        kind: GitTaskKind,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
        label: &str,
        commit_message: Option<String>,
        selected_paths: Option<Vec<PathBuf>>,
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
        {
            let message = commit_message.clone().unwrap_or_default();
            let push = PendingPush {
                message,
                paths: selected_paths.clone(),
            };
            let request = ExplicitSaveRequest {
                path,
                remember_recent: false,
                pending_action: None,
                compile_after_save: false,
                push_after_save: Some(push),
            };
            if matches!(
                self.request_explicit_save(request, sender, root),
                SaveRequestResult::Failed
            ) {
                self.source_control
                    .set_error(&tr("Could not save the current file before pushing."));
            }
            return;
        }

        if let Some(cancel) = self.git_refresh_cancel.take() {
            cancel.cancel();
        }
        self.git_busy = true;
        self.git_need_fetch = false;
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        let cancel = GitCancel::new();
        self.git_cancel = Some(cancel.clone());
        self.source_control.set_busy(true, label);

        self.git_op_gen = self.git_op_gen.wrapping_add(1);
        let generation = self.git_op_gen;
        let auth = self.git_auth.clone();
        sender.spawn_oneshot_command(move || {
            let options = match kind {
                GitTaskKind::Disconnect => GitOptions::local(Some(cancel)),
                _ => GitOptions::network(Some(cancel)),
            };
            let result = rutex_git::with_options(options, || match kind {
                GitTaskKind::Disconnect => rutex_git::disconnect(&dir),
                GitTaskKind::Pull => rutex_git::pull(&dir, auth.as_ref()),
                GitTaskKind::Push => rutex_git::push_with_selection(
                    &dir,
                    auth.as_ref(),
                    commit_message.as_deref().unwrap_or("Update from RuTex"),
                    selected_paths.as_deref(),
                ),
                GitTaskKind::Connect => unreachable!(),
            });
            AppCmdMsg::GitOpFinished {
                generation,
                kind,
                result,
            }
        });
    }
    pub(super) fn handle_git_refresh_finished(
        &mut self,
        generation: u64,
        fetched: bool,
        result: Result<GitStatus, String>,
        warning: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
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
                    self.refresh_git_status(sender, true);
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

    pub(super) fn handle_git_op_finished(
        &mut self,
        generation: u64,
        kind: GitTaskKind,
        result: Result<GitStatus, GitError>,
        sender: &ComponentSender<Self>,
    ) {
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
                    self.reload_file_after_git(sender, kind.label());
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
                        self.refresh_git_status(sender, false);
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
                        self.refresh_git_status(sender, false);
                        self.git_preserved_error = Some(reported);
                    }
                }
            }
        }
        if queued_refresh && self.source_control_visible && self.git_refresh_cancel.is_none() {
            self.refresh_git_status(sender, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_git_errors() {
        let identity = GitError::other("Please tell me who you are");
        assert!(describe_git_error(&identity).contains("identity"));
        let auth = GitError::other("remote: Invalid username or password");
        assert!(describe_git_error(&auth).contains("authentication"));
        let conflict = GitError::other("Resolve the merge conflicts before pushing.");
        assert!(describe_git_error(&conflict).contains("conflicts"));
        let raw = GitError::other("unexpected failure");
        assert_eq!(describe_git_error(&raw), "unexpected failure");
    }
}
