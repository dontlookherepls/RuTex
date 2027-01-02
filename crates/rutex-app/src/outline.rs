use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::gtk::{self, glib, pango};

use crate::i18n::tr;

const MAX_OUTLINE_ENTRIES: usize = 500;
const MAX_TITLE_MARKUP_DEPTH: usize = 32;
const OUTLINE_INDENT_STEP: i32 = 14;
const MAX_OUTLINE_DEPTH: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineKind {
    Section,
    Label,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntry {
    pub line: usize,
    pub level: u8,
    pub title: String,
    pub kind: OutlineKind,
}

#[derive(Clone)]
pub struct Outline {
    root_widget: gtk::Box,
    list_box: gtk::ListBox,
    empty_label: gtk::Label,
    scrolled: gtk::ScrolledWindow,
    state: Rc<RefCell<OutlineState>>,
}

struct OutlineState {
    entries: Vec<OutlineEntry>,
    rows: Vec<gtk::ListBoxRow>,
    cursor_line: usize,
}

impl Outline {
    pub fn new(on_jump: impl Fn(usize) + 'static) -> Self {
        let root_widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root_widget.set_hexpand(true);
        root_widget.set_vexpand(true);
        root_widget.set_overflow(gtk::Overflow::Hidden);
        root_widget.add_css_class("rutex-sidebar");

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("rutex-sidebar-header");
        header.add_css_class("rutex-panel-header");

        let icon = gtk::Image::from_icon_name("view-list-symbolic");
        icon.add_css_class("dim-label");
        icon.set_valign(gtk::Align::Center);

        let title_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
        title_col.set_hexpand(true);
        title_col.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some(&tr("Outline")));
        title.add_css_class("rutex-panel-title");
        title.set_halign(gtk::Align::Start);
        let subtitle = gtk::Label::new(Some(&tr("Document structure")));
        subtitle.add_css_class("rutex-panel-subtitle");
        subtitle.set_halign(gtk::Align::Start);
        subtitle.set_ellipsize(pango::EllipsizeMode::End);
        title_col.append(&title);
        title_col.append(&subtitle);

        header.append(&icon);
        header.append(&title_col);

        let list_box = gtk::ListBox::new();
        list_box.add_css_class("navigation-sidebar");
        list_box.add_css_class("outline-list");
        list_box.set_selection_mode(gtk::SelectionMode::Single);
        list_box.set_activate_on_single_click(true);

        let empty_label = gtk::Label::new(Some(&tr("No headings found")));
        empty_label.add_css_class("rutex-empty-message");
        empty_label.set_halign(gtk::Align::Center);
        empty_label.set_valign(gtk::Align::Center);
        empty_label.set_margin_top(28);
        empty_label.set_margin_bottom(28);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&list_box);
        content.append(&empty_label);

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_vexpand(true);
        scrolled.set_hexpand(true);
        scrolled.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        scrolled.set_child(Some(&content));

        root_widget.append(&header);
        root_widget.append(&scrolled);

        let state = Rc::new(RefCell::new(OutlineState {
            entries: Vec::new(),
            rows: Vec::new(),
            cursor_line: 1,
        }));
        let on_jump: Rc<dyn Fn(usize)> = Rc::new(on_jump);

        let activated_state = Rc::clone(&state);
        let activated_jump = Rc::clone(&on_jump);
        list_box.connect_row_activated(move |_, row| {
            let index = row.index().max(0) as usize;
            let line = activated_state
                .borrow()
                .entries
                .get(index)
                .map(|entry| entry.line);
            if let Some(line) = line {
                activated_jump(line);
            }
        });

        Self {
            root_widget,
            list_box,
            empty_label,
            scrolled,
            state,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root_widget
    }

    pub fn set_entries(&self, entries: Vec<OutlineEntry>) {
        {
            let state = self.state.borrow();
            if state.entries == entries {
                return;
            }
        }
        let scroll_value = self.scrolled.vadjustment().value();
        while let Some(row) = self.list_box.row_at_index(0) {
            self.list_box.remove(&row);
        }

        let depths = outline_depths(&entries);
        let visible_count = entries.len().min(MAX_OUTLINE_ENTRIES);
        let mut rows = Vec::with_capacity(visible_count);
        for (index, entry) in entries.iter().take(visible_count).enumerate() {
            let depth = depths[index];
            let row = gtk::ListBoxRow::new();
            row.set_activatable(true);
            row.set_selectable(true);

            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.add_css_class("outline-row-content");
            content.set_margin_start(6 + i32::from(depth) * OUTLINE_INDENT_STEP);
            content.set_margin_end(8);
            if depth == 0 && index > 0 {
                content.add_css_class("outline-group-start");
            }

            if entry.kind == OutlineKind::Label {
                let icon = gtk::Image::from_icon_name("bookmark-symbolic");
                icon.set_pixel_size(14);
                icon.add_css_class("outline-label-icon");
                content.append(&icon);
            }

            let label = gtk::Label::new(None);
            label.set_markup(&latex_title_to_markup(&entry.title));
            label.add_css_class("outline-row-label");
            match entry.kind {
                OutlineKind::Section => {
                    label.add_css_class("outline-section-label");
                    label.add_css_class(&format!("outline-depth-{depth}"));
                }
                OutlineKind::Label => {
                    label.add_css_class("outline-label-key");
                }
            }
            label.set_halign(gtk::Align::Fill);
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(pango::EllipsizeMode::End);
            content.append(&label);

            row.set_child(Some(&content));
            row.set_tooltip_text(Some(&entry.title));
            row.update_property(&[gtk::accessible::Property::Label(&entry.title)]);
            self.list_box.append(&row);
            rows.push(row);
        }

        let is_empty = rows.is_empty();
        self.list_box.set_visible(!is_empty);
        self.empty_label.set_visible(is_empty);
        self.list_box.set_selection_mode(if is_empty {
            gtk::SelectionMode::None
        } else {
            gtk::SelectionMode::Single
        });

        {
            let mut state = self.state.borrow_mut();
            state.entries = entries;
            state.rows = rows;
        }
        let cursor_line = self.state.borrow().cursor_line;
        self.set_cursor_line(cursor_line);
        if !is_empty {
            restore_scroll_value(&self.scrolled.vadjustment(), scroll_value);
        }
    }

    pub fn set_cursor_line(&self, cursor_line: usize) {
        let desired = {
            let mut state = self.state.borrow_mut();
            state.cursor_line = cursor_line;
            active_section_index(&state.entries, cursor_line)
                .filter(|index| *index < state.rows.len())
                .and_then(|index| state.rows.get(index).cloned())
        };
        let current = self.list_box.selected_row();
        let same = match (&desired, &current) {
            (Some(desired), Some(current)) => desired.index() == current.index(),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.list_box.select_row(desired.as_ref());
    }
}

fn outline_depths(entries: &[OutlineEntry]) -> Vec<u8> {
    let base = entries.iter().map(|entry| entry.level).min().unwrap_or(0);
    entries
        .iter()
        .map(|entry| entry.level.saturating_sub(base).min(MAX_OUTLINE_DEPTH))
        .collect()
}

fn active_section_index(entries: &[OutlineEntry], cursor_line: usize) -> Option<usize> {
    entries
        .iter()
        .enumerate()
        .rev()
        .find(|(_, entry)| entry.kind == OutlineKind::Section && entry.line <= cursor_line)
        .map(|(index, _)| index)
}

fn restore_scroll_value(adjustment: &gtk::Adjustment, value: f64) {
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

pub fn parse_outline(source: &str) -> Vec<OutlineEntry> {
    let mut entries = Vec::new();
    let mut verbatim: Option<String> = None;
    let mut current_level = 0u8;

    for (index, raw_line) in source.lines().enumerate() {
        let line_number = index + 1;
        let line = strip_comment(raw_line);
        if let Some(environment) = verbatim.clone() {
            if line.contains(&format!("\\end{{{environment}}}")) {
                verbatim = None;
            }
            continue;
        }
        if source_len_guard(&entries) {
            break;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut cursor = 0usize;
        while cursor < chars.len() {
            if chars[cursor] != '\\' {
                cursor += 1;
                continue;
            }
            cursor += 1;
            let name_start = cursor;
            while cursor < chars.len() && chars[cursor].is_ascii_alphabetic() {
                cursor += 1;
            }
            if name_start == cursor {
                continue;
            }
            let name: String = chars[name_start..cursor].iter().collect();
            if name == "verb" {
                if chars.get(cursor) == Some(&'*') {
                    cursor += 1;
                }
                if let Some(delimiter) = chars.get(cursor).copied() {
                    cursor += 1;
                    while cursor < chars.len()
                        && chars[cursor] != delimiter
                        && chars[cursor] != '\n'
                    {
                        cursor += 1;
                    }
                    if chars.get(cursor) == Some(&delimiter) {
                        cursor += 1;
                    }
                }
                continue;
            }
            if matches!(name.as_str(), "begin" | "end") {
                skip_whitespace(&chars, &mut cursor);
                if chars.get(cursor) == Some(&'{')
                    && let Some((environment, next)) = read_braced(&chars, cursor + 1)
                {
                    cursor = next;
                    if is_verbatim_environment(&environment) {
                        if name == "begin" {
                            verbatim = Some(environment);
                            break;
                        }
                        verbatim = None;
                    }
                }
                continue;
            }
            if let Some(level) = heading_level(&name) {
                if chars.get(cursor) == Some(&'*') {
                    cursor += 1;
                }
                skip_whitespace(&chars, &mut cursor);
                if chars.get(cursor) == Some(&'[')
                    && let Some(close) = chars[cursor + 1..].iter().position(|ch| *ch == ']')
                {
                    cursor += close + 2;
                    skip_whitespace(&chars, &mut cursor);
                }
                if chars.get(cursor) == Some(&'{')
                    && let Some((title, next)) = read_braced(&chars, cursor + 1)
                {
                    cursor = next;
                    if !title.is_empty() {
                        entries.push(OutlineEntry {
                            line: line_number,
                            level,
                            title,
                            kind: OutlineKind::Section,
                        });
                        current_level = level;
                    }
                }
                continue;
            }
            if name == "label" {
                skip_whitespace(&chars, &mut cursor);
                if chars.get(cursor) == Some(&'{')
                    && let Some((label, next)) = read_braced(&chars, cursor + 1)
                {
                    cursor = next;
                    if !label.is_empty() {
                        entries.push(OutlineEntry {
                            line: line_number,
                            level: current_level.saturating_add(1).min(5),
                            title: label,
                            kind: OutlineKind::Label,
                        });
                    }
                }
                continue;
            }
        }
    }
    entries
}

fn source_len_guard(entries: &[OutlineEntry]) -> bool {
    entries.len() >= MAX_OUTLINE_ENTRIES
}

fn strip_comment(line: &str) -> &str {
    let mut escaped_backslash = false;
    for (index, ch) in line.char_indices() {
        if ch == '\\' {
            escaped_backslash = !escaped_backslash;
            continue;
        }
        if ch == '%' && !escaped_backslash {
            return &line[..index];
        }
        escaped_backslash = false;
    }
    line
}

fn skip_whitespace(chars: &[char], cursor: &mut usize) {
    while chars.get(*cursor).is_some_and(|ch| ch.is_whitespace()) {
        *cursor += 1;
    }
}

fn read_braced(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut depth = 1usize;
    let mut content = String::new();
    let mut index = start;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                content.push('\\');
                index += 1;
                if let Some(ch) = chars.get(index) {
                    content.push(*ch);
                    index += 1;
                }
            }
            '{' => {
                depth += 1;
                content.push('{');
                index += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((content.trim().to_string(), index + 1));
                }
                content.push('}');
                index += 1;
            }
            ch => {
                content.push(ch);
                index += 1;
            }
        }
    }
    None
}

