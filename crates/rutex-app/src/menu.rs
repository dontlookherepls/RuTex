use std::path::PathBuf;

use relm4::ComponentSender;
use relm4::adw::prelude::*;
use relm4::gtk;

use crate::app::{App, AppMsg};
use crate::i18n::tr;

const SAVE_AS_MENU_SHORTCUT: &str = "Ctrl + Shift + S";

pub fn build_primary_menu(sender: ComponentSender<App>) -> (gtk::Popover, gtk::Box) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("rutex-menu-content");

    content.append(&menu_item_row(
        &tr("Save As…"),
        Some(SAVE_AS_MENU_SHORTCUT),
        "win.save-as",
    ));
    content.append(&menu_separator());

    let recent_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    recent_box.set_visible(false);
    content.append(&recent_box);

    content.append(&menu_item_row(&tr("Reload PDF"), None, "win.reload-pdf"));
    content.append(&menu_item_row(
        &tr("Open PDF Externally"),
        None,
        "win.open-pdf",
    ));
    content.append(&menu_item_row(
        &tr("Show PDF in Folder"),
        None,
        "win.show-folder",
    ));
    content.append(&menu_item_row(
        &tr("Go to PDF (SyncTeX)"),
        Some("Ctrl + Shift + J"),
        "win.synctex-forward",
    ));
    content.append(&menu_separator());
    content.append(&menu_item_row(&tr("Settings"), None, "win.settings"));
    content.append(&menu_separator());
    content.append(&menu_item_row(&tr("About RuTex"), None, "win.about"));

    let popover = gtk::Popover::new();
    popover.add_css_class("rutex-menu-popover");
    popover.set_has_arrow(false);
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_child(Some(&content));
    popover.connect_show(move |_| {
        sender.input(AppMsg::DismissModals);
    });
    (popover, recent_box)
}

pub fn menu_file_row(label: &str, path: PathBuf, sender: ComponentSender<App>) -> gtk::Button {
    let button = menu_item_button(label);
    button.set_tooltip_text(Some(&path.to_string_lossy()));
    button.connect_clicked(move |_| {
        sender.input(AppMsg::OpenRecent(path.clone()));
    });
    button
}

fn menu_item_row(label: &str, shortcut: Option<&str>, action: &'static str) -> gtk::Button {
    let button = menu_item_button(label);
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
    button.connect_clicked(move |button| {
        let _ = button.activate_action(action, None);
    });
    button
}

fn menu_item_button(label: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("rutex-menu-item");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    row.set_hexpand(true);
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
