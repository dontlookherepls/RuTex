mod geometry;
mod render;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::i18n::tr;
use crate::safe_send::SafeSender;
use crate::settings::SettingsStore;

use relm4::adw::prelude::*;
use relm4::gtk::gdk;
use relm4::gtk::{gio, glib};
use relm4::{ComponentParts, ComponentSender, SimpleComponent, adw, gtk};

use geometry::{
    CANVAS_PAD, MAX_ZOOM, MIN_ZOOM, PAGE_GAP, ScrollAnchor, ZOOM_STEP, ZoomViewport,
    anchored_zoom_scroll, compute_scroll_anchor, current_page_for_scroll, fit_page_zoom,
    fit_width_zoom, hit_test_pdf_point, page_scroll_offset, scroll_offset_for_anchor,
    viewport_resize_zoom, zoom_by_steps,
};
use render::{
    CacheKey, RenderState, SyncHighlight, ThemePalette, WorkerCommand, WorkerDesired,
    dispatch_worker_requests, ensure_worker_poll, page_retry_exhausted, pdf_worker_loop,
};

const ZOOM_RENDER_DELAY_MS: u64 = 140;
const VIEWPORT_RESIZE_DEBOUNCE_MS: u64 = 80;
const VIEWPORT_RESIZE_RENDER_DELAY_MS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncTexAction {
    Scroll,
    Load,
    Ignore,
}

fn synctex_action(
    current_path: Option<&Path>,
    pending_load_path: Option<&Path>,
    target: &Path,
    target_exists: bool,
) -> SyncTexAction {
    if current_path == Some(target) && pending_load_path.is_none() {
        SyncTexAction::Scroll
    } else if target_exists {
        SyncTexAction::Load
    } else {
        SyncTexAction::Ignore
    }
}

fn restore_adjustment_value(adjustment: &gtk::Adjustment, value: f64) {
    let apply = {
        let adjustment = adjustment.clone();
        move || {
            let lower = adjustment.lower();
            let upper = (adjustment.upper() - adjustment.page_size()).max(lower);
            adjustment.set_value(value.clamp(lower, upper));
        }
    };
    apply();
    let idle_apply = apply.clone();
    glib::idle_add_local_once(move || {
        idle_apply();
    });
    glib::timeout_add_local_once(Duration::from_millis(24), apply);
}

struct PendingLoad {
    version: u64,
    path: PathBuf,
    previous_anchor: Option<ScrollAnchor>,
}

pub struct PdfPreview {
    state: Rc<RefCell<RenderState>>,
    stack: gtk::Stack,
    scroll: Option<gtk::ScrolledWindow>,
    drawing_area: gtk::DrawingArea,
    current_path: Option<PathBuf>,
    content_size: (i32, i32),
    page_count: usize,
    current_page: usize,
    zoom: f64,
    fit_width: bool,
    fit_page: bool,
    stale: bool,
    error_message: Option<String>,
    pending_load: Option<PendingLoad>,
    pending_synctex: Option<(PathBuf, usize, f64, f64)>,
    resize_generation: u64,
    resize_pending: bool,
    viewport_resize_deferred: bool,
    pending_viewport_resize: bool,
    page_entry: Option<gtk::Entry>,
    settings: SettingsStore,
}

#[derive(Debug)]
pub enum PdfPreviewOutput {
    PageCount(usize),
    InverseSearch {
        path: PathBuf,
        page: usize,
        x: f64,
        y: f64,
    },
}

#[derive(Debug)]
pub enum PdfPreviewMsg {
    Load(PathBuf),
    LoadIfNeeded(PathBuf),
    Reload,
    Clear,
    DocumentLoaded {
        version: u64,
        result: Result<Vec<(f64, f64)>, String>,
    },
    SyncTexForward {
        path: PathBuf,
        page: usize,
        x: f64,
        y: f64,
    },
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ZoomFitWidth,
    ZoomFitPage,
    ZoomAt {
        steps: f64,
        x: f64,
        y: f64,
    },
    ViewportResized,
    ViewportResizeSettled(u64),
    ViewportScrolled,
    GoToPage,
    SetViewportResizeDeferred(bool),
    SetThemeMatch(bool),
    SetStale(bool),
    OpenExternal,
    ShowInFolder,
}

#[relm4::component(pub)]
impl SimpleComponent for PdfPreview {
    type Init = SettingsStore;
    type Input = PdfPreviewMsg;
    type Output = PdfPreviewOutput;

