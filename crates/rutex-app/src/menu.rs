use std::path::PathBuf;

use relm4::ComponentSender;
use relm4::adw::prelude::*;
use relm4::gtk;

use crate::app::{App, AppMsg};
use crate::i18n::tr;

const SAVE_AS_MENU_SHORTCUT: &str = "Ctrl + Shift + S";
const MENU_COLUMNS: i32 = 2;
pub const MENU_RECENT_LIMIT: usize = 3;

struct MenuAction<'a> {
    label: &'a str,
    icon_name: &'a str,
    action: &'static str,
    shortcut: Option<&'a str>,
    tooltip: Option<&'a str>,
    accessible_label: Option<&'a str>,
}

impl MenuAction<'_> {
    fn button(&self, popover: &gtk::Popover) -> gtk::Button {
        let (button, row) = build_menu_item(self.label, self.icon_name);
        if let Some(shortcut) = self.shortcut {
            let accel = gtk::Label::new(Some(shortcut));
            accel.add_css_class("rutex-menu-accel");
            accel.set_xalign(1.0);
            row.append(&accel);
        }
        if let Some(tooltip) = self.tooltip {
            button.set_tooltip_text(Some(tooltip));
        }
        let accessible = self.accessible_label.unwrap_or(self.label);
        button.update_property(&[gtk::accessible::Property::Label(accessible)]);
        let popover = popover.clone();
        let action = self.action;
        button.connect_clicked(move |button| {
            let _ = button.activate_action(action, None);
            popover.popdown();
        });
        button
    }
}

