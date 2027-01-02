use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, glib};

const SMOOTH_CARET_RATE: f64 = 38.0;
const CARET_BLINK_MS: u64 = 530;
const CARET_WIDTH: f64 = 2.0;
const CARET_SNAP_DISTANCE: f64 = 600.0;

#[derive(Clone, Copy, PartialEq)]
struct CaretRect {
    x: f64,
    y: f64,
    height: f64,
}

struct CaretState {
    current: CaretRect,
    target: CaretRect,
    cached_buf_rect: Option<(i32, i32, i32)>,
    has_position: bool,
    enabled: bool,
    blink_on: bool,
    blink_generation: u64,
    blink_running: bool,
    tick: Option<gtk::TickCallbackId>,
    last_frame: i64,
}

impl CaretState {
    fn new() -> Self {
        let rect = CaretRect {
            x: 0.0,
            y: 0.0,
            height: 0.0,
        };
        Self {
            current: rect,
            target: rect,
            cached_buf_rect: None,
            has_position: false,
            enabled: false,
            blink_on: true,
            blink_generation: 0,
            blink_running: false,
            tick: None,
            last_frame: 0,
        }
    }
}

fn compute_caret_rect(
    view: &sourceview5::View,
    caret_layer: &gtk::Fixed,
    cached_buf_rect: &mut Option<(i32, i32, i32)>,
    recompute_buffer_pos: bool,
) -> Option<CaretRect> {
    let (buf_x, buf_y, buf_h) = if !recompute_buffer_pos && let Some(cached) = *cached_buf_rect {
        cached
    } else {
        let buffer = view.buffer();
        let insert_mark = buffer.mark("insert")?;
        let iter = buffer.iter_at_mark(&insert_mark);
        let (strong, _weak) = view.cursor_locations(Some(&iter));
        let rect = (strong.x(), strong.y(), strong.height());
        *cached_buf_rect = Some(rect);
        rect
    };

    let height = buf_h as f64;
    if height <= 0.0 {
        return None;
    }

    let (widget_x, widget_y) =
        view.buffer_to_window_coords(gtk::TextWindowType::Widget, buf_x, buf_y);
    let point = view.compute_point(
        caret_layer,
        &gtk::graphene::Point::new(widget_x as f32, widget_y as f32),
    )?;

    Some(CaretRect {
        x: point.x() as f64,
        y: point.y() as f64,
        height,
    })
}

fn place_caret_canvas(
    caret_layer: &gtk::Fixed,
    caret_canvas: &gtk::DrawingArea,
    rect: CaretRect,
) -> bool {
    let layer_w = caret_layer.width() as f64;
    let layer_h = caret_layer.height() as f64;
    let off_screen = layer_w > 0.0
        && layer_h > 0.0
        && (rect.y + rect.height < 0.0
            || rect.y > layer_h
            || rect.x + CARET_WIDTH < 0.0
            || rect.x > layer_w);

    if off_screen {
        if caret_canvas.is_visible() {
            caret_canvas.set_visible(false);
        }
        return false;
    }

    let was_hidden = !caret_canvas.is_visible();
    if was_hidden {
        caret_canvas.set_visible(true);
    }

    let height = rect.height.ceil().max(1.0) as i32;
    let height_changed = caret_canvas.content_height() != height;
    if height_changed {
        caret_canvas.set_content_height(height);
    }
    let transform = gtk::gsk::Transform::new()
        .translate(&gtk::graphene::Point::new(rect.x as f32, rect.y as f32));
    caret_layer.set_child_transform(caret_canvas, Some(&transform));
    was_hidden || height_changed
}

fn stop_caret_blink(caret: &mut CaretState) {
    caret.blink_generation = caret.blink_generation.wrapping_add(1);
    caret.blink_running = false;
    caret.blink_on = true;
}

