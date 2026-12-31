use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::gtk::cairo::{Context, Format, ImageSurface};
use relm4::gtk::gdk::RGBA;
use relm4::gtk::{gio, glib};
use relm4::{ComponentParts, ComponentSender, SimpleComponent, adw, gtk};

const PAGE_GAP: f64 = 16.0;
const CANVAS_PAD: f64 = 16.0;
const MIN_ZOOM: f64 = 0.25;
const MAX_ZOOM: f64 = 4.0;
const ZOOM_STEP: f64 = 0.15;
const DEFAULT_ZOOM: f64 = 1.25;
const ZOOM_RENDER_DELAY_MS: u64 = 140;
const PAGE_RENDER_TICK_MS: u64 = 12;
const MAX_RENDER_PIXELS: f64 = 4_000_000.0;
const RENDER_BANDS_PER_PAGE: usize = 12;
const MIN_RENDER_BAND_ROWS: usize = 96;
const MAX_RENDER_BAND_ROWS: usize = 384;
const FIT_WIDTH_SCROLLBAR_GUARD: f64 = 1.0;

fn fit_width_zoom(viewport_width: f64, max_page_width: f64) -> Option<f64> {
    if !viewport_width.is_finite()
        || viewport_width <= 0.0
        || !max_page_width.is_finite()
        || max_page_width <= 0.0
    {
        return None;
    }
    let available = (viewport_width - CANVAS_PAD * 2.0 - FIT_WIDTH_SCROLLBAR_GUARD).max(1.0);
    Some((available / max_page_width).clamp(MIN_ZOOM, MAX_ZOOM))
}

#[derive(Clone, Copy)]
struct Rgb {
    r: f64,
    g: f64,
    b: f64,
}

impl From<RGBA> for Rgb {
    fn from(c: RGBA) -> Self {
        Self {
            r: c.red() as f64,
            g: c.green() as f64,
            b: c.blue() as f64,
        }
    }
}

struct ThemePalette {
    backdrop: Rgb,
    page_bg: Rgb,
    page_fg: Rgb,
    border: RGBA,
    is_dark: bool,
}

