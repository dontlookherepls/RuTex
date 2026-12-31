use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use rutex_git::{ChangeKind, ChangedFile, GitStatus};

use crate::i18n::{tr, tr_plural_count};

const CHANGES_RENDER_BATCH_SIZE: usize = 24;
const CHANGES_RENDER_BUDGET_MS: u64 = 4;

type ChangesCache = (Option<PathBuf>, Vec<ChangedFile>);

const STATUS_CLASSES: &[&str] = &[
    "git-status-success",
    "git-status-warning",
    "git-status-error",
    "git-status-accent",
    "git-status-muted",
];

#[derive(Clone)]
pub struct GitConnectRequest {
    pub url: String,
    pub branch: String,
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for GitConnectRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitConnectRequest")
            .field("url", &self.url)
            .field("branch", &self.branch)
            .field("username", &self.username)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Clone)]
pub struct SourceControl {
    root_widget: gtk::Box,
    subtitle_label: gtk::Label,
    changed_label: gtk::Label,
    spinner: gtk::Spinner,
    refresh_btn: gtk::Button,

    hint_box: gtk::Box,
    hint_label: gtk::Label,
    connect_btn: gtk::Button,
    connect_btn_label: gtk::Label,

    remote_box: gtk::Box,
    remote_label: gtk::Label,
    disconnect_btn: gtk::Button,

    status_row: gtk::Box,
    status_icon: gtk::Image,
    status_label: gtk::Label,
    cancel_btn: gtk::Button,
    warning_label: gtk::Label,

    actions_box: gtk::Box,
    pull_btn: gtk::Button,
    push_btn: gtk::Button,
    push_btn_label: gtk::Label,

    changes_section: gtk::Box,
    changes_badge: gtk::Label,
    changes_list: gtk::Box,
    changes_cache: Rc<RefCell<Option<ChangesCache>>>,
    changes_render_generation: Rc<Cell<u64>>,

    project_dir: Rc<RefCell<Option<PathBuf>>>,
    last_status: Rc<RefCell<GitStatus>>,
    last_warning: Rc<RefCell<Option<String>>>,
    last_error: Rc<RefCell<Option<String>>>,
    busy: Rc<Cell<bool>>,
    busy_label: Rc<RefCell<String>>,
    status_ready: Rc<Cell<bool>>,

    on_open_file: Rc<dyn Fn(PathBuf)>,
}

impl SourceControl {
    pub fn new(
        on_connect: impl Fn() + 'static,
        on_disconnect: impl Fn() + 'static,
        on_pull: impl Fn() + 'static,
        on_push: impl Fn() + 'static,
        on_refresh: impl Fn() + 'static,
        on_cancel: impl Fn() + 'static,
        on_open_file: impl Fn(PathBuf) + 'static,
    ) -> Self {
        let root_widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root_widget.set_width_request(390);
        root_widget.set_height_request(560);
        root_widget.set_hexpand(false);
        root_widget.set_vexpand(false);
        root_widget.set_overflow(gtk::Overflow::Hidden);
        root_widget.add_css_class("folder-droplet");
        root_widget.add_css_class("git-droplet");

        // Header
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("rutex-sidebar-header");

        let header_icon = gtk::Image::from_icon_name("folder-download-symbolic");
        header_icon.add_css_class("dim-label");

        let title_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
        title_col.set_hexpand(true);
        title_col.set_valign(gtk::Align::Center);

        let title_label = gtk::Label::new(Some(&tr("Source Control")));
        title_label.add_css_class("heading");
        title_label.set_halign(gtk::Align::Start);
        title_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let subtitle_label = gtk::Label::new(Some(&tr("No folder open")));
        subtitle_label.add_css_class("dim-label");
        subtitle_label.add_css_class("caption");
        subtitle_label.set_halign(gtk::Align::Start);
        subtitle_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        title_col.append(&title_label);
        title_col.append(&subtitle_label);

        let changed_label = gtk::Label::new(None);
        changed_label.add_css_class("git-changes-count");
        changed_label.set_valign(gtk::Align::Center);

        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        spinner.set_valign(gtk::Align::Center);

        let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
        let refresh_label = tr("Refresh Git Status");
        refresh_btn.set_tooltip_text(Some(&refresh_label));
        refresh_btn.update_property(&[gtk::accessible::Property::Label(&refresh_label)]);
        refresh_btn.add_css_class("flat");
        refresh_btn.add_css_class("circular");
        refresh_btn.set_valign(gtk::Align::Center);

        header.append(&header_icon);
        header.append(&title_col);
        header.append(&changed_label);
        header.append(&spinner);
        header.append(&refresh_btn);

        // Body
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.add_css_class("git-panel-body");
        body.set_vexpand(true);

        // Not connected / hint
        let hint_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let hint_label = gtk::Label::new(Some(&tr("Open a project folder to use source control.")));
        hint_label.add_css_class("dim-label");
        hint_label.add_css_class("git-hint-label");
        hint_label.set_halign(gtk::Align::Start);
        hint_label.set_xalign(0.0);
        hint_label.set_wrap(true);
        hint_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);

