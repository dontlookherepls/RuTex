use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, gio, glib};

use crate::i18n::tr;

const SELECTION_SETTLE_MS: u64 = 220;
const SELECTION_RELEASE_MS: u64 = 70;
const TOOLBAR_SPACING: i32 = 1;
const TOOLBAR_GAP: i32 = 6;
const TOOLBAR_EDGE_MARGIN: i32 = 6;

type ScheduleSync = Rc<dyn Fn(u64)>;

#[derive(Clone)]
struct SelectionToolbar {
    overlay: gtk::Overlay,
    popover: gtk::Popover,
    toolbar: gtk::Box,
    state: Rc<Cell<bool>>,
}

#[derive(Clone)]
pub struct SelectionToolbarHandle {
    toolbar: SelectionToolbar,
    suspended: Rc<Cell<bool>>,
    schedule_sync: ScheduleSync,
    context: ActionContext,
}

impl SelectionToolbarHandle {
    pub fn is_active(&self) -> bool {
        self.toolbar.state.get()
    }

    pub fn hide(&self) -> bool {
        let active = self.toolbar.state.get();
        if active {
            self.toolbar.hide();
        }
        active
    }

    pub fn toggle_bold(&self) {
        self.context
            .run_action(|buffer| toggle_latex_to_selection(buffer, r"\textbf{", "}"));
    }

    pub fn toggle_italic(&self) {
        self.context
            .run_action(|buffer| toggle_latex_to_selection(buffer, r"\textit{", "}"));
    }

    pub fn toggle_underline(&self) {
        self.context
            .run_action(|buffer| toggle_latex_to_selection(buffer, r"\underline{", "}"));
    }

    pub fn set_transitioning(&self, transitioning: bool) {
        self.suspended.set(transitioning);
        if transitioning {
            self.toolbar.hide();
        } else {
            (self.schedule_sync)(0);
        }
    }
}