    view! {
        gtk::Overlay {
            set_hexpand: true,
            set_vexpand: true,

            #[local_ref]
            stack -> gtk::Stack {
                set_vexpand: true,
                set_hexpand: true,

                add_named[Some("empty")] = &adw::StatusPage {
                    set_icon_name: Some("application-pdf-symbolic"),
                    #[watch]
                    set_title: &if model.error_message.is_some() {
                        tr("Unable to Render PDF")
                    } else {
                        tr("PDF Preview")
                    },
                    #[watch]
                    set_description: Some(
                        model
                            .error_message
                            .as_deref()
                            .unwrap_or(&tr(
                                "Compile your LaTeX document to preview the generated PDF here.",
                            ))
                    ),
                },

                add_named[Some("pdf")] = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hexpand: true,

                    #[local_ref]
                    drawing_area -> gtk::DrawingArea {
                        set_hexpand: true,
                        set_vexpand: true,
                        set_halign: gtk::Align::Fill,
                        set_valign: gtk::Align::Fill,
                        set_tooltip_text: Some(&tr("Ctrl+Click to jump to source (SyncTeX)")),
                    },
                },
            },

            add_overlay = &gtk::Label {
                #[watch]
                set_visible: model.stale && model.page_count > 0,
                set_label: &tr("PDF not up to date"),
                add_css_class: "pdf-stale-badge",
                set_can_target: false,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Start,
                set_margin_top: 12,
                set_margin_start: 12,
                set_margin_end: 12,
            },

            add_overlay = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 2,
                set_margin_end: 16,
                set_margin_bottom: 16,
                set_halign: gtk::Align::End,
                set_valign: gtk::Align::End,
                add_css_class: "pdf-zoom-overlay",
                #[watch]
                set_visible: model.page_count > 0,

                gtk::Box {
                    add_css_class: "pdf-page-indicator",
                    set_spacing: 2,
                    set_valign: gtk::Align::Center,

                    #[name = "page_entry"]
                    gtk::Entry {
                        set_width_chars: 4,
                        set_max_width_chars: 4,
                        add_css_class: "pdf-page-entry",
                        set_tooltip_text: Some(&tr("Go to page")),
                        connect_activate => PdfPreviewMsg::GoToPage,
                    },

                    gtk::Label {
                        #[watch]
                        set_label: &format!("/ {}", model.page_count),
                        add_css_class: "pdf-page-count",
                    },
                },

                #[name = "zoom_out_button"]
                gtk::Button {
                    set_icon_name: "zoom-out-symbolic",
                    set_tooltip_text: Some(&tr("Zoom Out")),
                    add_css_class: "flat",
                    #[watch]
                    set_sensitive: model.zoom > MIN_ZOOM,
                    connect_clicked => PdfPreviewMsg::ZoomOut,
                },

                #[name = "zoom_fit_button"]
                gtk::ToggleButton {
                    #[watch]
                    set_active: model.fit_width,
                    #[watch]
                    set_label: &format!("{}%", (model.zoom * 100.0).round() as i32),
                    #[watch]
                    set_tooltip_text: Some(&if model.fit_page {
                        tr("Fit PDF to Page")
                    } else {
                        tr("Fit PDF to Width")
                    }),
                    add_css_class: "flat",
                    connect_clicked => PdfPreviewMsg::ZoomFitWidth,
                },

                #[name = "zoom_fit_page_button"]
                gtk::ToggleButton {
                    #[watch]
                    set_active: model.fit_page,
                    set_icon_name: "zoom-fit-best-symbolic",
                    #[watch]
                    set_tooltip_text: Some(&tr("Fit PDF to Page")),
                    add_css_class: "flat",
                    connect_clicked => PdfPreviewMsg::ZoomFitPage,
                },

                #[name = "zoom_in_button"]
                gtk::Button {
                    set_icon_name: "zoom-in-symbolic",
                    set_tooltip_text: Some(&tr("Zoom In")),
                    add_css_class: "flat",
                    #[watch]
                    set_sensitive: model.zoom < MAX_ZOOM,
                    connect_clicked => PdfPreviewMsg::ZoomIn,
                },
            },
        }
    }

    fn init(
        settings: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let initial_settings = settings.get();
        let initial_zoom = initial_settings.pdf_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let initial_match_theme = initial_settings.match_theme;
        let initial_fit_width = initial_settings.pdf_fit_width;
        let initial_fit_page = initial_settings.pdf_fit_page;
        let stack = gtk::Stack::new();
        let drawing_area = gtk::DrawingArea::new();
        let (worker_tx, worker_rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::channel();
        let worker_desired = Arc::new(Mutex::new(WorkerDesired {
            version: 0,
            key: None,
            visible_pages: Vec::new(),
        }));
        let worker_desired_thread = Arc::clone(&worker_desired);
        if let Err(err) = thread::Builder::new()
            .name("rutex-pdf-worker".to_string())
            .spawn(move || pdf_worker_loop(worker_rx, reply_tx, worker_desired_thread))
        {
            eprintln!("Failed to start PDF renderer worker: {err}");
        }
        let state = Rc::new(RefCell::new(RenderState::new(
            sender.clone(),
            drawing_area.clone(),
            worker_tx,
            reply_rx,
            worker_desired,
        )));
        state.borrow_mut().zoom = initial_zoom;
        state.borrow_mut().match_theme = initial_match_theme;

        // Redraw automatically when the user switches GNOME light/dark mode.
        let theme_area = drawing_area.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| {
            theme_area.queue_draw();
        });

        let inverse_click = gtk::GestureClick::new();
        inverse_click.set_button(1);
        let inverse_state = Rc::clone(&state);
        let inverse_area = drawing_area.clone();
        let inverse_sender = sender.clone();
        inverse_click.connect_pressed(move |gesture, _, click_x, click_y| {
            if !gesture
                .current_event_state()
                .contains(relm4::gtk::gdk::ModifierType::CONTROL_MASK)
            {
                return;
            }
            let payload = {
                let state = inverse_state.borrow();
                let Some(path) = state.pdf_path.clone() else {
                    return;
                };
                let Some((index, x, y)) = hit_test_pdf_point(
                    &state.page_sizes,
                    state.zoom,
                    inverse_area.width(),
                    inverse_area.height(),
                    click_x,
                    click_y,
                ) else {
                    return;
                };
                (path, index, x, y)
            };
            let _ = inverse_sender.output(PdfPreviewOutput::InverseSearch {
                path: payload.0,
                page: payload.1 + 1,
                x: payload.2,
                y: payload.3,
            });
        });
        drawing_area.add_controller(inverse_click);

        let pointer_position = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
        let motion = gtk::EventControllerMotion::new();
        let pointer_motion = Rc::clone(&pointer_position);
        motion.connect_motion(move |_, x, y| {
            pointer_motion.set((x, y));
        });
        drawing_area.add_controller(motion);

        let scroll_controller =
            gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let scroll_sender = sender.clone();
        let scroll_pointer = Rc::clone(&pointer_position);
        scroll_controller.connect_scroll(move |controller, _dx, dy| {
            if !controller
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
            {
                return glib::Propagation::Proceed;
            }
            if dy.abs() < f64::EPSILON {
                return glib::Propagation::Stop;
            }
            let (x, y) = scroll_pointer.get();
            scroll_sender.send_or_ignore(PdfPreviewMsg::ZoomAt { steps: -dy, x, y });
            glib::Propagation::Stop
        });
        drawing_area.add_controller(scroll_controller);

        let draw_state = Rc::clone(&state);
        drawing_area.set_draw_func(move |area, cr, width, height| {
            let mut state = draw_state.borrow_mut();
            let palette = ThemePalette::from_widget(area);

            cr.set_source_rgb(palette.backdrop.r, palette.backdrop.g, palette.backdrop.b);
            let _ = cr.paint();

            if state.page_sizes.is_empty() {
                return;
            }

            let clip = cr
                .clip_extents()
                .unwrap_or((0.0, 0.0, width as f64, height as f64));
            let zoom = state.zoom;
            let scale_factor = area.scale_factor().max(1);
            let match_theme = state.match_theme;

            let key = CacheKey {
                doc_version: state.doc_version,
                zoom_bits: zoom.to_bits(),
                scale_factor,
                match_theme,
                bg: palette.page_bg.into(),
                fg: palette.page_fg.into(),
            };
            if state.desired_key != Some(key) {
                state.desired_key = Some(key);
                state.failed_pages.clear();
                state.pending_pages.clear();
                state.in_flight.clear();
                state.dispatch_scheduled = false;
                state.render_epoch = state.render_epoch.wrapping_add(1);
            }

            let page_count = state.page_sizes.len();
            let mut visible_pages = Vec::new();
            let mut y = CANVAS_PAD;

            for idx in 0..page_count {
                let (page_w, page_h) = state.page_sizes[idx];
                let draw_w = page_w * zoom;
                let draw_h = page_h * zoom;
                let x = ((width as f64 - draw_w) / 2.0).max(CANVAS_PAD);

                if y + draw_h >= clip.1 && y <= clip.3 {
                    visible_pages.push(idx);

                    // Subtle drop shadow
                    let shadow_alpha = if palette.is_dark { 0.42 } else { 0.16 };
                    cr.set_source_rgba(0.0, 0.0, 0.0, shadow_alpha);
                    cr.rectangle(x + 2.0, y + 3.0, draw_w, draw_h);
                    let _ = cr.fill();

                    let cached_key_matches = state
                        .page_cache
                        .get(&idx)
                        .is_some_and(|cached| cached.key == key);
                    if !cached_key_matches
                        && state.zoom_settled
                        && !state.pending_pages.contains(&idx)
                        && !state.in_flight.iter().any(|(i, k)| *i == idx && *k == key)
                        && !page_retry_exhausted(&state.failed_pages, idx)
                    {
                        state.pending_pages.push_back(idx);
                    }

                    if let Some(cached) = state.page_cache.get(&idx) {
                        let surf_w = cached.surface.width() as f64;
                        let surf_h = cached.surface.height() as f64;
                        if surf_w > 0.0 && surf_h > 0.0 {
                            let _ = cr.save();
                            cr.translate(x, y);
                            cr.scale(draw_w / surf_w, draw_h / surf_h);
                            let _ = cr.set_source_surface(&cached.surface, 0.0, 0.0);
                            let _ = cr.paint();
                            let _ = cr.restore();
                        }
                    } else {
                        let (r, g, b) = if match_theme {
                            (palette.page_bg.r, palette.page_bg.g, palette.page_bg.b)
                        } else {
                            (1.0, 1.0, 1.0)
                        };
                        cr.set_source_rgb(r, g, b);
                        cr.rectangle(x, y, draw_w, draw_h);
                        let _ = cr.fill();
                        if page_retry_exhausted(&state.failed_pages, idx) {
                            cr.set_source_rgba(
                                palette.error.red() as f64,
                                palette.error.green() as f64,
                                palette.error.blue() as f64,
                                0.75,
                            );
                            cr.set_line_width(1.5);
                            cr.move_to(x + draw_w * 0.25, y + draw_h * 0.25);
                            cr.line_to(x + draw_w * 0.75, y + draw_h * 0.75);
                            cr.move_to(x + draw_w * 0.75, y + draw_h * 0.25);
                            cr.line_to(x + draw_w * 0.25, y + draw_h * 0.75);
                            let _ = cr.stroke();
                        }
                    }

                    // Thin border around page
                    cr.set_source_rgba(
                        palette.border.red() as f64,
                        palette.border.green() as f64,
                        palette.border.blue() as f64,
                        palette.border.alpha() as f64,
                    );
                    cr.set_line_width(0.8);
                    cr.rectangle(x, y, draw_w, draw_h);
                    let _ = cr.stroke();

                    if let Some(highlight) = state.sync_highlight
                        && highlight.page_index == idx
                    {
                        let hx = x + highlight.x * zoom;
                        let hy = y + highlight.y * zoom;
                        cr.set_source_rgba(0.20, 0.55, 0.95, 0.28);
                        cr.arc(hx, hy, 11.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                        cr.set_source_rgba(0.16, 0.48, 0.90, 0.95);
                        cr.set_line_width(1.8);
                        cr.arc(hx, hy, 11.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.stroke();
                    }
                }

                y += draw_h + PAGE_GAP;
            }

            if let (Some(first), Some(last)) = (
                visible_pages.first().copied(),
                visible_pages.last().copied(),
            ) {
                let keep_start = first.saturating_sub(1);
                let keep_end = last.saturating_add(1);
                state
                    .page_cache
                    .retain(|idx, _| *idx >= keep_start && *idx <= keep_end);
                state
                    .failed_pages
                    .retain(|idx, _| *idx >= keep_start && *idx <= keep_end);
            } else {
                state.page_cache.clear();
                state.failed_pages.clear();
            }
            state
                .pending_pages
                .retain(|idx| visible_pages.binary_search(idx).is_ok());
            state.visible_pages = visible_pages;
            if let Ok(mut desired) = state.worker_desired.lock() {
                desired.version = state.doc_version;
                desired.key = state.desired_key;
                desired.visible_pages.clone_from(&state.visible_pages);
            }

            if state.zoom_settled && !state.pending_pages.is_empty() && !state.dispatch_scheduled {
                state.dispatch_scheduled = true;
                let epoch = state.render_epoch;
                let next_state = Rc::clone(&draw_state);
                glib::idle_add_local_once(move || {
                    dispatch_worker_requests(next_state, epoch);
                });
            }
        });

        let model = PdfPreview {
            state,
            stack: stack.clone(),
            scroll: None,
            drawing_area: drawing_area.clone(),
            current_path: None,
            content_size: (0, 0),
            page_count: 0,
            current_page: 1,
            zoom: initial_zoom,
            fit_width: initial_fit_width,
            fit_page: initial_fit_page,
            stale: false,
            error_message: None,
            pending_load: None,
            pending_synctex: None,
            resize_generation: 0,
            resize_pending: false,
            viewport_resize_deferred: false,
            pending_viewport_resize: false,
            page_entry: None,
            settings,
        };

        let widgets = view_output!();
        let zoom_out_label = tr("Zoom Out");
        widgets
            .zoom_out_button
            .update_property(&[gtk::accessible::Property::Label(&zoom_out_label)]);
        let zoom_fit_label = tr("Fit PDF to Width");
        widgets
            .zoom_fit_button
            .update_property(&[gtk::accessible::Property::Label(&zoom_fit_label)]);
        let zoom_in_label = tr("Zoom In");
        widgets
            .zoom_in_button
            .update_property(&[gtk::accessible::Property::Label(&zoom_in_label)]);
        let zoom_fit_page_label = tr("Fit PDF to Page");
        widgets
            .zoom_fit_page_button
            .update_property(&[gtk::accessible::Property::Label(&zoom_fit_page_label)]);
        let page_entry_label = tr("Go to page");
        widgets
            .page_entry
            .update_property(&[gtk::accessible::Property::Label(&page_entry_label)]);
        relm4::gtk::prelude::EditableExt::set_alignment(&widgets.page_entry, 1.0);
        widgets.page_entry.set_text("1");
        let mut model = model;
        model.page_entry = Some(widgets.page_entry.clone());
        model.scroll = stack
            .child_by_name("pdf")
            .and_then(|child| child.downcast::<gtk::ScrolledWindow>().ok());
        if let Some(scrolled) = &model.scroll {
            let resize_sender = sender.clone();
            scrolled
                .hadjustment()
                .connect_notify_local(Some("page-size"), move |_, _| {
                    resize_sender.send_or_ignore(PdfPreviewMsg::ViewportResized);
                });
            let resize_sender = sender.clone();
            scrolled.connect_notify_local(Some("width"), move |_, _| {
                resize_sender.send_or_ignore(PdfPreviewMsg::ViewportResized);
            });
            let scroll_sender = sender.clone();
            scrolled.vadjustment().connect_value_changed(move |_| {
                scroll_sender.send_or_ignore(PdfPreviewMsg::ViewportScrolled);
            });
            let resize_sender = sender.clone();
            scrolled
                .vadjustment()
                .connect_notify_local(Some("page-size"), move |_, _| {
                    resize_sender.send_or_ignore(PdfPreviewMsg::ViewportResized);
                });
        }
        stack.set_visible_child_name("empty");

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            PdfPreviewMsg::Load(path) => {
                self.start_load(path);
            }
            PdfPreviewMsg::LoadIfNeeded(path) => {
                let already_loaded = self.current_path.as_ref() == Some(&path)
                    && self.pending_load.is_none()
                    && self.error_message.is_none();
                let already_loading = self
                    .pending_load
                    .as_ref()
                    .is_some_and(|pending| pending.path == path);
                if !already_loaded && !already_loading {
                    self.start_load(path);
                }
            }
            PdfPreviewMsg::Reload => {
                if let Some(path) = self.current_path.clone() {
                    self.start_load(path);
                }
            }
            PdfPreviewMsg::Clear => {
                self.pending_load = None;
                self.pending_synctex = None;
                self.current_path = None;
                self.page_count = 0;
                self.current_page = 1;
                self.sync_page_entry();
                self.error_message = None;
                let (width, height) = {
                    let mut state = self.state.borrow_mut();
                    state.doc_version = state.doc_version.wrapping_add(1);
                    state.page_sizes.clear();
                    state.pdf_path = None;
                    state.sync_highlight = None;
                    state.invalidate_cache();
                    if let Ok(mut desired) = state.worker_desired.lock() {
                        desired.version = state.doc_version;
                        desired.key = None;
                        desired.visible_pages.clear();
                    }
                    state.content_dimensions()
                };
                self.stack.set_visible_child_name("empty");
                self.update_content_size(width, height);
                self.drawing_area.queue_draw();
                let _ = sender.output(PdfPreviewOutput::PageCount(0));
            }
            PdfPreviewMsg::DocumentLoaded { version, result } => {
                self.finish_load(version, result, &sender);
            }
            PdfPreviewMsg::SyncTexForward { path, page, x, y } => {
                let pending_load_path = self
                    .pending_load
                    .as_ref()
                    .map(|pending| pending.path.as_path());
                match synctex_action(
                    self.current_path.as_deref(),
                    pending_load_path,
                    &path,
                    path.is_file(),
                ) {
                    SyncTexAction::Scroll => self.scroll_to_synctex(page, x, y),
                    SyncTexAction::Load => {
                        let already_loading = pending_load_path == Some(path.as_path());
                        self.pending_synctex = Some((path.clone(), page, x, y));
                        if !already_loading {
                            self.start_load(path);
                        }
                    }
                    SyncTexAction::Ignore => {}
                }
            }
            PdfPreviewMsg::ZoomIn => {
                self.set_manual_fit(false, false);
                self.zoom_preserving_view_center(
                    (self.zoom + ZOOM_STEP).min(MAX_ZOOM),
                    true,
                    ZOOM_RENDER_DELAY_MS,
                );
            }
            PdfPreviewMsg::ZoomOut => {
                self.set_manual_fit(false, false);
                self.zoom_preserving_view_center(
                    (self.zoom - ZOOM_STEP).max(MIN_ZOOM),
                    true,
                    ZOOM_RENDER_DELAY_MS,
                );
            }
            PdfPreviewMsg::ZoomReset => {
                self.set_manual_fit(false, false);
                self.zoom_preserving_view_center(
                    1.0_f64.clamp(MIN_ZOOM, MAX_ZOOM),
                    true,
                    ZOOM_RENDER_DELAY_MS,
                );
            }
            PdfPreviewMsg::ZoomFitWidth => {
                if let Some(zoom) = self.fit_to_width_zoom() {
                    self.set_manual_fit(true, false);
                    self.zoom_preserving_view_center(zoom, true, ZOOM_RENDER_DELAY_MS);
                }
            }
            PdfPreviewMsg::ZoomFitPage => {
                if let Some(zoom) = self.fit_to_page_zoom() {
                    self.set_manual_fit(false, true);
                    self.zoom_preserving_view_center(zoom, true, ZOOM_RENDER_DELAY_MS);
                }
            }
            PdfPreviewMsg::ZoomAt { steps, x, y } => {
                let target = zoom_by_steps(self.zoom, steps);
                if (target - self.zoom).abs() < 0.0001 {
                    return;
                }
                let target_scroll = self.scroll_metrics().and_then(
                    |(scroll_left, scroll_top, viewport_width, _)| {
                        let state = self.state.borrow();
                        anchored_zoom_scroll(
                            &state.page_sizes,
                            self.zoom,
                            target,
                            ZoomViewport {
                                viewport_width,
                                scroll_left,
                                scroll_top,
                                pointer_x: x,
                                pointer_y: y,
                            },
                        )
                    },
                );
                self.set_manual_fit(false, false);
                self.set_zoom_internal(target, true, ZOOM_RENDER_DELAY_MS);
                if let Some((scroll_left, scroll_top)) = target_scroll {
                    self.restore_scroll_2d(scroll_left, scroll_top);
                }
            }
            PdfPreviewMsg::ViewportResized => {
                if !self.fit_width && !self.fit_page {
                    return;
                }
                if self.viewport_resize_deferred {
                    self.pending_viewport_resize = true;
                    self.cancel_viewport_resize();
                    return;
                }
                self.schedule_viewport_resize(&sender);
            }
            PdfPreviewMsg::SetViewportResizeDeferred(deferred) => {
                self.viewport_resize_deferred = deferred;
                if deferred {
                    if self.resize_pending {
                        self.cancel_viewport_resize();
                        self.pending_viewport_resize = true;
                    }
                } else if self.pending_viewport_resize {
                    self.pending_viewport_resize = false;
                    let fit_active = self.fit_width || self.fit_page;
                    if fit_active {
                        self.schedule_viewport_resize(&sender);
                    }
                }
            }
            PdfPreviewMsg::ViewportResizeSettled(generation) => {
                if generation != self.resize_generation {
                    return;
                }
                self.resize_pending = false;
                if self.viewport_resize_deferred {
                    self.pending_viewport_resize = true;
                    return;
                }
                let target = if self.fit_page {
                    self.fit_to_page_zoom()
                } else if self.fit_width {
                    self.fit_to_width_zoom()
                } else {
                    None
                };
                if let Some(target) = target
                    && let Some(zoom) =
                        viewport_resize_zoom(self.fit_width || self.fit_page, self.zoom, target)
                {
                    self.set_zoom_internal(zoom, false, VIEWPORT_RESIZE_RENDER_DELAY_MS);
                }
            }
            PdfPreviewMsg::ViewportScrolled => {
                self.sync_current_page();
            }
            PdfPreviewMsg::GoToPage => {
                if let Some(entry) = &self.page_entry {
                    let text = entry.text();
                    if let Ok(page) = text.trim().parse::<usize>() {
                        let page = page.clamp(1, self.page_count.max(1));
                        let value = {
                            let state = self.state.borrow();
                            page_scroll_offset(&state.page_sizes, state.zoom, page)
                        };
                        self.current_page = page;
                        self.restore_scroll(value);
                    }
                    self.sync_page_entry();
                }
            }
            PdfPreviewMsg::SetThemeMatch(active) => {
                self.state.borrow_mut().match_theme = active;
                self.drawing_area.queue_draw();
            }
            PdfPreviewMsg::SetStale(stale) => {
                self.stale = stale;
            }
            PdfPreviewMsg::OpenExternal => {
                if let Some(ref path) = self.current_path {
                    let file = gio::File::for_path(path);
                    let launcher = gtk::FileLauncher::new(Some(&file));
                    let parent = self
                        .drawing_area
                        .root()
                        .and_then(|r| r.downcast::<gtk::Window>().ok());
                    launcher.launch(parent.as_ref(), gio::Cancellable::NONE, |_| {});
                }
            }
            PdfPreviewMsg::ShowInFolder => {
                if let Some(ref path) = self.current_path {
                    let file = gio::File::for_path(path);
                    let launcher = gtk::FileLauncher::new(Some(&file));
                    let parent = self
                        .drawing_area
                        .root()
                        .and_then(|r| r.downcast::<gtk::Window>().ok());
                    launcher.open_containing_folder(
                        parent.as_ref(),
                        gio::Cancellable::NONE,
                        |_| {},
                    );
                }
            }
        }
    }
}

