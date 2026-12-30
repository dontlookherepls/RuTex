use relm4::RelmWidgetExt;
use relm4::gtk::{self, glib};
use sourceview5::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

fn main() {
    gtk::init().unwrap();

    let lang_manager = sourceview5::LanguageManager::new();
    let buffer = match lang_manager.language("latex") {
        Some(lang) => sourceview5::Buffer::with_language(&lang),
        None => sourceview5::Buffer::new(None),
    };
    buffer.set_highlight_matching_brackets(true);
    let mut text = String::new();
    for i in 0..600 {
        text.push_str(&format!(
            "\\section{{Section {i}}} This is a line of LaTeX text with some $x^2 + y^2 = z^2$ math and words to wrap around the editor width.\n"
        ));
    }
    buffer.set_text(&text);

    let view = sourceview5::View::with_buffer(&buffer);
    view.set_monospace(true);
    view.set_show_line_numbers(true);
    view.set_highlight_current_line(true);
    view.set_auto_indent(true);
    view.set_insert_spaces_instead_of_tabs(true);
    view.set_tab_width(2);
    view.set_margin_all(4);
    view.set_wrap_mode(gtk::WrapMode::WordChar);

    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_hexpand(true);
    scrolled.set_child(Some(&view));

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&scrolled));
    let fixed = gtk::Fixed::new();
    fixed.set_can_target(false);
    fixed.set_hexpand(true);
    fixed.set_vexpand(true);
    overlay.add_overlay(&fixed);

    let window = gtk::Window::new();
    window.set_default_size(1120, 800);
    window.set_child(Some(&overlay));
    window.present();
    view.grab_focus();

    let vadj = scrolled.vadjustment();
    struct BenchState {
        frames: Vec<f64>,
        last_frame: i64,
        start_frame: i64,
        frame_idx: usize,
        set_value_total: f64,
        set_value_max: f64,
    }
    let state = Rc::new(RefCell::new(BenchState {
        frames: Vec::new(),
        last_frame: 0,
        start_frame: 0,
        frame_idx: 0,
        set_value_total: 0.0,
        set_value_max: 0.0,
    }));

    let with_caret_move = std::env::args().any(|a| a == "--with-caret");
    let caret_canvas = gtk::DrawingArea::new();
    caret_canvas.set_can_target(false);
    caret_canvas.set_content_width(2);
    caret_canvas.set_content_height(18);
    if with_caret_move {
        caret_canvas.set_draw_func(|_a, cr, w, h| {
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            cr.rectangle(0.0, 0.0, w as f64, h as f64);
            let _ = cr.fill();
        });
        fixed.put(&caret_canvas, 0.0, 0.0);
        let view_c = view.clone();
        let fixed_c = fixed.clone();
        let canvas_c = caret_canvas.clone();
        vadj.connect_value_changed(move |_| {
            let buffer = view_c.buffer();
            if let Some(mark) = buffer.mark("insert") {
                let iter = buffer.iter_at_mark(&mark);
                let (strong, _) = view_c.cursor_locations(Some(&iter));
                let (wx, wy) = view_c.buffer_to_window_coords(
                    gtk::TextWindowType::Widget,
                    strong.x(),
                    strong.y(),
                );
                if let Some(pt) =
                    view_c.compute_point(&fixed_c, &gtk::graphene::Point::new(wx as f32, wy as f32))
                {
                    fixed_c.move_(&canvas_c, pt.x() as f64, pt.y() as f64);
                    canvas_c.queue_draw();
                }
            }
        });
    }

    let window_clone = window.clone();
    window.add_tick_callback(move |_w, clock| {
        let ft = clock.frame_time();
        let mut s = state.borrow_mut();
        if s.start_frame == 0 {
            s.start_frame = ft;
        }
        if s.last_frame > 0 {
            let prev = s.last_frame;
            s.frames.push((ft - prev) as f64 / 1_000.0);
        }
        s.last_frame = ft;

        if s.frame_idx >= 10 && s.frame_idx < 190 {
            let t0 = Instant::now();
            let next = (vadj.value() + 30.0).min(30000.0);
            vadj.set_value(next);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            s.set_value_total += dt;
            if dt > s.set_value_max {
                s.set_value_max = dt;
            }
        }

        s.frame_idx += 1;
        if s.frame_idx >= 210 {
            let elapsed = (ft - s.start_frame) as f64 / 1_000_000.0;
            s.frames.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let n = s.frames.len();
            let avg = s.frames.iter().sum::<f64>() / n as f64;
            let p50 = s.frames[n / 2];
            let p90 = s.frames[n * 9 / 10];
            let p99 = s.frames[n * 99 / 100];
            let max = s.frames[n - 1];
            eprintln!(
                "caret={with_caret_move} frames={n} elapsed={elapsed:.3}s avg={avg:.3}ms p50={p50:.3} p90={p90:.3} p99={p99:.3} max={max:.3} | set_value avg={:.3}ms max={:.3}ms",
                s.set_value_total / 180.0,
                s.set_value_max
            );
            window_clone.close();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });

    let main_loop = glib::MainLoop::new(None, false);
    let ml = main_loop.clone();
    window.connect_destroy(move |_| ml.quit());
    main_loop.run();
}
