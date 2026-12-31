use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::i18n::tr;
use relm4::adw::prelude::*;
use relm4::gtk::{gio, glib};
use relm4::{ComponentSender, adw, gtk};
use sourceview5::prelude::*;

pub(super) fn initial_paned_position(width: i32, saved_position: i32) -> i32 {
    let max = (width - PANED_HANDLE_WIDTH).max(1);
    if saved_position > 0 {
        saved_position.clamp(1, max)
    } else {
        ((width - PANED_HANDLE_WIDTH).max(0) + 1) / 2
    }
}

pub(super) fn tex_file_filters() -> gio::ListStore {
    let filters = gio::ListStore::new::<gtk::FileFilter>();

    let tex_filter = gtk::FileFilter::new();
    tex_filter.set_name(Some(&tr("LaTeX Files (*.tex)")));
    tex_filter.add_pattern("*.tex");
    tex_filter.add_pattern("*.latex");
    tex_filter.add_pattern("*.ltx");
    filters.append(&tex_filter);

    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some(&tr("All Files")));
    all_filter.add_pattern("*");
    filters.append(&all_filter);

    filters
}

pub(super) fn entry_field(title: &str, entry: &gtk::Entry) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let label = gtk::Label::new(Some(title));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    label.set_halign(gtk::Align::Start);
    container.append(&label);
    container.append(entry);
    container
}

pub(super) fn schedule_file_load_tick(sender: ComponentSender<App>, generation: u64) {
    glib::idle_add_local_once(move || {
        sender.input(AppMsg::FileLoadTick(generation));
    });
}

pub(super) fn window_title(current_file: &Option<PathBuf>, is_dirty: bool) -> String {
    let name = current_file
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| tr("Untitled.tex"));

    if is_dirty {
        format!("• {name}")
    } else {
        name
    }
}

pub(super) fn cursor_synctex_position(buffer: &sourceview5::Buffer) -> (usize, usize) {
    let Some(mark) = buffer.mark("insert") else {
        return (1, 1);
    };
    let iter = buffer.iter_at_mark(&mark);
    let line = iter.line().max(0) as usize + 1;
    let mut line_start = iter;
    line_start.set_line_offset(0);
    let prefix = buffer.text(&line_start, &iter, true);
    (line, synctex_column_from_prefix(&prefix))
}

pub(super) fn synctex_column_from_prefix(prefix: &str) -> usize {
    prefix.len() + 1
}

pub(super) fn char_steps_for_byte_column(line: &str, column: usize) -> usize {
    let target = column.saturating_sub(1);
    let mut bytes = 0;
    let mut steps = 0;
    for ch in line.chars() {
        if bytes >= target {
            break;
        }
        bytes += ch.len_utf8();
        steps += 1;
    }
    steps
}

pub(super) fn cursor_line_col(buffer: &sourceview5::Buffer) -> (usize, usize) {
    let Some(mark) = buffer.mark("insert") else {
        return (1, 1);
    };
    let iter = buffer.iter_at_mark(&mark);
    (
        iter.line().max(0) as usize + 1,
        iter.line_offset().max(0) as usize + 1,
    )
}

pub(super) fn is_binary_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "svg"
                | "eps"
                | "bmp"
                | "ico"
                | "dvi"
                | "ps"
                | "zip"
                | "gz"
                | "tar"
                | "xz"
                | "7z"
        )
    )
}

pub(super) fn page_count_text(page_count: usize) -> String {
    match page_count {
        0 => String::new(),
        1 => "1 page".to_string(),
        n => format!("{n} pages"),
    }
}

