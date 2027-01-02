use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::i18n::tr;
use crate::safe_send::SafeSender;
use crate::settings::{MAX_PDF_ZOOM, MIN_PDF_ZOOM, SettingsStore};

use cairo::{Context as RenderContext, Format as RenderFormat, ImageSurface as RenderImageSurface};
use relm4::adw::prelude::*;
use relm4::gtk::cairo::{Format, ImageSurface};
use relm4::gtk::gdk::{self, RGBA};
use relm4::gtk::{gio, glib};
use relm4::{ComponentParts, ComponentSender, RelmWidgetExt, SimpleComponent, adw, gtk};

const PAGE_GAP: f64 = 16.0;
const CANVAS_PAD: f64 = 16.0;
const MIN_ZOOM: f64 = MIN_PDF_ZOOM;
const MAX_ZOOM: f64 = MAX_PDF_ZOOM;
const ZOOM_STEP: f64 = 0.15;
const DEFAULT_ZOOM: f64 = crate::settings::DEFAULT_PDF_ZOOM;
const ZOOM_RENDER_DELAY_MS: u64 = 140;
const VIEWPORT_RESIZE_DEBOUNCE_MS: u64 = 80;
const VIEWPORT_RESIZE_RENDER_DELAY_MS: u64 = 60;
const MAX_RENDER_PIXELS: f64 = 2_000_000.0;
const FIT_WIDTH_SCROLLBAR_GUARD: f64 = 1.0;
const WORKER_POLL_INTERVAL_MS: u64 = 4;
const MAX_IN_FLIGHT_RENDERS: usize = 2;
const MAX_PAGE_RENDER_ATTEMPTS: u8 = 3;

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

fn viewport_resize_zoom(fit_active: bool, current_zoom: f64, target_zoom: f64) -> Option<f64> {
    (fit_active && (current_zoom - target_zoom).abs() > 0.0005).then_some(target_zoom)
}

fn fit_page_zoom(
    viewport_width: f64,
    viewport_height: f64,
    max_page_width: f64,
    max_page_height: f64,
) -> Option<f64> {
    if !viewport_width.is_finite()
        || viewport_width <= 0.0
        || !viewport_height.is_finite()
        || viewport_height <= 0.0
        || !max_page_width.is_finite()
        || max_page_width <= 0.0
        || !max_page_height.is_finite()
        || max_page_height <= 0.0
    {
        return None;
    }
    let available_width = (viewport_width - CANVAS_PAD * 2.0 - FIT_WIDTH_SCROLLBAR_GUARD).max(1.0);
    let available_height =
        (viewport_height - CANVAS_PAD * 2.0 - FIT_WIDTH_SCROLLBAR_GUARD).max(1.0);
    Some(
        (available_width / max_page_width)
            .min(available_height / max_page_height)
            .clamp(MIN_ZOOM, MAX_ZOOM),
    )
}

fn current_page_for_scroll(page_sizes: &[(f64, f64)], zoom: f64, scroll_top: f64) -> usize {
    compute_scroll_anchor(page_sizes, zoom, scroll_top)
        .page_index
        .saturating_add(1)
}

fn zoom_by_steps(current: f64, steps: f64) -> f64 {
    if !steps.is_finite() {
        return current;
    }
    (current * (1.0 + ZOOM_STEP * steps)).clamp(MIN_ZOOM, MAX_ZOOM)
}

fn page_left(page_width: f64, zoom: f64, canvas_width: f64) -> f64 {
    ((canvas_width - page_width * zoom) / 2.0).max(CANVAS_PAD)
}

fn content_canvas_width(page_sizes: &[(f64, f64)], zoom: f64, viewport_width: f64) -> f64 {
    let max_page_width = page_sizes
        .iter()
        .map(|(width, _)| *width)
        .fold(0.0_f64, f64::max);
    (max_page_width * zoom + CANVAS_PAD * 2.0)
        .ceil()
        .max(viewport_width.max(0.0))
}

fn zoom_anchor_at(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    canvas_width: f64,
    point_x: f64,
    point_y: f64,
) -> Option<ZoomAnchor> {
    if page_sizes.is_empty() || zoom <= 0.0 {
        return None;
    }
    let vertical = compute_scroll_anchor(page_sizes, zoom, point_y);
    let page_width = page_sizes[vertical.page_index.min(page_sizes.len() - 1)].0;
    let page_x = page_left(page_width, zoom, canvas_width);
    Some(ZoomAnchor {
        vertical,
        x_points: (point_x - page_x) / zoom,
    })
}

