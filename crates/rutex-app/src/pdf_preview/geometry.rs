use crate::settings::{MAX_PDF_ZOOM, MIN_PDF_ZOOM};

pub(super) const PAGE_GAP: f64 = 16.0;
pub(super) const CANVAS_PAD: f64 = 16.0;
pub(super) const MIN_ZOOM: f64 = MIN_PDF_ZOOM;
pub(super) const MAX_ZOOM: f64 = MAX_PDF_ZOOM;
pub(super) const ZOOM_STEP: f64 = 0.15;
pub(super) const FIT_WIDTH_SCROLLBAR_GUARD: f64 = 1.0;

pub(super) fn fit_width_zoom(viewport_width: f64, max_page_width: f64) -> Option<f64> {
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

pub(super) fn viewport_resize_zoom(
    fit_active: bool,
    current_zoom: f64,
    target_zoom: f64,
) -> Option<f64> {
    (fit_active && (current_zoom - target_zoom).abs() > 0.0005).then_some(target_zoom)
}

pub(super) fn fit_page_zoom(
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

pub(super) fn current_page_for_scroll(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    scroll_top: f64,
) -> usize {
    compute_scroll_anchor(page_sizes, zoom, scroll_top)
        .page_index
        .saturating_add(1)
}

pub(super) fn zoom_by_steps(current: f64, steps: f64) -> f64 {
    if !steps.is_finite() {
        return current;
    }
    (current * (1.0 + ZOOM_STEP * steps)).clamp(MIN_ZOOM, MAX_ZOOM)
}

pub(super) fn page_left(page_width: f64, zoom: f64, canvas_width: f64) -> f64 {
    ((canvas_width - page_width * zoom) / 2.0).max(CANVAS_PAD)
}

pub(super) fn content_canvas_width(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    viewport_width: f64,
) -> f64 {
    let max_page_width = page_sizes
        .iter()
        .map(|(width, _)| *width)
        .fold(0.0_f64, f64::max);
    (max_page_width * zoom + CANVAS_PAD * 2.0)
        .ceil()
        .max(viewport_width.max(0.0))
}

pub(super) fn zoom_anchor_at(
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

pub(super) fn zoom_anchor_canvas_point(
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
pub(super) struct ZoomViewport {
    pub(super) viewport_width: f64,
    pub(super) scroll_left: f64,
    pub(super) scroll_top: f64,
    pub(super) pointer_x: f64,
    pub(super) pointer_y: f64,
}

pub(super) fn anchored_zoom_scroll(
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

pub(super) fn page_scroll_offset(page_sizes: &[(f64, f64)], zoom: f64, page: usize) -> f64 {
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

#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollAnchor {
    pub(super) page_index: usize,
    pub(super) offset_points: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ZoomAnchor {
    vertical: ScrollAnchor,
    x_points: f64,
}

pub(super) fn compute_scroll_anchor(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    scroll_top: f64,
) -> ScrollAnchor {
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

pub(super) fn scroll_offset_for_anchor(
    page_sizes: &[(f64, f64)],
    zoom: f64,
    anchor: ScrollAnchor,
) -> f64 {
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

pub(super) fn hit_test_pdf_point(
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
}