fn latex_title_to_markup(title: &str) -> String {
    let chars: Vec<char> = title.chars().collect();
    let mut cursor = 0usize;
    convert_title_segment(&chars, &mut cursor, false, 0)
}

#[derive(Clone, Copy)]
enum TitleStyle {
    Plain,
    Italic,
    Bold,
    Monospace,
    Underline,
}

fn convert_title_segment(
    chars: &[char],
    cursor: &mut usize,
    stop_at_brace: bool,
    depth: usize,
) -> String {
    let mut output = String::new();
    while *cursor < chars.len() {
        let ch = chars[*cursor];
        if ch == '}' && stop_at_brace {
            *cursor += 1;
            break;
        }
        if ch == '{' {
            *cursor += 1;
            if depth >= MAX_TITLE_MARKUP_DEPTH {
                output.push_str(&consume_plain_group(chars, cursor));
            } else {
                output.push_str(&convert_title_segment(chars, cursor, true, depth + 1));
            }
            continue;
        }
        if ch != '\\' {
            push_escaped_char(&mut output, ch);
            *cursor += 1;
            continue;
        }
        *cursor += 1;
        if *cursor >= chars.len() {
            push_escaped_char(&mut output, '\\');
            break;
        }
        let escaped_ch = chars[*cursor];
        if escaped_ch == '\\' {
            *cursor += 1;
            output.push(' ');
            continue;
        }
        if !escaped_ch.is_ascii_alphabetic() {
            *cursor += 1;
            push_escaped_char(&mut output, escaped_ch);
            continue;
        }
        let name_start = *cursor;
        while *cursor < chars.len() && chars[*cursor].is_ascii_alphabetic() {
            *cursor += 1;
        }
        let name: String = chars[name_start..*cursor].iter().collect();
        if let Some(style) = command_style(&name) {
            let after_name = *cursor;
            skip_whitespace(chars, cursor);
            if chars.get(*cursor) == Some(&'{') {
                *cursor += 1;
                let inner = if depth >= MAX_TITLE_MARKUP_DEPTH {
                    consume_plain_group(chars, cursor)
                } else {
                    convert_title_segment(chars, cursor, true, depth + 1)
                };
                match style {
                    TitleStyle::Plain => output.push_str(&inner),
                    TitleStyle::Italic => {
                        output.push_str("<i>");
                        output.push_str(&inner);
                        output.push_str("</i>");
                    }
                    TitleStyle::Bold => {
                        output.push_str("<b>");
                        output.push_str(&inner);
                        output.push_str("</b>");
                    }
                    TitleStyle::Monospace => {
                        output.push_str("<span font_family=\"monospace\">");
                        output.push_str(&inner);
                        output.push_str("</span>");
                    }
                    TitleStyle::Underline => {
                        output.push_str("<u>");
                        output.push_str(&inner);
                        output.push_str("</u>");
                    }
                }
                continue;
            }
            *cursor = after_name;
            continue;
        }
        match name.as_str() {
            "LaTeX" => output.push_str("LaTeX"),
            "TeX" => output.push_str("TeX"),
            "ldots" | "dots" => output.push('…'),
            "quad" | "qquad" => output.push(' '),
            _ => {
                let after_name = *cursor;
                skip_whitespace(chars, cursor);
                if chars.get(*cursor) == Some(&'{') {
                    *cursor += 1;
                    if depth >= MAX_TITLE_MARKUP_DEPTH {
                        output.push_str(&consume_plain_group(chars, cursor));
                    } else {
                        output.push_str(&convert_title_segment(chars, cursor, true, depth + 1));
                    }
                } else {
                    *cursor = after_name;
                }
            }
        }
    }
    output
}