impl PdfPreview {
    fn cancel_viewport_resize(&mut self) {
        self.resize_pending = false;
        self.resize_generation = self.resize_generation.wrapping_add(1);
    }

    fn schedule_viewport_resize(&mut self, sender: &ComponentSender<Self>) {
        self.resize_generation = self.resize_generation.wrapping_add(1);
        let generation = self.resize_generation;
        self.resize_pending = true;
        let resize_sender = sender.clone();
        glib::timeout_add_local_once(
            Duration::from_millis(VIEWPORT_RESIZE_DEBOUNCE_MS),
            move || {
                resize_sender.send_or_ignore(PdfPreviewMsg::ViewportResizeSettled(generation));
            },
        );
    }

    fn start_load(&mut self, path: PathBuf) {
        if self
            .pending_synctex
            .as_ref()
            .is_some_and(|(pending_path, _, _, _)| pending_path != &path)
        {
            self.pending_synctex = None;
        }
        let same_path = self.current_path.as_ref() == Some(&path);
        let previous_anchor = if same_path {
            let state = self.state.borrow();
            let scroll_top = self
                .scroll
                .as_ref()
                .map(|scrolled| scrolled.vadjustment().value())
                .unwrap_or(0.0);
            Some(compute_scroll_anchor(
                &state.page_sizes,
                state.zoom,
                scroll_top,
            ))
        } else {
            None
        };
        let (version, sent) = {
            let mut state = self.state.borrow_mut();
            if same_path {
                state.bump_doc_version();
            } else {
                state.doc_version = state.doc_version.wrapping_add(1);
                state.page_sizes.clear();
                state.invalidate_cache();
            }
            let version = state.doc_version;
            if let Ok(mut desired) = state.worker_desired.lock() {
                desired.version = version;
                desired.key = None;
                desired.visible_pages.clear();
            }
            let sent = state
                .worker_tx
                .send(WorkerCommand::Load {
                    path: path.clone(),
                    version,
                })
                .is_ok();
            if sent {
                state.worker_pending += 1;
            }
            (version, sent)
        };
        if !sent {
            self.pending_load = None;
            self.page_count = 0;
            self.error_message = Some(tr("Failed to start PDF renderer"));
            self.stack.set_visible_child_name("empty");
            self.drawing_area.queue_draw();
            return;
        }
        self.pending_load = Some(PendingLoad {
            version,
            path,
            previous_anchor,
        });
        ensure_worker_poll(&self.state);
    }