        let (connect_btn, connect_btn_label) = labeled_button(
            &tr("Connect Repository…"),
            "list-add-symbolic",
            &["suggested-action", "pill"],
        );
        connect_btn.set_halign(gtk::Align::Start);

        hint_box.append(&hint_label);
        hint_box.append(&connect_btn);

        // Remote row
        let remote_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        remote_box.add_css_class("git-remote-row");
        remote_box.set_visible(false);

        let remote_label = gtk::Label::new(None);
        remote_label.set_hexpand(true);
        remote_label.set_halign(gtk::Align::Start);
        remote_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        remote_label.add_css_class("git-remote-url");

        let disconnect_btn = gtk::Button::with_label(&tr("Disconnect"));
        disconnect_btn.add_css_class("flat");
        disconnect_btn.add_css_class("git-disconnect-btn");
        disconnect_btn.set_valign(gtk::Align::Center);

        remote_box.append(&remote_label);
        remote_box.append(&disconnect_btn);

        // Status row
        let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        status_row.set_visible(false);

        let status_icon = gtk::Image::from_icon_name("object-select-symbolic");
        status_icon.set_pixel_size(16);
        status_icon.set_valign(gtk::Align::Start);
        status_icon.set_margin_top(2);

        let status_label = gtk::Label::new(None);
        status_label.set_hexpand(true);
        status_label.set_halign(gtk::Align::Start);
        status_label.set_xalign(0.0);
        status_label.set_wrap(true);
        status_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        status_label.set_lines(4);
        status_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status_label.add_css_class("git-status-label");

        let cancel_btn = gtk::Button::from_icon_name("process-stop-symbolic");
        let cancel_label = tr("Cancel Git operation");
        cancel_btn.set_tooltip_text(Some(&cancel_label));
        cancel_btn.update_property(&[gtk::accessible::Property::Label(&cancel_label)]);
        cancel_btn.add_css_class("flat");
        cancel_btn.add_css_class("circular");
        cancel_btn.set_valign(gtk::Align::Center);
        cancel_btn.set_visible(false);

        status_row.append(&status_icon);
        status_row.append(&status_label);
        status_row.append(&cancel_btn);

        let warning_label = gtk::Label::new(None);
        warning_label.add_css_class("git-warning-label");
        warning_label.set_halign(gtk::Align::Start);
        warning_label.set_xalign(0.0);
        warning_label.set_wrap(true);
        warning_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        warning_label.set_lines(2);
        warning_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        warning_label.set_visible(false);

        // Pull / Push actions
        let actions_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        actions_box.set_visible(false);

        let (pull_btn, _) = labeled_button(
            &tr("Pull changes"),
            "folder-download-symbolic",
            &["git-action-button"],
        );
        let (push_btn, push_btn_label) = labeled_button(
            &tr("Push changes"),
            "document-send-symbolic",
            &["git-action-button", "suggested-action"],
        );

        actions_box.append(&pull_btn);
        actions_box.append(&push_btn);

        // Changes section
        let changes_section = gtk::Box::new(gtk::Orientation::Vertical, 2);
        changes_section.set_visible(false);
        changes_section.set_vexpand(true);

        let changes_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let changes_title = gtk::Label::new(Some(&tr("CHANGES")));
        changes_title.add_css_class("git-section-title");
        changes_title.set_halign(gtk::Align::Start);
        changes_title.set_hexpand(true);

        let changes_badge = gtk::Label::new(Some("0"));
        changes_badge.add_css_class("git-count-badge");
        changes_badge.set_valign(gtk::Align::Center);