impl ThemePalette {
    #[allow(deprecated)]
    fn from_widget(widget: &gtk::DrawingArea) -> Self {
        let style = widget.style_context();
        let is_dark = adw::StyleManager::default().is_dark();

        let fallback_backdrop = if is_dark {
            Rgb {
                r: 0.14,
                g: 0.14,
                b: 0.15,
            }
        } else {
            Rgb {
                r: 0.90,
                g: 0.90,
                b: 0.92,
            }
        };

        let fallback_bg = if is_dark {
            Rgb {
                r: 0.118,
                g: 0.118,
                b: 0.118,
            }
        } else {
            Rgb {
                r: 1.0,
                g: 1.0,
                b: 1.0,
            }
        };

        let fallback_fg = if is_dark {
            Rgb {
                r: 0.92,
                g: 0.92,
                b: 0.93,
            }
        } else {
            Rgb {
                r: 0.12,
                g: 0.12,
                b: 0.14,
            }
        };

        let fallback_border = if is_dark {
            RGBA::new(1.0, 1.0, 1.0, 0.14)
        } else {
            RGBA::new(0.0, 0.0, 0.0, 0.22)
        };

        let backdrop = style
            .lookup_color("window_bg_color")
            .or_else(|| style.lookup_color("theme_bg_color"))
            .map(Rgb::from)
            .unwrap_or(fallback_backdrop);

        let page_bg = style
            .lookup_color("view_bg_color")
            .or_else(|| style.lookup_color("theme_base_color"))
            .map(Rgb::from)
            .unwrap_or(fallback_bg);

        let page_fg = style
            .lookup_color("view_fg_color")
            .or_else(|| style.lookup_color("theme_text_color"))
            .map(Rgb::from)
            .unwrap_or(fallback_fg);

        let border = style.lookup_color("borders").unwrap_or(fallback_border);

        Self {
            backdrop,
            page_bg,
            page_fg,
            border,
            is_dark,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ColorKey(u8, u8, u8);

impl From<Rgb> for ColorKey {
    fn from(c: Rgb) -> Self {
        Self(
            (c.r * 255.0).round().clamp(0.0, 255.0) as u8,
            (c.g * 255.0).round().clamp(0.0, 255.0) as u8,
            (c.b * 255.0).round().clamp(0.0, 255.0) as u8,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    doc_version: u64,
    zoom_bits: u64,
    scale_factor: i32,
    match_theme: bool,
    bg: ColorKey,
    fg: ColorKey,
}

struct TintLut {
    bg: ColorKey,
    fg: ColorKey,
    lut: [u32; 256],
}

impl TintLut {
    fn build(bg: Rgb, fg: Rgb) -> Self {
        let bg_r = bg.r * 255.0;
        let bg_g = bg.g * 255.0;
        let bg_b = bg.b * 255.0;
        let fg_r = fg.r * 255.0;
        let fg_g = fg.g * 255.0;
        let fg_b = fg.b * 255.0;

        let mut lut = [0u32; 256];
        for (i, entry) in lut.iter_mut().enumerate() {
            let lum = i as f64 / 255.0;
            let inv = 1.0 - lum;
            let out_r = (fg_r * inv + bg_r * lum).round().clamp(0.0, 255.0) as u32;
            let out_g = (fg_g * inv + bg_g * lum).round().clamp(0.0, 255.0) as u32;
            let out_b = (fg_b * inv + bg_b * lum).round().clamp(0.0, 255.0) as u32;
            *entry = (0xff << 24) | (out_r << 16) | (out_g << 8) | out_b;
        }

        Self {
            bg: bg.into(),
            fg: fg.into(),
            lut,
        }
    }
}

/// Maps rendered white-paper PDF pixels onto the current GTK theme's background and foreground
/// using a cached 256-entry integer lookup table for fast rendering.
fn apply_theme_tint_rows(
    surface: &mut ImageSurface,
    row_start: usize,
    row_end: usize,
    lut: &[u32; 256],
) {
    let stride = surface.stride() as usize;
    let height = surface.height() as usize;
    let start_row = row_start.min(height);
    let end_row = row_end.min(height);
    if start_row >= end_row || stride == 0 {
        return;
    }

    let Ok(mut data) = surface.data() else {
        return;
    };
    let start = start_row * stride;
    let end = (end_row * stride).min(data.len());
    if start >= end {
        return;
    }

    // Cairo Format::ARgb32 stores native-endian 0xAARRGGBB pixels.
    for chunk in data[start..end].as_chunks_mut::<4>().0 {
        let px = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let r = (px >> 16) & 0xff;
        let g = (px >> 8) & 0xff;
        let b = px & 0xff;

        let lum = ((r * 77 + g * 150 + b * 29) >> 8) as usize;
        chunk.copy_from_slice(&lut[lum].to_ne_bytes());
    }
}

struct CachedPage {
    key: CacheKey,
    surface: ImageSurface,
}

struct PendingPage {
    idx: usize,
    key: CacheKey,
    surface: ImageSurface,
    render_scale: f64,
    band_rows: usize,
    next_row: usize,
}

struct RenderState {
    doc: Option<poppler::Document>,
    doc_version: u64,
    zoom: f64,
    page_sizes: Vec<(f64, f64)>,
    match_theme: bool,
    tint_lut: Option<TintLut>,
    desired_key: Option<CacheKey>,
    page_cache: HashMap<usize, CachedPage>,
    pending_page: Option<PendingPage>,
    pending_pages: VecDeque<usize>,
    visible_pages: Vec<usize>,
    render_scheduled: bool,
    render_epoch: u64,
    zoom_settled: bool,
    zoom_generation: u64,
}

impl RenderState {
    fn new() -> Self {
        Self {
            doc: None,
            doc_version: 0,
            zoom: DEFAULT_ZOOM,
            page_sizes: Vec::new(),
            match_theme: true,
            tint_lut: None,
            desired_key: None,
            page_cache: HashMap::new(),
            pending_page: None,
            pending_pages: VecDeque::new(),
            visible_pages: Vec::new(),
            render_scheduled: false,
            render_epoch: 0,
            zoom_settled: true,
            zoom_generation: 0,
        }
    }

    fn invalidate_cache(&mut self) {
        self.desired_key = None;
        self.page_cache.clear();
        self.pending_page = None;
        self.pending_pages.clear();
        self.visible_pages.clear();
        self.render_scheduled = false;
        self.render_epoch = self.render_epoch.wrapping_add(1);
        self.zoom_settled = true;
        self.zoom_generation = self.zoom_generation.wrapping_add(1);
    }

    fn bump_doc_version(&mut self) {
        self.doc_version = self.doc_version.wrapping_add(1);
        self.desired_key = None;
        self.pending_page = None;
        self.pending_pages.clear();
        self.visible_pages.clear();
        self.render_scheduled = false;
        self.render_epoch = self.render_epoch.wrapping_add(1);
        self.zoom_settled = true;
        self.zoom_generation = self.zoom_generation.wrapping_add(1);
    }

    fn start_page(&self, idx: usize, key: CacheKey) -> Option<PendingPage> {
        let &(page_w, page_h) = self.page_sizes.get(idx)?;
        let zoom = f64::from_bits(key.zoom_bits);
        let mut render_scale = zoom * key.scale_factor.max(1) as f64;
        let pixels = page_w * render_scale * page_h * render_scale;
        if pixels > MAX_RENDER_PIXELS {
            render_scale *= (MAX_RENDER_PIXELS / pixels).sqrt();
        }

        let surf_w = (page_w * render_scale).ceil().max(1.0) as i32;
        let surf_h = (page_h * render_scale).ceil().max(1.0) as i32;
        let surface = ImageSurface::create(Format::ARgb32, surf_w, surf_h).ok()?;
        if let Ok(offscreen) = Context::new(&surface) {
            offscreen.set_source_rgb(1.0, 1.0, 1.0);
            let _ = offscreen.paint();
        }

        let height = surf_h as usize;
        let band_rows =
            (height / RENDER_BANDS_PER_PAGE).clamp(MIN_RENDER_BAND_ROWS, MAX_RENDER_BAND_ROWS);

        Some(PendingPage {
            idx,
            key,
            surface,
            render_scale,
            band_rows,
            next_row: 0,
        })
    }

    /// Renders the next horizontal band of the current pending page.
    /// Returns true if this tick finished a page and added it to the cache.
    fn render_next_band(&mut self, key: CacheKey, palette: &ThemePalette) -> bool {
        if self.pending_page.is_none() {
            while let Some(idx) = self.pending_pages.pop_front() {
                if self.visible_pages.binary_search(&idx).is_err() {
                    continue;
                }
                if let Some(pending) = self.start_page(idx, key) {
                    self.pending_page = Some(pending);
                    break;
                }
            }
        }

        let Some(pending) = self.pending_page.as_mut() else {
            return false;
        };
        if pending.key != key {
            self.pending_page = None;
            return false;
        }

        let idx = pending.idx;
        let width = pending.surface.width();
        let height = pending.surface.height() as usize;
        let band_start = pending.next_row;
        if band_start >= height {
            let finished = self.pending_page.take().expect("pending page exists");
            self.page_cache.insert(
                finished.idx,
                CachedPage {
                    key: finished.key,
                    surface: finished.surface,
                },
            );
            return true;
        }
        let band_end = (band_start + pending.band_rows).min(height);
        let render_scale = pending.render_scale;

        if let Some(page) = self.doc.as_ref().and_then(|doc| doc.page(idx as i32))
            && let Ok(offscreen) = Context::new(&pending.surface)
        {
            offscreen.rectangle(
                0.0,
                band_start as f64,
                width as f64,
                (band_end - band_start) as f64,
            );
            offscreen.clip();
            offscreen.scale(render_scale, render_scale);
            page.render(&offscreen);
        }

        if key.match_theme {
            let bg_key: ColorKey = palette.page_bg.into();
            let fg_key: ColorKey = palette.page_fg.into();
            let needs_rebuild = self
                .tint_lut
                .as_ref()
                .is_none_or(|cached| cached.bg != bg_key || cached.fg != fg_key);
            if needs_rebuild {
                self.tint_lut = Some(TintLut::build(palette.page_bg, palette.page_fg));
            }
            if let Some(ref cached) = self.tint_lut {
                apply_theme_tint_rows(&mut pending.surface, band_start, band_end, &cached.lut);
            }
        }
        pending.next_row = band_end;

        if band_end >= height {
            let finished = self.pending_page.take().expect("pending page exists");
            self.page_cache.insert(
                finished.idx,
                CachedPage {
                    key: finished.key,
                    surface: finished.surface,
                },
            );
            return true;
        }
        false
    }

    fn content_dimensions(&self) -> (i32, i32) {
        if self.page_sizes.is_empty() {
            return (0, 0);
        }

        let max_w = self
            .page_sizes
            .iter()
            .map(|(w, _)| *w)
            .fold(0.0_f64, f64::max);
        let total_h: f64 = self.page_sizes.iter().map(|(_, h)| *h).sum();
        let gaps = PAGE_GAP * (self.page_sizes.len().saturating_sub(1) as f64);

        let width = (max_w * self.zoom + CANVAS_PAD * 2.0).ceil() as i32;
        let height = (total_h * self.zoom + gaps + CANVAS_PAD * 2.0).ceil() as i32;
        (width, height)
    }
}

fn render_next_page(state: Rc<RefCell<RenderState>>, area: gtk::DrawingArea, epoch: u64) {
    let palette = ThemePalette::from_widget(&area);
    let scale_factor = area.scale_factor().max(1);
    let next_state = Rc::clone(&state);
    let mut state = state.borrow_mut();
    if state.render_epoch != epoch {
        return;
    }
    if !state.zoom_settled {
        state.pending_page = None;
        state.pending_pages.clear();
        state.render_scheduled = false;
        return;
    }

    let current_key = CacheKey {
        doc_version: state.doc_version,
        zoom_bits: state.zoom.to_bits(),
        scale_factor,
        match_theme: state.match_theme,
        bg: palette.page_bg.into(),
        fg: palette.page_fg.into(),
    };
    if state.desired_key != Some(current_key) {
        state.render_scheduled = false;
        state.pending_page = None;
        drop(state);
        area.queue_draw();
        return;
    }

    let finished_page = state.render_next_band(current_key, &palette);
    let more = state.pending_page.is_some() || !state.pending_pages.is_empty();
    state.render_scheduled = more;
    drop(state);

    if finished_page {
        area.queue_draw();
    }

    if more {
        glib::timeout_add_local_once(Duration::from_millis(PAGE_RENDER_TICK_MS), move || {
            render_next_page(next_state, area, epoch);
        });
    }
}

pub struct PdfPreview {
    state: Rc<RefCell<RenderState>>,
    stack: gtk::Stack,
    scroll: Option<gtk::ScrolledWindow>,
    drawing_area: gtk::DrawingArea,
    current_path: Option<PathBuf>,
    page_count: usize,
    zoom: f64,
    error_message: Option<String>,
}

#[derive(Debug)]
pub enum PdfPreviewMsg {
    Load(PathBuf),
    Reload,
    ZoomIn,
    ZoomOut,
    ZoomFitWidth,
    SetThemeMatch(bool),
    OpenExternal,
    ShowInFolder,
}

#[relm4::component(pub)]
impl SimpleComponent for PdfPreview {
    type Init = ();
    type Input = PdfPreviewMsg;
    type Output = usize;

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
                    set_title: if model.error_message.is_some() {
                        "Unable to Render PDF"
                    } else {
                        "PDF Preview"
                    },
                    #[watch]
                    set_description: Some(
                        model
                            .error_message
                            .as_deref()
                            .unwrap_or("Compile your LaTeX document to preview the generated PDF here.")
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
                    },
                },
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

                gtk::Button {
                    set_icon_name: "zoom-out-symbolic",
                    set_tooltip_text: Some("Zoom Out"),
                    add_css_class: "flat",
                    #[watch]
                    set_sensitive: model.zoom > MIN_ZOOM,
                    connect_clicked => PdfPreviewMsg::ZoomOut,
                },

                gtk::Button {
                    #[watch]
                    set_label: &format!("{}%", (model.zoom * 100.0).round() as i32),
                    set_tooltip_text: Some("Fit PDF to Width"),
                    add_css_class: "flat",
                    connect_clicked => PdfPreviewMsg::ZoomFitWidth,
                },

                gtk::Button {
                    set_icon_name: "zoom-in-symbolic",
                    set_tooltip_text: Some("Zoom In"),
                    add_css_class: "flat",
                    #[watch]
                    set_sensitive: model.zoom < MAX_ZOOM,
                    connect_clicked => PdfPreviewMsg::ZoomIn,
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        _sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let state = Rc::new(RefCell::new(RenderState::new()));
        let stack = gtk::Stack::new();
        let drawing_area = gtk::DrawingArea::new();
        drawing_area.set_focusable(true);

        let focus_click = gtk::GestureClick::new();
        focus_click.set_button(0);
        let focus_area = drawing_area.clone();
        focus_click.connect_pressed(move |_, _, _, _| {
            focus_area.grab_focus();
        });
        drawing_area.add_controller(focus_click);

        // Redraw automatically when the user switches GNOME light/dark mode.
        let theme_area = drawing_area.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| {
            theme_area.queue_draw();
        });

        let draw_state = Rc::clone(&state);
        drawing_area.set_draw_func(move |area, cr, width, height| {
            let mut state = draw_state.borrow_mut();
            let palette = ThemePalette::from_widget(area);

            cr.set_source_rgb(palette.backdrop.r, palette.backdrop.g, palette.backdrop.b);
            let _ = cr.paint();

            if state.doc.is_none() {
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
                state.pending_page = None;
                state.pending_pages.clear();
                state.render_scheduled = false;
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
                }

                y += draw_h + PAGE_GAP;
            }

            state
                .page_cache
                .retain(|idx, _| visible_pages.binary_search(idx).is_ok());
            if state
                .pending_page
                .as_ref()
                .is_some_and(|pending| visible_pages.binary_search(&pending.idx).is_err())
            {
                state.pending_page = None;
            }
            state.visible_pages = visible_pages;

            if state.zoom_settled
                && (!state.pending_pages.is_empty() || state.pending_page.is_some())
                && !state.render_scheduled
            {
                state.render_scheduled = true;
                let epoch = state.render_epoch;
                let next_state = Rc::clone(&draw_state);
                let next_area = area.clone();
                glib::timeout_add_local_once(
                    Duration::from_millis(PAGE_RENDER_TICK_MS),
                    move || {
                        render_next_page(next_state, next_area, epoch);
                    },
                );
            }
        });

        let model = PdfPreview {
            state,
            stack: stack.clone(),
            scroll: None,
            drawing_area: drawing_area.clone(),
            current_path: None,
            page_count: 0,
            zoom: DEFAULT_ZOOM,
            error_message: None,
        };

        let widgets = view_output!();
        let mut model = model;
        model.scroll = stack
            .child_by_name("pdf")
            .and_then(|child| child.downcast::<gtk::ScrolledWindow>().ok());
        stack.set_visible_child_name("empty");

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            PdfPreviewMsg::Load(path) => {
                let page_count = self.load_pdf(path);
                let _ = sender.output(page_count);
            }
            PdfPreviewMsg::Reload => {
                if let Some(path) = self.current_path.clone() {
                    let page_count = self.load_pdf(path);
                    let _ = sender.output(page_count);
                }
            }
            PdfPreviewMsg::ZoomIn => {
                self.set_zoom((self.zoom + ZOOM_STEP).min(MAX_ZOOM));
            }
            PdfPreviewMsg::ZoomOut => {
                self.set_zoom((self.zoom - ZOOM_STEP).max(MIN_ZOOM));
            }
            PdfPreviewMsg::ZoomFitWidth => {
                if let Some(zoom) = self.fit_to_width_zoom() {
                    self.set_zoom(zoom);
                }
            }
            PdfPreviewMsg::SetThemeMatch(active) => {
                self.state.borrow_mut().match_theme = active;
                self.drawing_area.queue_draw();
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
    fn load_pdf(&mut self, path: PathBuf) -> usize {
        let same_path = self.current_path.as_ref() == Some(&path);
        {
            let mut state = self.state.borrow_mut();
            // Drop the previous document before opening the next one so two
            // PDFs are never resident at the same time.
            state.doc = None;
            if !same_path {
                state.page_sizes.clear();
                state.invalidate_cache();
            }
        }
        let uri = gio::File::for_path(&path).uri();
        match poppler::Document::from_file(&uri, None) {
            Ok(doc) => {
                let n = doc.n_pages().max(0) as usize;
                let mut page_sizes = Vec::with_capacity(n);
                for i in 0..n {
                    if let Some(page) = doc.page(i as i32) {
                        page_sizes.push(page.size());
                    }
                }

                let mut state = self.state.borrow_mut();
                state.doc = Some(doc);
                state.page_sizes = page_sizes;
                state.zoom = self.zoom;
                if same_path {
                    // Keep the previous page bitmaps on screen while updated pages render.
                    state.bump_doc_version();
                } else {
                    state.invalidate_cache();
                }
                let (w, h) = state.content_dimensions();
                drop(state);

                self.current_path = Some(path);
                self.page_count = n;
                self.error_message = None;
                self.drawing_area.set_content_width(w);
                self.drawing_area.set_content_height(h);
                self.stack
                    .set_visible_child_name(if n > 0 { "pdf" } else { "empty" });
                self.drawing_area.queue_draw();
                n
            }
            Err(err) => {
                let mut state = self.state.borrow_mut();
                state.doc = None;
                state.page_sizes.clear();
                state.invalidate_cache();
                drop(state);

                self.current_path = Some(path);
                self.page_count = 0;
                self.error_message = Some(format!("Failed to load PDF: {err}"));
                self.stack.set_visible_child_name("empty");
                self.drawing_area.queue_draw();
                0
            }
        }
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

    fn set_zoom(&mut self, zoom: f64) {
        self.zoom = zoom;
        let mut state = self.state.borrow_mut();
        state.zoom = zoom;
        state.zoom_settled = false;
        state.pending_page = None;
        state.pending_pages.clear();
        state.render_scheduled = false;
        state.render_epoch = state.render_epoch.wrapping_add(1);
        state.zoom_generation = state.zoom_generation.wrapping_add(1);
        let generation = state.zoom_generation;
        let (w, h) = state.content_dimensions();
        drop(state);

        self.drawing_area.set_content_width(w);
        self.drawing_area.set_content_height(h);
        self.drawing_area.queue_draw();

        let render_state = Rc::clone(&self.state);
        let render_area = self.drawing_area.clone();
        glib::timeout_add_local_once(Duration::from_millis(ZOOM_RENDER_DELAY_MS), move || {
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
    fn fit_width_zoom_accounts_for_canvas_padding() {
        let zoom = fit_width_zoom(916.0, 612.0).expect("valid dimensions");
        let expected = (916.0 - CANVAS_PAD * 2.0 - FIT_WIDTH_SCROLLBAR_GUARD) / 612.0;
        assert!((zoom - expected).abs() < f64::EPSILON);
    }

    #[test]
    fn fit_width_zoom_clamps_to_zoom_limits() {
        assert_eq!(fit_width_zoom(100.0, 1000.0), Some(MIN_ZOOM));
        assert_eq!(fit_width_zoom(100_000.0, 100.0), Some(MAX_ZOOM));
    }

    #[test]
    fn fit_width_zoom_rejects_invalid_dimensions() {
        assert_eq!(fit_width_zoom(0.0, 612.0), None);
        assert_eq!(fit_width_zoom(916.0, 0.0), None);
        assert_eq!(fit_width_zoom(f64::NAN, 612.0), None);
    }
}
