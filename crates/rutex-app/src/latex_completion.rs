use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, glib};

use crate::app::helpers::animations_enabled;
use crate::i18n::tr;
use crate::project_index::ProjectIndex;

const COMPLETION_EDGE_MARGIN: i32 = 8;
const COMPLETION_MIN_ROW_HEIGHT: i32 = 38;
const COMPLETION_MAX_HEIGHT: i32 = 420;
const COMPLETION_POPOVER_OFFSET: i32 = 6;
const COMPLETION_POPOVER_VERTICAL_PADDING: i32 = 12;
const COMPLETION_MIN_WIDTH: i32 = 380;
const COMPLETION_MAX_WIDTH: i32 = 520;
const COMPLETION_MAX_ENTRIES: usize = 12;
const COMPLETION_CONTEXT_CHARS: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompletionEntry {
    label: String,
    description: String,
    insert: String,
    cursor_offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompletionReplacement {
    range: Range<usize>,
    insert: String,
    cursor_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompletionKind {
    Command,
    Environment,
    Reference,
    Citation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompletionContext {
    range: Range<usize>,
    prefix: String,
    kind: CompletionKind,
}

#[derive(Default)]
struct CompletionState {
    range: Option<Range<usize>>,
    entries: Vec<CompletionEntry>,
    rows: usize,
    navigation: CompletionNavigation,
    pending_update: bool,
    update_generation: u64,
}

#[derive(Default)]
struct CompletionNavigation {
    selected: Option<usize>,
}

impl CompletionNavigation {
    fn move_selection(&mut self, down: bool, rows: usize) -> Option<usize> {
        if rows == 0 {
            self.selected = None;
            return None;
        }

        self.selected = Some(match self.selected {
            Some(selected) if down => (selected + 1).min(rows - 1),
            Some(selected) => selected.saturating_sub(1),
            None if down => 0,
            None => rows - 1,
        });
        self.selected
    }

    fn reset(&mut self) {
        self.selected = None;
    }

    fn select_first(&mut self, rows: usize) {
        self.selected = (rows > 0).then_some(0);
    }

    fn confirmation_index(&self) -> Option<usize> {
        self.selected
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompletionSide {
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CompletionPlacement {
    anchor: (i32, i32),
    side: CompletionSide,
    max_height: i32,
}

#[derive(Clone)]
pub(crate) struct LatexCompletionController {
    popover: gtk::Popover,
    state: Rc<RefCell<CompletionState>>,
}

#[derive(Default)]
struct CompletionScrollAnimation {
    target: f64,
    last_frame: i64,
    active: bool,
    generation: u64,
}

type SharedScrollAnimation = Rc<RefCell<CompletionScrollAnimation>>;

#[derive(Clone)]
struct CompletionWidgets {
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    popover: gtk::Popover,
    view: sourceview5::View,
    overlay: gtk::Overlay,
    buffer: sourceview5::Buffer,
    project_index: Rc<RefCell<ProjectIndex>>,
    scroll_animation: SharedScrollAnimation,
}

impl LatexCompletionController {
    pub(crate) fn install(
        view: &sourceview5::View,
        overlay: &gtk::Overlay,
        buffer: &sourceview5::Buffer,
        project_index: Rc<RefCell<ProjectIndex>>,
    ) -> Self {
        let list = gtk::ListBox::new();
        list.add_css_class("latex-completion-list");
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_activate_on_single_click(true);
        list.set_focusable(false);

        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_propagate_natural_width(true);
        scroller.set_max_content_height(COMPLETION_MAX_HEIGHT);
        scroller.set_max_content_width(COMPLETION_MAX_WIDTH);
        scroller.set_child(Some(&list));

        let popover = gtk::Popover::new();
        popover.add_css_class("latex-completion-popover");
        popover.set_autohide(false);
        popover.set_focusable(false);
        popover.set_has_arrow(false);
        popover.set_offset(0, COMPLETION_POPOVER_OFFSET);
        popover.set_child(Some(&scroller));
        popover.set_parent(overlay);

        let state = Rc::new(RefCell::new(CompletionState::default()));
        let scroll_animation: SharedScrollAnimation =
            Rc::new(RefCell::new(CompletionScrollAnimation::default()));

        if let Some(root) = view
            .root()
            .and_then(|root| root.downcast::<gtk::Window>().ok())
        {
            let click_popover = popover.downgrade();
            let click_state = Rc::clone(&state);
            let click_controller = gtk::GestureClick::new();
            click_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
            click_controller.set_button(1);
            click_controller.connect_pressed(move |_, _, _, _| {
                let Some(popover) = click_popover.upgrade() else {
                    return;
                };
                let has_range = click_state.borrow().range.is_some();
                if has_range {
                    dismiss_completion(&popover, &click_state);
                } else {
                    cancel_pending_if_closed(&popover, &click_state);
                }
            });
            root.add_controller(click_controller);
        }

        if let Some(scrolled) = view
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
        {
            let scroll_popover = popover.downgrade();
            let scroll_state = Rc::clone(&state);
            scrolled.vadjustment().connect_value_changed(move |_| {
                if let Some(popover) = scroll_popover.upgrade() {
                    dismiss_completion(&popover, &scroll_state);
                }
            });
        }

        let changed_state = Rc::clone(&state);
        let changed_list = list.downgrade();
        let changed_scroller = scroller.downgrade();
        let changed_popover = popover.downgrade();
        let changed_view = view.downgrade();
        let changed_overlay = overlay.downgrade();
        let changed_buffer = buffer.downgrade();
        let changed_project_index = Rc::clone(&project_index);
        let changed_scroll_animation = Rc::clone(&scroll_animation);
        buffer.connect_changed(move |_| {
            let (
                Some(list),
                Some(scroller),
                Some(popover),
                Some(view),
                Some(overlay),
                Some(buffer),
            ) = (
                changed_list.upgrade(),
                changed_scroller.upgrade(),
                changed_popover.upgrade(),
                changed_view.upgrade(),
                changed_overlay.upgrade(),
                changed_buffer.upgrade(),
            )
            else {
                return;
            };
            schedule_update(
                Rc::clone(&changed_state),
                CompletionWidgets {
                    list,
                    scroller,
                    popover,
                    view,
                    overlay,
                    buffer,
                    project_index: Rc::clone(&changed_project_index),
                    scroll_animation: Rc::clone(&changed_scroll_animation),
                },
            );
        });

        let cursor_state = Rc::clone(&state);
        let cursor_popover = popover.downgrade();
        buffer.connect_mark_set(move |buffer, _, mark| {
            if mark.name().as_deref() != Some("insert") {
                return;
            }
            let needs_check = {
                let state = cursor_state.borrow();
                state.range.is_some() && !state.pending_update
            };
            if !needs_check {
                return;
            }
            let Some(popover) = cursor_popover.upgrade() else {
                return;
            };
            let idle_state = Rc::clone(&cursor_state);
            let idle_buffer = buffer.clone();
            glib::idle_add_local_once(move || {
                let cursor = idle_buffer
                    .iter_at_mark(&idle_buffer.get_insert())
                    .offset()
                    .max(0) as usize;
                let stale = {
                    let state = idle_state.borrow();
                    completion_cursor_invalid(&state, cursor)
                };
                if stale {
                    dismiss_completion(&popover, &idle_state);
                }
            });
        });

        let keyboard_state = Rc::clone(&state);
        let keyboard_list = list.downgrade();
        let keyboard_scroller = scroller.downgrade();
        let keyboard_popover = popover.downgrade();
        let keyboard_buffer = buffer.downgrade();
        let keyboard_scroll_animation = Rc::clone(&scroll_animation);
        let keyboard = gtk::EventControllerKey::new();
        keyboard.set_propagation_phase(gtk::PropagationPhase::Capture);
        keyboard.connect_key_pressed(move |_, key, _, _| {
            let Some(popover) = keyboard_popover.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key == gdk::Key::Escape {
                let active = {
                    let state = keyboard_state.borrow();
                    completion_is_active(
                        state.pending_update,
                        state.range.is_some(),
                        popover.is_visible(),
                    )
                };
                if active {
                    dismiss_completion(&popover, &keyboard_state);
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            if keyboard_state.borrow().range.is_none() {
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::Up | gdk::Key::Down => {
                    let mut state = keyboard_state.borrow_mut();
                    let rows = state.rows;
                    let Some(selected) =
                        state.navigation.move_selection(key == gdk::Key::Down, rows)
                    else {
                        return glib::Propagation::Stop;
                    };
                    let selected = selected as i32;
                    drop(state);
                    if let Some(list) = keyboard_list.upgrade()
                        && let Some(row) = list.row_at_index(selected)
                    {
                        list.select_row(Some(&row));
                        if let Some(scroller) = keyboard_scroller.upgrade() {
                            scroll_row_into_view(
                                &row,
                                &list,
                                &scroller,
                                &keyboard_scroll_animation,
                            );
                        }
                    }
                    glib::Propagation::Stop
                }
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::Tab => {
                    let selected = {
                        let state = keyboard_state.borrow();
                        state
                            .navigation
                            .confirmation_index()
                            .or_else(|| (state.rows > 0).then_some(0))
                    };
                    let Some(selected) = selected else {
                        return glib::Propagation::Proceed;
                    };
                    let applied = match keyboard_buffer.upgrade() {
                        Some(buffer) => apply_completion(&keyboard_state, &buffer, selected),
                        None => false,
                    };
                    dismiss_completion(&popover, &keyboard_state);
                    if applied {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                }
                _ => glib::Propagation::Proceed,
            }
        });
        view.add_controller(keyboard);

        let activated_state = Rc::clone(&state);
        let activated_buffer = buffer.downgrade();
        let activated_popover = popover.downgrade();
        list.connect_row_activated(move |_, row| {
            let index = row.index().max(0) as usize;
            if let Some(buffer) = activated_buffer.upgrade() {
                apply_completion(&activated_state, &buffer, index);
            }
            if let Some(popover) = activated_popover.upgrade() {
                dismiss_completion(&popover, &activated_state);
            }
        });

        Self { popover, state }
    }

    pub(crate) fn is_active(&self) -> bool {
        let state = self.state.borrow();
        completion_is_active(
            state.pending_update,
            state.range.is_some(),
            self.popover.is_visible(),
        )
    }

    pub(crate) fn close(&self) -> bool {
        let active = self.is_active();
        dismiss_completion(&self.popover, &self.state);
        active
    }
}

fn completion_is_active(pending_update: bool, has_range: bool, popover_visible: bool) -> bool {
    pending_update || has_range || popover_visible
}

fn clear_completion_state(state: &Rc<RefCell<CompletionState>>) {
    {
        let mut state = state.borrow_mut();
        state.update_generation = state.update_generation.wrapping_add(1);
        state.pending_update = false;
        state.range = None;
        state.entries.clear();
        state.rows = 0;
        state.navigation.reset();
    }
}

fn reset_completion_state(state: &Rc<RefCell<CompletionState>>) {
    let mut state = state.borrow_mut();
    state.range = None;
    state.entries.clear();
    state.rows = 0;
    state.navigation.reset();
}

fn show_completion(popover: &gtk::Popover) {
    if !popover.is_visible() {
        popover.popup();
    }
}

fn hide_completion(popover: &gtk::Popover) {
    if popover.is_visible() {
        popover.popdown();
    }
}

fn dismiss_completion(popover: &gtk::Popover, state: &Rc<RefCell<CompletionState>>) {
    let should_dismiss = {
        let state = state.borrow();
        state.pending_update || state.range.is_some() || popover.is_visible()
    };
    if !should_dismiss {
        return;
    }
    clear_completion_state(state);
    hide_completion(popover);
}

fn cancel_pending_if_closed(popover: &gtk::Popover, state: &Rc<RefCell<CompletionState>>) {
    if !popover.is_visible() {
        clear_completion_state(state);
    }
}

fn schedule_update(state: Rc<RefCell<CompletionState>>, widgets: CompletionWidgets) {
    let generation = {
        let mut state = state.borrow_mut();
        state.update_generation = state.update_generation.wrapping_add(1);
        state.pending_update = true;
        state.update_generation
    };
    let callback_state = Rc::clone(&state);
    glib::timeout_add_local_once(Duration::from_millis(45), move || {
        {
            let mut state = callback_state.borrow_mut();
            if state.update_generation != generation || !state.pending_update {
                return;
            }
            state.pending_update = false;
        }
        update_completion(&callback_state, &widgets);
    });
}

fn update_completion(state: &Rc<RefCell<CompletionState>>, widgets: &CompletionWidgets) {
    let CompletionWidgets {
        list,
        scroller,
        popover,
        view,
        overlay,
        buffer,
        project_index,
        scroll_animation,
    } = widgets;
    let insert = buffer.iter_at_mark(&buffer.get_insert());
    let cursor = insert.offset().max(0) as usize;
    let context_start = cursor.saturating_sub(COMPLETION_CONTEXT_CHARS);
    let begin = buffer.iter_at_offset(context_start as i32);
    let end = buffer.iter_at_offset(cursor as i32);
    let source = buffer.text(&begin, &end, true).to_string();
    let Some(context) = completion_context(&source) else {
        hide_completion(popover);
        reset_completion_state(state);
        return;
    };

    let prefix_lower = context.prefix.to_lowercase();
    let entries = {
        let project_index = project_index.borrow();
        match context.kind {
            CompletionKind::Command => completion_entries(false, &prefix_lower),
            CompletionKind::Environment => completion_entries(true, &prefix_lower),
            CompletionKind::Reference => {
                indexed_completion_entries(&project_index.labels, &tr("label"), &prefix_lower)
            }
            CompletionKind::Citation => {
                indexed_completion_entries(&project_index.citations, &tr("citation"), &prefix_lower)
            }
        }
    };
    if entries.is_empty() {
        hide_completion(popover);
        reset_completion_state(state);
        return;
    }

    let mut completion_state = state.borrow_mut();
    completion_state.range =
        Some(context.range.start + context_start..context.range.end + context_start);
    completion_state.entries.clone_from(&entries);
    completion_state.rows = entries.len();
    completion_state.navigation.reset();
    completion_state.navigation.select_first(entries.len());
    drop(completion_state);

    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for entry in &entries {
        let row = gtk::ListBoxRow::new();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        content.add_css_class("latex-completion-row-content");
        let command = gtk::Label::new(Some(&entry.label));
        command.add_css_class("latex-completion-command");
        command.set_halign(gtk::Align::Start);
        let description = gtk::Label::new(Some(&entry.description));
        description.add_css_class("latex-completion-description");
        description.set_halign(gtk::Align::End);
        description.set_hexpand(true);
        description.set_ellipsize(gtk::pango::EllipsizeMode::End);
        content.append(&command);
        content.append(&description);
        row.set_child(Some(&content));
        list.append(&row);
    }
    list.unselect_all();
    if let Some(row) = list.row_at_index(0) {
        list.select_row(Some(&row));
    }
    reset_completion_scroll(scroller, scroll_animation);
    let location = view.iter_location(&insert);
    let (view_x, view_y) =
        view.buffer_to_window_coords(gtk::TextWindowType::Widget, location.x(), location.y());
    if view_y + location.height() < 0
        || view_y > view.height()
        || view_x + location.width() < 0
        || view_x > view.width()
    {
        hide_completion(popover);
        reset_completion_state(state);
        return;
    }

    let (Some(top_anchor), Some(bottom_anchor)) = (
        view.compute_point(
            overlay,
            &gtk::graphene::Point::new(view_x as f32, view_y as f32),
        ),
        view.compute_point(
            overlay,
            &gtk::graphene::Point::new(view_x as f32, (view_y + location.height()) as f32),
        ),
    ) else {
        hide_completion(popover);
        reset_completion_state(state);
        return;
    };
    let caret_height = (bottom_anchor.y() - top_anchor.y()).round().max(1.0) as i32;
    let (_, natural_list_height, _, _) =
        list.measure(gtk::Orientation::Vertical, COMPLETION_MAX_WIDTH);
    let placement = completion_placement(
        (
            bottom_anchor.x().round() as i32,
            bottom_anchor.y().round() as i32,
        ),
        caret_height,
        (overlay.width(), overlay.height()),
        natural_list_height,
    );
    let Some(placement) = placement else {
        hide_completion(popover);
        reset_completion_state(state);
        return;
    };
    let max_width = (overlay.width() - COMPLETION_EDGE_MARGIN * 2).clamp(1, COMPLETION_MAX_WIDTH);
    let min_width = COMPLETION_MIN_WIDTH.min(max_width);
    let (_, natural_width, _, _) = list.measure(gtk::Orientation::Horizontal, -1);
    let popup_width = natural_width.clamp(min_width, max_width);
    let max_height = placement.max_height;
    let popup_height = natural_list_height.min(max_height);
    scroller.set_min_content_width(popup_width);
    scroller.set_max_content_width(popup_width);
    scroller.set_min_content_height(popup_height);
    scroller.set_max_content_height(max_height);
    popover.set_position(match placement.side {
        CompletionSide::Above => gtk::PositionType::Top,
        CompletionSide::Below => gtk::PositionType::Bottom,
    });
    popover.set_offset(
        0,
        match placement.side {
            CompletionSide::Above => -COMPLETION_POPOVER_OFFSET,
            CompletionSide::Below => COMPLETION_POPOVER_OFFSET,
        },
    );
    popover.set_pointing_to(Some(&gdk::Rectangle::new(
        placement.anchor.0,
        placement.anchor.1,
        1,
        1,
    )));
    show_completion(popover);
}

fn completion_placement(
    anchor: (i32, i32),
    caret_height: i32,
    viewport: (i32, i32),
    natural_height: i32,
) -> Option<CompletionPlacement> {
    let (width, height) = viewport;
    if width <= 0 || height <= 0 {
        return None;
    }
    let anchor_x = anchor.0.clamp(0, width.saturating_sub(1));
    let bottom_y = anchor.1.clamp(0, height.saturating_sub(1));
    let top_y = (bottom_y - caret_height.max(1)).max(0);
    let reservation =
        COMPLETION_POPOVER_OFFSET + COMPLETION_POPOVER_VERTICAL_PADDING + COMPLETION_EDGE_MARGIN;
    let below = (height - bottom_y - reservation).max(0);
    let above = (top_y - reservation).max(0);
    let preferred_height = natural_height.clamp(COMPLETION_MIN_ROW_HEIGHT, COMPLETION_MAX_HEIGHT);
    let side = if below >= preferred_height {
        CompletionSide::Below
    } else if above >= preferred_height || above > below {
        CompletionSide::Above
    } else {
        CompletionSide::Below
    };
    let available = match side {
        CompletionSide::Above => above,
        CompletionSide::Below => below,
    };
    if available == 0 {
        return None;
    }
    Some(CompletionPlacement {
        anchor: (
            anchor_x,
            match side {
                CompletionSide::Above => top_y,
                CompletionSide::Below => bottom_y,
            },
        ),
        side,
        max_height: preferred_height.min(available),
    })
}

fn scroll_row_into_view(
    row: &gtk::ListBoxRow,
    list: &gtk::ListBox,
    scroller: &gtk::ScrolledWindow,
    animation: &SharedScrollAnimation,
) {
    let Some(bounds) = row.compute_bounds(list) else {
        return;
    };

    let adjustment = scroller.vadjustment();
    let base = {
        let animation = animation.borrow();
        if animation.active {
            animation.target
        } else {
            adjustment.value()
        }
    };
    let target = scroll_value_for_row(
        base,
        adjustment.page_size(),
        adjustment.lower(),
        adjustment.upper(),
        bounds.y() as f64,
        (bounds.y() + bounds.height()) as f64,
    );
    if (target - base).abs() < 0.5 {
        return;
    }
    if !animations_enabled() {
        cancel_completion_scroll(scroller, animation);
        adjustment.set_value(target);
        return;
    }

    let generation = {
        let mut animation = animation.borrow_mut();
        animation.target = target;
        if animation.active {
            return;
        }
        animation.active = true;
        animation.last_frame = 0;
        animation.generation = animation.generation.wrapping_add(1);
        animation.generation
    };

    let scroll_widget = scroller.clone();
    let tick_state = Rc::clone(animation);
    let _ = scroller.add_tick_callback(move |_widget, clock| {
        let adjustment = scroll_widget.vadjustment();
        let mut state = tick_state.borrow_mut();
        if !state.active || state.generation != generation {
            state.last_frame = 0;
            return glib::ControlFlow::Break;
        }
        let target = state.target;
        let current = adjustment.value();
        if (target - current).abs() < 0.5 {
            adjustment.set_value(target);
            state.active = false;
            state.last_frame = 0;
            return glib::ControlFlow::Break;
        }
        let frame_time = clock.frame_time();
        let dt = if state.last_frame > 0 && frame_time > state.last_frame {
            ((frame_time - state.last_frame) as f64 / 1_000_000.0).clamp(1.0 / 240.0, 0.05)
        } else {
            1.0 / 60.0
        };
        state.last_frame = frame_time;
        let alpha = 1.0 - (-28.0 * dt).exp();
        adjustment.set_value(current + (target - current) * alpha);
        glib::ControlFlow::Continue
    });
}

fn reset_completion_scroll(scroller: &gtk::ScrolledWindow, animation: &SharedScrollAnimation) {
    cancel_completion_scroll(scroller, animation);
    let adjustment = scroller.vadjustment();
    if adjustment.value() != 0.0 {
        adjustment.set_value(0.0);
    }
}

fn cancel_completion_scroll(_scroller: &gtk::ScrolledWindow, animation: &SharedScrollAnimation) {
    let mut animation = animation.borrow_mut();
    animation.target = 0.0;
    animation.last_frame = 0;
    animation.active = false;
    animation.generation = animation.generation.wrapping_add(1);
}

fn scroll_value_for_row(
    current: f64,
    page_size: f64,
    lower: f64,
    upper: f64,
    row_top: f64,
    row_bottom: f64,
) -> f64 {
    let max_value = (upper - page_size).max(lower);
    let current = current.clamp(lower, max_value);
    if page_size <= 0.0 {
        return current;
    }

    let target = if row_top < current {
        row_top
    } else if row_bottom > current + page_size {
        row_bottom - page_size
    } else {
        current
    };
    target.clamp(lower, max_value)
}

fn completion_cursor_invalid(state: &CompletionState, cursor: usize) -> bool {
    !state.pending_update
        && state
            .range
            .as_ref()
            .is_some_and(|range| range.end != cursor)
}

fn completion_replacement(state: &CompletionState, index: usize) -> Option<CompletionReplacement> {
    let range = state.range.clone()?;
    let entry = state.entries.get(index)?;
    Some(CompletionReplacement {
        range,
        insert: entry.insert.clone(),
        cursor_offset: entry.cursor_offset,
    })
}

fn apply_completion(
    state: &Rc<RefCell<CompletionState>>,
    buffer: &sourceview5::Buffer,
    index: usize,
) -> bool {
    let replacement = {
        let state = state.borrow();
        let cursor = buffer.iter_at_mark(&buffer.get_insert()).offset().max(0) as usize;
        if state.range.as_ref().is_none_or(|range| range.end != cursor) {
            return false;
        }
        completion_replacement(&state, index)
    };
    let Some(replacement) = replacement else {
        return false;
    };
    let start = replacement.range.start.min(i32::MAX as usize) as i32;
    let mut start_iter = buffer.iter_at_offset(start);
    let mut end_iter = buffer.iter_at_offset(replacement.range.end.min(i32::MAX as usize) as i32);
    buffer.begin_user_action();
    buffer.delete(&mut start_iter, &mut end_iter);
    let mut insert_iter = buffer.iter_at_offset(start);
    buffer.insert(&mut insert_iter, &replacement.insert);
    let cursor_offset = replacement.cursor_offset.min(i32::MAX as usize) as i32;
    let cursor = buffer.iter_at_offset(start + cursor_offset);
    buffer.place_cursor(&cursor);
    buffer.end_user_action();
    true
}

fn completion_context(source: &str) -> Option<CompletionContext> {
    if in_comment_or_verbatim(source) {
        return None;
    }
    let chars: Vec<char> = source.chars().collect();
    let cursor = chars.len();

    let open_brace = chars.iter().rposition(|ch| *ch == '{');
    if let Some(open_brace) = open_brace
        && !chars[open_brace + 1..].contains(&'}')
    {
        let before: String = chars[..open_brace].iter().collect();
        let command = before.trim_end();
        if command.ends_with("\\begin") || command.ends_with("\\end") {
            let prefix: String = chars[open_brace + 1..cursor].iter().collect();
            if prefix
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '*')
            {
                let env_start = open_brace + 1;
                return Some(CompletionContext {
                    range: env_start..cursor,
                    prefix,
                    kind: CompletionKind::Environment,
                });
            }
        }
        if let Some(kind) = reference_or_citation_kind(command) {
            let inside = &chars[open_brace + 1..cursor];
            let mut key_start = if kind == CompletionKind::Citation {
                inside
                    .iter()
                    .rposition(|ch| *ch == ',')
                    .map(|index| index + 1)
                    .unwrap_or(0)
            } else {
                0
            };
            while key_start < inside.len() && inside[key_start].is_whitespace() {
                key_start += 1;
            }
            let prefix: String = inside[key_start..].iter().collect();
            if prefix.chars().all(is_key_char) {
                return Some(CompletionContext {
                    range: open_brace + 1 + key_start..cursor,
                    prefix,
                    kind,
                });
            }
        }
    }

    let mut prefix_start = cursor;
    while prefix_start > 0 && chars[prefix_start - 1].is_ascii_alphabetic() {
        prefix_start -= 1;
    }
    if prefix_start == 0 || chars[prefix_start - 1] != '\\' {
        return None;
    }
    let slash = prefix_start - 1;
    let mut preceding_slashes = 0usize;
    let mut scan = slash;
    while scan > 0 && chars[scan - 1] == '\\' {
        preceding_slashes += 1;
        scan -= 1;
    }
    if preceding_slashes % 2 == 1 {
        return None;
    }
    Some(CompletionContext {
        range: slash..cursor,
        prefix: chars[prefix_start..cursor].iter().collect(),
        kind: CompletionKind::Command,
    })
}

fn reference_or_citation_kind(command: &str) -> Option<CompletionKind> {
    let chars: Vec<char> = command.trim_end().chars().collect();
    let mut name_start = chars.len();
    while name_start > 0 && chars[name_start - 1].is_ascii_alphabetic() {
        name_start -= 1;
    }
    if name_start == 0 || chars[name_start - 1] != '\\' {
        return None;
    }
    let slash = name_start - 1;
    let mut preceding_slashes = 0usize;
    let mut scan = slash;
    while scan > 0 && chars[scan - 1] == '\\' {
        preceding_slashes += 1;
        scan -= 1;
    }
    if preceding_slashes % 2 == 1 {
        return None;
    }
    let name: String = chars[name_start..].iter().collect();
    match name.as_str() {
        "ref" | "autoref" | "eqref" | "pageref" => Some(CompletionKind::Reference),
        "cite" | "citep" | "citet" | "textcite" | "parencite" | "autocite" => {
            Some(CompletionKind::Citation)
        }
        _ => None,
    }
}

fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.' | '/')
}

fn lowercase_prefix_matches(value: &str, lowered_prefix: &str) -> bool {
    let mut prefix = lowered_prefix.chars();
    let Some(mut expected) = prefix.next() else {
        return true;
    };
    for ch in value.chars() {
        for lower in ch.to_lowercase() {
            if lower != expected {
                return false;
            }
            match prefix.next() {
                Some(next) => expected = next,
                None => return true,
            }
        }
    }
    false
}

fn indexed_completion_entries(
    keys: &[String],
    description: &str,
    prefix_lower: &str,
) -> Vec<CompletionEntry> {
    keys.iter()
        .filter(|key| lowercase_prefix_matches(key, prefix_lower))
        .take(COMPLETION_MAX_ENTRIES)
        .map(|key| CompletionEntry {
            label: key.clone(),
            description: description.to_string(),
            insert: key.clone(),
            cursor_offset: key.chars().count(),
        })
        .collect()
}

fn in_comment_or_verbatim(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut index = 0;
    let mut in_comment = false;
    let mut verbatim: Option<&str> = None;
    while index < bytes.len() {
        if in_comment {
            if bytes[index] == b'\n' {
                in_comment = false;
            }
            index += 1;
            continue;
        }
        if let Some(environment) = verbatim {
            if bytes[index] == b'\\'
                && let Some(end_len) = verbatim_end_len(bytes, index, environment.as_bytes())
            {
                index += end_len;
                verbatim = None;
            } else {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'%' && !escaped(bytes, index) {
            in_comment = true;
            index += 1;
            continue;
        }
        if bytes[index] != b'\\' {
            index += 1;
            continue;
        }
        index += 1;
        let name_start = index;
        while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
            index += 1;
        }
        if name_start == index {
            continue;
        }
        let command = &bytes[name_start..index];
        if command == b"verb" {
            if bytes.get(index) == Some(&b'*') {
                index += 1;
            }
            if let Some(delimiter) = char_at(source, index) {
                index += delimiter.len_utf8();
                while let Some(ch) = char_at(source, index) {
                    if ch == delimiter || ch == '\n' {
                        break;
                    }
                    index += ch.len_utf8();
                }
                if char_at(source, index) == Some(delimiter) {
                    index += delimiter.len_utf8();
                }
            }
            continue;
        }
        if command == b"begin" || command == b"end" {
            skip_whitespace(source, &mut index);
            if bytes.get(index) == Some(&b'{')
                && let Some(close) = bytes[index + 1..].iter().position(|byte| *byte == b'}')
            {
                let env_start = index + 1;
                let env_end = env_start + close;
                let environment = &source[env_start..env_end];
                index = env_end + 1;
                if is_verbatim_environment(environment) {
                    if command == b"begin" {
                        verbatim = Some(environment);
                    } else {
                        verbatim = None;
                    }
                }
            }
        }
    }
    in_comment || verbatim.is_some()
}

fn char_at(source: &str, index: usize) -> Option<char> {
    source.get(index..)?.chars().next()
}

fn skip_whitespace(source: &str, index: &mut usize) {
    while let Some(ch) = char_at(source, *index) {
        if !ch.is_whitespace() {
            break;
        }
        *index += ch.len_utf8();
    }
}

fn verbatim_end_len(bytes: &[u8], index: usize, environment: &[u8]) -> Option<usize> {
    let rest = bytes.get(index..)?.strip_prefix(b"\\end{")?;
    if !rest.starts_with(environment) || rest.get(environment.len()) != Some(&b'}') {
        return None;
    }
    Some(5 + environment.len() + 1)
}

fn escaped(bytes: &[u8], index: usize) -> bool {
    let mut count = 0;
    let mut cursor = index;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        count += 1;
        cursor -= 1;
    }
    count % 2 == 1
}

fn is_verbatim_environment(environment: &str) -> bool {
    matches!(
        environment,
        "verbatim" | "verbatim*" | "lstlisting" | "minted" | "alltt"
    )
}

const ENVIRONMENT_NAMES: &[&str] = &[
    "align",
    "align*",
    "document",
    "enumerate",
    "equation",
    "equation*",
    "figure",
    "itemize",
    "minipage",
    "table",
    "verbatim",
];

const COMMAND_SNIPPETS: &[(&str, &str, &str, usize)] = &[
    (
        "begin",
        "Environment snippet",
        "\\begin{document}\n    \n\\end{document}",
        21,
    ),
    ("caption", "Caption", "\\caption{}", 9),
    ("cite", "Citation", "\\cite{}", 6),
    ("documentclass", "Document class", "\\documentclass{}", 15),
    ("emph", "Emphasis", "\\emph{}", 6),
    ("end", "End environment", "\\end{}", 5),
    ("footnote", "Footnote", "\\footnote{}", 10),
    ("href", "Hyperlink", "\\href{}{}", 6),
    ("includegraphics", "Image", "\\includegraphics{}", 17),
    ("item", "List item", "\\item ", 6),
    ("label", "Label", "\\label{}", 7),
    ("maketitle", "Title", "\\maketitle", 10),
    ("paragraph", "Paragraph", "\\paragraph{}", 11),
    ("ref", "Reference", "\\ref{}", 5),
    ("section", "Section", "\\section{}", 9),
    ("subsection", "Subsection", "\\subsection{}", 12),
    ("textbf", "Bold text", "\\textbf{}", 8),
    ("textit", "Italic text", "\\textit{}", 8),
    ("texttt", "Monospace text", "\\texttt{}", 8),
    ("title", "Title", "\\title{}", 7),
    ("usepackage", "Package", "\\usepackage{}", 12),
];

fn completion_entries(environment: bool, prefix_lower: &str) -> Vec<CompletionEntry> {
    if environment {
        return ENVIRONMENT_NAMES
            .iter()
            .filter(|name| lowercase_prefix_matches(name, prefix_lower))
            .take(COMPLETION_MAX_ENTRIES)
            .map(|name| CompletionEntry {
                label: (*name).to_string(),
                description: "environment".to_string(),
                insert: (*name).to_string(),
                cursor_offset: name.chars().count(),
            })
            .collect();
    }

    COMMAND_SNIPPETS
        .iter()
        .filter(|entry| lowercase_prefix_matches(entry.0, prefix_lower))
        .take(COMPLETION_MAX_ENTRIES)
        .map(
            |(label, description, insert, cursor_offset)| CompletionEntry {
                label: (*label).to_string(),
                description: (*description).to_string(),
                insert: (*insert).to_string(),
                cursor_offset: *cursor_offset,
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_commands_only_after_a_single_backslash() {
        let context = completion_context("text \\sect").unwrap();
        assert_eq!(context.prefix, "sect");
        assert_eq!(context.range, 5..10);
        assert_eq!(context.kind, CompletionKind::Command);
        assert!(completion_context("text \\\\").is_none());
    }

    #[test]
    fn suggests_environment_names_inside_begin_and_end() {
        let begin = completion_context("\\begin{doc").unwrap();
        assert_eq!(begin.kind, CompletionKind::Environment);
        assert_eq!(begin.prefix, "doc");
        let end = completion_context("\\end{align").unwrap();
        assert_eq!(end.kind, CompletionKind::Environment);
    }

    #[test]
    fn suggests_labels_and_citations_inside_arguments() {
        let reference = completion_context("See \\ref{sec:").unwrap();
        assert_eq!(reference.kind, CompletionKind::Reference);
        assert_eq!(reference.prefix, "sec:");
        assert_eq!(reference.range, 9..13);

        let citation = completion_context("\\cite{knuth, lam").unwrap();
        assert_eq!(citation.kind, CompletionKind::Citation);
        assert_eq!(citation.prefix, "lam");
        assert_eq!(citation.range, 13..16);

        let empty = completion_context("\\autoref{").unwrap();
        assert_eq!(empty.kind, CompletionKind::Reference);
        assert_eq!(empty.prefix, "");
    }

    #[test]
    fn ignores_comments_and_verbatim_environments() {
        assert!(completion_context("% \\sect").is_none());
        assert!(completion_context("\\begin{verbatim}\n\\sect").is_none());
        assert!(completion_context("\\verb|\\section|").is_none());
        assert!(completion_context("\\% \\sect").is_some());
        assert!(completion_context("\\begin{verbatim}\nx\\end{verbatim}\n\\sect").is_some());
    }

    #[test]
    fn handles_large_verbatim_blocks_without_breaking_completion() {
        let mut source = String::from("\\begin{lstlisting}\n");
        source.push_str(&"x".repeat(20_000));
        source.push_str("\\end{lstlisting}\n\\sect");
        assert!(completion_context(&source).is_some());
    }

    #[test]
    fn command_snippets_replace_prefix_and_place_cursor_inside() {
        let section = completion_entries(false, "sect")
            .into_iter()
            .find(|entry| entry.label == "section")
            .unwrap();
        assert_eq!(section.insert, "\\section{}");
        assert_eq!(section.cursor_offset, 9);
    }

    #[test]
    fn filters_completion_candidates_before_building_entries() {
        assert!(lowercase_prefix_matches("Section", "sec"));
        assert!(!lowercase_prefix_matches("Section", "sectx"));
        assert!(lowercase_prefix_matches("İstanbul", "i"));
        assert!(lowercase_prefix_matches("ÉLAN", "él"));
        assert!(lowercase_prefix_matches("anything", ""));

        let commands = completion_entries(false, "sect");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].label, "section");
        let environments = completion_entries(true, "eq");
        assert_eq!(
            environments
                .iter()
                .map(|entry| entry.label.as_str())
                .collect::<Vec<_>>(),
            vec!["equation", "equation*"]
        );

        let keys: Vec<String> = (0..100).map(|index| format!("key-{index:03}")).collect();
        let matches = indexed_completion_entries(&keys, "citation", "key-09");
        assert_eq!(matches.len(), 10);
        assert_eq!(matches[0].label, "key-090");
        assert_eq!(matches[9].label, "key-099");
    }

    #[test]
    fn completion_closes_when_cursor_moves_away_from_its_range() {
        let state = CompletionState {
            range: Some(5..9),
            ..CompletionState::default()
        };
        assert!(!completion_cursor_invalid(&state, 9));
        assert!(completion_cursor_invalid(&state, 8));
        assert!(completion_cursor_invalid(&state, 10));
        let pending = CompletionState {
            range: Some(5..9),
            pending_update: true,
            ..CompletionState::default()
        };
        assert!(!completion_cursor_invalid(&pending, 8));
        let inactive = CompletionState::default();
        assert!(!completion_cursor_invalid(&inactive, 0));
    }

    #[test]
    fn completion_replacement_snapshots_without_holding_state_borrow() {
        let state = Rc::new(RefCell::new(CompletionState {
            range: Some(3..7),
            entries: vec![CompletionEntry {
                label: "section".to_string(),
                description: "Section".to_string(),
                insert: "\\section{}".to_string(),
                cursor_offset: 9,
            }],
            rows: 1,
            ..CompletionState::default()
        }));
        let replacement = {
            let borrowed = state.borrow();
            completion_replacement(&borrowed, 0)
        }
        .expect("entry exists");
        {
            let mut borrowed = state.borrow_mut();
            borrowed.range = None;
            borrowed.entries.clear();
        }
        assert_eq!(
            replacement,
            CompletionReplacement {
                range: 3..7,
                insert: "\\section{}".to_string(),
                cursor_offset: 9,
            }
        );
    }

    #[test]
    fn completion_navigation_selects_the_first_row_and_moves_with_arrows() {
        let mut navigation = CompletionNavigation::default();
        navigation.select_first(4);
        assert_eq!(navigation.confirmation_index(), Some(0));

        assert_eq!(navigation.move_selection(true, 4), Some(1));
        assert_eq!(navigation.move_selection(false, 4), Some(0));
        assert_eq!(navigation.move_selection(false, 4), Some(0));

        navigation.reset();
        assert_eq!(navigation.confirmation_index(), None);
        assert_eq!(navigation.move_selection(false, 4), Some(3));
    }

    #[test]
    fn completion_navigation_does_not_select_when_there_are_no_rows() {
        let mut navigation = CompletionNavigation::default();
        assert_eq!(navigation.move_selection(true, 0), None);
        assert_eq!(navigation.confirmation_index(), None);
    }

    #[test]
    fn completion_scroll_does_not_move_for_a_visible_row() {
        assert_eq!(
            scroll_value_for_row(10.0, 100.0, 0.0, 500.0, 20.0, 40.0),
            10.0
        );
    }

    #[test]
    fn completion_scroll_reveals_rows_above_and_below_the_viewport() {
        assert_eq!(scroll_value_for_row(10.0, 100.0, 0.0, 500.0, 0.0, 5.0), 0.0);
        assert_eq!(
            scroll_value_for_row(10.0, 100.0, 0.0, 500.0, 105.0, 125.0),
            25.0
        );
    }

    #[test]
    fn completion_scroll_clamps_to_adjustment_limits() {
        assert_eq!(
            scroll_value_for_row(10.0, 100.0, 0.0, 110.0, 105.0, 115.0),
            10.0
        );
    }

    #[test]
    fn completion_popup_prefers_space_below_the_cursor() {
        assert_eq!(
            completion_placement((160, 100), 20, (480, 360), 120),
            Some(CompletionPlacement {
                anchor: (160, 100),
                side: CompletionSide::Below,
                max_height: 120,
            })
        );
    }

    #[test]
    fn completion_popup_flips_above_near_the_editor_bottom() {
        assert_eq!(
            completion_placement((200, 350), 20, (480, 380), 120),
            Some(CompletionPlacement {
                anchor: (200, 330),
                side: CompletionSide::Above,
                max_height: 120,
            })
        );
    }

    #[test]
    fn completion_popup_clamps_anchor_and_height_to_the_editor_viewport() {
        assert_eq!(
            completion_placement((500, 200), 20, (100, 320), 180),
            Some(CompletionPlacement {
                anchor: (99, 180),
                side: CompletionSide::Above,
                max_height: 154,
            })
        );
        assert_eq!(completion_placement((0, 0), 20, (0, 320), 180), None);
        assert_eq!(completion_placement((0, 10), 20, (100, 20), 90), None);
    }

    #[test]
    fn completion_popup_height_never_exceeds_available_space() {
        assert_eq!(
            completion_placement((40, 100), 20, (160, 130), 180),
            Some(CompletionPlacement {
                anchor: (40, 80),
                side: CompletionSide::Above,
                max_height: 54,
            })
        );
    }

    #[test]
    fn completion_popup_uses_the_larger_preferred_height_when_space_allows() {
        assert_eq!(
            completion_placement((40, 100), 20, (480, 600), 500),
            Some(CompletionPlacement {
                anchor: (40, 100),
                side: CompletionSide::Below,
                max_height: COMPLETION_MAX_HEIGHT,
            })
        );
    }

    #[test]
    fn completion_activity_includes_pending_updates_and_visible_popovers() {
        assert!(!completion_is_active(false, false, false));
        assert!(completion_is_active(true, false, false));
        assert!(completion_is_active(false, true, false));
        assert!(completion_is_active(false, false, true));
    }
}
