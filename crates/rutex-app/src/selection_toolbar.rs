use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, gio, glib, graphene};

use crate::app::helpers::animations_enabled;
use crate::i18n::tr;

const SHOW_DURATION_MS: u32 = 150;
const HIDE_DURATION_MS: u32 = 110;
const SELECTION_SETTLE_MS: u64 = 220;
const SELECTION_RELEASE_MS: u64 = 70;
const SLIDE_DISTANCE: f64 = 5.0;
const TOOLBAR_SPACING: i32 = 1;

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
    fixed: gtk::Fixed,
    toolbar: gtk::Box,
    state: Rc<RefCell<ToolbarAnimationState>>,
}

pub fn install_selection_toolbar(view: &sourceview5::View, buffer: &sourceview5::Buffer) {
    let toolbar = SelectionToolbar::new(view, buffer);
    toolbar.popover.set_parent(view);

    let timeout_slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let pressed = Rc::new(Cell::new(false));

    let schedule_sync = {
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

    let mark_schedule = Rc::clone(&schedule_sync);
    let mark_pressed = Rc::clone(&pressed);
    let mark_toolbar = toolbar.clone();
    buffer.connect_mark_set(move |buffer, _, _| {
        if buffer.selection_bounds().is_none() {
            mark_toolbar.hide();
            return;
        }
        if !mark_pressed.get() {
            mark_schedule(SELECTION_SETTLE_MS);
        }
    });

    let changed_toolbar = toolbar.clone();
    buffer.connect_changed(move |buffer| {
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

    let focus_toolbar = toolbar;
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

    fn new(view: &sourceview5::View, buffer: &sourceview5::Buffer) -> Self {
        let popover = gtk::Popover::new();
        popover.set_has_arrow(false);
        popover.set_autohide(false);
        popover.set_position(gtk::PositionType::Top);
        popover.add_css_class("selection-popover");

        let fixed = gtk::Fixed::new();
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, TOOLBAR_SPACING);
        toolbar.add_css_class("selection-toolbar");

        add_toolbar_button(
            &toolbar,
            "format-text-bold-symbolic",
            &tr("Bold"),
            &tr("Wrap selection in \\textbf{…}"),
            r"\textbf{",
            "}",
            buffer,
        );
        add_toolbar_button(
            &toolbar,
            "format-text-italic-symbolic",
            &tr("Italic"),
            &tr("Wrap selection in \\textit{…}"),
            r"\textit{",
            "}",
            buffer,
        );
        add_toolbar_button(
            &toolbar,
            "format-text-underline-symbolic",
            &tr("Underline"),
            &tr("Wrap selection in \\underline{…}"),
            r"\underline{",
            "}",
            buffer,
        );

        let separator = gtk::Separator::new(gtk::Orientation::Vertical);
        separator.add_css_class("selection-toolbar-separator");
        toolbar.append(&separator);

        add_toolbar_button(
            &toolbar,
            "insert-link-symbolic",
            &tr("Insert link"),
            &tr("Wrap selection in \\href{URL}{…}"),
            r"\href{URL}{",
            "}",
            buffer,
        );
        add_image_toolbar_button(&toolbar, buffer, view);

        let (_, natural_width, _, _) = toolbar.measure(gtk::Orientation::Horizontal, -1);
        let (_, natural_height, _, _) = toolbar.measure(gtk::Orientation::Vertical, natural_width);
        let width = natural_width.max(1);
        let height = natural_height.max(1);
        fixed.set_size_request(width, height);
        fixed.put(&toolbar, 0.0, 0.0);
        popover.set_child(Some(&fixed));

        let state = Rc::new(RefCell::new(ToolbarAnimationState::default()));
        let closed_state = Rc::clone(&state);
        popover.connect_closed(move |_| {
            let mut state = closed_state.borrow_mut();
            state.visible = false;
            state.hiding = false;
            state.generation = state.generation.wrapping_add(1);
        });

        let selection_toolbar = Self {
            popover,
            fixed,
            toolbar,
            state,
        };
        selection_toolbar.set_progress(0.0);
        selection_toolbar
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
            self.set_progress(1.0);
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

        let target = animation_target(&self.fixed, &self.toolbar);
        let animation = adw::TimedAnimation::new(&self.fixed, 0.0, 1.0, SHOW_DURATION_MS, target);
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

        let target = animation_target(&self.fixed, &self.toolbar);
        let animation = adw::TimedAnimation::new(&self.fixed, 1.0, 0.0, HIDE_DURATION_MS, target);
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
        apply_progress(&self.fixed, &self.toolbar, progress);
    }
}

fn animation_target(fixed: &gtk::Fixed, toolbar: &gtk::Box) -> adw::CallbackAnimationTarget {
    let fixed = fixed.clone();
    let toolbar = toolbar.clone();
    adw::CallbackAnimationTarget::new(move |value| {
        apply_progress(&fixed, &toolbar, value);
    })
}

fn apply_progress(fixed: &gtk::Fixed, toolbar: &gtk::Box, progress: f64) {
    let progress = progress.clamp(0.0, 1.0);
    toolbar.set_opacity(progress);
    let slide = (1.0 - progress) * SLIDE_DISTANCE;
    let transform = gtk::gsk::Transform::new().translate(&graphene::Point::new(0.0, slide as f32));
    fixed.set_child_transform(toolbar, Some(&transform));
}

fn add_toolbar_button(
    toolbar: &gtk::Box,
    icon_name: &str,
    accessible_label: &str,
    tooltip: &str,
    prefix: &'static str,
    suffix: &'static str,
    buffer: &sourceview5::Buffer,
) {
    let button = gtk::Button::from_icon_name(icon_name);
    button.add_css_class("flat");
    button.set_can_focus(true);
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(accessible_label)]);
    let buffer = buffer.clone();
    button.connect_clicked(move |_| {
        apply_latex_to_selection(&buffer, prefix, suffix);
    });
    toolbar.append(&button);
}

