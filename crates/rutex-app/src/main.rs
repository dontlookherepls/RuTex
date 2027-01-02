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
mod safe_send;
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
use std::backtrace::Backtrace;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use style::load_app_css;

use app::helpers::load_editor_style_schemes;

fn crash_log_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("state"))
        })?;
    Some(base.join("rutex").join("crash-last.log"))
}

static CRASH_HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);

fn install_crash_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if CRASH_HOOK_ACTIVE.swap(true, Ordering::SeqCst) {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "RuTex: panic while reporting a panic suppressed");
            return;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| default_hook(info)));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let location = info
                .location()
                .map(|location| {
                    format!(
                        "{}:{}:{}",
                        location.file(),
                        location.line(),
                        location.column()
                    )
                })
                .unwrap_or_else(|| "unknown".to_string());
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic payload");
            let report = format!(
                "RuTex crash report\nlocation: {location}\nmessage: {message}\nbacktrace:\n{}\n",
                Backtrace::force_capture()
            );
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "{report}");
            drop(stderr);
            if let Some(path) = crash_log_path() {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(path, report);
            }
        }));
        CRASH_HOOK_ACTIVE.store(false, Ordering::SeqCst);
    }));
}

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
    install_crash_hook();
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
