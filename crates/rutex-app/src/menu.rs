use std::path::PathBuf;

use relm4::ComponentSender;
use relm4::adw::prelude::*;
use relm4::gtk;

use crate::app::{App, AppMsg};
use crate::i18n::tr;

const SAVE_AS_MENU_SHORTCUT: &str = "Ctrl + Shift + S";

pub fn build_primary_menu(sender: ComponentSender<App>) -> (gtk::Popover, gtk::Box) {
    let popover = gtk::Popover::new();
    popover.add_css_class("rutex-menu-popover");
    popover.set_has_arrow(false);
    popover.set_position(gtk::PositionType::Bottom);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("rutex-menu-droplet");
    root.set_overflow(gtk::Overflow::Hidden);
    root.set_size_request(280, -1);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.add_css_class("rutex-menu-header");

    let header_icon = gtk::Image::from_icon_name("open-menu-symbolic");
    header_icon.add_css_class("dim-label");
    header_icon.set_pixel_size(16);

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
    content.append(&menu_item_row(
        &tr("Open…"),
        Some("Ctrl + O"),
        "document-open-symbolic",
        "win.open",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("Save"),
        Some("Ctrl + S"),
        "document-save-symbolic",
        "win.save",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("Save As…"),
        Some(SAVE_AS_MENU_SHORTCUT),
        "document-save-as-symbolic",
        "win.save-as",
        &popover,
    ));

    let recent_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    recent_box.set_visible(false);
    content.append(&recent_box);

    content.append(&menu_separator());
    content.append(&menu_section_label(&tr("PDF")));
    content.append(&menu_item_row(
        &tr("Compile"),
        Some("Ctrl + B"),
        "media-playback-start-symbolic",
        "win.compile",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("Reload PDF"),
        None,
        "view-refresh-symbolic",
        "win.reload-pdf",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("Open PDF Externally"),
        None,
        "application-x-executable-symbolic",
        "win.open-pdf",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("Show PDF in Folder"),
        None,
        "folder-open-symbolic",
        "win.show-folder",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("Go to PDF (SyncTeX)"),
        Some("Ctrl + Shift + J"),
        "go-jump-symbolic",
        "win.synctex-forward",
        &popover,
    ));

    content.append(&menu_separator());
    content.append(&menu_section_label(&tr("Application")));
    content.append(&menu_item_row(
        &tr("Settings"),
        None,
        "preferences-system-symbolic",
        "win.settings",
        &popover,
    ));
    content.append(&menu_item_row(
        &tr("About RuTex"),
        None,
        "help-about-symbolic",
        "win.about",
        &popover,
    ));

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
    let button = menu_item_button(label, "x-office-document-symbolic");
    button.set_tooltip_text(Some(&path.to_string_lossy()));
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
    heading.set_margin_start(10);
    heading.set_margin_top(6);
    heading.set_margin_bottom(2);
    heading
}

fn menu_item_row(
    label: &str,
    shortcut: Option<&str>,
    icon_name: &str,
    action: &'static str,
    popover: &gtk::Popover,
) -> gtk::Button {
    let button = menu_item_button(label, icon_name);
    if let Some(shortcut) = shortcut
        && let Some(row) = button
            .child()
            .and_then(|child| child.downcast::<gtk::Box>().ok())
    {
        let accel = gtk::Label::new(Some(shortcut));
        accel.add_css_class("rutex-menu-accel");
        accel.set_xalign(1.0);
        row.append(&accel);
    }
    let popover = popover.clone();
    button.connect_clicked(move |button| {
        let _ = button.activate_action(action, None);
        popover.popdown();
    });
    button
}

fn menu_item_button(label: &str, icon_name: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("rutex-menu-item");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.set_hexpand(true);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class("rutex-menu-icon");
    icon.set_pixel_size(16);
    row.append(&icon);
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(34);
    row.append(&text);
    button.set_child(Some(&row));
    button
}

pub fn menu_separator() -> gtk::Separator {
    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
    separator.add_css_class("rutex-menu-separator");
    separator
}