pub fn install_selection_toolbar(
    overlay: &gtk::Overlay,
    view: &sourceview5::View,
    buffer: &sourceview5::Buffer,
) -> SelectionToolbarHandle {
    let toolbar = SelectionToolbar::new(overlay);
    let pressed = Rc::new(Cell::new(false));
    let applying_action = Rc::new(Cell::new(false));
    let suspended = Rc::new(Cell::new(false));
    let sync_generation = Rc::new(Cell::new(0u64));

    let schedule_sync: ScheduleSync = {
        let toolbar = toolbar.clone();
        let view = view.downgrade();
        let buffer = buffer.downgrade();
        let suspended = Rc::clone(&suspended);
        let sync_generation = Rc::clone(&sync_generation);
        Rc::new(move |delay_ms: u64| {
            if suspended.get() {
                return;
            }
            let generation = sync_generation.get().wrapping_add(1);
            sync_generation.set(generation);
            let toolbar = toolbar.clone();
            let view = view.clone();
            let buffer = buffer.clone();
            let idle_suspended = Rc::clone(&suspended);
            let idle_generation = Rc::clone(&sync_generation);
            glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
                if idle_suspended.get() || idle_generation.get() != generation {
                    return;
                }
                glib::idle_add_local_once(move || {
                    if idle_suspended.get() || idle_generation.get() != generation {
                        return;
                    }
                    let (Some(view), Some(buffer)) = (view.upgrade(), buffer.upgrade()) else {
                        return;
                    };
                    toolbar.sync_selection(&view, &buffer);
                });
            });
        })
    };

    let context = ActionContext {
        view: view.downgrade(),
        buffer: buffer.clone(),
        applying_action: Rc::clone(&applying_action),
        schedule_sync: Rc::clone(&schedule_sync),
    };
    toolbar.populate_buttons(context.clone());

    let mark_schedule = Rc::clone(&schedule_sync);
    let mark_pressed = Rc::clone(&pressed);
    let mark_toolbar = toolbar.clone();
    let mark_applying = Rc::clone(&applying_action);
    buffer.connect_mark_set(move |buffer, _, _| {
        if mark_applying.get() {
            return;
        }
        if buffer.selection_bounds().is_none() {
            mark_toolbar.hide();
            return;
        }
        if !mark_pressed.get() {
            mark_schedule(SELECTION_SETTLE_MS);
        }
    });

    let changed_toolbar = toolbar.clone();
    let changed_applying = Rc::clone(&applying_action);
    buffer.connect_changed(move |buffer| {
        if changed_applying.get() {
            return;
        }
        if buffer.selection_bounds().is_none() {
            changed_toolbar.hide();
        }
    });

    let press_toolbar = toolbar.clone();
    let release_schedule = Rc::clone(&schedule_sync);
    let press_pressed = Rc::clone(&pressed);
    let release_pressed = Rc::clone(&pressed);
    let mouse_controller = gtk::EventControllerLegacy::new();
    mouse_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    mouse_controller.connect_event(move |_, event| {
        if let Some(button) = event.downcast_ref::<gdk::ButtonEvent>()
            && button.button() == 1
        {
            match button.event_type() {
                gdk::EventType::ButtonPress => {
                    press_pressed.set(true);
                    press_toolbar.hide();
                }
                gdk::EventType::ButtonRelease => {
                    release_pressed.set(false);
                    release_schedule(SELECTION_RELEASE_MS);
                }
                _ => {}
            }
        }
        glib::Propagation::Proceed
    });
    view.add_controller(mouse_controller);

    let blur_toolbar = toolbar.clone();
    view.connect_has_focus_notify(move |view| {
        if !view.has_focus() && !blur_toolbar.focus_is_inside_toolbar() {
            blur_toolbar.hide();
        }
    });

    let focus_toolbar = toolbar.clone();
    let map_view = view.downgrade();
    let map_buffer = buffer.downgrade();
    view.connect_map(move |_| {
        let toolbar = focus_toolbar.clone();
        let view = map_view.clone();
        let buffer = map_buffer.clone();
        glib::idle_add_local_once(move || {
            let (Some(view), Some(buffer)) = (view.upgrade(), buffer.upgrade()) else {
                return;
            };
            toolbar.sync_selection(&view, &buffer);
        });
    });

    let resize_schedule = Rc::clone(&schedule_sync);
    view.connect_notify_local(Some("width"), move |_, _| resize_schedule(0));
    let resize_schedule = Rc::clone(&schedule_sync);
    view.connect_notify_local(Some("height"), move |_, _| resize_schedule(0));
    let resize_schedule = Rc::clone(&schedule_sync);
    overlay.connect_notify_local(Some("width"), move |_, _| resize_schedule(0));
    let resize_schedule = Rc::clone(&schedule_sync);
    overlay.connect_notify_local(Some("height"), move |_, _| resize_schedule(0));
    if let Some(scrolled) = view
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
    {
        let scroll_schedule = Rc::clone(&schedule_sync);
        scrolled
            .vadjustment()
            .connect_value_changed(move |_| scroll_schedule(0));
        let scroll_schedule = Rc::clone(&schedule_sync);
        scrolled
            .hadjustment()
            .connect_value_changed(move |_| scroll_schedule(0));
    }

    SelectionToolbarHandle {
        toolbar,
        suspended,
        schedule_sync,
        context,
    }
}

impl SelectionToolbar {
    fn focus_is_inside_toolbar(&self) -> bool {
        let Some(root) = self.toolbar.root() else {
            return false;
        };
        let Ok(window) = root.downcast::<gtk::Window>() else {
            return false;
        };
        let Some(focus) = gtk::prelude::GtkWindowExt::focus(&window) else {
            return false;
        };
        let mut current = Some(focus);
        while let Some(widget) = current {
            if widget == self.toolbar {
                return true;
            }
            current = widget.parent();
        }
        false
    }

    fn new(overlay: &gtk::Overlay) -> Self {
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, TOOLBAR_SPACING);
        toolbar.add_css_class("selection-toolbar");

        let popover = gtk::Popover::new();
        popover.add_css_class("selection-toolbar-popover");
        popover.set_autohide(false);
        popover.set_focusable(false);
        popover.set_has_arrow(false);
        popover.set_child(Some(&toolbar));
        popover.set_parent(overlay);