        changes_header.append(&changes_title);
        changes_header.append(&changes_badge);

        let changes_list = gtk::Box::new(gtk::Orientation::Vertical, 1);
        let changes_scroll = gtk::ScrolledWindow::new();
        changes_scroll.set_vexpand(true);
        changes_scroll.set_hexpand(true);
        changes_scroll.set_min_content_height(140);
        changes_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        changes_scroll.set_child(Some(&changes_list));

        changes_section.append(&changes_header);
        changes_section.append(&changes_scroll);

        body.append(&hint_box);
        body.append(&remote_box);
        body.append(&status_row);
        body.append(&warning_label);
        body.append(&actions_box);
        body.append(&changes_section);

        root_widget.append(&header);
        root_widget.append(&body);

        let on_connect: Rc<dyn Fn()> = Rc::new(on_connect);
        let on_disconnect: Rc<dyn Fn()> = Rc::new(on_disconnect);
        let on_pull: Rc<dyn Fn()> = Rc::new(on_pull);
        let on_push: Rc<dyn Fn()> = Rc::new(on_push);
        let on_refresh: Rc<dyn Fn()> = Rc::new(on_refresh);
        let on_cancel: Rc<dyn Fn()> = Rc::new(on_cancel);
        let on_open_file: Rc<dyn Fn(PathBuf)> = Rc::new(on_open_file);

        {
            let cb = Rc::clone(&on_connect);
            connect_btn.connect_clicked(move |_| cb());
        }
        {
            let cb = Rc::clone(&on_disconnect);
            disconnect_btn.connect_clicked(move |_| cb());
        }
        {
            let cb = Rc::clone(&on_pull);
            pull_btn.connect_clicked(move |_| cb());
        }
        {
            let cb = Rc::clone(&on_push);
            push_btn.connect_clicked(move |_| cb());
        }
        {
            let cb = Rc::clone(&on_refresh);
            refresh_btn.connect_clicked(move |_| cb());
        }
        {
            let cb = Rc::clone(&on_cancel);
            cancel_btn.connect_clicked(move |_| cb());
        }