fn zoom_anchor_canvas_point(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    canvas_width: f64,
    anchor: ZoomAnchor,
) -> (f64, f64) {
    if page_sizes.is_empty() || zoom <= 0.0 {
        return (0.0, 0.0);
    }
    let page_index = anchor.vertical.page_index.min(page_sizes.len() - 1);
    let page_width = page_sizes[page_index].0;
    let x = page_left(page_width, zoom, canvas_width) + anchor.x_points * zoom;
    let y = scroll_offset_for_anchor(page_sizes, zoom, anchor.vertical);
    (x, y)
}

#[derive(Clone, Copy, Debug)]
struct ZoomViewport {
    viewport_width: f64,
    scroll_left: f64,
    scroll_top: f64,
    pointer_x: f64,
    pointer_y: f64,
}

fn anchored_zoom_scroll(
    page_sizes: &[(f64, f64)],
    old_zoom: f64,
    new_zoom: f64,
    viewport: ZoomViewport,
) -> Option<(f64, f64)> {
    if page_sizes.is_empty() || old_zoom <= 0.0 || new_zoom <= 0.0 {
        return None;
    }
    let old_canvas_width = content_canvas_width(page_sizes, old_zoom, viewport.viewport_width);
    let new_canvas_width = content_canvas_width(page_sizes, new_zoom, viewport.viewport_width);
    let anchor = zoom_anchor_at(
        page_sizes,
        old_zoom,
        old_canvas_width,
        viewport.pointer_x,
        viewport.pointer_y,
    )?;
    let (new_scroll_x, new_scroll_y) =
        zoom_anchor_canvas_point(page_sizes, new_zoom, new_canvas_width, anchor);
    let offset_x = viewport.pointer_x - viewport.scroll_left;
    let offset_y = viewport.pointer_y - viewport.scroll_top;
    Some((
        (new_scroll_x - offset_x).max(0.0),
        (new_scroll_y - offset_y).max(0.0),
    ))
}

fn page_scroll_offset(page_sizes: &[(f64, f64)], zoom: f64, page: usize) -> f64 {
    if page_sizes.is_empty() || zoom <= 0.0 {
        return 0.0;
    }
    let index = page.saturating_sub(1).min(page_sizes.len() - 1);
    let mut y = CANVAS_PAD;
    for (_, page_height) in &page_sizes[..index] {
        y += page_height * zoom + PAGE_GAP;
    }
    y
}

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

fn record_page_failure(failed_pages: &mut HashMap<usize, u8>, idx: usize, visible: bool) -> bool {
    let attempts = failed_pages.entry(idx).or_insert(0);
    *attempts = attempts.saturating_add(1);
    visible && *attempts < MAX_PAGE_RENDER_ATTEMPTS
}

fn page_retry_exhausted(failed_pages: &HashMap<usize, u8>, idx: usize) -> bool {
    failed_pages.get(&idx).copied().unwrap_or(0) >= MAX_PAGE_RENDER_ATTEMPTS
}

