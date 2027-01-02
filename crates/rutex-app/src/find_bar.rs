use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, glib};

use crate::app::helpers::animations_enabled;
use crate::i18n::tr;

const MIN_QUERY_CHARS: usize = 1;
const DEBOUNCE_MS: u64 = 150;
const SEARCH_CHUNK_CHARS: i32 = 16_384;
const TAG_APPLY_BATCH: usize = 64;
const TICK_BUDGET_MS: u64 = 5;
const SHOW_DURATION_MS: u32 = 150;
const HIDE_SETTLE_MS: u64 = 40;
const MAX_MATCHES: usize = 5000;

struct SearchPattern {
    chars: Vec<char>,
    prefix: Vec<usize>,
    case_sensitive: bool,
    whole_word: bool,
}

impl SearchPattern {
    fn new(query: &str, case_sensitive: bool, whole_word: bool) -> Self {
        let chars: Vec<char> = if case_sensitive {
            query.chars().collect()
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        let mut prefix = vec![0; chars.len()];
        let mut matched = 0;
        for index in 1..chars.len() {
            while matched > 0 && chars[index] != chars[matched] {
                matched = prefix[matched - 1];
            }
            if chars[index] == chars[matched] {
                matched += 1;
            }
            prefix[index] = matched;
        }
        Self {
            chars,
            prefix,
            case_sensitive,
            whole_word,
        }
    }
}

struct SearchJob {
    pattern: Rc<SearchPattern>,
    next_chunk_start: i32,
    total_chars: i32,
    next_apply_index: usize,
    scanning_done: bool,
    search_origin: i32,
}

#[derive(Default)]
struct SearchState {
    open: bool,
    generation: u64,
    job: Option<SearchJob>,
    matches: Vec<(i32, i32)>,
    current_index: Option<usize>,
    truncated: bool,
    debounce_pending: bool,
}

struct FindBarInner {
    revealer: gtk::Revealer,
    entry: gtk::SearchEntry,
    case_button: gtk::ToggleButton,
    whole_word_button: gtk::ToggleButton,
    count_label: gtk::Label,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    close_button: gtk::Button,
    view: sourceview5::View,
    buffer: sourceview5::Buffer,
    match_tag: gtk::TextTag,
    current_tag: gtk::TextTag,
    state: RefCell<SearchState>,
    visibility_generation: Cell<u64>,
}

#[derive(Clone)]
pub struct FindBar {
    inner: Rc<FindBarInner>,
}

impl FindBar {
    pub fn install(
        overlay: &gtk::Overlay,
        view: &sourceview5::View,
        buffer: &sourceview5::Buffer,
    ) -> Self {
        let inner = Rc::new(FindBarInner::new(view, buffer));
        let find_bar = Self { inner };
        find_bar.inner.attach_signals();
        overlay.add_overlay(&find_bar.inner.revealer);
        find_bar
    }

    pub fn open(&self) {
        self.inner.open();
    }

    pub fn close(&self) -> bool {
        self.inner.close()
    }

    pub fn is_open_or_visible(&self) -> bool {
        self.inner.is_open()
            || self.inner.revealer.is_visible()
            || self.inner.revealer.reveals_child()
    }

    pub fn owns_widget(&self, widget: &gtk::Widget) -> bool {
        widget.is_ancestor(&self.inner.revealer)
    }
}

impl FindBarInner {
    fn new(view: &sourceview5::View, buffer: &sourceview5::Buffer) -> Self {
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some(&tr("Find in document")));
        entry.set_width_chars(16);
        entry.set_max_width_chars(24);
        entry.set_tooltip_text(Some(&tr("Search in document (Ctrl+F)")));
        let entry_accessible = tr("Find in document");
        entry.update_property(&[gtk::accessible::Property::Label(&entry_accessible)]);

        let case_button = gtk::ToggleButton::with_label("Aa");
        case_button.add_css_class("flat");
        case_button.add_css_class("find-bar-toggle");
        let case_label = tr("Case sensitive");
        case_button.set_tooltip_text(Some(&case_label));
        case_button.update_property(&[gtk::accessible::Property::Label(&case_label)]);
        let whole_word_button = gtk::ToggleButton::with_label("ab");
        whole_word_button.add_css_class("flat");
        whole_word_button.add_css_class("find-bar-toggle");
        let whole_word_label = tr("Whole word");
        whole_word_button.set_tooltip_text(Some(&whole_word_label));
        whole_word_button.update_property(&[gtk::accessible::Property::Label(&whole_word_label)]);

