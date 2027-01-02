use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::safe_send::SafeSender;

use cairo::{Context as RenderContext, Format as RenderFormat, ImageSurface as RenderImageSurface};
use relm4::adw::prelude::*;
use relm4::gtk::cairo::{Format, ImageSurface};
use relm4::gtk::gdk::RGBA;
use relm4::gtk::{gio, glib};
use relm4::{ComponentSender, adw, gtk};

use super::geometry::{CANVAS_PAD, PAGE_GAP};
use super::{PdfPreview, PdfPreviewMsg};

const DEFAULT_ZOOM: f64 = crate::settings::DEFAULT_PDF_ZOOM;
const MAX_RENDER_PIXELS: f64 = 2_000_000.0;
const WORKER_POLL_INTERVAL_MS: u64 = 4;
const MAX_IN_FLIGHT_RENDERS: usize = 2;
const MAX_PAGE_RENDER_ATTEMPTS: u8 = 3;

fn record_page_failure(failed_pages: &mut HashMap<usize, u8>, idx: usize, visible: bool) -> bool {
    let attempts = failed_pages.entry(idx).or_insert(0);
    *attempts = attempts.saturating_add(1);
    visible && *attempts < MAX_PAGE_RENDER_ATTEMPTS
}

pub(super) fn page_retry_exhausted(failed_pages: &HashMap<usize, u8>, idx: usize) -> bool {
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
pub(super) struct Rgb {
    pub(super) r: f64,
    pub(super) g: f64,
    pub(super) b: f64,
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

pub(super) struct ThemePalette {
    pub(super) backdrop: Rgb,
    pub(super) page_bg: Rgb,
    pub(super) page_fg: Rgb,
    pub(super) border: RGBA,
    pub(super) error: RGBA,
    pub(super) is_dark: bool,
}

impl ThemePalette {
    #[allow(deprecated)]
    pub(super) fn from_widget(widget: &gtk::DrawingArea) -> Self {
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
pub(super) struct ColorKey(u8, u8, u8);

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
pub(super) struct CacheKey {
    pub(super) doc_version: u64,
    pub(super) zoom_bits: u64,
    pub(super) scale_factor: i32,
    pub(super) match_theme: bool,
    pub(super) bg: ColorKey,
    pub(super) fg: ColorKey,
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

pub(super) struct CachedPage {
    pub(super) key: CacheKey,
    pub(super) surface: ImageSurface,
}

pub(super) struct WorkerDesired {
    pub(super) version: u64,
    pub(super) key: Option<CacheKey>,
    pub(super) visible_pages: Vec<usize>,
}

#[derive(Clone, Copy)]
pub(super) struct SyncHighlight {
    pub(super) page_index: usize,
    pub(super) x: f64,
    pub(super) y: f64,
}

pub(super) struct RenderState {
    pub(super) doc_version: u64,
    pub(super) zoom: f64,
    pub(super) page_sizes: Vec<(f64, f64)>,
    pub(super) pdf_path: Option<PathBuf>,
    pub(super) match_theme: bool,
    pub(super) sync_highlight: Option<SyncHighlight>,
    pub(super) sync_generation: u64,
    pub(super) desired_key: Option<CacheKey>,
    pub(super) page_cache: HashMap<usize, CachedPage>,
    pub(super) failed_pages: HashMap<usize, u8>,
    pub(super) pending_pages: VecDeque<usize>,
    pub(super) in_flight: Vec<(usize, CacheKey)>,
    pub(super) visible_pages: Vec<usize>,
    pub(super) dispatch_scheduled: bool,
    pub(super) render_epoch: u64,
    pub(super) zoom_settled: bool,
    pub(super) zoom_generation: u64,
    pub(super) worker_tx: Sender<WorkerCommand>,
    pub(super) worker_rx: Receiver<WorkerReply>,
    pub(super) worker_desired: Arc<Mutex<WorkerDesired>>,
    pub(super) worker_pending: usize,
    pub(super) worker_poll_running: bool,
    pub(super) sender: ComponentSender<PdfPreview>,
    pub(super) drawing_area: gtk::DrawingArea,
}

pub(super) enum WorkerCommand {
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

pub(super) enum WorkerReply {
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
    pub(super) fn new(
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

    pub(super) fn invalidate_cache(&mut self) {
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

    pub(super) fn bump_doc_version(&mut self) {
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

    pub(super) fn content_dimensions(&self) -> (i32, i32) {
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

pub(super) fn pdf_worker_loop(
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

pub(super) fn ensure_worker_poll(state_rc: &Rc<RefCell<RenderState>>) {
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

pub(super) fn dispatch_worker_requests(state_rc: Rc<RefCell<RenderState>>, epoch: u64) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