fn render_scale_for(page_width: f64, page_height: f64, zoom: f64, scale_factor: i32) -> f64 {
    let scale_factor = scale_factor.max(1);
    let mut render_scale = zoom * f64::from(scale_factor);
    let pixels = page_width * render_scale * page_height * render_scale;
    let render_budget = MAX_RENDER_PIXELS / f64::from(scale_factor).sqrt();
    if pixels > render_budget {
        render_scale *= (render_budget / pixels).sqrt();
    }
    render_scale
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
    error: RGBA,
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
        let error = style
            .lookup_color("error_color")
            .unwrap_or_else(|| RGBA::new(0.75, 0.16, 0.16, 1.0));

        Self {
            backdrop,
            page_bg,
            page_fg,
            border,
            error,
            is_dark,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl From<ColorKey> for Rgb {
    fn from(c: ColorKey) -> Self {
        Self {
            r: f64::from(c.0) / 255.0,
            g: f64::from(c.1) / 255.0,
            b: f64::from(c.2) / 255.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheKey {
    doc_version: u64,
    zoom_bits: u64,
    scale_factor: i32,
    match_theme: bool,
    bg: ColorKey,
    fg: ColorKey,
}

struct TintLut {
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

        Self { lut }
    }
}

/// Maps rendered white-paper PDF pixels onto the current GTK theme's background and foreground
/// using a cached 256-entry integer lookup table for fast rendering.
fn apply_theme_tint_rows(
    surface: &mut RenderImageSurface,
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

struct WorkerDesired {
    version: u64,
    key: Option<CacheKey>,
    visible_pages: Vec<usize>,
}

#[derive(Clone, Copy)]
struct SyncHighlight {
    page_index: usize,
    x: f64,
    y: f64,
}

struct RenderState {
    doc_version: u64,
    zoom: f64,
    page_sizes: Vec<(f64, f64)>,
    pdf_path: Option<PathBuf>,
    match_theme: bool,
    sync_highlight: Option<SyncHighlight>,
    sync_generation: u64,
    desired_key: Option<CacheKey>,
    page_cache: HashMap<usize, CachedPage>,
    failed_pages: HashMap<usize, u8>,
    pending_pages: VecDeque<usize>,
    in_flight: Vec<(usize, CacheKey)>,
    visible_pages: Vec<usize>,
    dispatch_scheduled: bool,
    render_epoch: u64,
    zoom_settled: bool,
    zoom_generation: u64,
    worker_tx: Sender<WorkerCommand>,
    worker_rx: Receiver<WorkerReply>,
    worker_desired: Arc<Mutex<WorkerDesired>>,
    worker_pending: usize,
    worker_poll_running: bool,
    sender: ComponentSender<PdfPreview>,
    drawing_area: gtk::DrawingArea,
}

enum WorkerCommand {
    Load {
        path: PathBuf,
        version: u64,
    },
    Render {
        version: u64,
        idx: usize,
        key: CacheKey,
    },
}

enum WorkerReply {
    Loaded {
        version: u64,
        result: Result<Vec<(f64, f64)>, String>,
    },
    Rendered {
        version: u64,
        idx: usize,
        key: CacheKey,
        pixels: Option<(i32, i32, Vec<u8>)>,
    },
}

impl RenderState {
    fn new(
        sender: ComponentSender<PdfPreview>,
        drawing_area: gtk::DrawingArea,
        worker_tx: Sender<WorkerCommand>,
        worker_rx: Receiver<WorkerReply>,
        worker_desired: Arc<Mutex<WorkerDesired>>,
    ) -> Self {
        Self {
            doc_version: 0,
            zoom: DEFAULT_ZOOM,
            page_sizes: Vec::new(),
            pdf_path: None,
            match_theme: true,
            sync_highlight: None,
            sync_generation: 0,
            desired_key: None,
            page_cache: HashMap::new(),
            failed_pages: HashMap::new(),
            pending_pages: VecDeque::new(),
            in_flight: Vec::new(),
            visible_pages: Vec::new(),
            dispatch_scheduled: false,
            render_epoch: 0,
            zoom_settled: true,
            zoom_generation: 0,
            worker_tx,
            worker_rx,
            worker_desired,
            worker_pending: 0,
            worker_poll_running: false,
            sender,
            drawing_area,
        }
    }

    fn invalidate_cache(&mut self) {
        self.desired_key = None;
        self.page_cache.clear();
        self.failed_pages.clear();
        self.pending_pages.clear();
        self.in_flight.clear();
        self.visible_pages.clear();
        self.dispatch_scheduled = false;
        self.render_epoch = self.render_epoch.wrapping_add(1);
        self.zoom_settled = true;
        self.zoom_generation = self.zoom_generation.wrapping_add(1);
    }

    fn bump_doc_version(&mut self) {
        self.doc_version = self.doc_version.wrapping_add(1);
        self.desired_key = None;
        self.failed_pages.clear();
        self.pending_pages.clear();
        self.in_flight.clear();
        self.visible_pages.clear();
        self.dispatch_scheduled = false;
        self.render_epoch = self.render_epoch.wrapping_add(1);
        self.zoom_settled = true;
        self.zoom_generation = self.zoom_generation.wrapping_add(1);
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

fn pdf_worker_loop(
    commands: Receiver<WorkerCommand>,
    replies: Sender<WorkerReply>,
    desired: Arc<Mutex<WorkerDesired>>,
) {
    let mut doc: Option<poppler::Document> = None;
    let mut loaded_version: Option<u64> = None;
    let mut tint_lut: Option<(ColorKey, ColorKey, TintLut)> = None;

    while let Ok(command) = commands.recv() {
        match command {
            WorkerCommand::Load { path, version } => {
                doc = None;
                loaded_version = Some(version);
                let result = load_worker_document(&path);
                match result {
                    Ok((document, page_sizes)) => {
                        doc = Some(document);
                        let _ = replies.send(WorkerReply::Loaded {
                            version,
                            result: Ok(page_sizes),
                        });
                    }
                    Err(err) => {
                        let _ = replies.send(WorkerReply::Loaded {
                            version,
                            result: Err(err),
                        });
                    }
                }
            }
            WorkerCommand::Render { version, idx, key } => {
                let is_desired = desired.lock().ok().is_some_and(|desired| {
                    desired.version == version
                        && desired.key == Some(key)
                        && desired.visible_pages.binary_search(&idx).is_ok()
                });
                let pixels = if is_desired && loaded_version == Some(version) {
                    doc.as_ref()
                        .and_then(|doc| render_page_pixels(doc, idx, key, &mut tint_lut))
                } else {
                    None
                };
                let _ = replies.send(WorkerReply::Rendered {
                    version,
                    idx,
                    key,
                    pixels,
                });
            }
        }
    }
}

fn load_worker_document(path: &PathBuf) -> Result<(poppler::Document, Vec<(f64, f64)>), String> {
    let uri = gio::File::for_path(path).uri();
    let doc = poppler::Document::from_file(&uri, None).map_err(|err| err.to_string())?;
    let n = doc.n_pages().max(0) as usize;
    let mut page_sizes = Vec::with_capacity(n);
    for i in 0..n {
        let page = doc
            .page(i as i32)
            .ok_or_else(|| format!("Failed to read PDF page {}", i + 1))?;
        page_sizes.push(page.size());
    }
    Ok((doc, page_sizes))
}

fn render_page_pixels(
    doc: &poppler::Document,
    idx: usize,
    key: CacheKey,
    tint_lut: &mut Option<(ColorKey, ColorKey, TintLut)>,
) -> Option<(i32, i32, Vec<u8>)> {
    if idx >= doc.n_pages().max(0) as usize {
        return None;
    }
    let page = doc.page(idx as i32)?;
    let (page_w, page_h) = page.size();
    let zoom = f64::from_bits(key.zoom_bits);
    let render_scale = render_scale_for(page_w, page_h, zoom, key.scale_factor);

    let surf_w = (page_w * render_scale).ceil().max(1.0) as i32;
    let surf_h = (page_h * render_scale).ceil().max(1.0) as i32;
    let mut surface = RenderImageSurface::create(RenderFormat::ARgb32, surf_w, surf_h).ok()?;
    {
        let offscreen = RenderContext::new(&surface).ok()?;
        offscreen.set_source_rgb(1.0, 1.0, 1.0);
        let _ = offscreen.paint();
        offscreen.scale(render_scale, render_scale);
        page.render(&offscreen);
    }

    if key.match_theme {
        let needs_rebuild = tint_lut
            .as_ref()
            .is_none_or(|(bg, fg, _)| *bg != key.bg || *fg != key.fg);
        if needs_rebuild {
            *tint_lut = Some((key.bg, key.fg, TintLut::build(key.bg.into(), key.fg.into())));
        }
        if let Some((_, _, lut)) = tint_lut.as_ref() {
            let height = surface.height() as usize;
            apply_theme_tint_rows(&mut surface, 0, height, &lut.lut);
        }
    }

    let stride = surface.stride() as usize;
    let width = surface.width();
    let height = surface.height();
    let row_bytes = width as usize * 4;
    let data = surface.data().ok()?;
    let mut out = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height as usize {
        let start = row * stride;
        let end = start + row_bytes;
        if end > data.len() {
            return None;
        }
        out.extend_from_slice(&data[start..end]);
    }
    drop(data);
    Some((width, height, out))
}

fn surface_from_pixels(width: i32, height: i32, pixels: Vec<u8>) -> Option<ImageSurface> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let stride = width.checked_mul(4)?;
    if pixels.len() != stride as usize * height as usize {
        return None;
    }
    ImageSurface::create_for_data(pixels, Format::ARgb32, width, height, stride).ok()
}

fn ensure_worker_poll(state_rc: &Rc<RefCell<RenderState>>) {
    {
        let mut state = state_rc.borrow_mut();
        if state.worker_poll_running {
            return;
        }
        state.worker_poll_running = true;
    }

    let poll_state = Rc::clone(state_rc);
    glib::timeout_add_local(Duration::from_millis(WORKER_POLL_INTERVAL_MS), move || {
        let mut forwarded = Vec::new();
        let mut dispatch_epoch = None;
        let keep_running = {
            let mut state = poll_state.borrow_mut();
            let mut accepted_page = false;
            loop {
                match state.worker_rx.try_recv() {
                    Ok(reply) => {
                        state.worker_pending = state.worker_pending.saturating_sub(1);
                        match reply {
                            WorkerReply::Loaded { version, result } => {
                                forwarded.push(PdfPreviewMsg::DocumentLoaded { version, result });
                            }
                            WorkerReply::Rendered {
                                version,
                                idx,
                                key,
                                pixels,
                            } => {
                                state.in_flight.retain(|(i, k)| !(*i == idx && *k == key));
                                if version != state.doc_version || state.desired_key != Some(key) {
                                    continue;
                                }
                                let is_visible = state.visible_pages.binary_search(&idx).is_ok();
                                if let Some((width, height, data)) = pixels
                                    && let Some(surface) = surface_from_pixels(width, height, data)
                                {
                                    state.page_cache.insert(idx, CachedPage { key, surface });
                                    state.failed_pages.remove(&idx);
                                    accepted_page = true;
                                } else if is_visible {
                                    if record_page_failure(&mut state.failed_pages, idx, is_visible)
                                    {
                                        state.pending_pages.push_back(idx);
                                    }
                                    accepted_page = true;
                                }
                            }
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        state.worker_pending = 0;
                        break;
                    }
                }
            }
            if accepted_page {
                state.drawing_area.queue_draw();
            }
            if !state.pending_pages.is_empty() && !state.dispatch_scheduled && state.zoom_settled {
                state.dispatch_scheduled = true;
                dispatch_epoch = Some(state.render_epoch);
            }
            let keep = state.worker_pending > 0;
            if !keep {
                state.worker_poll_running = false;
            }
            keep
        };

        if let Some(epoch) = dispatch_epoch {
            let next_state = Rc::clone(&poll_state);
            glib::idle_add_local_once(move || dispatch_worker_requests(next_state, epoch));
        }

        if !forwarded.is_empty() {
            let sender = poll_state.borrow().sender.clone();
            for message in forwarded {
                sender.send_or_ignore(message);
            }
        }

        if keep_running {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

fn dispatch_worker_requests(state_rc: Rc<RefCell<RenderState>>, epoch: u64) {
    let mut state = state_rc.borrow_mut();
    if state.render_epoch != epoch {
        return;
    }
    state.dispatch_scheduled = false;
    if !state.zoom_settled {
        state.pending_pages.clear();
        return;
    }
    let Some(key) = state.desired_key else {
        state.pending_pages.clear();
        return;
    };
    let version = state.doc_version;
    let mut requests = Vec::new();
    while state.in_flight.len() < MAX_IN_FLIGHT_RENDERS {
        let Some(idx) = state.pending_pages.pop_front() else {
            break;
        };
        if state.in_flight.iter().any(|(i, k)| *i == idx && *k == key) {
            continue;
        }
        if state
            .page_cache
            .get(&idx)
            .is_some_and(|cached| cached.key == key)
        {
            continue;
        }
        state.in_flight.push((idx, key));
        requests.push(idx);
    }
    if requests.is_empty() {
        return;
    }

    let mut sent = 0usize;
    for idx in requests {
        if state
            .worker_tx
            .send(WorkerCommand::Render { version, idx, key })
            .is_ok()
        {
            sent += 1;
        } else {
            state.in_flight.retain(|(i, k)| !(*i == idx && *k == key));
        }
    }
    state.worker_pending += sent;
    drop(state);

    if sent > 0 {
        ensure_worker_poll(&state_rc);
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

#[derive(Clone, Copy, Debug)]
struct ScrollAnchor {
    page_index: usize,
    offset_points: f64,
}

#[derive(Clone, Copy, Debug)]
struct ZoomAnchor {
    vertical: ScrollAnchor,
    x_points: f64,
}

fn compute_scroll_anchor(page_sizes: &[(f64, f64)], zoom: f64, scroll_top: f64) -> ScrollAnchor {
    if page_sizes.is_empty() || zoom <= 0.0 {
        return ScrollAnchor {
            page_index: 0,
            offset_points: 0.0,
        };
    }
    let mut y = CANVAS_PAD;
    for (index, (_, page_height)) in page_sizes.iter().enumerate() {
        let draw_h = page_height * zoom;
        let next_y = y + draw_h + PAGE_GAP;
        if scroll_top < next_y || index + 1 == page_sizes.len() {
            return ScrollAnchor {
                page_index: index,
                offset_points: (scroll_top - y) / zoom,
            };
        }
        y = next_y;
    }
    ScrollAnchor {
        page_index: 0,
        offset_points: 0.0,
    }
}

fn scroll_offset_for_anchor(page_sizes: &[(f64, f64)], zoom: f64, anchor: ScrollAnchor) -> f64 {
    if page_sizes.is_empty() || zoom <= 0.0 {
        return 0.0;
    }
    let page_index = anchor.page_index.min(page_sizes.len() - 1);
    let mut y = CANVAS_PAD;
    for (_, page_height) in &page_sizes[..page_index] {
        y += page_height * zoom + PAGE_GAP;
    }
    (y + anchor.offset_points * zoom).max(0.0)
}

fn hit_test_pdf_point(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    canvas_width: i32,
    _canvas_height: i32,
    click_x: f64,
    click_y: f64,
) -> Option<(usize, f64, f64)> {
    if page_sizes.is_empty() || zoom <= 0.0 {
        return None;
    }
    let mut y = CANVAS_PAD;
    for (index, (page_width, page_height)) in page_sizes.iter().enumerate() {
        let draw_w = page_width * zoom;
        let draw_h = page_height * zoom;
        let x = ((f64::from(canvas_width) - draw_w) / 2.0).max(CANVAS_PAD);
        if click_x >= x && click_x <= x + draw_w && click_y >= y && click_y <= y + draw_h {
            return Some((index, (click_x - x) / zoom, (click_y - y) / zoom));
        }
        y += draw_h + PAGE_GAP;
    }
    None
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
                gtk::Button {
                    #[watch]
                    set_label: &format!("{}%", (model.zoom * 100.0).round() as i32),
                    #[watch]
                    set_tooltip_text: Some(&if model.fit_page {
                        tr("Fit PDF to Page")
                    } else {
                        tr("Fit PDF to Width")
                    }),
                    add_css_class: "flat",
                    #[watch]
                    set_class_active: ("pdf-fit-active", model.fit_width),
                    connect_clicked => PdfPreviewMsg::ZoomFitWidth,
                },

                #[name = "zoom_fit_page_button"]
                gtk::Button {
                    set_icon_name: "zoom-fit-best-symbolic",
                    #[watch]
                    set_tooltip_text: Some(&tr("Fit PDF to Page")),
                    add_css_class: "flat",
                    #[watch]
                    set_class_active: ("pdf-fit-active", model.fit_page),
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

    #[test]
    fn fit_page_zoom_uses_the_most_restrictive_dimension() {
        let width_limited = fit_page_zoom(816.0, 1200.0, 816.0, 1056.0).unwrap();
        assert!(
            (width_limited - (816.0 - CANVAS_PAD * 2.0 - FIT_WIDTH_SCROLLBAR_GUARD) / 816.0).abs()
                < 1e-9
        );
        let height_limited = fit_page_zoom(1200.0, 840.0, 816.0, 1056.0).unwrap();
        assert!(
            (height_limited - (840.0 - CANVAS_PAD * 2.0 - FIT_WIDTH_SCROLLBAR_GUARD) / 1056.0)
                .abs()
                < 1e-9
        );
        assert_eq!(fit_page_zoom(0.0, 800.0, 612.0, 792.0), None);
        assert_eq!(fit_page_zoom(800.0, 0.0, 612.0, 792.0), None);
    }

    #[test]
    fn zoom_by_steps_clamps_and_handles_invalid_input() {
        assert!((zoom_by_steps(1.0, 1.0) - (1.0 + ZOOM_STEP)).abs() < 1e-9);
        assert_eq!(zoom_by_steps(1.0, 1000.0), MAX_ZOOM);
        assert_eq!(zoom_by_steps(1.0, -1000.0), MIN_ZOOM);
        assert_eq!(zoom_by_steps(1.2, f64::NAN), 1.2);
    }

    #[test]
    fn anchored_zoom_keeps_pointer_on_the_same_page_point() {
        let pages = [(612.0, 792.0), (612.0, 792.0)];
        let old_zoom = 1.0;
        let new_zoom = 2.0;
        let scroll_left = 12.0;
        let scroll_top = 100.0;
        let pointer_x = 350.0;
        let pointer_y = 500.0;
        let viewport = ZoomViewport {
            viewport_width: 700.0,
            scroll_left,
            scroll_top,
            pointer_x,
            pointer_y,
        };
        let (new_scroll_left, new_scroll_top) =
            anchored_zoom_scroll(&pages, old_zoom, new_zoom, viewport).unwrap();
        let old_canvas_width = content_canvas_width(&pages, old_zoom, viewport.viewport_width);
        let new_canvas_width = content_canvas_width(&pages, new_zoom, viewport.viewport_width);
        let anchor =
            zoom_anchor_at(&pages, old_zoom, old_canvas_width, pointer_x, pointer_y).unwrap();
        let (new_pointer_x, new_pointer_y) =
            zoom_anchor_canvas_point(&pages, new_zoom, new_canvas_width, anchor);
        assert!((new_pointer_x - new_scroll_left - (pointer_x - scroll_left)).abs() < 1e-9);
        assert!((new_pointer_y - new_scroll_top - (pointer_y - scroll_top)).abs() < 1e-9);
    }

    #[test]
    fn anchored_zoom_handles_pages_with_different_widths() {
        let pages = [(200.0, 300.0), (400.0, 300.0)];
        let viewport = ZoomViewport {
            viewport_width: 300.0,
            scroll_left: 0.0,
            scroll_top: 0.0,
            pointer_x: 250.0,
            pointer_y: CANVAS_PAD + 300.0 * 1.5 + PAGE_GAP + 100.0,
        };
        let (new_left, new_top) = anchored_zoom_scroll(&pages, 1.5, 2.5, viewport).unwrap();
        let old_canvas_width = content_canvas_width(&pages, 1.5, viewport.viewport_width);
        let new_canvas_width = content_canvas_width(&pages, 2.5, viewport.viewport_width);
        let anchor = zoom_anchor_at(
            &pages,
            1.5,
            old_canvas_width,
            viewport.pointer_x,
            viewport.pointer_y,
        )
        .unwrap();
        assert_eq!(anchor.vertical.page_index, 1);
        let (new_x, new_y) = zoom_anchor_canvas_point(&pages, 2.5, new_canvas_width, anchor);
        assert!((new_x - new_left - viewport.pointer_x).abs() < 1e-9);
        assert!((new_y - new_top - viewport.pointer_y).abs() < 1e-9);
    }

    #[test]
    fn page_scroll_offset_and_current_page_roundtrip() {
        let pages = [(612.0, 792.0), (612.0, 792.0), (612.0, 792.0)];
        let offset = page_scroll_offset(&pages, 1.0, 2);
        assert!((offset - (CANVAS_PAD + 792.0 + PAGE_GAP)).abs() < 1e-9);
        assert_eq!(current_page_for_scroll(&pages, 1.0, offset), 2);
        assert_eq!(
            page_scroll_offset(&pages, 1.0, 99),
            page_scroll_offset(&pages, 1.0, 3)
        );
    }

    #[test]
    fn scroll_anchor_preserves_page_and_offset() {
        let page_sizes = [(100.0, 200.0), (100.0, 200.0)];
        let scroll_top = CANVAS_PAD + 200.0 + PAGE_GAP + 50.0;
        let anchor = compute_scroll_anchor(&page_sizes, 1.0, scroll_top);
        assert_eq!(anchor.page_index, 1);
        assert!((anchor.offset_points - 50.0).abs() < f64::EPSILON);
        let restored = scroll_offset_for_anchor(&page_sizes, 1.0, anchor);
        assert!((restored - scroll_top).abs() < f64::EPSILON);
    }

    #[test]
    fn scroll_anchor_accounts_for_changed_page_height() {
        let anchor = ScrollAnchor {
            page_index: 1,
            offset_points: 40.0,
        };
        let page_sizes = [(100.0, 300.0), (100.0, 300.0)];
        let restored = scroll_offset_for_anchor(&page_sizes, 1.0, anchor);
        assert!((restored - (CANVAS_PAD + 300.0 + PAGE_GAP + 40.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn hit_test_maps_canvas_click_to_page_and_pdf_points() {
        let page_sizes = [(200.0, 300.0), (200.0, 300.0)];
        let click_y = CANVAS_PAD + 300.0 + PAGE_GAP + 75.0;
        let hit = hit_test_pdf_point(&page_sizes, 1.0, 400, 1000, 100.0, click_y).unwrap();
        assert_eq!(hit.0, 1);
        assert!((hit.1 - 0.0).abs() < f64::EPSILON);
        assert!((hit.2 - 75.0).abs() < f64::EPSILON);
    }

    #[test]
    fn viewport_resize_zoom_respects_fit_width_and_threshold() {
        assert_eq!(viewport_resize_zoom(false, 1.0, 1.2), None);
        assert_eq!(viewport_resize_zoom(true, 1.0, 1.0001), None);
        assert_eq!(viewport_resize_zoom(true, 1.0, 1.2), Some(1.2));
    }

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

    #[test]
    fn failed_page_retries_are_bounded() {
        let mut failed = HashMap::new();
        assert!(record_page_failure(&mut failed, 2, true));
        assert_eq!(failed.get(&2), Some(&1));
        assert!(record_page_failure(&mut failed, 2, true));
        assert!(!record_page_failure(&mut failed, 2, true));
        assert!(page_retry_exhausted(&failed, 2));
        assert!(!record_page_failure(&mut failed, 3, false));
        assert!(!page_retry_exhausted(&failed, 3));
    }

    #[test]
    fn render_scale_stays_within_pixel_budget() {
        let small = render_scale_for(200.0, 300.0, 1.0, 1);
        assert!((small - 1.0).abs() < f64::EPSILON);
        let scale = render_scale_for(5000.0, 8000.0, 4.0, 2);
        let pixels = 5000.0 * scale * 8000.0 * scale;
        let budget = MAX_RENDER_PIXELS / 2.0_f64.sqrt();
        assert!(pixels <= budget + 1.0);
        assert!(scale > 0.0);
    }

    #[test]
    fn invalid_pdf_file_is_rejected() {
        let path = std::env::temp_dir().join(format!("rutex-invalid-{}.pdf", std::process::id()));
        std::fs::write(&path, b"not a PDF").unwrap();
        assert!(load_worker_document(&path).is_err());
        let _ = std::fs::remove_file(path);
    }

    fn minimal_pdf() -> Vec<u8> {
        let objects = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents 4 0 R /Resources << >> >>\nendobj\n",
            "4 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n",
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for object in objects {
            offsets.push(pdf.len());
            pdf.extend_from_slice(object.as_bytes());
        }
        let xref_offset = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn valid_pdf_reports_page_sizes_and_rejects_missing_page() {
        let path = std::env::temp_dir().join(format!("rutex-minimal-{}.pdf", std::process::id()));
        std::fs::write(&path, minimal_pdf()).unwrap();
        let (doc, sizes) = load_worker_document(&path).unwrap();
        assert_eq!(sizes.len(), 1);
        assert_eq!(sizes[0], (200.0, 400.0));
        let key = CacheKey {
            doc_version: 1,
            zoom_bits: 1.0_f64.to_bits(),
            scale_factor: 1,
            match_theme: false,
            bg: ColorKey(255, 255, 255),
            fg: ColorKey(0, 0, 0),
        };
        let mut lut = None;
        assert!(render_page_pixels(&doc, 0, key, &mut lut).is_some());
        assert!(render_page_pixels(&doc, 1, key, &mut lut).is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn surface_from_pixels_validates_dimensions_and_length() {
        assert!(surface_from_pixels(0, 1, Vec::new()).is_none());
        assert!(surface_from_pixels(2, 2, vec![0; 15]).is_none());
        let surface = surface_from_pixels(2, 2, vec![0; 16]).expect("valid RGBA buffer");
        assert_eq!(surface.width(), 2);
        assert_eq!(surface.height(), 2);
    }

    #[test]
    fn cache_keys_distinguish_document_zoom_and_theme() {
        let base = CacheKey {
            doc_version: 1,
            zoom_bits: 1.25_f64.to_bits(),
            scale_factor: 1,
            match_theme: true,
            bg: ColorKey(255, 255, 255),
            fg: ColorKey(10, 20, 30),
        };
        assert_eq!(
            base,
            CacheKey {
                doc_version: 1,
                zoom_bits: 1.25_f64.to_bits(),
                scale_factor: 1,
                match_theme: true,
                bg: ColorKey(255, 255, 255),
                fg: ColorKey(10, 20, 30),
            }
        );
        assert_ne!(
            base,
            CacheKey {
                doc_version: 2,
                ..base
            }
        );
        assert_ne!(
            base,
            CacheKey {
                zoom_bits: 1.5_f64.to_bits(),
                ..base
            }
        );
        assert_ne!(
            base,
            CacheKey {
                match_theme: false,
                ..base
            }
        );
    }
}