        let count_label = gtk::Label::new(None);
        count_label.add_css_class("find-count");
        count_label.set_xalign(0.5);
        count_label.set_width_chars(12);

        let prev_button = make_find_button(
            "go-up-symbolic",
            &tr("Previous match"),
            &tr("Previous match (Shift+Enter)"),
        );
        let next_button = make_find_button(
            "go-down-symbolic",
            &tr("Next match"),
            &tr("Next match (Enter)"),
        );
        let close_button = make_find_button(
            "window-close-symbolic",
            &tr("Close search"),
            &tr("Close search (Esc)"),
        );

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("find-bar");
        bar.append(&entry);
        bar.append(&case_button);
        bar.append(&whole_word_button);
        bar.append(&count_label);
        bar.append(&prev_button);
        bar.append(&next_button);
        bar.append(&close_button);

        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        revealer.set_transition_duration(if animations_enabled() {
            SHOW_DURATION_MS
        } else {
            0
        });
        revealer.set_reveal_child(false);
        revealer.set_can_target(false);
        revealer.set_visible(false);
        revealer.set_halign(gtk::Align::Center);
        revealer.set_valign(gtk::Align::End);
        revealer.set_margin_bottom(14);
        revealer.set_margin_start(12);
        revealer.set_margin_end(12);
        revealer.set_child(Some(&bar));

        let match_tag = gtk::TextTag::new(Some("rutex-find-match"));
        buffer.tag_table().add(&match_tag);

        let current_tag = gtk::TextTag::new(Some("rutex-find-current"));
        current_tag.set_underline(gtk::pango::Underline::Single);
        buffer.tag_table().add(&current_tag);

        let inner = Self {
            revealer,
            entry,
            case_button,
            whole_word_button,
            count_label,
            prev_button,
            next_button,
            close_button,
            view: view.clone(),
            buffer: buffer.clone(),
            match_tag,
            current_tag,
            state: RefCell::new(SearchState::default()),
            visibility_generation: Cell::new(0),
        };
        inner.apply_highlight_colors();
        inner
    }

    #[allow(deprecated)]
    fn apply_highlight_colors(&self) {
        let accent = self
            .entry
            .style_context()
            .lookup_color("accent_bg_color")
            .unwrap_or_else(|| gdk::RGBA::new(0.21, 0.52, 0.89, 1.0));
        let accent_fg = self
            .entry
            .style_context()
            .lookup_color("accent_fg_color")
            .unwrap_or_else(|| gdk::RGBA::new(1.0, 1.0, 1.0, 1.0));
        let match_bg = gdk::RGBA::new(accent.red(), accent.green(), accent.blue(), 0.30);
        self.match_tag.set_background_rgba(Some(&match_bg));
        self.match_tag.set_foreground_rgba(None);
        self.current_tag.set_background_rgba(Some(&accent));
        self.current_tag.set_foreground_rgba(Some(&accent_fg));
    }