        Self {
            overlay: overlay.clone(),
            popover,
            toolbar,
            state: Rc::new(Cell::new(false)),
        }
    }

    fn populate_buttons(&self, context: ActionContext) {
        add_glyph_toolbar_button(
            &self.toolbar,
            ToolbarGlyph::Bold,
            &tr("Bold"),
            &tr("Toggle bold (\\textbf{…})"),
            r"\textbf{",
            "}",
            &context,
        );
        add_glyph_toolbar_button(
            &self.toolbar,
            ToolbarGlyph::Italic,
            &tr("Italic"),
            &tr("Toggle italic (\\textit{…})"),
            r"\textit{",
            "}",
            &context,
        );
        add_glyph_toolbar_button(
            &self.toolbar,
            ToolbarGlyph::Underline,
            &tr("Underline"),
            &tr("Toggle underline (\\underline{…})"),
            r"\underline{",
            "}",
            &context,
        );

        let separator = gtk::Separator::new(gtk::Orientation::Vertical);
        separator.add_css_class("selection-toolbar-separator");
        self.toolbar.append(&separator);

        add_symbolic_toolbar_button(
            &self.toolbar,
            "insert-link-symbolic",
            &tr("Insert link"),
            &tr("Wrap selection in \\href{URL}{…}"),
            r"\href{URL}{",
            "}",
            &context,
        );
        add_image_toolbar_button(&self.toolbar, &context);
    }

    fn sync_selection(&self, view: &sourceview5::View, buffer: &sourceview5::Buffer) {
        if !view.is_mapped() {
            self.hide();
            return;
        }
        let Some((start, end)) = buffer.selection_bounds() else {
            self.hide();
            return;
        };
        let Some(insert_mark) = buffer.mark("insert") else {
            self.hide();
            return;
        };
        let active = buffer.iter_at_mark(&insert_mark);
        let start_location = view.iter_location(&start);
        let end_location = view.iter_location(&end);
        let active_location = view.iter_location(&active);
        let spans_visual_lines =
            start.line() != end.line() || start_location.y() != end_location.y();
        let anchor = active_selection_rect(
            &start_location,
            &end_location,
            &active_location,
            spans_visual_lines,
        );
        let (x, y) =
            view.buffer_to_window_coords(gtk::TextWindowType::Widget, anchor.x(), anchor.y());
        let (right, bottom) = view.buffer_to_window_coords(
            gtk::TextWindowType::Widget,
            anchor.x() + anchor.width(),
            anchor.y() + anchor.height(),
        );
        let rect = gdk::Rectangle::new(x, y, (right - x).max(1), (bottom - y).max(1));
        if rect.y() + rect.height() < 0
            || rect.y() > view.height()
            || rect.x() + rect.width() < 0
            || rect.x() > view.width()
        {
            self.hide();
            return;
        }
        self.show_at(view, rect);
    }

    fn popover_placement(
        &self,
        view: &sourceview5::View,
        rect: &gdk::Rectangle,
    ) -> Option<(gdk::Rectangle, gtk::PositionType)> {
        let (_, toolbar_w, _, _) = self.toolbar.measure(gtk::Orientation::Horizontal, -1);
        let (_, toolbar_h, _, _) = self.toolbar.measure(gtk::Orientation::Vertical, toolbar_w);
        let viewport_w = self.overlay.width();
        let viewport_h = self.overlay.height();
        if viewport_w <= 0 || viewport_h <= 0 || toolbar_w <= 0 || toolbar_h <= 0 {
            return None;
        }

        let top_left = view.compute_point(
            &self.overlay,
            &gtk::graphene::Point::new(rect.x() as f32, rect.y() as f32),
        )?;
        let bottom_right = view.compute_point(
            &self.overlay,
            &gtk::graphene::Point::new(
                (rect.x() + rect.width()) as f32,
                (rect.y() + rect.height()) as f32,
            ),
        )?;
        let selection = gdk::Rectangle::new(
            top_left.x().round() as i32,
            top_left.y().round() as i32,
            (bottom_right.x() - top_left.x()).round().max(1.0) as i32,
            (bottom_right.y() - top_left.y()).round().max(1.0) as i32,
        );
        Some(toolbar_popover_placement(
            &selection,
            (viewport_w, viewport_h),
            (toolbar_w, toolbar_h),
        ))
    }

    fn show_at(&self, view: &sourceview5::View, rect: gdk::Rectangle) {
        let Some((pointing_to, position)) = self.popover_placement(view, &rect) else {
            self.hide();
            return;
        };
        self.popover.set_position(position);
        self.popover.set_offset(
            0,
            match position {
                gtk::PositionType::Top => -TOOLBAR_GAP,
                _ => TOOLBAR_GAP,
            },
        );
        self.popover.set_pointing_to(Some(&pointing_to));
        self.state.set(true);
        if !self.popover.is_visible() {
            self.popover.popup();
        }
    }

    fn hide(&self) {
        if !self.state.replace(false) {
            return;
        }
        self.popover.popdown();
    }
}