        let panel = Self {
            root_widget,
            subtitle_label,
            changed_label,
            spinner,
            refresh_btn,
            hint_box,
            hint_label,
            connect_btn,
            connect_btn_label,
            remote_box,
            remote_label,
            disconnect_btn,
            status_row,
            status_icon,
            status_label,
            cancel_btn,
            warning_label,
            actions_box,
            pull_btn,
            push_btn,
            push_btn_label,
            changes_section,
            changes_badge,
            changes_list,
            changes_cache: Rc::new(RefCell::new(None)),
            changes_render_generation: Rc::new(Cell::new(0)),
            project_dir: Rc::new(RefCell::new(None)),
            last_status: Rc::new(RefCell::new(GitStatus::default())),
            last_warning: Rc::new(RefCell::new(None)),
            last_error: Rc::new(RefCell::new(None)),
            busy: Rc::new(Cell::new(false)),
            busy_label: Rc::new(RefCell::new(String::new())),
            status_ready: Rc::new(Cell::new(true)),
            on_open_file,
        };
        panel.render();
        panel
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root_widget
    }

    pub fn set_status(
        &self,
        status: &GitStatus,
        project_dir: Option<&Path>,
        warning: Option<&str>,
    ) {
        *self.last_status.borrow_mut() = status.clone();
        *self.project_dir.borrow_mut() = project_dir.map(Path::to_path_buf);
        *self.last_warning.borrow_mut() = warning.map(str::to_string);
        *self.last_error.borrow_mut() = None;
        self.render();
    }

    pub fn set_busy(&self, busy: bool, label: &str) {
        self.busy.set(busy);
        *self.busy_label.borrow_mut() = label.to_string();
        self.render();
    }

    pub fn set_status_ready(&self, ready: bool) {
        if self.status_ready.replace(ready) != ready {
            self.render();
        }
    }

    pub fn set_error(&self, message: &str) {
        *self.last_error.borrow_mut() = Some(message.to_string());
        self.render();
    }

    fn clear_status_styles(&self) {
        for class in STATUS_CLASSES {
            self.status_icon.remove_css_class(class);
            self.status_label.remove_css_class(class);
        }
    }

    fn render(&self) {
        let status = self.last_status.borrow().clone();
        let project = self.project_dir.borrow().clone();
        let busy = self.busy.get();
        let status_ready = self.status_ready.get();
        let error = self.last_error.borrow().clone();
        let warning = self.last_warning.borrow().clone();

        let connected = status.remote_url.is_some();
        let changes_count = status.changes.len();
        let conflicted = status
            .changes
            .iter()
            .filter(|change| change.kind == ChangeKind::Conflicted)
            .count();

        // Header
        if status.is_repo {
            self.changed_label.set_label(&match changes_count {
                0 => tr("Clean"),
                n => tr_plural_count("1 changed", "{count} changed", n),
            });
        } else {
            self.changed_label.set_label("");
        }

        let subtitle = if let Some(branch) = status.branch.as_deref() {
            let branch = if branch == "detached HEAD" {
                tr("detached HEAD")
            } else {
                branch.to_string()
            };
            format!("{}{branch}", tr("on "))
        } else if project.is_some() {
            tr("Not connected")
        } else {
            tr("No folder open")
        };
        self.subtitle_label.set_label(&subtitle);
        if let Some(project) = &project {
            self.subtitle_label
                .set_tooltip_text(Some(&project.display().to_string()));
        } else {
            self.subtitle_label.set_tooltip_text(None);
        }

        // Hint / connect box
        self.hint_box.set_visible(!connected);
        self.connect_btn
            .set_sensitive(!busy && project.is_some() && status_ready);
        let hint_text = match (&project, status.is_repo) {
            (None, _) => tr("Open a project folder to use source control."),
            (Some(_), false) => tr(
                "This folder isn't a Git repository yet. Initialize it and connect a remote to track your changes.",
            ),
            (Some(_), true) => {
                tr("This repository has no remote connected. Connect it to push and pull changes.")
            }
        };
        self.hint_label.set_label(&hint_text);
        self.connect_btn_label.set_label(&if status.is_repo {
            tr("Connect Repository…")
        } else {
            tr("Initialize & Connect…")
        });

        // Remote row + action buttons
        self.remote_box.set_visible(connected);
        if let Some(url) = &status.remote_url {
            self.remote_label.set_label(url);
            self.remote_label.set_tooltip_text(Some(url));
        } else {
            self.remote_label.set_label("");
            self.remote_label.set_tooltip_text(None);
        }
        self.disconnect_btn.set_sensitive(!busy);
        self.actions_box.set_visible(connected);

        let commit_count = status.ahead;
        let push_count = commit_count + changes_count;
        self.push_btn_label
            .set_label(&push_button_label(commit_count, changes_count));
        self.pull_btn
            .set_sensitive(connected && !busy && status.behind > 0 && conflicted == 0);
        self.push_btn
            .set_sensitive(connected && !busy && push_count > 0 && conflicted == 0);

        let pull_tip = if status.behind > 0 {
            tr_plural_count(
                "Pull {count} commit from origin",
                "Pull {count} commits from origin",
                status.behind,
            )
        } else {
            tr("Already up to date with origin")
        };
        self.pull_btn.set_tooltip_text(Some(&pull_tip));
        let push_tip = if push_count > 0 {
            push_tooltip(commit_count, changes_count)
        } else {
            tr("Nothing to push")
        };
        self.push_btn.set_tooltip_text(Some(&push_tip));

        // Status row
        let show_status_row = busy || connected || error.is_some();
        self.status_row.set_visible(show_status_row);
        self.clear_status_styles();
        self.warning_label.set_visible(false);

        if busy {
            self.spinner.set_visible(true);
            self.spinner.start();
            self.status_icon.set_visible(false);
            self.cancel_btn.set_visible(true);
            let label = self.busy_label.borrow().clone();
            self.status_label.set_label(&label);
            self.status_label.set_tooltip_text(None);
            self.status_label.add_css_class("git-status-muted");
            self.refresh_btn.set_sensitive(false);
        } else {
            self.spinner.stop();
            self.spinner.set_visible(false);
            self.status_icon.set_visible(true);
            self.cancel_btn.set_visible(false);
            self.refresh_btn.set_sensitive(true);

            let (icon_name, text, class, tooltip) = if let Some(err) = &error {
                (
                    "dialog-error-symbolic",
                    err.clone(),
                    "git-status-error",
                    Some(err.clone()),
                )
            } else if conflicted > 0 {
                let message = tr_plural_count(
                    "{count} conflicted file needs resolving",
                    "{count} conflicted files need resolving",
                    conflicted,
                );
                (
                    "dialog-warning-symbolic",
                    message,
                    "git-status-warning",
                    Some(tr(
                        "Resolve the conflicts in your editor or with git, then refresh.",
                    )),
                )
            } else if !status.is_repo {
                (
                    "object-select-symbolic",
                    String::new(),
                    "git-status-muted",
                    None,
                )
            } else if let Some(upstream) = &status.upstream {
                if status.ahead > 0 && status.behind > 0 {
                    let ahead = status.ahead;
                    let behind = status.behind;
                    (
                        "dialog-warning-symbolic",
                        format!(
                            "{} {upstream}: {ahead} {} {behind} {}",
                            tr("Diverged from"),
                            tr("ahead,"),
                            tr("behind")
                        ),
                        "git-status-warning",
                        None,
                    )
                } else if status.ahead > 0 {
                    let ahead = status.ahead;
                    (
                        "go-up-symbolic",
                        format!(
                            "{} {upstream}",
                            tr_plural_count(
                                "{count} change to push to",
                                "{count} changes to push to",
                                ahead
                            )
                        ),
                        "git-status-accent",
                        None,
                    )
                } else if status.behind > 0 {
                    let behind = status.behind;
                    (
                        "go-down-symbolic",
                        format!(
                            "{} {upstream}",
                            tr_plural_count(
                                "{count} change to pull from",
                                "{count} changes to pull from",
                                behind
                            )
                        ),
                        "git-status-accent",
                        None,
                    )
                } else {
                    (
                        "object-select-symbolic",
                        format!("{} {upstream}", tr("Up to date with")),
                        "git-status-success",
                        None,
                    )
                }
            } else if status.has_commits {
                (
                    "go-up-symbolic",
                    tr_plural_count(
                        "{count} commit ready to push",
                        "{count} commits ready to push",
                        status.ahead,
                    ),
                    "git-status-accent",
                    None,
                )
            } else {
                (
                    "object-select-symbolic",
                    tr("Ready for the first commit"),
                    "git-status-muted",
                    None,
                )
            };

            self.status_icon.set_icon_name(Some(icon_name));
            self.status_label.set_label(&text);
            self.status_label.set_tooltip_text(tooltip.as_deref());
            if !text.is_empty() {
                self.status_icon.add_css_class(class);
                self.status_label.add_css_class(class);
            } else {
                self.status_icon.add_css_class("git-status-muted");
            }

            if error.is_none()
                && connected
                && let Some(warning) = warning
                && !warning.is_empty()
            {
                self.warning_label.set_label(&warning);
                self.warning_label.set_tooltip_text(Some(&warning));
                self.warning_label.set_visible(true);
            }
        }

        // Changes list
        self.changes_section.set_visible(status.is_repo);
        if status.is_repo {
            self.changes_badge.set_label(&changes_count.to_string());
            let needs_rebuild = {
                let cache = self.changes_cache.borrow();
                match cache.as_ref() {
                    Some((root, changes)) => root != &status.root || changes != &status.changes,
                    None => true,
                }
            };
            if needs_rebuild {
                self.changes_render_generation
                    .set(self.changes_render_generation.get().wrapping_add(1));
                let generation = self.changes_render_generation.get();
                clear_box(&self.changes_list);
                *self.changes_cache.borrow_mut() =
                    Some((status.root.clone(), status.changes.clone()));
                if status.changes.is_empty() {
                    let empty = gtk::Label::new(Some(&tr("No local changes")));
                    empty.add_css_class("dim-label");
                    empty.add_css_class("caption");
                    empty.set_halign(gtk::Align::Start);
                    empty.set_margin_top(8);
                    empty.set_margin_start(4);
                    self.changes_list.append(&empty);
                } else if status.changes.len() <= CHANGES_RENDER_BATCH_SIZE {
                    for change in &status.changes {
                        append_change_row(
                            &self.changes_list,
                            status.root.as_deref(),
                            change,
                            &self.on_open_file,
                        );
                    }
                } else {
                    render_changes_chunked(
                        self.clone(),
                        status.root.clone(),
                        status.changes.clone(),
                        generation,
                    );
                }
            }
        } else {
            self.changes_render_generation
                .set(self.changes_render_generation.get().wrapping_add(1));
            *self.changes_cache.borrow_mut() = None;
        }
    }
}