    fn attach_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.on_query_changed();
            }
        });

        let escape_controller = gtk::EventControllerKey::new();
        escape_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        escape_controller.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(inner) = weak.upgrade() {
                    inner.close();
                }
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.revealer.add_controller(escape_controller);

        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        key_controller.connect_key_pressed(move |_, key, _, modifiers| {
            if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
                if let Some(inner) = weak.upgrade() {
                    inner.navigate(!modifiers.contains(gdk::ModifierType::SHIFT_MASK));
                }
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.entry.add_controller(key_controller);

        let weak = Rc::downgrade(self);
        self.entry.connect_stop_search(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.close();
            }
        });

        let weak = Rc::downgrade(self);
        self.prev_button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.navigate(false);
            }
        });

        let weak = Rc::downgrade(self);
        self.next_button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.navigate(true);
            }
        });

        let weak = Rc::downgrade(self);
        self.case_button.connect_toggled(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.on_search_option_changed();
            }
        });

        let weak = Rc::downgrade(self);
        self.whole_word_button.connect_toggled(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.on_search_option_changed();
            }
        });

        let weak = Rc::downgrade(self);
        self.close_button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.close();
            }
        });

        let weak = Rc::downgrade(self);
        self.buffer.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.on_buffer_changed();
            }
        });
    }

    fn is_open(&self) -> bool {
        self.state.borrow().open
    }

    fn open(self: &Rc<Self>) {
        if self.is_open() {
            self.entry.grab_focus();
            self.entry.select_region(0, -1);
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.open = true;
        }
        self.apply_highlight_colors();
        self.set_bar_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);

        let generation = self.invalidate_search();
        self.set_status("");
        self.set_navigation_enabled(false);
        if self.searchable_query().is_some() {
            self.start_search(generation);
        }
    }

    fn close(self: &Rc<Self>) -> bool {
        let visible = self.revealer.is_visible() || self.revealer.reveals_child();
        if !self.is_open() && !visible {
            return false;
        }
        {
            let mut state = self.state.borrow_mut();
            state.open = false;
            state.generation = state.generation.wrapping_add(1);
            state.job = None;
            state.matches.clear();
            state.current_index = None;
            state.truncated = false;
            state.debounce_pending = false;
        }
        self.remove_all_tags();
        self.set_status("");
        self.set_navigation_enabled(false);
        self.set_bar_visible(false);
        self.view.grab_focus();
        true
    }

    fn set_bar_visible(self: &Rc<Self>, show: bool) {
        let duration = if animations_enabled() {
            SHOW_DURATION_MS
        } else {
            0
        };
        let generation = self.visibility_generation.get().wrapping_add(1);
        self.visibility_generation.set(generation);
        self.revealer.set_transition_duration(duration);
        if show {
            self.revealer.set_visible(true);
            self.revealer.set_can_target(true);
            self.revealer.set_reveal_child(true);
        } else {
            self.revealer.set_can_target(false);
            self.revealer.set_reveal_child(false);
            if duration == 0 {
                self.revealer.set_visible(false);
            } else {
                let weak = Rc::downgrade(self);
                glib::timeout_add_local_once(
                    Duration::from_millis(u64::from(duration) + HIDE_SETTLE_MS),
                    move || {
                        let Some(inner) = weak.upgrade() else {
                            return;
                        };
                        if inner.visibility_generation.get() == generation
                            && !inner.revealer.reveals_child()
                        {
                            inner.revealer.set_visible(false);
                        }
                    },
                );
            }
        }
    }

    fn on_query_changed(self: &Rc<Self>) {
        if !self.is_open() {
            return;
        }
        self.invalidate_search();
        self.set_status("");
        self.set_navigation_enabled(false);
        if self.searchable_query().is_some() {
            self.schedule_debounce();
        }
    }

    fn on_search_option_changed(self: &Rc<Self>) {
        if !self.is_open() {
            return;
        }
        self.invalidate_search();
        self.set_status("");
        self.set_navigation_enabled(false);
        if self.searchable_query().is_some() {
            self.schedule_debounce();
        }
    }

    fn on_buffer_changed(self: &Rc<Self>) {
        if !self.is_open() {
            return;
        }
        self.invalidate_search();
        self.set_status("");
        self.set_navigation_enabled(false);
        if self.searchable_query().is_some() {
            self.schedule_debounce();
        }
    }

    fn searchable_query(&self) -> Option<String> {
        let text = self.entry.text();
        query_is_searchable(text.as_str()).then(|| text.to_string())
    }

    fn invalidate_search(&self) -> u64 {
        let generation = {
            let mut state = self.state.borrow_mut();
            state.generation = state.generation.wrapping_add(1);
            state.job = None;
            state.matches.clear();
            state.current_index = None;
            state.truncated = false;
            state.debounce_pending = false;
            state.generation
        };
        self.remove_all_tags();
        generation
    }

    fn schedule_debounce(self: &Rc<Self>) {
        let generation = {
            let mut state = self.state.borrow_mut();
            state.debounce_pending = true;
            state.generation
        };
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MS), move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let should_search = {
                let state = inner.state.borrow();
                state.debounce_pending
                    && is_current_result(state.open, generation, state.generation)
            };
            if should_search {
                inner.start_search(generation);
            }
        });
    }

    fn start_search(self: &Rc<Self>, generation: u64) {
        let Some(query) = self.searchable_query() else {
            return;
        };
        let pattern = Rc::new(SearchPattern::new(
            &query,
            self.case_button.is_active(),
            self.whole_word_button.is_active(),
        ));
        if pattern.chars.is_empty() {
            return;
        }
        let total_chars = self.buffer.char_count();
        let search_origin = self
            .buffer
            .mark("insert")
            .map(|mark| self.buffer.iter_at_mark(&mark).offset())
            .unwrap_or(0);
        {
            let mut state = self.state.borrow_mut();
            if !is_current_result(state.open, generation, state.generation) {
                return;
            }
            state.matches.clear();
            state.current_index = None;
            state.truncated = false;
            state.debounce_pending = false;
            state.job = Some(SearchJob {
                pattern,
                next_chunk_start: 0,
                total_chars,
                next_apply_index: 0,
                scanning_done: total_chars <= 0,
                search_origin,
            });
        }
        self.set_status("…");
        self.set_navigation_enabled(false);
        self.schedule_scan(generation);
    }

    fn schedule_scan(self: &Rc<Self>, generation: u64) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(inner) = weak.upgrade() {
                inner.scan_tick(generation);
            }
        });
    }

    fn scan_tick(self: &Rc<Self>, generation: u64) {
        {
            let state = self.state.borrow();
            if !is_current_result(state.open, generation, state.generation) || state.job.is_none() {
                return;
            }
        }

        let started = Instant::now();
        let budget = Duration::from_millis(TICK_BUDGET_MS);
        let mut finished = false;

        loop {
            let pending = {
                let state = self.state.borrow();
                if !is_current_result(state.open, generation, state.generation) {
                    return;
                }
                let Some(job) = state.job.as_ref() else {
                    return;
                };
                if job.next_apply_index < state.matches.len() {
                    let end = (job.next_apply_index + TAG_APPLY_BATCH).min(state.matches.len());
                    Some((end, state.matches[job.next_apply_index..end].to_vec()))
                } else {
                    None
                }
            };

            if let Some((end_index, ranges)) = pending {
                for (start, end) in ranges {
                    let start_iter = self.buffer.iter_at_offset(start);
                    let end_iter = self.buffer.iter_at_offset(end);
                    self.buffer
                        .apply_tag(&self.match_tag, &start_iter, &end_iter);
                }
                let mut state = self.state.borrow_mut();
                if let Some(job) = state.job.as_mut() {
                    job.next_apply_index = end_index;
                }
                if started.elapsed() >= budget {
                    break;
                }
                continue;
            }

            let scan = {
                let state = self.state.borrow();
                let Some(job) = state.job.as_ref() else {
                    return;
                };
                if job.scanning_done || state.matches.len() >= MAX_MATCHES {
                    None
                } else {
                    let chunk_start = job.next_chunk_start;
                    let chunk_end = chunk_start
                        .saturating_add(SEARCH_CHUNK_CHARS)
                        .min(job.total_chars);
                    Some((
                        chunk_start,
                        chunk_end,
                        job.total_chars,
                        Rc::clone(&job.pattern),
                    ))
                }
            };

            if let Some((chunk_start, chunk_end, total_chars, pattern)) = scan {
                let read_start = if pattern.whole_word && chunk_start > 0 {
                    chunk_start - 1
                } else {
                    chunk_start
                };
                let overlap = pattern.chars.len() as i32 + i32::from(pattern.whole_word);
                let scan_end = chunk_end.saturating_add(overlap).min(total_chars);
                let start_iter = self.buffer.iter_at_offset(read_start);
                let end_iter = self.buffer.iter_at_offset(scan_end);
                let text = self.buffer.text(&start_iter, &end_iter, true);
                let new_matches: Vec<(i32, i32)> =
                    find_matches_in_chunk(&text, &pattern, read_start, total_chars)
                        .into_iter()
                        .filter(|(start, _)| *start >= chunk_start && *start < chunk_end)
                        .collect();
                {
                    let mut state = self.state.borrow_mut();
                    let remaining = MAX_MATCHES.saturating_sub(state.matches.len());
                    let truncated = new_matches.len() >= remaining;
                    state
                        .matches
                        .extend(new_matches.into_iter().take(remaining));
                    if let Some(job) = state.job.as_mut() {
                        job.next_chunk_start = chunk_end;
                        if truncated || chunk_end >= total_chars {
                            job.scanning_done = true;
                        }
                    }
                    if truncated || state.matches.len() >= MAX_MATCHES {
                        state.truncated = true;
                    }
                }
                if started.elapsed() >= budget {
                    break;
                }
                continue;
            }

            self.finish_search(generation);
            finished = true;
            break;
        }

        if !finished {
            let still_current = {
                let state = self.state.borrow();
                is_current_result(state.open, generation, state.generation) && state.job.is_some()
            };
            if still_current {
                self.schedule_scan(generation);
            }
        }
    }

    fn finish_search(&self, generation: u64) {
        let result = {
            let mut state = self.state.borrow_mut();
            if !is_current_result(state.open, generation, state.generation) {
                return;
            }
            let Some(job) = state.job.take() else {
                return;
            };
            let truncated = state.truncated || state.matches.len() >= MAX_MATCHES;
            state.truncated = truncated;
            let total = state.matches.len();
            if total == 0 {
                state.current_index = None;
                None
            } else {
                let origin = job.search_origin;
                let index = state.matches.partition_point(|(start, _)| *start < origin);
                let index = if index >= total { 0 } else { index };
                state.current_index = Some(index);
                Some((index, total, truncated))
            }
        };

        match result {
            Some((index, total, truncated)) => {
                self.set_navigation_enabled(true);
                self.apply_current_match(index, total, truncated);
            }
            None => {
                self.remove_current_tag();
                self.set_status("0 / 0");
                self.set_navigation_enabled(false);
            }
        }
    }

    fn apply_current_match(&self, index: usize, total: usize, truncated: bool) {
        let range = {
            let state = self.state.borrow();
            state.matches.get(index).copied()
        };
        let Some((start, end)) = range else {
            return;
        };
        {
            let mut state = self.state.borrow_mut();
            if index < state.matches.len() {
                state.current_index = Some(index);
            }
        }
        self.remove_current_tag();
        let start_iter = self.buffer.iter_at_offset(start);
        let end_iter = self.buffer.iter_at_offset(end);
        self.buffer
            .apply_tag(&self.current_tag, &start_iter, &end_iter);
        let mut scroll_iter = start_iter;
        self.view
            .scroll_to_iter(&mut scroll_iter, 0.12, true, 0.0, 0.5);
        self.set_status(&count_status_text(index, total, truncated));
    }

    fn navigate(self: &Rc<Self>, forward: bool) {
        if !self.is_open() {
            return;
        }
        let (debounce_generation, next) = {
            let state = self.state.borrow();
            if state.job.is_some() {
                return;
            }
            if state.debounce_pending {
                (Some(state.generation), None)
            } else {
                let total = state.matches.len();
                if total == 0 {
                    return;
                }
                let current = state
                    .current_index
                    .unwrap_or(if forward { total - 1 } else { 0 });
                let index = if forward {
                    (current + 1) % total
                } else {
                    (current + total - 1) % total
                };
                (None, Some((index, total, state.truncated)))
            }
        };
        if let Some(generation) = debounce_generation {
            self.start_search(generation);
            return;
        }
        if let Some((index, total, truncated)) = next {
            self.apply_current_match(index, total, truncated);
        }
    }

    fn remove_all_tags(&self) {
        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.buffer.remove_tag(&self.match_tag, &start, &end);
        self.buffer.remove_tag(&self.current_tag, &start, &end);
    }

    fn remove_current_tag(&self) {
        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.buffer.remove_tag(&self.current_tag, &start, &end);
    }

    fn set_status(&self, text: &str) {
        self.count_label.set_text(text);
    }

    fn set_navigation_enabled(&self, enabled: bool) {
        self.prev_button.set_sensitive(enabled);
        self.next_button.set_sensitive(enabled);
    }
}