fn apply_latex_to_selection(buffer: &sourceview5::Buffer, prefix: &str, suffix: &str) -> bool {
    let Some((start, end)) = buffer.selection_bounds() else {
        return false;
    };
    let selected = buffer.text(&start, &end, true);
    let replacement = latex_wrap(prefix, &selected, suffix);
    insert_latex_replacement(buffer, &replacement)
}

fn insert_latex_replacement(buffer: &sourceview5::Buffer, replacement: &str) -> bool {
    if let Some((mut start, mut end)) = buffer.selection_bounds() {
        buffer.begin_user_action();
        buffer.delete(&mut start, &mut end);
        buffer.insert(&mut start, replacement);
        buffer.place_cursor(&start);
        buffer.end_user_action();
        return true;
    }
    let Some(mark) = buffer.mark("insert") else {
        return false;
    };
    let mut iter = buffer.iter_at_mark(&mark);
    buffer.begin_user_action();
    buffer.insert(&mut iter, replacement);
    buffer.place_cursor(&iter);
    buffer.end_user_action();
    true
}

fn add_image_toolbar_button(
    toolbar: &gtk::Box,
    buffer: &sourceview5::Buffer,
    view: &sourceview5::View,
) {
    let button = gtk::Button::from_icon_name("insert-image-symbolic");
    button.add_css_class("flat");
    button.set_can_focus(true);
    button.set_tooltip_text(Some(&tr("Insert image (\\includegraphics{…})")));
    button.update_property(&[gtk::accessible::Property::Label(&tr("Insert image"))]);

    let buffer = buffer.clone();
    let view = view.downgrade();
    button.connect_clicked(move |_| {
        let Some(parent) = view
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
        let buffer = buffer.clone();
        dialog.open(Some(&parent), gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else {
                return;
            };
            let Some(path) = file.path() else {
                return;
            };
            let path = path.display().to_string();
            let replacement = latex_wrap(r"\includegraphics{", &path, "}");
            insert_latex_replacement(&buffer, &replacement);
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