fn append_change_row(
    container: &gtk::Box,
    root: Option<&Path>,
    change: &ChangedFile,
    on_open_file: &Rc<dyn Fn(PathBuf)>,
) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_hexpand(true);

    let name = change.path.to_string_lossy().into_owned();
    let label = gtk::Label::new(Some(&name));
    label.set_halign(gtk::Align::Start);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_tooltip_text(Some(&name));

    let badge = gtk::Label::new(Some(change.kind.badge()));
    badge.add_css_class("git-change-badge");
    badge.add_css_class(change.kind.css_class());
    badge.set_valign(gtk::Align::Center);

    row.append(&label);
    row.append(&badge);

    let btn = gtk::Button::new();
    btn.add_css_class("flat");
    btn.add_css_class("git-change-row");
    btn.set_child(Some(&row));

    if let Some(root) = root {
        let callback = Rc::clone(on_open_file);
        let path = root.join(&change.path);
        btn.connect_clicked(move |_| callback(path.clone()));
    }

    container.append(&btn);
}

fn render_changes_chunked(
    panel: SourceControl,
    root: Option<PathBuf>,
    changes: Vec<ChangedFile>,
    generation: u64,
) {
    let queue = Rc::new(RefCell::new(VecDeque::from(changes)));
    let container = panel.changes_list.clone();
    glib::idle_add_local(move || {
        if panel.changes_render_generation.get() != generation {
            return glib::ControlFlow::Break;
        }
        let started = Instant::now();
        let mut processed = 0;
        while processed < CHANGES_RENDER_BATCH_SIZE
            && started.elapsed() < Duration::from_millis(CHANGES_RENDER_BUDGET_MS)
        {
            let next = { queue.borrow_mut().pop_front() };
            let Some(change) = next else {
                break;
            };
            append_change_row(&container, root.as_deref(), &change, &panel.on_open_file);
            processed += 1;
        }
        if queue.borrow().is_empty() {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

fn push_button_label(commits: usize, files: usize) -> String {
    match (commits, files) {
        (0, 0) => tr("Push changes"),
        (c, 0) => tr_plural_count("Push {count} commit", "Push {count} commits", c),
        (0, f) => tr_plural_count("Push {count} file", "Push {count} files", f),
        (c, f) => format!(
            "{} + {}",
            tr_plural_count("Push {count} commit", "Push {count} commits", c),
            tr_plural_count("{count} file", "{count} files", f)
        ),
    }
}

fn push_tooltip(commits: usize, files: usize) -> String {
    match (commits, files) {
        (0, 0) => tr("Nothing to push"),
        (c, 0) => tr_plural_count(
            "Push {count} commit to origin",
            "Push {count} commits to origin",
            c,
        ),
        (0, f) => tr_plural_count(
            "Commit and push {count} file to origin",
            "Commit and push {count} files to origin",
            f,
        ),
        (c, f) => format!(
            "{} {} {}",
            tr_plural_count("Commit {count} file", "Commit {count} files", f),
            tr("and push"),
            tr_plural_count("{count} commit to origin", "{count} commits to origin", c)
        ),
    }
}

fn labeled_button(label: &str, icon_name: &str, classes: &[&str]) -> (gtk::Button, gtk::Label) {
    let button = gtk::Button::new();
    for class in classes {
        button.add_css_class(class);
    }
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.set_halign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name(icon_name);
    let text = gtk::Label::new(Some(label));
    content.append(&icon);
    content.append(&text);
    button.set_child(Some(&content));
    (button, text)
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_commit_and_file_counts_in_push_label() {
        assert_eq!(push_button_label(0, 0), "Push changes");
        assert_eq!(push_button_label(1, 0), "Push 1 commit");
        assert_eq!(push_button_label(2, 0), "Push 2 commits");
        assert_eq!(push_button_label(0, 1), "Push 1 file");
        assert_eq!(push_button_label(2, 3), "Push 2 commits + 3 files");
        assert_eq!(push_tooltip(0, 0), "Nothing to push");
        assert_eq!(
            push_tooltip(2, 3),
            "Commit 3 files and push 2 commits to origin"
        );
    }
}