    fn finish_load(
        &mut self,
        version: u64,
        result: Result<Vec<(f64, f64)>, String>,
        sender: &ComponentSender<Self>,
    ) {
        let Some(pending) = self.pending_load.take() else {
            return;
        };
        if pending.version != version {
            self.pending_load = Some(pending);
            return;
        }
        let previous_anchor = pending.previous_anchor;
        match result {
            Ok(page_sizes) => {
                let n = page_sizes.len();
                {
                    let mut state = self.state.borrow_mut();
                    state.page_sizes = page_sizes;
                    state.zoom = self.zoom;
                    state.pdf_path = Some(pending.path.clone());
                }
                let target_zoom = if self.fit_page {
                    self.fit_to_page_zoom()
                } else if self.fit_width {
                    self.fit_to_width_zoom()
                } else {
                    None
                };
                if let Some(zoom) = target_zoom {
                    self.zoom = zoom;
                    self.state.borrow_mut().zoom = zoom;
                }
                let (w, h, target_scroll) = {
                    let state = self.state.borrow();
                    let dims = state.content_dimensions();
                    let target_scroll = previous_anchor.map(|anchor| {
                        scroll_offset_for_anchor(&state.page_sizes, state.zoom, anchor)
                    });
                    (dims.0, dims.1, target_scroll)
                };
                let loaded_path = pending.path.clone();
                self.current_path = Some(pending.path);
                self.page_count = n;
                self.current_page = 1;
                self.sync_page_entry();
                self.error_message = None;
                self.update_content_size(w, h);
                self.stack
                    .set_visible_child_name(if n > 0 { "pdf" } else { "empty" });
                self.drawing_area.queue_draw();
                if let Some(value) = target_scroll {
                    self.restore_scroll(value);
                }
                if let Some((path, page, x, y)) = self.pending_synctex.clone()
                    && path == loaded_path
                {
                    self.pending_synctex = None;
                    self.scroll_to_synctex(page, x, y);
                }
                let _ = sender.output(PdfPreviewOutput::PageCount(n));
            }
            Err(err) => {
                {
                    let mut state = self.state.borrow_mut();
                    state.page_sizes.clear();
                    state.pdf_path = Some(pending.path.clone());
                    state.invalidate_cache();
                }
                self.pending_synctex = None;
                self.current_path = Some(pending.path);
                self.page_count = 0;
                self.current_page = 1;
                self.sync_page_entry();
                self.error_message = Some(format!("{}: {err}", tr("Failed to load PDF")));
                self.stack.set_visible_child_name("empty");
                self.drawing_area.queue_draw();
                let _ = sender.output(PdfPreviewOutput::PageCount(0));
            }
        }
    }

