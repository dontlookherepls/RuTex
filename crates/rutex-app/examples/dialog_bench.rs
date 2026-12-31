use std::cell::RefCell;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, glib, graphene};

const SHOW_MS: u32 = 170;
const HIDE_MS: u32 = 130;
const SLIDE: f64 = 14.0;

struct BenchState {
    open_frames: Vec<f64>,
    close_frames: Vec<f64>,
    last_frame: i64,
    frame_idx: usize,
}

fn stats(frames: &[f64]) -> (f64, f64, f64, f64, f64) {
    if frames.is_empty() {
        return (0.0, 0.0, 0.0, 0.0, 0.0);
    }
    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    let avg = sorted.iter().sum::<f64>() / n as f64;
    (
        avg,
        sorted[n / 2],
        sorted[n * 9 / 10],
        sorted[n * 99 / 100],
        sorted[n - 1],
    )
}

fn content() -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_size_request(460, 520);
    content.set_margin_top(24);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.append(&gtk::Label::new(Some("Settings")));
    for i in 0..3 {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let label = gtk::Label::new(Some(&format!("Preference {i}")));
        label.set_hexpand(true);
        label.set_xalign(0.0);
        row.append(&label);
        row.append(&gtk::Switch::new());
        content.append(&row);
    }
    content
}

fn native_dialog() -> adw::Dialog {
    adw::Dialog::builder()
        .title("Settings")
        .content_width(460)
        .content_height(520)
        .child(&content())
        .build()
}

fn overlay_target(
    scrim: &gtk::DrawingArea,
    fixed: &gtk::Fixed,
    card: &gtk::Box,
) -> adw::CallbackAnimationTarget {
    let scrim = scrim.clone();
    let fixed = fixed.clone();
    let card = card.clone();
    adw::CallbackAnimationTarget::new(move |value| {
        let progress = value.clamp(0.0, 1.0);
        scrim.set_opacity(progress);
        card.set_opacity(progress);
        let slide = (1.0 - progress) * SLIDE;
        let transform =
            gtk::gsk::Transform::new().translate(&graphene::Point::new(0.0, slide as f32));
        fixed.set_child_transform(&card, Some(&transform));
    })
}

fn start_overlay_show(
    root: &gtk::Overlay,
    scrim: &gtk::DrawingArea,
    fixed: &gtk::Fixed,
    card: &gtk::Box,
    slot: &Rc<RefCell<Option<adw::TimedAnimation>>>,
) {
    root.set_visible(true);
    let target = overlay_target(scrim, fixed, card);
    let animation = adw::TimedAnimation::new(fixed, 0.0, 1.0, SHOW_MS, target);
    animation.set_easing(adw::Easing::EaseOutCubic);
    animation.play();
    *slot.borrow_mut() = Some(animation);
}

fn start_overlay_hide(
    root: &gtk::Overlay,
    scrim: &gtk::DrawingArea,
    fixed: &gtk::Fixed,
    card: &gtk::Box,
    slot: &Rc<RefCell<Option<adw::TimedAnimation>>>,
) {
    let target = overlay_target(scrim, fixed, card);
    let animation = adw::TimedAnimation::new(fixed, 1.0, 0.0, HIDE_MS, target);
    animation.set_easing(adw::Easing::EaseInCubic);
    let root = root.clone();
    animation.connect_done(move |_| {
        root.set_visible(false);
    });
    animation.play();
    *slot.borrow_mut() = Some(animation);
}