pub(super) fn animate_panel<T: IsA<gtk::Widget>>(
    widget: &T,
    show: bool,
    rest_margin: i32,
    slot: &mut Option<adw::TimedAnimation>,
) {
    if show && widget.is_visible() && widget.opacity() >= 0.999 {
        widget.set_margin_bottom(rest_margin);
        return;
    }
    if !show && !widget.is_visible() {
        return;
    }

    if let Some(previous) = slot.take() {
        previous.pause();
    }

    let widget = widget.clone().upcast::<gtk::Widget>();
    if show {
        if !widget.is_visible() {
            widget.set_opacity(0.0);
            widget.set_margin_bottom(0);
        }
        widget.set_visible(true);
    }

    let from = widget.opacity().clamp(0.0, 1.0);
    let to = if show { 1.0 } else { 0.0 };
    let target_widget = widget.clone();
    let target = adw::CallbackAnimationTarget::new(move |value| {
        let value = value.clamp(0.0, 1.0);
        target_widget.set_opacity(value);
        target_widget.set_margin_bottom((value * rest_margin as f64).round() as i32);
    });

    let animation = adw::TimedAnimation::new(&widget, from, to, PANEL_ANIMATION_MS, target);
    animation.set_easing(if show {
        adw::Easing::EaseOutCubic
    } else {
        adw::Easing::EaseInCubic
    });
    let finish_widget = widget.clone();
    animation.connect_done(move |_| {
        if show {
            finish_widget.set_opacity(1.0);
            finish_widget.set_margin_bottom(rest_margin);
        } else {
            finish_widget.set_visible(false);
            finish_widget.set_opacity(0.0);
            finish_widget.set_margin_bottom(0);
        }
    });
    animation.play();
    *slot = Some(animation);
}

pub(super) fn animate_sidebar(
    widget: &gtk::Box,
    show: bool,
    rest_margin: i32,
    slot: &mut Option<adw::TimedAnimation>,
) {
    if show && widget.is_visible() && widget.opacity() >= 0.999 {
        widget.set_margin_start(rest_margin);
        return;
    }
    if !show && !widget.is_visible() {
        return;
    }

    if let Some(previous) = slot.take() {
        previous.pause();
    }

    if show {
        if !widget.is_visible() {
            widget.set_opacity(0.0);
            widget.set_margin_start(0);
        }
        widget.set_visible(true);
    }

    let from = widget.opacity().clamp(0.0, 1.0);
    let to = if show { 1.0 } else { 0.0 };
    let target_widget = widget.clone();
    let rest_margin = f64::from(rest_margin);
    let target = adw::CallbackAnimationTarget::new(move |value| {
        let value = value.clamp(0.0, 1.0);
        target_widget.set_opacity(value);
        target_widget.set_margin_start((value * rest_margin).round() as i32);
    });

    let animation = adw::TimedAnimation::new(widget, from, to, PANEL_ANIMATION_MS, target);
    animation.set_easing(if show {
        adw::Easing::EaseOutCubic
    } else {
        adw::Easing::EaseInCubic
    });
    let finish_widget = widget.clone();
    animation.connect_done(move |_| {
        if show {
            finish_widget.set_opacity(1.0);
            finish_widget.set_margin_start(rest_margin.round() as i32);
        } else {
            finish_widget.set_visible(false);
            finish_widget.set_opacity(0.0);
            finish_widget.set_margin_start(0);
        }
    });
    animation.play();
    *slot = Some(animation);
}

pub(super) fn make_git_button() -> gtk::ToggleButton {
    let button = gtk::ToggleButton::new();

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);

    let glyph = gtk::DrawingArea::new();
    glyph.set_content_width(16);
    glyph.set_content_height(16);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    glyph.set_draw_func(|area, cr, _width, height| {
        let color = area.color();
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        cr.set_line_width(1.6);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        let top = 3.0_f64;
        let bottom = height as f64 - 3.0;
        let stem_x = 5.0_f64;

        // Main branch.
        cr.move_to(stem_x, top);
        cr.line_to(stem_x, bottom);
        let _ = cr.stroke();

        // Side branch curving out from the main branch.
        cr.move_to(stem_x, 8.5);
        cr.curve_to(stem_x + 3.4, 8.5, 11.0, 7.6, 11.0, 5.0);
        let _ = cr.stroke();

        // Commit nodes.
        for (x, y) in [(stem_x, top), (stem_x, bottom), (11.0, 4.5)] {
            cr.arc(x, y, 1.7, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    });

    let label = gtk::Label::new(Some(&tr("git")));
    label.add_css_class("panel-pill-label");

    content.append(&glyph);
    content.append(&label);
    button.set_child(Some(&content));
    button
}

pub(super) fn read_file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

pub(super) fn file_mtime_is_newer(current: SystemTime, known: SystemTime) -> bool {
    current > known
}

pub(super) fn add_settings_switch(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    active: bool,
    on_change: impl Fn(bool) + 'static,
) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let toggle = gtk::Switch::builder()
        .active(active)
        .valign(gtk::Align::Center)
        .build();
    toggle.connect_active_notify(move |toggle| on_change(toggle.is_active()));
    row.add_suffix(&toggle);
    row.set_activatable_widget(Some(&toggle));
    group.add(&row);
}

