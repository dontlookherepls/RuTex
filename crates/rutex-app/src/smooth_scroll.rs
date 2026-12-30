use std::cell::RefCell;
use std::rc::Rc;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, glib};

const SMOOTH_SCROLL_WHEEL_STEP: f64 = 60.0;
const SMOOTH_SCROLL_WHEEL_RATE: f64 = 28.0;
const SMOOTH_SCROLL_MIN_DELTA: f64 = 0.4;

struct SmoothScrollState {
    target: f64,
    rate: f64,
    applying: bool,
    last_frame: i64,
    tick: Option<gtk::TickCallbackId>,
}

pub fn install_smooth_scrolling(scrolled: &gtk::ScrolledWindow) {
    let vadj = scrolled.vadjustment();
    let state = Rc::new(RefCell::new(SmoothScrollState {
        target: vadj.value(),
        rate: SMOOTH_SCROLL_WHEEL_RATE,
        applying: false,
        last_frame: 0,
        tick: None,
    }));

    let sync_state = Rc::clone(&state);
    vadj.connect_value_changed(move |adj| {
        let mut state = sync_state.borrow_mut();
        if !state.applying {
            state.target = adj.value();
        }
    });

    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);

    let scroll_state = Rc::clone(&state);
    let scroll_widget = scrolled.clone();
    controller.connect_scroll(move |controller, _dx, dy| {
        if dy == 0.0 {
            return glib::Propagation::Proceed;
        }

        let adj = scroll_widget.vadjustment();
        let lower = adj.lower();
        let upper = (adj.upper() - adj.page_size()).max(lower);
        if upper <= lower {
            return glib::Propagation::Proceed;
        }

        // Only smooth discrete mouse wheel events; let touchpad/surface scrolling
        // use GTK's native 1:1 tracking and kinetic momentum.
        if controller.unit() != gdk::ScrollUnit::Wheel {
            return glib::Propagation::Proceed;
        }
        let delta = dy * SMOOTH_SCROLL_WHEEL_STEP;
        let rate = SMOOTH_SCROLL_WHEEL_RATE;

        let mut state = scroll_state.borrow_mut();
        if state.tick.is_none() {
            state.target = adj.value();
            state.last_frame = 0;
        }
        state.rate = rate;
        state.target = (state.target + delta).clamp(lower, upper);
        if state.tick.is_some() {
            return glib::Propagation::Stop;
        }
        drop(state);

        let tick_state = Rc::clone(&scroll_state);
        let tick_widget = scroll_widget.clone();
        let id = scroll_widget.add_tick_callback(move |_widget, clock| {
            let adj = tick_widget.vadjustment();
            let lower = adj.lower();
            let upper = (adj.upper() - adj.page_size()).max(lower);

            let (next_value, finished) = {
                let mut state = tick_state.borrow_mut();
                state.target = state.target.clamp(lower, upper);

                let current = adj.value();
                let remaining = state.target - current;
                if remaining.abs() < SMOOTH_SCROLL_MIN_DELTA {
                    state.last_frame = 0;
                    state.tick = None;
                    state.applying = true;
                    (state.target, true)
                } else {
                    let frame_time = clock.frame_time();
                    let dt = if state.last_frame > 0 && frame_time > state.last_frame {
                        ((frame_time - state.last_frame) as f64 / 1_000_000.0)
                            .clamp(1.0 / 240.0, 0.05)
                    } else {
                        1.0 / 60.0
                    };
                    state.last_frame = frame_time;

                    let alpha = 1.0 - (-state.rate * dt).exp();
                    state.applying = true;
                    (current + remaining * alpha, false)
                }
            };

            adj.set_value(next_value);
            tick_state.borrow_mut().applying = false;

            if finished {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        scroll_state.borrow_mut().tick = Some(id);

        glib::Propagation::Stop
    });

    scrolled.add_controller(controller);
}