fn is_current_result(open: bool, expected_generation: u64, generation: u64) -> bool {
    open && expected_generation == generation
}

fn make_find_button(icon_name: &str, accessible_label: &str, tooltip: &str) -> gtk::Button {
    let image = gtk::Image::from_icon_name(icon_name);
    image.set_pixel_size(16);
    let button = gtk::Button::new();
    button.set_child(Some(&image));
    button.add_css_class("flat");
    button.add_css_class("find-bar-button");
    button.set_can_focus(true);
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(accessible_label)]);
    button.set_sensitive(false);
    button
}

fn query_is_searchable(query: &str) -> bool {
    query.trim().chars().count() >= MIN_QUERY_CHARS
}

fn count_status_text(index: usize, total: usize, truncated: bool) -> String {
    if truncated {
        format!("{} / {}+", index + 1, total)
    } else {
        format!("{} / {}", index + 1, total)
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn whole_word_boundaries(
    chars: &[char],
    start: usize,
    end: usize,
    base_offset: i32,
    total_chars: i32,
) -> bool {
    let global_end = base_offset + end as i32;
    let before_ok = if start > 0 {
        !is_word_char(chars[start - 1])
    } else {
        base_offset <= 0
    };
    let after_ok = if end < chars.len() {
        !is_word_char(chars[end])
    } else {
        global_end >= total_chars
    };
    before_ok && after_ok
}

fn find_matches_in_chunk(
    text: &str,
    pattern: &SearchPattern,
    base_offset: i32,
    total_chars: i32,
) -> Vec<(i32, i32)> {
    if pattern.chars.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut matches = Vec::new();
    if pattern.case_sensitive {
        let mut matched = 0usize;
        for (index, &ch) in chars.iter().enumerate() {
            while matched > 0 && pattern.chars[matched] != ch {
                matched = pattern.prefix[matched - 1];
            }
            if pattern.chars[matched] == ch {
                matched += 1;
            }
            if matched == pattern.chars.len() {
                let start = index + 1 - matched;
                let end = index + 1;
                if !pattern.whole_word
                    || whole_word_boundaries(&chars, start, end, base_offset, total_chars)
                {
                    matches.push((base_offset + start as i32, base_offset + end as i32));
                }
                matched = pattern.prefix[matched - 1];
            }
        }
        return matches;
    }

    let mut offsets = Vec::with_capacity(text.len());
    let mut matched = 0usize;
    let mut normalized_index = 0usize;

    for (original_index, ch) in text.chars().enumerate() {
        for lower in ch.to_lowercase() {
            offsets.push(original_index);
            while matched > 0 && pattern.chars[matched] != lower {
                matched = pattern.prefix[matched - 1];
            }
            if pattern.chars[matched] == lower {
                matched += 1;
            }
            if matched == pattern.chars.len() {
                let start_normalized = normalized_index + 1 - matched;
                let start_original = offsets[start_normalized];
                let end_original = original_index + 1;
                let start = base_offset + start_original as i32;
                let end = base_offset + end_original as i32;
                if !pattern.whole_word
                    || whole_word_boundaries(
                        &chars,
                        start_original,
                        end_original,
                        base_offset,
                        total_chars,
                    )
                {
                    matches.push((start, end));
                }
                matched = pattern.prefix[matched - 1];
            }
            normalized_index += 1;
        }
    }

    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_one_non_whitespace_character() {
        assert!(!query_is_searchable(""));
        assert!(!query_is_searchable("  "));
        assert!(query_is_searchable("a"));
        assert!(query_is_searchable("à"));
    }

    #[test]
    fn matches_case_insensitively_with_unicode() {
        let pattern = SearchPattern::new("CAFÉ", false, false);
        assert_eq!(
            find_matches_in_chunk("Café CAFÉ café", &pattern, 0, 13),
            vec![(0, 4), (5, 9), (10, 14)]
        );
    }

    #[test]
    fn case_sensitive_search_respects_case() {
        let pattern = SearchPattern::new("Case", true, false);
        assert_eq!(
            find_matches_in_chunk("case Case CASE", &pattern, 0, 14),
            vec![(5, 9)]
        );
    }

    #[test]
    fn whole_word_search_uses_unicode_word_boundaries() {
        let pattern = SearchPattern::new("casa", false, true);
        assert_eq!(
            find_matches_in_chunk("casa, casa_di (CASA) cascata", &pattern, 0, 30),
            vec![(0, 4), (15, 19)]
        );
        let unicode = SearchPattern::new("perché", false, true);
        assert_eq!(
            find_matches_in_chunk("perché perchéché", &unicode, 0, 16),
            vec![(0, 6)]
        );
    }

    #[test]
    fn finds_adjacent_and_overlapping_matches() {
        let overlapping = SearchPattern::new("aaa", false, false);
        assert_eq!(
            find_matches_in_chunk("aaaa", &overlapping, 10, 14),
            vec![(10, 13), (11, 14)]
        );

        let adjacent = SearchPattern::new("abc", false, false);
        assert_eq!(
            find_matches_in_chunk("abcabcx", &adjacent, 0, 7),
            vec![(0, 3), (3, 6)]
        );
    }

    #[test]
    fn maps_expanding_lowercase_back_to_original_offsets() {
        let pattern = SearchPattern::new("İİİ", false, false);
        assert_eq!(find_matches_in_chunk("xİİİ", &pattern, 5, 9), vec![(6, 9)]);
    }

    #[test]
    fn count_status_marks_truncated_results() {
        assert_eq!(count_status_text(0, 5000, true), "1 / 5000+");
        assert_eq!(count_status_text(0, 12, false), "1 / 12");
    }

    #[test]
    fn ignores_results_from_stale_generations() {
        assert!(!is_current_result(true, 2, 3));
        assert!(!is_current_result(false, 3, 3));
        assert!(is_current_result(true, 3, 3));
    }
}