    fn scroll_to_synctex(&mut self, page: usize, x: f64, y: f64) {
        let target = {
            let mut state = self.state.borrow_mut();
            if state.page_sizes.is_empty() || page == 0 {
                return;
            }
            let index = (page - 1).min(state.page_sizes.len() - 1);
            state.sync_generation = state.sync_generation.wrapping_add(1);
            let generation = state.sync_generation;
            state.sync_highlight = Some(SyncHighlight {
                page_index: index,
                x,
                y,
            });
            let mut page_y = CANVAS_PAD;
            for (_, page_height) in &state.page_sizes[..index] {
                page_y += page_height * state.zoom + PAGE_GAP;
            }
            let page_width = state.page_sizes[index].0;
            let page_draw_width = page_width * state.zoom;
            let canvas_width = f64::from(self.drawing_area.width().max(self.content_size.0));
            let page_x = ((canvas_width - page_draw_width) / 2.0).max(CANVAS_PAD);
            let target = (
                page_y + y.max(0.0) * state.zoom,
                page_x + x.max(0.0) * state.zoom,
            );
            drop(state);
            let state_rc = Rc::clone(&self.state);
            let area = self.drawing_area.clone();
            glib::timeout_add_local_once(Duration::from_millis(1600), move || {
                let mut state = state_rc.borrow_mut();
                if state.sync_generation == generation {
                    state.sync_highlight = None;
                    drop(state);
                    area.queue_draw();
                }
            });
            target
        };
        self.drawing_area.queue_draw();
        let Some(scrolled) = self.scroll.as_ref() else {
            return;
        };
        let vadj = scrolled.vadjustment();
        let lower = vadj.lower();
        let upper = (vadj.upper() - vadj.page_size()).max(lower);
        let viewport = vadj.page_size().max(1.0);
        vadj.set_value((target.0 - viewport * 0.35).clamp(lower, upper));
        let hadj = scrolled.hadjustment();
        let hlower = hadj.lower();
        let hupper = (hadj.upper() - hadj.page_size()).max(hlower);
        let hviewport = hadj.page_size().max(1.0);
        hadj.set_value((target.1 - hviewport * 0.5).clamp(hlower, hupper));
    }

