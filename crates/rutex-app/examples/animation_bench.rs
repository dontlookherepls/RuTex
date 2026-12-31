use std::cell::RefCell;
use std::rc::Rc;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, glib, graphene};

struct BenchState {
    frames: Vec<f64>,
    last_frame: i64,
    frame_idx: usize,
    revealed: bool,
}

fn main() {
    gtk::init().unwrap();

    let window = gtk::Window::new();
    window.set_default_size(900, 600);
    window.set_title(Some("RuTex animation benchmark"));
    let main_loop = glib::MainLoop::new(None, false);

    let overlay = gtk::Overlay::new();
    let background = gtk::Box::new(gtk::Orientation::Vertical, 0);
    background.set_hexpand(true);
    background.set_vexpand(true);
    overlay.set_child(Some(&background));

    let sidebar_content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar_content.set_size_request(280, -1);
    sidebar_content.set_hexpand(false);
    sidebar_content.set_vexpand(true);
    for i in 0..80 {
        sidebar_content.append(&gtk::Label::new(Some(&format!("File {i}.tex"))));
    }
    let sidebar = gtk::Revealer::new();
    sidebar.set_transition_type(gtk::RevealerTransitionType::SlideRight);
    sidebar.set_transition_duration(180);
    sidebar.set_child(Some(&sidebar_content));
    sidebar.set_reveal_child(false);
    sidebar.set_halign(gtk::Align::Start);
    sidebar.set_valign(gtk::Align::Fill);
    overlay.add_overlay(&sidebar);

    let panel_content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    panel_content.set_size_request(360, 240);
    for i in 0..24 {
        panel_content.append(&gtk::Label::new(Some(&format!("Output line {i}"))));
    }
    let panel = gtk::Revealer::new();
    panel.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    panel.set_transition_duration(180);
    panel.set_child(Some(&panel_content));
    panel.set_reveal_child(false);
    panel.set_halign(gtk::Align::End);
    panel.set_valign(gtk::Align::End);
    panel.set_margin_end(12);
    panel.set_margin_bottom(12);
    overlay.add_overlay(&panel);

    let toolbar_fixed = gtk::Fixed::new();
    toolbar_fixed.set_halign(gtk::Align::End);
    toolbar_fixed.set_valign(gtk::Align::Start);
    toolbar_fixed.set_margin_top(24);
    toolbar_fixed.set_margin_end(24);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    toolbar.set_size_request(180, 36);
    toolbar.append(&gtk::Label::new(Some("Selection toolbar")));
    toolbar_fixed.put(&toolbar, 0.0, 0.0);
    overlay.add_overlay(&toolbar_fixed);

    let state = Rc::new(RefCell::new(BenchState {
        frames: Vec::new(),
        last_frame: 0,
        frame_idx: 0,
        revealed: false,
    }));

    let panel_clone = panel.clone();
    let sidebar_clone = sidebar.clone();
    let toolbar_clone = toolbar.clone();
    window.set_child(Some(&overlay));

    let fixed_clone = toolbar_fixed.clone();
    let quit_loop = main_loop.clone();
    window.add_tick_callback(move |_window, clock| {
        let frame_time = clock.frame_time();
        let mut state = state.borrow_mut();
        if state.last_frame > 0 && state.frame_idx >= 10 {
            let delta = (frame_time - state.last_frame) as f64 / 1_000.0;
            state.frames.push(delta);
        }
        state.last_frame = frame_time;

        if state.frame_idx.is_multiple_of(30) {
            state.revealed = !state.revealed;
            sidebar_clone.set_reveal_child(state.revealed);
            panel_clone.set_reveal_child(state.revealed);
        }

        let phase = (state.frame_idx as f32 * 0.12).sin() * 0.5 + 0.5;
        toolbar_clone.set_opacity(f64::from(0.45 + phase * 0.55));
        let transform =
            gtk::gsk::Transform::new().translate(&graphene::Point::new(0.0, phase * 8.0));
        fixed_clone.set_child_transform(&toolbar_clone, Some(&transform));

        state.frame_idx += 1;
        if state.frame_idx >= 360 {
            let mut frames = state.frames.clone();
            frames.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let n = frames.len();
            let avg = frames.iter().sum::<f64>() / n as f64;
            let p50 = frames[n / 2];
            let p90 = frames[n * 9 / 10];
            let p99 = frames[n * 99 / 100];
            let max = frames[n - 1];
            eprintln!(
                "animation frames={n} avg={avg:.3}ms p50={p50:.3}ms p90={p90:.3}ms p99={p99:.3}ms max={max:.3}ms"
            );
            quit_loop.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });

    window.present();
    main_loop.run();
}
