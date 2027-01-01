mod app;
mod diagnostics;
mod file_load;
mod file_ops;
mod file_tree;
mod find_bar;
mod i18n;
mod latex_completion;
mod menu;
mod open_queue;
mod outline;
mod pdf_preview;
mod persist;
mod project_index;
mod recovery;
mod selection_toolbar;
mod settings;
mod settings_dialog;
mod smooth_caret;
mod smooth_scroll;
mod source_control;
mod spellcheck;
mod style;
mod synctex;
mod wrap_width;

use app::App;
use i18n::tr;
use open_queue::enqueue_open_file;
use relm4::RelmApp;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use style::load_app_css;

use app::helpers::load_editor_style_schemes;

fn main() {
    if std::env::args().any(|arg| arg == "--check-i18n") {
        i18n::init();
        for message in ["Settings", "Open Folder", "Source Control"] {
            println!("{}", tr(message));
        }
        println!(
            "{}",
            i18n::tr_plural_count("{count} file", "{count} files", 2)
        );
        return;
    }
    let app = RelmApp::new("org.rutex.RuTex");
    let gapp = relm4::main_adw_application();
    gapp.set_flags(gio::ApplicationFlags::HANDLES_OPEN);
    gapp.connect_open(|app, files, _| {
        for file in files {
            if let Some(path) = file.path() {
                enqueue_open_file(path);
            }
        }
        app.activate();
    });
    relm4::main_adw_application().connect_startup(|_| {
        i18n::init();
        libspelling::init();
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_cursor_blink(false);
        }
        load_app_css();
        load_editor_style_schemes();
    });
    gtk::Window::set_default_icon_name("org.rutex.RuTex");
    app.run::<App>(());
}