    fn update_content_size(&mut self, width: i32, height: i32) {
        if self.content_size == (width, height) {
            return;
        }
        if self.content_size.0 != width {
            self.drawing_area.set_content_width(width);
        }
        if self.content_size.1 != height {
            self.drawing_area.set_content_height(height);
        }
        self.content_size = (width, height);
    }

    fn restore_scroll(&self, value: f64) {
        let Some(scrolled) = self.scroll.as_ref() else {
            return;
        };
        restore_adjustment_value(&scrolled.vadjustment(), value);
    }

    fn restore_scroll_2d(&self, scroll_left: f64, scroll_top: f64) {
        let Some(scrolled) = self.scroll.as_ref() else {
            return;
        };
        restore_adjustment_value(&scrolled.hadjustment(), scroll_left);
        restore_adjustment_value(&scrolled.vadjustment(), scroll_top);
    }

    fn scroll_metrics(&self) -> Option<(f64, f64, f64, f64)> {
        let scrolled = self.scroll.as_ref()?;
        let horizontal = scrolled.hadjustment();
        let vertical = scrolled.vadjustment();
        let viewport_width = if horizontal.page_size() > 0.0 {
            horizontal.page_size()
        } else {
            f64::from(scrolled.width())
        };
        let viewport_height = if vertical.page_size() > 0.0 {
            vertical.page_size()
        } else {
            f64::from(scrolled.height())
        };
        (viewport_width > 0.0 && viewport_height > 0.0).then_some((
            horizontal.value(),
            vertical.value(),
            viewport_width,
            viewport_height,
        ))
    }