fn active_selection_rect(
    start: &gdk::Rectangle,
    end: &gdk::Rectangle,
    active: &gdk::Rectangle,
    spans_visual_lines: bool,
) -> gdk::Rectangle {
    if spans_visual_lines {
        return gdk::Rectangle::new(
            active.x(),
            active.y(),
            active.width().max(1),
            active.height().max(1),
        );
    }
    let left = start.x().min(end.x());
    let right = (start.x() + start.width()).max(end.x() + end.width());
    let top = start.y().min(end.y());
    let bottom = (start.y() + start.height()).max(end.y() + end.height());
    gdk::Rectangle::new(left, top, (right - left).max(1), (bottom - top).max(1))
}

fn toolbar_popover_placement(
    selection: &gdk::Rectangle,
    viewport: (i32, i32),
    toolbar: (i32, i32),
) -> (gdk::Rectangle, gtk::PositionType) {
    let (viewport_width, viewport_height) = viewport;
    let (_, toolbar_height) = toolbar;
    let above = selection.y() - TOOLBAR_GAP - TOOLBAR_EDGE_MARGIN;
    let below =
        viewport_height - selection.y() - selection.height() - TOOLBAR_GAP - TOOLBAR_EDGE_MARGIN;
    let position = if above >= toolbar_height || above >= below {
        gtk::PositionType::Top
    } else {
        gtk::PositionType::Bottom
    };
    let x = (selection.x() + selection.width() / 2).clamp(0, viewport_width.saturating_sub(1));
    let y = match position {
        gtk::PositionType::Top => selection.y(),
        _ => selection.y() + selection.height(),
    }
    .clamp(0, viewport_height.saturating_sub(1));
    (gdk::Rectangle::new(x, y, 1, 1), position)
}

#[derive(Clone, Copy)]
enum ToolbarGlyph {
    Bold,
    Italic,
    Underline,
}

impl ToolbarGlyph {
    fn markup(self) -> &'static str {
        match self {
            Self::Bold => "<b>B</b>",
            Self::Italic => r#"<span font_family="serif" style="italic" weight="600">I</span>"#,
            Self::Underline => "<u>U</u>",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            Self::Bold => "selection-toolbar-glyph-bold",
            Self::Italic => "selection-toolbar-glyph-italic",
            Self::Underline => "selection-toolbar-glyph-underline",
        }
    }
}

#[derive(Clone)]
struct ActionContext {
    view: glib::WeakRef<sourceview5::View>,
    buffer: sourceview5::Buffer,
    applying_action: Rc<Cell<bool>>,
    schedule_sync: ScheduleSync,
}

impl ActionContext {
    fn run_action(&self, action: impl FnOnce(&sourceview5::Buffer) -> bool) {
        self.applying_action.set(true);
        let applied = action(&self.buffer);
        self.applying_action.set(false);
        if applied {
            if let Some(view) = self.view.upgrade() {
                view.grab_focus();
            }
            (self.schedule_sync)(0);
        }
    }
}

fn make_toolbar_button(
    child: &impl IsA<gtk::Widget>,
    accessible_label: &str,
    tooltip: &str,
) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(child));
    button.add_css_class("flat");
    button.set_can_focus(true);
    button.set_focus_on_click(false);
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(accessible_label)]);
    button
}