pub fn build_primary_menu(sender: ComponentSender<App>) -> (gtk::Popover, gtk::Box) {
    let popover = gtk::Popover::new();
    popover.add_css_class("rutex-menu-popover");
    popover.set_has_arrow(false);
    popover.set_position(gtk::PositionType::Bottom);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("rutex-menu-droplet");
    root.set_overflow(gtk::Overflow::Hidden);
    root.set_size_request(292, -1);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    header.add_css_class("rutex-menu-header");

    let header_icon = gtk::Image::from_icon_name("open-menu-symbolic");
    header_icon.add_css_class("dim-label");
    header_icon.set_pixel_size(15);

    let title = gtk::Label::new(Some(&tr("Main Menu")));
    title.add_css_class("rutex-menu-title");
    title.set_hexpand(true);
    title.set_halign(gtk::Align::Start);
    title.set_xalign(0.0);

    let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("flat");
    close_btn.add_css_class("rutex-menu-close");
    close_btn.set_tooltip_text(Some(&tr("Close Menu")));
    let close_popover = popover.clone();
    close_btn.connect_clicked(move |_| {
        close_popover.popdown();
    });

    header.append(&header_icon);
    header.append(&title);
    header.append(&close_btn);
    root.append(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("rutex-menu-content");

    content.append(&menu_section_label(&tr("File")));

    let open_label = tr("Open…");
    let open = MenuAction {
        label: &open_label,
        icon_name: "document-open-symbolic",
        action: "win.open",
        shortcut: Some("Ctrl + O"),
        tooltip: None,
        accessible_label: None,
    };
    content.append(&menu_item_row(&open, &popover));

    let save_label = tr("Save");
    let save_tooltip = format!("{save_label} (Ctrl + S)");
    let save = MenuAction {
        label: &save_label,
        icon_name: "document-save-symbolic",
        action: "win.save",
        shortcut: None,
        tooltip: Some(&save_tooltip),
        accessible_label: None,
    };
    let save_as_label = tr("Save As…");
    let save_as_tooltip = format!("{save_as_label} ({SAVE_AS_MENU_SHORTCUT})");
    let save_as = MenuAction {
        label: &save_as_label,
        icon_name: "document-save-as-symbolic",
        action: "win.save-as",
        shortcut: None,
        tooltip: Some(&save_as_tooltip),
        accessible_label: None,
    };
    content.append(&menu_action_grid(&[save, save_as], &popover));

    let recent_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    recent_box.set_visible(false);
    content.append(&recent_box);

    content.append(&menu_separator());
    content.append(&menu_section_label(&tr("PDF")));

    let compile_label = tr("Compile");
    let compile = MenuAction {
        label: &compile_label,
        icon_name: "media-playback-start-symbolic",
        action: "win.compile",
        shortcut: Some("Ctrl + B"),
        tooltip: None,
        accessible_label: None,
    };
    content.append(&menu_item_row(&compile, &popover));

    let reload_label = tr("Reload");
    let reload_tooltip = tr("Reload PDF");
    let reload = MenuAction {
        label: &reload_label,
        icon_name: "view-refresh-symbolic",
        action: "win.reload-pdf",
        shortcut: None,
        tooltip: Some(&reload_tooltip),
        accessible_label: Some(&reload_tooltip),
    };
    let external_label = tr("External");
    let external_tooltip = tr("Open PDF Externally");
    let external = MenuAction {
        label: &external_label,
        icon_name: "application-x-executable-symbolic",
        action: "win.open-pdf",
        shortcut: None,
        tooltip: Some(&external_tooltip),
        accessible_label: Some(&external_tooltip),
    };
    let folder_label = tr("Folder");
    let folder_tooltip = tr("Show PDF in Folder");
    let folder = MenuAction {
        label: &folder_label,
        icon_name: "folder-open-symbolic",
        action: "win.show-folder",
        shortcut: None,
        tooltip: Some(&folder_tooltip),
        accessible_label: Some(&folder_tooltip),
    };
    let synctex_label = tr("SyncTeX");
    let synctex_full = tr("Go to PDF (SyncTeX)");
    let synctex_tooltip = format!("{synctex_full} (Ctrl + Shift + J)");
    let synctex = MenuAction {
        label: &synctex_label,
        icon_name: "go-jump-symbolic",
        action: "win.synctex-forward",
        shortcut: None,
        tooltip: Some(&synctex_tooltip),
        accessible_label: Some(&synctex_full),
    };
    content.append(&menu_action_grid(
        &[reload, external, folder, synctex],
        &popover,
    ));

    content.append(&menu_separator());
    content.append(&menu_section_label(&tr("Application")));

    let settings_label = tr("Settings");
    let settings = MenuAction {
        label: &settings_label,
        icon_name: "preferences-system-symbolic",
        action: "win.settings",
        shortcut: None,
        tooltip: None,
        accessible_label: None,
    };
    let about_label = tr("About RuTex");
    let about = MenuAction {
        label: &about_label,
        icon_name: "help-about-symbolic",
        action: "win.about",
        shortcut: None,
        tooltip: None,
        accessible_label: None,
    };
    content.append(&menu_action_grid(&[settings, about], &popover));

    root.append(&content);
    popover.set_child(Some(&root));
    popover.connect_show(move |_| {
        sender.input(AppMsg::DismissModals);
    });
    (popover, recent_box)
}

pub fn menu_file_row(
    label: &str,
    path: PathBuf,
    sender: ComponentSender<App>,
    popover: &gtk::Popover,
) -> gtk::Button {
    let (button, _row) = build_menu_item(label, "x-office-document-symbolic");
    button.add_css_class("rutex-menu-recent");
    button.set_tooltip_text(Some(&path.to_string_lossy()));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    let popover = popover.clone();
    button.connect_clicked(move |_| {
        sender.input(AppMsg::OpenRecent(path.clone()));
        popover.popdown();
    });
    button
}

fn menu_section_label(label: &str) -> gtk::Label {
    let heading = gtk::Label::new(Some(label));
    heading.add_css_class("rutex-menu-heading");
    heading.set_halign(gtk::Align::Start);
    heading.set_margin_start(8);
    heading.set_margin_top(4);
    heading.set_margin_bottom(1);
    heading
}

fn menu_item_row(action: &MenuAction<'_>, popover: &gtk::Popover) -> gtk::Button {
    action.button(popover)
}

fn menu_action_grid(actions: &[MenuAction<'_>], popover: &gtk::Popover) -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.add_css_class("rutex-menu-grid");
    grid.set_column_homogeneous(true);
    grid.set_column_spacing(4);
    grid.set_row_spacing(2);
    for (index, action) in actions.iter().enumerate() {
        let button = action.button(popover);
        button.set_hexpand(true);
        grid.attach(
            &button,
            index as i32 % MENU_COLUMNS,
            index as i32 / MENU_COLUMNS,
            1,
            1,
        );
    }
    grid
}

fn build_menu_item(label: &str, icon_name: &str) -> (gtk::Button, gtk::Box) {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("rutex-menu-item");
    button.set_hexpand(true);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    row.set_hexpand(true);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class("rutex-menu-icon");
    icon.set_pixel_size(15);
    row.append(&icon);
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(20);
    row.append(&text);
    button.set_child(Some(&row));
    (button, row)
}

pub fn menu_separator() -> gtk::Separator {
    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
    separator.add_css_class("rutex-menu-separator");
    separator
}