    fn fit_to_width_zoom(&self) -> Option<f64> {
        let viewport_width = self.scroll.as_ref().and_then(|scrolled| {
            let page_size = scrolled.hadjustment().page_size();
            if page_size > 0.0 {
                Some(page_size)
            } else {
                let width = f64::from(scrolled.width());
                (width > 0.0).then_some(width)
            }
        })?;
        let state = self.state.borrow();
        let max_page_width = state
            .page_sizes
            .iter()
            .map(|(width, _)| *width)
            .fold(0.0_f64, f64::max);
        fit_width_zoom(viewport_width, max_page_width)
    }

    fn fit_to_page_zoom(&self) -> Option<f64> {
        let enum_scroll = self.scroll.as_ref()?;
        let width_adj = enum_scroll.hadjustment().page_size();
        let height_adj = enum_scroll.vadjustment().page_size();
        let viewport_width = if width_adj > 0.0 {
            width_adj
        } else {
            f64::from(enum_scroll.width())
        };
        let viewport_height = if height_adj > 0.0 {
            height_adj
        } else {
            f64::from(enum_scroll.height())
        };
        let state = self.state.borrow();
        let max_page_width = state
            .page_sizes
            .iter()
            .map(|(width, _)| *width)
            .fold(0.0_f64, f64::max);
        let max_page_height = state
            .page_sizes
            .iter()
            .map(|(_, height)| *height)
            .fold(0.0_f64, f64::max);
        fit_page_zoom(
            viewport_width,
            viewport_height,
            max_page_width,
            max_page_height,
        )
    }