fn add_glyph_toolbar_button(
    toolbar: &gtk::Box,
    glyph: ToolbarGlyph,
    accessible_label: &str,
    tooltip: &str,
    prefix: &'static str,
    suffix: &'static str,
    context: &ActionContext,
) {
    let label = gtk::Label::new(None);
    label.set_markup(glyph.markup());
    label.add_css_class("selection-toolbar-glyph");
    label.add_css_class(glyph.css_class());
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::Center);
    let button = make_toolbar_button(&label, accessible_label, tooltip);
    let context = context.clone();
    button.connect_clicked(move |_| {
        context.run_action(|buffer| toggle_latex_to_selection(buffer, prefix, suffix));
    });
    toolbar.append(&button);
}

fn add_symbolic_toolbar_button(
    toolbar: &gtk::Box,
    icon_name: &str,
    accessible_label: &str,
    tooltip: &str,
    prefix: &'static str,
    suffix: &'static str,
    context: &ActionContext,
) {
    let image = gtk::Image::from_icon_name(icon_name);
    image.set_pixel_size(15);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    image.add_css_class("selection-toolbar-icon");
    let button = make_toolbar_button(&image, accessible_label, tooltip);
    let context = context.clone();
    button.connect_clicked(move |_| {
        context.run_action(|buffer| apply_latex_to_selection(buffer, prefix, suffix));
    });
    toolbar.append(&button);
}

#[derive(Debug, PartialEq, Eq)]
enum TogglePlan<'a> {
    Wrap,
    UnwrapSelected(&'a str),
    UnwrapNeighbors,
}

fn plan_toggle<'a>(
    selected: &'a str,
    preceding: &str,
    following: &str,
    prefix: &str,
    suffix: &str,
) -> TogglePlan<'a> {
    if !selected.is_empty()
        && let Some(inner) = selected
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
    {
        return TogglePlan::UnwrapSelected(inner);
    }
    if !selected.is_empty() && preceding == prefix && following == suffix {
        return TogglePlan::UnwrapNeighbors;
    }
    TogglePlan::Wrap
}

fn toggle_latex_to_selection(buffer: &sourceview5::Buffer, prefix: &str, suffix: &str) -> bool {
    let Some((start, end)) = buffer.selection_bounds() else {
        return false;
    };
    if start.offset() == end.offset() {
        return apply_latex_to_selection(buffer, prefix, suffix);
    }
    let selected = buffer.text(&start, &end, true);
    let prefix_chars = prefix.chars().count() as i32;
    let suffix_chars = suffix.chars().count() as i32;
    let before_start = (start.offset() - prefix_chars).max(0);
    let preceding = if start.offset() >= prefix_chars {
        let before_begin = buffer.iter_at_offset(before_start);
        let before_end = buffer.iter_at_offset(start.offset());
        buffer.text(&before_begin, &before_end, true).to_string()
    } else {
        String::new()
    };
    let total = buffer.char_count();
    let after_end = (end.offset() + suffix_chars).min(total);
    let following = if after_end > end.offset() {
        let after_begin = buffer.iter_at_offset(end.offset());
        let after_end_iter = buffer.iter_at_offset(after_end);
        buffer.text(&after_begin, &after_end_iter, true).to_string()
    } else {
        String::new()
    };

    match plan_toggle(&selected, &preceding, &following, prefix, suffix) {
        TogglePlan::Wrap => apply_latex_to_selection(buffer, prefix, suffix),
        TogglePlan::UnwrapSelected(inner) => {
            let inner_chars = inner.chars().count() as i32;
            apply_wrapped_replacement(buffer, start.offset(), Some((start, end)), inner);
            select_or_place_cursor(buffer, start.offset(), inner_chars);
            true
        }
        TogglePlan::UnwrapNeighbors => {
            let selected_chars = selected.chars().count() as i32;
            let replace_start = buffer.iter_at_offset(before_start);
            let replace_end = buffer.iter_at_offset(end.offset() + suffix_chars);
            apply_wrapped_replacement(
                buffer,
                before_start,
                Some((replace_start, replace_end)),
                &selected,
            );
            select_or_place_cursor(buffer, before_start, selected_chars);
            true
        }
    }
}

fn apply_wrapped_replacement(
    buffer: &sourceview5::Buffer,
    base_offset: i32,
    selection: Option<(gtk::TextIter, gtk::TextIter)>,
    replacement: &str,
) {
    replace_at(buffer, base_offset, selection, replacement);
}