fn reset_caret_blink(
    state: &Rc<RefCell<CaretState>>,
    canvas: &gtk::DrawingArea,
    caret: &mut CaretState,
    restart: bool,
) {
    caret.blink_on = true;
    if !caret.enabled {
        stop_caret_blink(caret);
        return;
    }
    if caret.blink_running && !restart {
        return;
    }
    caret.blink_generation = caret.blink_generation.wrapping_add(1);
    let generation = caret.blink_generation;
    caret.blink_running = true;

    let timer_state = Rc::clone(state);
    let timer_canvas = canvas.clone();
    glib::timeout_add_local(Duration::from_millis(CARET_BLINK_MS), move || {
        let keep_running = {
            let mut caret = timer_state.borrow_mut();
            if !caret.enabled || caret.blink_generation != generation {
                if caret.blink_generation == generation {
                    caret.blink_running = false;
                }
                false
            } else {
                if caret.tick.is_none() {
                    caret.blink_on = !caret.blink_on;
                }
                true
            }
        };

        if keep_running {
            timer_canvas.queue_draw();
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

fn start_caret_animation(
    caret_layer: &gtk::Fixed,
    caret_canvas: &gtk::DrawingArea,
    state: &Rc<RefCell<CaretState>>,
) {
    let tick_state = Rc::clone(state);
    let tick_layer = caret_layer.clone();
    let tick_canvas = caret_canvas.clone();
    let id = caret_canvas.add_tick_callback(move |_widget, clock| {
        let (position, finished, redraw) = {
            let mut caret = tick_state.borrow_mut();
            if !caret.enabled {
                caret.tick = None;
                (None, true, false)
            } else {
                let dx = caret.target.x - caret.current.x;
                let dy = caret.target.y - caret.current.y;
                let dh = caret.target.height - caret.current.height;

                if dx.abs() < 0.2 && dy.abs() < 0.2 && dh.abs() < 0.2 {
                    caret.current = caret.target;
                    caret.last_frame = 0;
                    caret.tick = None;
                    caret.blink_on = true;
                    (Some(caret.current), true, true)
                } else {
                    let frame_time = clock.frame_time();
                    let dt = if caret.last_frame > 0 && frame_time > caret.last_frame {
                        ((frame_time - caret.last_frame) as f64 / 1_000_000.0)
                            .clamp(1.0 / 240.0, 0.05)
                    } else {
                        1.0 / 60.0
                    };
                    caret.last_frame = frame_time;
                    let alpha = 1.0 - (-SMOOTH_CARET_RATE * dt).exp();
                    caret.current.x += dx * alpha;
                    caret.current.y += dy * alpha;
                    caret.current.height += dh * alpha;
                    (Some(caret.current), false, true)
                }
            }
        };

        if let Some(rect) = position {
            place_caret_canvas(&tick_layer, &tick_canvas, rect);
        }
        if redraw {
            tick_canvas.queue_draw();
        }
        if finished {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    state.borrow_mut().tick = Some(id);
}

fn refresh_caret(
    view: &sourceview5::View,
    caret_layer: &gtk::Fixed,
    caret_canvas: &gtk::DrawingArea,
    state: &Rc<RefCell<CaretState>>,
    animate: bool,
    recompute_buffer_pos: bool,
) {
    let enabled = view.has_focus() && view.is_mapped();
    let mut caret = state.borrow_mut();
    let target = if enabled {
        compute_caret_rect(
            view,
            caret_layer,
            &mut caret.cached_buf_rect,
            recompute_buffer_pos,
        )
    } else {
        caret.cached_buf_rect = None;
        None
    };

    let was_enabled = caret.enabled;
    caret.enabled = enabled && target.is_some();

    if !caret.enabled {
        if let Some(tick) = caret.tick.take() {
            tick.remove();
        }
        stop_caret_blink(&mut caret);
        caret.has_position = false;
        drop(caret);
        caret_canvas.set_visible(false);
        return;
    }

    let target = target.expect("target exists when caret is enabled");
    let changed = !caret.has_position
        || (target.x - caret.target.x).abs() > 0.2
        || (target.y - caret.target.y).abs() > 0.2
        || (target.height - caret.target.height).abs() > 0.2;
    if !changed {
        drop(caret);
        return;
    }

    let distance = (target.x - caret.current.x).abs()
        + (target.y - caret.current.y).abs()
        + (target.height - caret.current.height).abs();
    let snap = !animate || !caret.has_position || !was_enabled || distance > CARET_SNAP_DISTANCE;

    caret.target = target;
    if animate || !was_enabled {
        reset_caret_blink(state, caret_canvas, &mut caret, animate);
    }

    let mut start_animation = false;
    let mut place_target = None;
    if snap {
        if let Some(tick) = caret.tick.take() {
            tick.remove();
        }
        caret.current = target;
        caret.has_position = true;
        place_target = Some(target);
    } else if caret.tick.is_none() {
        caret.last_frame = 0;
        start_animation = true;
    }

    drop(caret);
    let mut needs_redraw = animate || !was_enabled;
    if let Some(rect) = place_target {
        needs_redraw |= place_caret_canvas(caret_layer, caret_canvas, rect);
    }
    if start_animation {
        start_caret_animation(caret_layer, caret_canvas, state);
    }
    if needs_redraw {
        caret_canvas.queue_draw();
    }
}

pub fn install_smooth_caret(view: &sourceview5::View, caret_layer: &gtk::Fixed) {
    let state = Rc::new(RefCell::new(CaretState::new()));
    // Keep GTK's cursor flag enabled so arrow-key navigation continues to work,
    // but paint the native caret transparent while our smooth caret is active.
    view.add_css_class("smooth-caret");

    let caret_canvas = gtk::DrawingArea::new();
    caret_canvas.set_can_target(false);
    caret_canvas.set_content_width(CARET_WIDTH as i32);
    caret_canvas.set_content_height(1);
    caret_canvas.set_halign(gtk::Align::Start);
    caret_canvas.set_valign(gtk::Align::Start);
    caret_layer.put(&caret_canvas, 0.0, 0.0);

    let draw_state = Rc::clone(&state);
    let draw_view = view.clone();
    caret_canvas.set_draw_func(move |_area, cr, _width, height| {
        let caret = draw_state.borrow();
        if !caret.enabled || !caret.has_position || !caret.blink_on {
            return;
        }
        let rect = caret.current;
        if rect.height <= 0.0 || height <= 0 {
            return;
        }

        let color = draw_view.color();
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        cr.rectangle(0.0, 0.0, CARET_WIDTH, height as f64);
        let _ = cr.fill();
    });

    {
        let mark_state = Rc::clone(&state);
        let mark_view = view.clone();
        let mark_layer = caret_layer.clone();
        let mark_canvas = caret_canvas.clone();
        view.buffer().connect_mark_set(move |_, _iter, mark| {
            if mark.name().is_some_and(|name| name.as_str() == "insert") {
                refresh_caret(
                    &mark_view,
                    &mark_layer,
                    &mark_canvas,
                    &mark_state,
                    true,
                    true,
                );
            }
        });
    }
    {
        // Typing, deletion, paste, and undo move the insert mark through text
        // gravity adjustments, which do not emit `mark-set` — only `changed`.
        let changed_state = Rc::clone(&state);
        let changed_view = view.clone();
        let changed_layer = caret_layer.clone();
        let changed_canvas = caret_canvas.clone();
        view.buffer().connect_changed(move |_| {
            refresh_caret(
                &changed_view,
                &changed_layer,
                &changed_canvas,
                &changed_state,
                true,
                true,
            );
        });
    }
    {
        let focus_state = Rc::clone(&state);
        let focus_view = view.clone();
        let focus_layer = caret_layer.clone();
        let focus_canvas = caret_canvas.clone();
        view.connect_has_focus_notify(move |_| {
            refresh_caret(
                &focus_view,
                &focus_layer,
                &focus_canvas,
                &focus_state,
                false,
                true,
            );
        });
    }
    {
        let map_state = Rc::clone(&state);
        let map_view = view.clone();
        let map_layer = caret_layer.clone();
        let map_canvas = caret_canvas.clone();
        view.connect_map(move |_| {
            refresh_caret(&map_view, &map_layer, &map_canvas, &map_state, false, true);
        });
    }
    for adjustment in [view.vadjustment(), view.hadjustment()]
        .into_iter()
        .flatten()
    {
        let value_state = Rc::clone(&state);
        let value_view = view.clone();
        let value_layer = caret_layer.clone();
        let value_canvas = caret_canvas.clone();
        adjustment.connect_value_changed(move |_| {
            refresh_caret(
                &value_view,
                &value_layer,
                &value_canvas,
                &value_state,
                false,
                false,
            );
        });

        let changed_state = Rc::clone(&state);
        let changed_view = view.clone();
        let changed_layer = caret_layer.clone();
        let changed_canvas = caret_canvas.clone();
        adjustment.connect_changed(move |_| {
            refresh_caret(
                &changed_view,
                &changed_layer,
                &changed_canvas,
                &changed_state,
                false,
                true,
            );
        });
    }

    view.grab_focus();
    refresh_caret(view, caret_layer, &caret_canvas, &state, false, true);
}