fn consume_plain_group(chars: &[char], cursor: &mut usize) -> String {
    let mut output = String::new();
    let mut depth = 1usize;
    while *cursor < chars.len() {
        let ch = chars[*cursor];
        *cursor += 1;
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        push_escaped_char(&mut output, ch);
    }
    output
}

fn command_style(command: &str) -> Option<TitleStyle> {
    match command {
        "textit" | "emph" => Some(TitleStyle::Italic),
        "textbf" => Some(TitleStyle::Bold),
        "texttt" => Some(TitleStyle::Monospace),
        "underline" => Some(TitleStyle::Underline),
        "textrm" | "textnormal" | "textsc" => Some(TitleStyle::Plain),
        _ => None,
    }
}

fn push_escaped_char(output: &mut String, ch: char) {
    match ch {
        '&' => output.push_str("&amp;"),
        '<' => output.push_str("&lt;"),
        '>' => output.push_str("&gt;"),
        _ => output.push(ch),
    }
}

fn heading_level(command: &str) -> Option<u8> {
    match command {
        "part" => Some(0),
        "chapter" => Some(1),
        "section" => Some(2),
        "subsection" => Some(3),
        "subsubsection" => Some(4),
        _ => None,
    }
}

fn is_verbatim_environment(environment: &str) -> bool {
    matches!(
        environment,
        "verbatim" | "verbatim*" | "lstlisting" | "minted" | "alltt"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_and_labels_with_lines() {
        let source =
            "\\section{Introduction}\nText\n\\subsection*{Details}\n\\label{sec:details}\n";
        let entries = parse_outline(source);
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries[0],
            OutlineEntry {
                line: 1,
                level: 2,
                title: "Introduction".to_string(),
                kind: OutlineKind::Section,
            }
        );
        assert_eq!(entries[1].line, 3);
        assert_eq!(entries[1].level, 3);
        assert_eq!(entries[1].title, "Details");
        assert_eq!(entries[2].line, 4);
        assert_eq!(entries[2].kind, OutlineKind::Label);
        assert_eq!(entries[2].title, "sec:details");
    }

    #[test]
    fn ignores_comments_and_verbatim_blocks() {
        let source = "% \\section{Hidden}\n\\begin{verbatim}\n\\section{Also hidden}\n\\end{verbatim}\n\\section{Visible}\n";
        let entries = parse_outline(source);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "Visible");
        assert_eq!(entries[0].line, 5);
    }

    #[test]
    fn converts_nested_latex_formatting_to_pango_markup() {
        assert_eq!(
            latex_title_to_markup(r"\textbf{\textit{Mitte}}"),
            "<b><i>Mitte</i></b>"
        );
        assert_eq!(
            latex_title_to_markup(r"\emph{foo & <bar>}"),
            "<i>foo &amp; &lt;bar&gt;</i>"
        );
        assert_eq!(
            latex_title_to_markup(r"\texttt{code} \unknown{kept}"),
            "<span font_family=\"monospace\">code</span> kept"
        );
        assert_eq!(latex_title_to_markup(r"\LaTeX{} and \ldots"), "LaTeX and …");
    }

    #[test]
    fn deeply_nested_title_markup_does_not_overflow() {
        let depth = MAX_TITLE_MARKUP_DEPTH + 200;
        let title = format!("{}x{}", "{".repeat(depth), "}".repeat(depth));
        let markup = latex_title_to_markup(&title);
        assert!(markup.contains('x'));
    }

    #[test]
    fn parses_optional_short_titles_and_nested_braces() {
        let source = "\\chapter[Short]{Long \\textbf{Title}}\n\\subsubsection{Leaf}\n";
        let entries = parse_outline(source);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Long \\textbf{Title}");
        assert_eq!(entries[1].level, 4);
    }

    #[test]
    fn computes_relative_depths_for_sections_and_labels() {
        let entries = parse_outline(
            "\\section{One}\n\\label{sec:one}\n\\subsection{Two}\n\\subsubsection{Three}\n",
        );
        assert_eq!(outline_depths(&entries), vec![0, 1, 1, 2]);
        let book = parse_outline("\\chapter{One}\n\\section{Two}\n\\label{sec:two}\n");
        assert_eq!(outline_depths(&book), vec![0, 1, 2]);
    }

    #[test]
    fn active_section_tracks_the_last_heading_before_the_cursor() {
        let entries = parse_outline(
            "\\section{One}\n\\label{sec:one}\n\\subsection{Two}\n\\section{Three}\n",
        );
        assert_eq!(active_section_index(&entries, 1), Some(0));
        assert_eq!(active_section_index(&entries, 2), Some(0));
        assert_eq!(active_section_index(&entries, 3), Some(2));
        assert_eq!(active_section_index(&entries, 4), Some(3));
        assert_eq!(active_section_index(&entries, 99), Some(3));
        assert_eq!(active_section_index(&entries, 0), None);
    }
}