fn select_or_place_cursor(buffer: &sourceview5::Buffer, base_offset: i32, chars: i32) {
    if chars > 0 {
        let inner_start = buffer.iter_at_offset(base_offset);
        let inner_end = buffer.iter_at_offset(base_offset + chars);
        buffer.select_range(&inner_start, &inner_end);
    } else {
        let inner = buffer.iter_at_offset(base_offset);
        buffer.place_cursor(&inner);
    }
}

fn apply_latex_to_selection(buffer: &sourceview5::Buffer, prefix: &str, suffix: &str) -> bool {
    let Some((start, end)) = buffer.selection_bounds() else {
        return false;
    };
    let selected = buffer.text(&start, &end, true);
    let selected_chars = selected.chars().count() as i32;
    let prefix_chars = prefix.chars().count() as i32;
    let base_offset = start.offset();
    let replacement = latex_wrap(prefix, &selected, suffix);
    replace_at(buffer, base_offset, Some((start, end)), &replacement);
    select_or_place_cursor(buffer, base_offset + prefix_chars, selected_chars);
    true
}

fn replace_at(
    buffer: &sourceview5::Buffer,
    base_offset: i32,
    selection: Option<(gtk::TextIter, gtk::TextIter)>,
    replacement: &str,
) {
    buffer.begin_user_action();
    if let Some((mut start, mut end)) = selection {
        buffer.delete(&mut start, &mut end);
    }
    let mut insert = buffer.iter_at_offset(base_offset);
    buffer.insert(&mut insert, replacement);
    buffer.end_user_action();
}

fn add_image_toolbar_button(toolbar: &gtk::Box, context: &ActionContext) {
    let image = gtk::Image::from_icon_name("image-x-generic-symbolic");
    image.set_pixel_size(15);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    image.add_css_class("selection-toolbar-icon");
    let button = make_toolbar_button(
        &image,
        &tr("Insert image"),
        &tr("Insert image (\\includegraphics{…})"),
    );

    let context = context.clone();
    button.connect_clicked(move |_| {
        let Some(parent) = context
            .view
            .upgrade()
            .and_then(|view| view.root())
            .and_then(|root| root.downcast::<gtk::Window>().ok())
        else {
            return;
        };
        let dialog = gtk::FileDialog::builder()
            .title(tr("Insert Image"))
            .modal(true)
            .filters(&image_file_filters())
            .build();
        let context = context.clone();
        dialog.open(Some(&parent), gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else {
                return;
            };
            let Some(path) = file.path() else {
                return;
            };
            let path = path.display().to_string();
            let prefix = r"\includegraphics{";
            let replacement = latex_wrap(prefix, &path, "}");
            let prefix_chars = prefix.chars().count() as i32;
            let path_chars = path.chars().count() as i32;
            context.run_action(|buffer| {
                let (base_offset, selection) = if let Some((start, end)) = buffer.selection_bounds()
                {
                    (start.offset(), Some((start, end)))
                } else {
                    let Some(mark) = buffer.mark("insert") else {
                        return false;
                    };
                    let insert = buffer.iter_at_mark(&mark);
                    (insert.offset(), None)
                };
                replace_at(buffer, base_offset, selection, &replacement);
                let inner_start = buffer.iter_at_offset(base_offset + prefix_chars);
                let inner_end = buffer.iter_at_offset(base_offset + prefix_chars + path_chars);
                buffer.select_range(&inner_start, &inner_end);
                true
            });
        });
    });
    toolbar.append(&button);
}

fn image_file_filters() -> gio::ListStore {
    let filters = gio::ListStore::new::<gtk::FileFilter>();

    let image_filter = gtk::FileFilter::new();
    image_filter.set_name(Some(&tr("Image Files")));
    for pattern in ["*.png", "*.jpg", "*.jpeg", "*.svg", "*.pdf", "*.eps"] {
        image_filter.add_pattern(pattern);
    }
    filters.append(&image_filter);

    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some(&tr("All Files")));
    all_filter.add_pattern("*");
    filters.append(&all_filter);
    filters
}