fn main() {
    gtk::init().unwrap();
    adw::init().unwrap();

    let overlay_mode = std::env::args().any(|argument| argument == "--overlay");
    let mode = if overlay_mode { "overlay" } else { "native" };

    let window = adw::Window::new();
    window.set_title(Some("RuTex dialog benchmark"));
    window.set_default_size(1100, 720);

    let root_overlay = gtk::Overlay::new();
    let background = gtk::DrawingArea::new();
    background.set_hexpand(true);
    background.set_vexpand(true);
    background.set_draw_func(|_area, cr, width, height| {
        cr.set_source_rgb(0.93, 0.93, 0.93);
        let _ = cr.paint();
        cr.set_source_rgba(0.2, 0.4, 0.8, 0.15);
        for i in 0..200 {
            let x = ((i * 37) % width.max(1)) as f64;
            let y = ((i * 53) % height.max(1)) as f64;
            cr.rectangle(x, y, 48.0, 18.0);
            let _ = cr.fill();
        }
    });
    root_overlay.set_child(Some(&background));

    let custom_root = gtk::Overlay::new();
    custom_root.set_hexpand(true);
    custom_root.set_vexpand(true);
    custom_root.set_visible(false);
    let scrim = gtk::DrawingArea::new();
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_opacity(0.0);
    scrim.set_draw_func(|_widget, cr, width, height| {
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.32);
        cr.rectangle(0.0, 0.0, width as f64, height as f64);
        let _ = cr.fill();
    });
    custom_root.set_child(Some(&scrim));

    let fixed = gtk::Fixed::new();
    fixed.set_halign(gtk::Align::Center);
    fixed.set_valign(gtk::Align::Center);
    fixed.set_size_request(460, 520);
    let card = content();
    card.set_opacity(0.0);
    fixed.put(&card, 0.0, 0.0);
    custom_root.add_overlay(&fixed);
    root_overlay.add_overlay(&custom_root);

    window.set_content(Some(&root_overlay));

    let (native_warmup, native_measure) = if overlay_mode {
        (None, None)
    } else {
        (Some(native_dialog()), Some(native_dialog()))
    };

    let state = Rc::new(RefCell::new(BenchState {
        open_frames: Vec::new(),
        close_frames: Vec::new(),
        last_frame: 0,
        frame_idx: 0,
    }));
    let main_loop = glib::MainLoop::new(None, false);
    let quit_loop = main_loop.clone();
    let show_animation: Rc<RefCell<Option<adw::TimedAnimation>>> = Rc::new(RefCell::new(None));
    let hide_animation: Rc<RefCell<Option<adw::TimedAnimation>>> = Rc::new(RefCell::new(None));

    window.add_tick_callback(move |window, clock| {
        let frame_time = clock.frame_time();
        let mut state = state.borrow_mut();
        if state.last_frame > 0 {
            let delta = (frame_time - state.last_frame) as f64 / 1_000.0;
            if state.frame_idx >= 81 && state.frame_idx < 104 {
                state.open_frames.push(delta);
            } else if state.frame_idx >= 116 && state.frame_idx < 135 {
                state.close_frames.push(delta);
            }
        }
        state.last_frame = frame_time;

        match state.frame_idx {
            10 => match native_warmup.as_ref() {
                Some(dialog) => dialog.present(Some(window)),
                None => start_overlay_show(
                    &custom_root,
                    &scrim,
                    &fixed,
                    &card,
                    &show_animation,
                ),
            },
            45 => match native_warmup.as_ref() {
                Some(dialog) => {
                    dialog.close();
                }
                None => start_overlay_hide(
                    &custom_root,
                    &scrim,
                    &fixed,
                    &card,
                    &hide_animation,
                ),
            },
            80 => match native_measure.as_ref() {
                Some(dialog) => dialog.present(Some(window)),
                None => start_overlay_show(
                    &custom_root,
                    &scrim,
                    &fixed,
                    &card,
                    &show_animation,
                ),
            },
            115 => match native_measure.as_ref() {
                Some(dialog) => {
                    dialog.close();
                }
                None => start_overlay_hide(
                    &custom_root,
                    &scrim,
                    &fixed,
                    &card,
                    &hide_animation,
                ),
            },
            _ => {}
        }

        state.frame_idx += 1;
        if state.frame_idx >= 140 {
            let (open_avg, open_p50, open_p90, open_p99, open_max) =
                stats(&state.open_frames);
            let (close_avg, close_p50, close_p90, close_p99, close_max) =
                stats(&state.close_frames);
            eprintln!(
                "dialog mode={mode} open frames={} avg={open_avg:.3}ms p50={open_p50:.3} p90={open_p90:.3} p99={open_p99:.3} max={open_max:.3} | close frames={} avg={close_avg:.3}ms p50={close_p50:.3} p90={close_p90:.3} p99={close_p99:.3} max={close_max:.3}",
                state.open_frames.len(),
                state.close_frames.len(),
            );
            quit_loop.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });

    window.present();
    main_loop.run();
}