    fn set_manual_fit(&mut self, fit_width: bool, fit_page: bool) {
        self.fit_width = fit_width;
        self.fit_page = fit_page;
        self.settings.update(|settings| {
            settings.pdf_fit_width = fit_width;
            settings.pdf_fit_page = fit_page;
        });
    }

    fn sync_current_page(&mut self) {
        let Some(scrolled) = &self.scroll else {
            return;
        };
        let scroll_top = scrolled.vadjustment().value();
        let page = {
            let state = self.state.borrow();
            current_page_for_scroll(&state.page_sizes, state.zoom, scroll_top)
        };
        if page != self.current_page {
            self.current_page = page;
            self.sync_page_entry();
        }
    }

    fn sync_page_entry(&self) {
        if let Some(entry) = &self.page_entry {
            entry.set_text(&self.current_page.max(1).to_string());
        }
    }

    fn zoom_preserving_view_center(&mut self, target: f64, save_now: bool, render_delay_ms: u64) {
        let target_scroll = self.scroll_metrics().and_then(
            |(scroll_left, scroll_top, viewport_width, viewport_height)| {
                let state = self.state.borrow();
                anchored_zoom_scroll(
                    &state.page_sizes,
                    self.zoom,
                    target,
                    ZoomViewport {
                        viewport_width,
                        scroll_left,
                        scroll_top,
                        pointer_x: scroll_left + viewport_width / 2.0,
                        pointer_y: scroll_top + viewport_height / 2.0,
                    },
                )
            },
        );
        self.set_zoom_internal(target, save_now, render_delay_ms);
        if let Some((scroll_left, scroll_top)) = target_scroll {
            self.restore_scroll_2d(scroll_left, scroll_top);
        }
    }

    fn set_zoom_internal(&mut self, zoom: f64, save_now: bool, render_delay_ms: u64) {
        self.zoom = zoom;
        let mut state = self.state.borrow_mut();
        state.zoom = zoom;
        state.zoom_settled = false;
        if let Ok(mut desired) = state.worker_desired.lock() {
            desired.key = None;
        }
        state.pending_pages.clear();
        state.in_flight.clear();
        state.dispatch_scheduled = false;
        state.render_epoch = state.render_epoch.wrapping_add(1);
        state.zoom_generation = state.zoom_generation.wrapping_add(1);
        let generation = state.zoom_generation;
        let (w, h) = state.content_dimensions();
        drop(state);

        self.update_content_size(w, h);
        self.drawing_area.queue_draw();
        self.settings.update(|settings| settings.pdf_zoom = zoom);
        if save_now {
            self.settings.save_now();
        } else {
            self.settings.schedule_save();
        }

        let render_state = Rc::clone(&self.state);
        let render_area = self.drawing_area.clone();
        glib::timeout_add_local_once(Duration::from_millis(render_delay_ms.max(1)), move || {
            let mut state = render_state.borrow_mut();
            if state.zoom_generation != generation {
                return;
            }
            state.zoom_settled = true;
            drop(state);
            render_area.queue_draw();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synctex_action_scrolls_loads_or_ignores() {
        let a = Path::new("/tmp/a.pdf");
        let b = Path::new("/tmp/b.pdf");
        assert_eq!(
            synctex_action(Some(a), None, a, true),
            SyncTexAction::Scroll
        );
        assert_eq!(synctex_action(Some(a), None, b, true), SyncTexAction::Load);
        assert_eq!(
            synctex_action(Some(a), Some(a), a, true),
            SyncTexAction::Load
        );
        assert_eq!(
            synctex_action(Some(a), None, b, false),
            SyncTexAction::Ignore
        );
    }
}
