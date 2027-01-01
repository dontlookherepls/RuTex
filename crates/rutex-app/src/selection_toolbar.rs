use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, gio, glib};

use crate::app::helpers::animations_enabled;
use crate::i18n::tr;

const SHOW_DURATION_MS: u32 = 150;
const HIDE_DURATION_MS: u32 = 110;
const SELECTION_SETTLE_MS: u64 = 220;
const SELECTION_RELEASE_MS: u64 = 70;
const TOOLBAR_SPACING: i32 = 1;

type ScheduleSync = Rc<dyn Fn(u64)>;

#[derive(Default)]
struct ToolbarAnimationState {
    animation: Option<adw::TimedAnimation>,
    generation: u64,
    visible: bool,
    hiding: bool,
}

#[derive(Clone)]
struct SelectionToolbar {
    popover: gtk::Popover,
    revealer: gtk::Revealer,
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
    view: &sourceview5::View,
    buffer: &sourceview5::Buffer,
) -> SelectionToolbarHandle {
    let toolbar = SelectionToolbar::new();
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
    toolbar.popover.set_parent(view);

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

    fn new() -> Self {
        let popover = gtk::Popover::new();
        popover.set_has_arrow(false);
        popover.set_autohide(false);
        popover.set_position(gtk::PositionType::Top);
        popover.add_css_class("selection-popover");

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, TOOLBAR_SPACING);
        toolbar.add_css_class("selection-toolbar");
        toolbar.set_halign(gtk::Align::Center);
        toolbar.set_valign(gtk::Align::Center);

        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        revealer.set_transition_duration(SHOW_DURATION_MS);
        revealer.set_reveal_child(false);
        revealer.set_child(Some(&toolbar));
        popover.set_child(Some(&revealer));

        let state = Rc::new(RefCell::new(ToolbarAnimationState::default()));
        let closed_state = Rc::clone(&state);
        let closed_revealer = revealer.clone();
        popover.connect_closed(move |_| {
            closed_revealer.set_reveal_child(false);
            let mut state = closed_state.borrow_mut();
            state.visible = false;
            state.hiding = false;
            state.generation = state.generation.wrapping_add(1);
            if let Some(animation) = state.animation.take() {
                animation.pause();
            }
        });

        Self {
            popover,
            revealer,
            toolbar,
            state,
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
        self.show_at(rect);
    }

    fn show_at(&self, rect: gdk::Rectangle) {
        let generation = {
            let mut state = self.state.borrow_mut();
            if state.visible && !state.hiding && self.popover.is_visible() {
                drop(state);
                self.popover.set_pointing_to(Some(&rect));
                return;
            }

            state.visible = true;
            state.hiding = false;
            state.generation = state.generation.wrapping_add(1);
            if let Some(previous) = state.animation.take() {
                previous.pause();
            }
            state.generation
        };

        if !animations_enabled() {
            self.revealer.set_transition_duration(0);
            self.set_progress(1.0);
            self.revealer.set_reveal_child(true);
            self.popover.set_pointing_to(Some(&rect));
            if !self.popover.is_visible() {
                self.popover.popup();
            }
            return;
        }

        self.set_progress(0.0);
        self.popover.set_pointing_to(Some(&rect));
        if !self.popover.is_visible() {
            self.popover.popup();
        }
        let still_showing = {
            let state = self.state.borrow();
            state.visible && !state.hiding && state.generation == generation
        };
        if !still_showing {
            return;
        }
        self.revealer.set_transition_duration(SHOW_DURATION_MS);
        self.revealer.set_reveal_child(true);

        let target = animation_target(&self.toolbar);
        let animation = adw::TimedAnimation::new(&self.toolbar, 0.0, 1.0, SHOW_DURATION_MS, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        animation.play();
        let mut state = self.state.borrow_mut();
        if state.visible && !state.hiding && state.generation == generation {
            state.animation = Some(animation);
        }
    }

    fn hide(&self) {
        let generation = {
            let mut state = self.state.borrow_mut();
            if !state.visible || state.hiding {
                return;
            }
            if !self.popover.is_visible() {
                state.visible = false;
                state.hiding = false;
                return;
            }

            if !animations_enabled() {
                state.visible = false;
                state.hiding = false;
                state.generation = state.generation.wrapping_add(1);
                if let Some(previous) = state.animation.take() {
                    previous.pause();
                }
                drop(state);
                self.revealer.set_transition_duration(0);
                self.revealer.set_reveal_child(false);
                self.set_progress(0.0);
                self.popover.popdown();
                return;
            }

            state.hiding = true;
            state.generation = state.generation.wrapping_add(1);
            if let Some(previous) = state.animation.take() {
                previous.pause();
            }
            state.generation
        };

        self.revealer.set_transition_duration(HIDE_DURATION_MS);
        self.revealer.set_reveal_child(false);
        let target = animation_target(&self.toolbar);
        let animation = adw::TimedAnimation::new(&self.toolbar, 1.0, 0.0, HIDE_DURATION_MS, target);
        animation.set_easing(adw::Easing::EaseInCubic);

        let done_state = Rc::downgrade(&self.state);
        let done_popover = self.popover.clone();
        animation.connect_done(move |_| {
            let Some(state) = done_state.upgrade() else {
                return;
            };
            let should_popdown = {
                let mut state = state.borrow_mut();
                if state.generation == generation && state.hiding {
                    state.visible = false;
                    state.hiding = false;
                    true
                } else {
                    false
                }
            };
            if should_popdown {
                done_popover.popdown();
            }
        });

        animation.play();
        let mut state = self.state.borrow_mut();
        if state.hiding && state.generation == generation {
            state.animation = Some(animation);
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

fn animation_target(toolbar: &gtk::Box) -> adw::CallbackAnimationTarget {
    let toolbar = toolbar.clone();
    adw::CallbackAnimationTarget::new(move |value| {
        toolbar.set_opacity(value.clamp(0.0, 1.0));
    })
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
