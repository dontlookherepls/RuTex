use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, gio, glib};

use crate::app::helpers::animations_enabled;
use crate::i18n::tr;

const SHOW_DURATION_MS: u64 = 150;
const HIDE_DURATION_MS: u64 = 110;
const FADE_TICK_MS: u64 = 16;
const SELECTION_SETTLE_MS: u64 = 220;
const SELECTION_RELEASE_MS: u64 = 70;
const TOOLBAR_SPACING: i32 = 1;
const TOOLBAR_GAP: i32 = 6;
const TOOLBAR_EDGE_MARGIN: i32 = 6;

type ScheduleSync = Rc<dyn Fn(u64)>;

#[derive(Default)]
struct ToolbarAnimationState {
    animation_source: Option<glib::SourceId>,
    generation: u64,
    visible: bool,
    hiding: bool,
}

#[derive(Clone)]
struct SelectionToolbar {
    overlay: gtk::Overlay,
    toolbar: gtk::Box,
    state: Rc<RefCell<ToolbarAnimationState>>,
}

#[derive(Clone)]
pub struct SelectionToolbarHandle {
    toolbar: SelectionToolbar,
}

impl SelectionToolbarHandle {
    pub fn hide(&self) -> bool {
        let active = {
            let state = self.toolbar.state.borrow();
            state.visible || state.hiding
        };
        if active {
            self.toolbar.hide();
        }
        active
    }
}

