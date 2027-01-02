use relm4::ComponentSender;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gio, glib};

use crate::app::{App, AppMsg};
use crate::i18n::tr;
use crate::safe_send::SafeSender;

pub const MENU_RECENT_LIMIT: usize = 3;

pub struct PrimaryMenu {
    popover: gtk::PopoverMenu,
    recent_menu: gio::Menu,
}

impl PrimaryMenu {
    pub fn popover(&self) -> &gtk::PopoverMenu {
        &self.popover
    }

    pub fn set_recent_files(&self, files: &[(String, String)]) {
        self.recent_menu.remove_all();
        if files.is_empty() {
            self.recent_menu
                .append(Some(&tr("No recent files")), Some("win.noop"));
            return;
        }
        for (label, path) in files.iter().take(MENU_RECENT_LIMIT) {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(
                Some("win.open-recent"),
                Some(&glib::Variant::from(path.clone())),
            );
            self.recent_menu.append_item(&item);
        }
    }
}

pub fn build_primary_menu(sender: ComponentSender<App>) -> PrimaryMenu {
    let recent_menu = gio::Menu::new();
    let model = gio::Menu::new();

    let file_section = gio::Menu::new();
    file_section.append(Some(&tr("Open…")), Some("win.open"));
    file_section.append(Some(&tr("Save")), Some("win.save"));
    file_section.append(Some(&tr("Save As…")), Some("win.save-as"));
    file_section.append_submenu(Some(&tr("Recent Files")), &recent_menu);
    model.append_section(None, &file_section);

    let pdf_section = gio::Menu::new();
    pdf_section.append(Some(&tr("Compile")), Some("win.compile"));
    let pdf_menu = gio::Menu::new();
    pdf_menu.append(Some(&tr("Reload PDF")), Some("win.reload-pdf"));
    pdf_menu.append(Some(&tr("Open PDF Externally")), Some("win.open-pdf"));
    pdf_menu.append(Some(&tr("Show PDF in Folder")), Some("win.show-folder"));
    pdf_menu.append(
        Some(&tr("Go to PDF (SyncTeX)")),
        Some("win.synctex-forward"),
    );
    pdf_section.append_submenu(Some(&tr("PDF Preview")), &pdf_menu);
    model.append_section(None, &pdf_section);

    let view_section = gio::Menu::new();
    view_section.append(
        Some(&tr("Toggle Project Files")),
        Some("win.toggle-sidebar"),
    );
    view_section.append(
        Some(&tr("Toggle Source Control")),
        Some("win.toggle-source-control"),
    );
    view_section.append(
        Some(&tr("Toggle Document Outline")),
        Some("win.toggle-outline"),
    );
    model.append_section(None, &view_section);

    let app_section = gio::Menu::new();
    app_section.append(Some(&tr("Keyboard Shortcuts")), Some("win.shortcuts"));
    app_section.append(Some(&tr("Settings")), Some("win.settings"));
    app_section.append(Some(&tr("About RuTex")), Some("win.about"));
    model.append_section(None, &app_section);

    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.set_has_arrow(true);
    popover.set_position(gtk::PositionType::Bottom);
    popover.connect_show(move |_| {
        sender.send_or_ignore(AppMsg::DismissModals);
    });

    PrimaryMenu {
        popover,
        recent_menu,
    }
}