fn latex_wrap(prefix: &str, selected: &str, suffix: &str) -> String {
    format!("{prefix}{selected}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_actions_wrap_selection_with_latex() {
        assert_eq!(latex_wrap(r"\textbf{", "text", "}"), r"\textbf{text}");
        assert_eq!(latex_wrap(r"\textit{", "text", "}"), r"\textit{text}");
        assert_eq!(latex_wrap(r"\underline{", "text", "}"), r"\underline{text}");
        assert_eq!(latex_wrap(r"\href{URL}{", "text", "}"), r"\href{URL}{text}");
        assert_eq!(
            latex_wrap(r"\includegraphics{", "image.png", "}"),
            r"\includegraphics{image.png}"
        );
    }

    #[test]
    fn toolbar_toggle_unwraps_exact_wrappers() {
        assert_eq!(
            plan_toggle(r"\textbf{ciao}", "", "", r"\textbf{", "}"),
            TogglePlan::UnwrapSelected("ciao")
        );
        assert_eq!(
            plan_toggle("ciao", r"\textbf{", "}", r"\textbf{", "}"),
            TogglePlan::UnwrapNeighbors
        );
        assert_eq!(
            plan_toggle("ciao", "", "", r"\textbf{", "}"),
            TogglePlan::Wrap
        );
        assert_eq!(
            plan_toggle("", r"\textbf{", "}", r"\textbf{", "}"),
            TogglePlan::Wrap
        );
        assert_eq!(
            plan_toggle(r"\textbf{x}", r"\textbf{", "}", r"\textbf{", "}"),
            TogglePlan::UnwrapSelected("x")
        );
    }

    #[test]
    fn single_line_selection_uses_the_union_of_both_endpoints() {
        let start = gdk::Rectangle::new(120, 40, 1, 20);
        let end = gdk::Rectangle::new(220, 40, 1, 20);
        let active = end;
        assert_eq!(
            active_selection_rect(&start, &end, &active, false),
            gdk::Rectangle::new(120, 40, 101, 20)
        );
    }

    #[test]
    fn multiline_selection_anchors_to_the_active_endpoint() {
        let start = gdk::Rectangle::new(12, 40, 1, 20);
        let end = gdk::Rectangle::new(340, 180, 1, 20);
        let active = end;
        assert_eq!(
            active_selection_rect(&start, &end, &active, true),
            gdk::Rectangle::new(340, 180, 1, 20)
        );
    }

    #[test]
    fn toolbar_popover_prefers_above_selection_when_space_allows() {
        let selection = gdk::Rectangle::new(160, 140, 80, 20);
        assert_eq!(
            toolbar_popover_placement(&selection, (500, 400), (120, 32)),
            (gdk::Rectangle::new(200, 140, 1, 1), gtk::PositionType::Top)
        );
    }

    #[test]
    fn toolbar_popover_moves_below_when_there_is_no_room_above() {
        let selection = gdk::Rectangle::new(160, 8, 80, 20);
        assert_eq!(
            toolbar_popover_placement(&selection, (500, 400), (120, 32)),
            (
                gdk::Rectangle::new(200, 28, 1, 1),
                gtk::PositionType::Bottom
            )
        );
    }

    #[test]
    fn toolbar_popover_anchor_is_clamped_to_viewport() {
        let left_top = gdk::Rectangle::new(-40, -30, 10, 10);
        assert_eq!(
            toolbar_popover_placement(&left_top, (200, 120), (80, 28)),
            (gdk::Rectangle::new(0, 0, 1, 1), gtk::PositionType::Bottom)
        );

        let right_bottom = gdk::Rectangle::new(195, 200, 10, 10);
        assert_eq!(
            toolbar_popover_placement(&right_bottom, (200, 120), (80, 28)),
            (gdk::Rectangle::new(199, 119, 1, 1), gtk::PositionType::Top)
        );
    }

    #[test]
    fn toolbar_popover_anchors_in_viewports_smaller_than_its_preferred_size() {
        let selection = gdk::Rectangle::new(0, 0, 4, 4);
        assert_eq!(
            toolbar_popover_placement(&selection, (40, 20), (80, 28)),
            (gdk::Rectangle::new(2, 4, 1, 1), gtk::PositionType::Bottom)
        );
    }
}