pub fn install_selection_toolbar(
    overlay: &gtk::Overlay,
    view: &sourceview5::View,
    buffer: &sourceview5::Buffer,
) -> SelectionToolbarHandle {
    let toolbar = SelectionToolbar::new(overlay);
    let timeout_slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let pressed = Rc::new(Cell::new(false));
    let applying_action = Rc::new(Cell::new(false));

    let schedule_sync: ScheduleSync = {
        let toolbar = toolbar.clone();
        let view = view.downgrade();
        let buffer = buffer.downgrade();
        let timeout_slot = Rc::clone(&timeout_slot);
        Rc::new(move |delay_ms: u64| {
            if let Some(previous) = timeout_slot.borrow_mut().take() {
                previous.remove();
            }
            let toolbar = toolbar.clone();
            let view = view.clone();
            let buffer = buffer.clone();
            let timeout_slot = Rc::clone(&timeout_slot);
            let callback_slot = Rc::clone(&timeout_slot);
            let source = glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
                callback_slot.borrow_mut().take();
                let (Some(view), Some(buffer)) = (view.upgrade(), buffer.upgrade()) else {
                    return;
                };
                toolbar.sync_selection(&view, &buffer);
            });
            *timeout_slot.borrow_mut() = Some(source);
        })
    };

    toolbar.populate_buttons(
        view,
        buffer,
        Rc::clone(&applying_action),
        Rc::clone(&schedule_sync),
    );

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

    SelectionToolbarHandle { toolbar }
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
        toolbar.set_halign(gtk::Align::Start);
        toolbar.set_valign(gtk::Align::Start);
        toolbar.set_visible(false);
        toolbar.set_can_target(false);
        overlay.add_overlay(&toolbar);

        Self {
            overlay: overlay.clone(),
            toolbar,
            state: Rc::new(RefCell::new(ToolbarAnimationState::default())),
        }
    }

    fn populate_buttons(
        &self,
        view: &sourceview5::View,
        buffer: &sourceview5::Buffer,
        applying_action: Rc<Cell<bool>>,
        schedule_sync: ScheduleSync,
    ) {
        let context = ActionContext {
            view: view.downgrade(),
            buffer: buffer.clone(),
            applying_action,
            schedule_sync,
        };
        add_glyph_toolbar_button(
            &self.toolbar,
            ToolbarGlyph::Bold,
            &tr("Bold"),
            &tr("Wrap selection in \\textbf{…}"),
            r"\textbf{",
            "}",
            &context,
        );
        add_glyph_toolbar_button(
            &self.toolbar,
            ToolbarGlyph::Italic,
            &tr("Italic"),
            &tr("Wrap selection in \\textit{…}"),
            r"\textit{",
            "}",
            &context,
        );
        add_glyph_toolbar_button(
            &self.toolbar,
            ToolbarGlyph::Underline,
            &tr("Underline"),
            &tr("Wrap selection in \\underline{…}"),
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
        let Some((_start, end)) = buffer.selection_bounds() else {
            self.hide();
            return;
        };
        let location = view.iter_location(&end);
        let (x, y) =
            view.buffer_to_window_coords(gtk::TextWindowType::Widget, location.x(), location.y());
        let rect = gdk::Rectangle::new(x, y, location.width().max(1), location.height().max(1));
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

    fn toolbar_position(
        &self,
        view: &sourceview5::View,
        rect: &gdk::Rectangle,
    ) -> Option<(i32, i32)> {
        let (_, toolbar_w, _, _) = self.toolbar.measure(gtk::Orientation::Horizontal, -1);
        let (_, toolbar_h, _, _) = self.toolbar.measure(gtk::Orientation::Vertical, toolbar_w);
        let overlay_w = self.overlay.width();
        let overlay_h = self.overlay.height();
        if overlay_w <= 0 || overlay_h <= 0 || toolbar_w <= 0 || toolbar_h <= 0 {
            return None;
        }
        let point = view.compute_point(
            &self.overlay,
            &gtk::graphene::Point::new(rect.x() as f32, rect.y() as f32),
        )?;
        let max_x = (overlay_w - toolbar_w - TOOLBAR_EDGE_MARGIN).max(TOOLBAR_EDGE_MARGIN);
        let max_y = (overlay_h - toolbar_h - TOOLBAR_EDGE_MARGIN).max(TOOLBAR_EDGE_MARGIN);
        let x = ((point.x() as i32 + rect.width() / 2) - toolbar_w / 2)
            .clamp(TOOLBAR_EDGE_MARGIN, max_x);
        let above = point.y() as i32 - toolbar_h - TOOLBAR_GAP;
        let y = if above >= TOOLBAR_EDGE_MARGIN {
            above.min(max_y)
        } else {
            (point.y() as i32 + rect.height() + TOOLBAR_GAP).clamp(TOOLBAR_EDGE_MARGIN, max_y)
        };
        Some((x, y))
    }

    fn apply_position(&self, (x, y): (i32, i32)) {
        self.toolbar.set_margin_start(x);
        self.toolbar.set_margin_top(y);
    }

    fn show_at(&self, view: &sourceview5::View, rect: gdk::Rectangle) {
        if self.state.borrow().visible && !self.state.borrow().hiding && self.toolbar.is_visible() {
            if let Some(position) = self.toolbar_position(view, &rect) {
                self.apply_position(position);
            }
            return;
        }

        let was_visible = self.toolbar.is_visible();
        let from = if was_visible {
            self.toolbar.opacity()
        } else {
            self.set_progress(0.0);
            0.0
        };
        self.toolbar.set_visible(true);
        self.toolbar.set_can_target(true);
        let Some(position) = self.toolbar_position(view, &rect) else {
            self.toolbar.set_can_target(false);
            self.toolbar.set_visible(false);
            return;
        };
        self.apply_position(position);

        let generation = {
            let mut state = self.state.borrow_mut();
            state.visible = true;
            state.hiding = false;
            state.generation = state.generation.wrapping_add(1);
            if let Some(previous) = state.animation_source.take() {
                previous.remove();
            }
            state.generation
        };

        if !animations_enabled() {
            self.set_progress(1.0);
            return;
        }

        self.start_fade(from, 1.0, SHOW_DURATION_MS, generation, false);
    }

    fn hide(&self) {
        let generation = {
            let mut state = self.state.borrow_mut();
            if !state.visible || state.hiding {
                return;
            }
            if !self.toolbar.is_visible() {
                state.visible = false;
                state.hiding = false;
                return;
            }

            if !animations_enabled() {
                state.visible = false;
                state.hiding = false;
                state.generation = state.generation.wrapping_add(1);
                if let Some(previous) = state.animation_source.take() {
                    previous.remove();
                }
                drop(state);
                self.set_progress(0.0);
                self.toolbar.set_can_target(false);
                self.toolbar.set_visible(false);
                return;
            }

            state.hiding = true;
            state.generation = state.generation.wrapping_add(1);
            if let Some(previous) = state.animation_source.take() {
                previous.remove();
            }
            state.generation
        };

        let from = self.toolbar.opacity().clamp(0.0, 1.0);
        self.start_fade(from, 0.0, HIDE_DURATION_MS, generation, true);
    }

    fn start_fade(
        &self,
        from: f64,
        to: f64,
        duration_ms: u64,
        generation: u64,
        hide_on_done: bool,
    ) {
        let state = Rc::downgrade(&self.state);
        let toolbar = self.toolbar.clone();
        let started = Instant::now();
        let duration = Duration::from_millis(duration_ms.max(1));
        let source = glib::timeout_add_local(Duration::from_millis(FADE_TICK_MS), move || {
            let Some(state) = state.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let current = {
                let state = state.borrow();
                state.generation == generation && state.visible
            };
            if !current {
                return glib::ControlFlow::Break;
            }
            let progress = (started.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0);
            let eased = if to >= from {
                1.0 - (1.0 - progress).powi(3)
            } else {
                progress.powi(3)
            };
            toolbar.set_opacity((from + (to - from) * eased).clamp(0.0, 1.0));
            if progress >= 1.0 {
                let should_hide = {
                    let mut state = state.borrow_mut();
                    if state.generation == generation && state.visible {
                        state.animation_source = None;
                        if hide_on_done {
                            state.visible = false;
                            state.hiding = false;
                        }
                        hide_on_done
                    } else {
                        false
                    }
                };
                if should_hide {
                    toolbar.set_can_target(false);
                    toolbar.set_visible(false);
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        let mut state = self.state.borrow_mut();
        if state.generation == generation {
            if let Some(previous) = state.animation_source.replace(source) {
                previous.remove();
            }
        } else {
            source.remove();
        }
    }

    fn set_progress(&self, progress: f64) {
        self.toolbar.set_opacity(progress.clamp(0.0, 1.0));
    }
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
        context.run_action(|buffer| apply_latex_to_selection(buffer, prefix, suffix));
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
    if selected_chars > 0 {
        let inner_start = buffer.iter_at_offset(base_offset + prefix_chars);
        let inner_end = buffer.iter_at_offset(base_offset + prefix_chars + selected_chars);
        buffer.select_range(&inner_start, &inner_end);
    } else {
        let inner = buffer.iter_at_offset(base_offset + prefix_chars);
        buffer.place_cursor(&inner);
    }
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
}