pub(crate) fn load_editor_style_schemes() {
    let manager = sourceview5::StyleSchemeManager::default();
    let dev_styles =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/gtksourceview-5/styles");
    if dev_styles.is_dir() {
        manager.prepend_search_path(dev_styles.to_string_lossy().as_ref());
    }
    let installed_styles = std::env::current_exe().ok().and_then(|exe| {
        let bin_dir = exe.parent()?;
        let prefix = bin_dir.parent()?;
        let styles = prefix.join("share/gtksourceview-5/styles");
        styles.is_dir().then_some(styles)
    });
    if let Some(installed_styles) = installed_styles {
        manager.prepend_search_path(installed_styles.to_string_lossy().as_ref());
    }
}

pub(super) fn apply_editor_style_scheme(buffer: &sourceview5::Buffer, dark_editor: bool) {
    let schemes = sourceview5::StyleSchemeManager::default();
    let scheme = if dark_editor {
        schemes
            .scheme("rutex-gtk-dark")
            .or_else(|| schemes.scheme("Adwaita-dark"))
            .or_else(|| schemes.scheme("Adwaita"))
    } else {
        schemes
            .scheme("rutex-gtk-light")
            .or_else(|| schemes.scheme("Adwaita"))
    };
    buffer.set_style_scheme(scheme.as_ref());
}

impl App {
    pub(super) fn focus_editor(&self) {
        if let Some(view) = &self.source_view {
            view.grab_focus();
        }
    }

    pub(super) fn show_sidebar(&mut self, sender: &ComponentSender<Self>) {
        let _ = sender;
        if self.source_control_visible {
            self.hide_source_control();
        }
        self.sidebar_visible = true;
        animate_sidebar(
            &self.sidebar_box,
            true,
            SIDEBAR_EDGE_MARGIN,
            &mut self.sidebar_anim,
        );
    }

    pub(super) fn hide_sidebar(&mut self) {
        if !self.sidebar_visible {
            return;
        }
        self.sidebar_visible = false;
        animate_sidebar(
            &self.sidebar_box,
            false,
            SIDEBAR_EDGE_MARGIN,
            &mut self.sidebar_anim,
        );
        self.focus_editor();
    }

    pub(super) fn apply_editor_style_scheme(&self) {
        apply_editor_style_scheme(&self.buffer, self.dark_editor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn synctex_column_uses_utf8_bytes_and_handles_tabs() {
        assert_eq!(synctex_column_from_prefix(""), 1);
        assert_eq!(synctex_column_from_prefix("\té"), 4);
        assert_eq!(char_steps_for_byte_column("abc", 1), 0);
        assert_eq!(char_steps_for_byte_column("abc", 3), 2);
        assert_eq!(char_steps_for_byte_column("\té", 4), 2);
    }

    #[test]
    fn detects_external_file_changes() {
        let known = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        assert!(!file_mtime_is_newer(known, known));
        assert!(file_mtime_is_newer(known + Duration::from_secs(1), known));
        assert!(!file_mtime_is_newer(known - Duration::from_secs(1), known));
    }
}
