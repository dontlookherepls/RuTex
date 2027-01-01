use std::cell::Cell;
use std::rc::Rc;

use relm4::adw::prelude::*;
use relm4::gtk::glib;

#[derive(Clone)]
pub struct WrapWidthQuantizer {
    state: Rc<State>,
}

struct State {
    source_view: sourceview5::View,
    enabled: Cell<bool>,
    suspended: Cell<bool>,
    margin_end: Cell<i32>,
    cell_width: Cell<i32>,
    updating: Cell<bool>,
}

impl WrapWidthQuantizer {
    pub fn install(view: &sourceview5::View, enabled: bool) -> Self {
        let state = Rc::new(State {
            source_view: view.clone(),
            enabled: Cell::new(enabled),
            suspended: Cell::new(false),
            margin_end: Cell::new(0),
            cell_width: Cell::new(0),
            updating: Cell::new(false),
        });
        let weak = Rc::downgrade(&state);
        view.connect_notify_local(Some("width"), move |_, _| {
            if let Some(state) = weak.upgrade() {
                apply(&state);
            }
        });
        let map_weak = Rc::downgrade(&state);
        view.connect_map(move |_| {
            if let Some(state) = map_weak.upgrade() {
                glib::idle_add_local_once(move || apply(&state));
            }
        });
        let quantizer = Self { state };
        quantizer.apply();
        let idle_weak = Rc::downgrade(&quantizer.state);
        glib::idle_add_local_once(move || {
            if let Some(state) = idle_weak.upgrade() {
                apply(&state);
            }
        });
        quantizer
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.state.enabled.set(enabled);
        self.apply();
    }

    pub fn set_suspended(&self, suspended: bool) {
        if self.state.suspended.replace(suspended) != suspended && !suspended {
            apply(&self.state);
        }
    }

    fn apply(&self) {
        apply(&self.state);
    }
}

fn apply(state: &State) {
    if state.updating.get() || state.suspended.get() {
        return;
    }
    let current_margin = state.margin_end.get();
    let new_margin = if state.enabled.get() {
        let width = state.source_view.width();
        if width <= 0 {
            return;
        }
        let cell_width = cell_width(state);
        if cell_width <= 0 {
            return;
        }
        quantized_margin(width.saturating_add(current_margin), cell_width, true)
    } else {
        0
    };
    if new_margin == current_margin {
        return;
    }
    state.updating.set(true);
    state.margin_end.set(new_margin);
    state.source_view.set_margin_end(new_margin);
    state.updating.set(false);
}

fn cell_width(state: &State) -> i32 {
    let cached = state.cell_width.get();
    if cached > 0 {
        return cached;
    }
    let layout = state.source_view.create_pango_layout(Some("M"));
    let (width, _) = layout.pixel_size();
    if width > 0 {
        state.cell_width.set(width);
    }
    width
}

fn quantized_margin(available_width: i32, cell_width: i32, enabled: bool) -> i32 {
    if !enabled || available_width <= 0 || cell_width <= 0 {
        0
    } else {
        available_width % cell_width
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantized_margin_keeps_content_width_on_character_grid() {
        assert_eq!(quantized_margin(101, 9, true), 2);
        assert_eq!(quantized_margin(101, 9, false), 0);
        assert_eq!(quantized_margin(0, 9, true), 0);
        assert_eq!(quantized_margin(101, 0, true), 0);
        for width in 90..=120 {
            let margin = quantized_margin(width, 9, true);
            assert_eq!((width - margin) % 9, 0);
            assert!(margin < 9);
        }
    }
}
