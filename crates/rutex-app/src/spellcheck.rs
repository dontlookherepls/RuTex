use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::PathBuf;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gio, glib};

use crate::persist;
use crate::settings;

const PERSONAL_DICTIONARY_FILE: &str = "custom_dictionary.txt";
const MAX_LIVE_SPELLCHECK_CHARS: i32 = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WordSpan {
    pub(crate) range: Range<usize>,
    pub(crate) word: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MathDelimiter {
    Dollar,
    DisplayDollar,
    Parenthesis,
    Bracket,
    Environment(String),
}

struct LatexScanner<'a> {
    chars: Vec<char>,
    words: Vec<WordSpan>,
    _source: &'a str,
    collect_range: Range<usize>,
    scan_limit: usize,
    math: Option<MathDelimiter>,
    verbatim: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CachedLine {
    hash: u64,
    has_syntax_markers: bool,
}

impl<'a> LatexScanner<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            chars: source.chars().collect(),
            words: Vec::new(),
            _source: source,
            collect_range: 0..usize::MAX,
            scan_limit: usize::MAX,
            math: None,
            verbatim: None,
        }
    }

    fn scan(mut self) -> Vec<WordSpan> {
        self.scan_limit = self.chars.len();
        self.scan_inner()
    }

    fn scan_range(mut self, range: Range<usize>) -> Vec<WordSpan> {
        self.collect_range = range.clone();
        self.scan_limit = range.end.min(self.chars.len());
        self.scan_inner()
    }

    fn scan_inner(mut self) -> Vec<WordSpan> {
        let mut index = 0;
        while index < self.scan_limit {
            if let Some(environment) = self.verbatim.clone() {
                if let Some(end) = self.find_environment_end(index, &environment) {
                    index = end;
                    self.verbatim = None;
                } else {
                    break;
                }
                continue;
            }

            if let Some(delimiter) = self.math.clone() {
                if self.chars[index] == '%' && !self.is_escaped(index) {
                    index = self.chars[index..]
                        .iter()
                        .position(|ch| *ch == '\n')
                        .map_or(self.scan_limit, |offset| index + offset + 1);
                    continue;
                }
                if let Some(end) = self.math_end(index, &delimiter) {
                    index = end;
                    self.math = None;
                    continue;
                }
                if self.chars[index] == '\\'
                    && let Some((command, after_command)) = self.command_at(index)
                    && command == "end"
                    && let Some((environment, end)) = self.read_braced_group(after_command)
                    && delimiter == MathDelimiter::Environment(environment)
                {
                    index = end;
                    self.math = None;
                    continue;
                }
                index += 1;
                continue;
            }

            match self.chars[index] {
                '%' if !self.is_escaped(index) => {
                    index = self.chars[index..]
                        .iter()
                        .position(|ch| *ch == '\n')
                        .map_or(self.chars.len(), |offset| index + offset + 1);
                }
                '$' => {
                    if self.chars.get(index + 1) == Some(&'$') {
                        self.math = Some(MathDelimiter::DisplayDollar);
                        index += 2;
                    } else {
                        self.math = Some(MathDelimiter::Dollar);
                        index += 1;
                    }
                }
                '\\' => {
                    if let Some((command, after_command)) = self.command_at(index) {
                        index = self.handle_command(&command, after_command);
                    } else {
                        index += 1;
                    }
                }
                ch if is_word_start(ch) => {
                    let start = index;
                    index += 1;
                    while index < self.chars.len() {
                        let ch = self.chars[index];
                        if is_word_continue(ch)
                            || (is_apostrophe(ch)
                                && index + 1 < self.chars.len()
                                && self.chars[index - 1].is_alphabetic()
                                && self.chars[index + 1].is_alphabetic())
                        {
                            index += 1;
                        } else {
                            break;
                        }
                    }
                    if start >= self.collect_range.start && start < self.collect_range.end {
                        self.words.push(WordSpan {
                            range: start..index,
                            word: self.chars[start..index].iter().collect(),
                        });
                    }
                }
                _ => index += 1,
            }
        }
        self.words
    }

    fn command_at(&self, slash: usize) -> Option<(String, usize)> {
        if self.chars.get(slash) != Some(&'\\') || slash + 1 >= self.chars.len() {
            return None;
        }
        let mut end = slash + 1;
        if self.chars[end].is_alphabetic() || self.chars[end] == '@' {
            while end < self.chars.len()
                && (self.chars[end].is_alphabetic() || self.chars[end] == '@')
            {
                end += 1;
            }
        } else {
            end += 1;
        }
        Some((self.chars[slash + 1..end].iter().collect(), end))
    }

    fn handle_command(&mut self, command: &str, after_command: usize) -> usize {
        match command {
            "[" => {
                self.math = Some(MathDelimiter::Bracket);
                return after_command;
            }
            "(" => {
                self.math = Some(MathDelimiter::Parenthesis);
                return after_command;
            }
            "verb" => {
                let mut delimiter_index = after_command;
                if self.chars.get(delimiter_index) == Some(&'*') {
                    delimiter_index += 1;
                }
                while self.chars.get(delimiter_index) == Some(&' ') {
                    delimiter_index += 1;
                }
                if let Some(delimiter) = self.chars.get(delimiter_index).copied() {
                    return self.chars[delimiter_index + 1..]
                        .iter()
                        .position(|ch| *ch == delimiter)
                        .map_or(self.chars.len(), |offset| delimiter_index + offset + 2);
                }
                return after_command;
            }
            "href" | "hyperlink" | "foreignlanguage" | "textcolor" | "colorbox" => {
                return self.skip_leading_arguments(after_command, 1);
            }
            "fcolorbox" => {
                return self.skip_leading_arguments(after_command, 2);
            }
            "raisebox" => {
                return self.skip_leading_arguments(after_command, 1);
            }
            "begin" | "end" => {
                if let Some((environment, end)) = self.read_braced_group(after_command) {
                    if command == "begin" {
                        if is_verbatim_environment(&environment) {
                            self.verbatim = Some(environment);
                        } else if is_math_environment(&environment) {
                            self.math = Some(MathDelimiter::Environment(environment));
                        }
                    } else if self.verbatim.as_deref() == Some(&environment) {
                        self.verbatim = None;
                    } else if self.math == Some(MathDelimiter::Environment(environment)) {
                        self.math = None;
                    }
                    return end;
                }
            }
            "def" | "gdef" | "edef" | "xdef" => {
                return self.skip_to_line_end(after_command);
            }
            _ => {}
        }

        if let Some(argument_count) = opaque_argument_count(command) {
            return self.skip_command_arguments(after_command, argument_count);
        }
        after_command
    }

    fn skip_command_arguments(&self, mut index: usize, argument_count: usize) -> usize {
        index = self.skip_whitespace(index);
        if self.chars.get(index) == Some(&'*') {
            index = self.skip_whitespace(index + 1);
        }
        while self.chars.get(index) == Some(&'[')
            && let Some(end) = self.find_balanced(index, '[', ']')
        {
            index = self.skip_whitespace(end);
        }
        self.skip_leading_arguments(index, argument_count)
    }

    fn skip_leading_arguments(&self, mut index: usize, argument_count: usize) -> usize {
        while self.chars.get(index) == Some(&'[')
            && let Some(end) = self.find_balanced(index, '[', ']')
        {
            index = self.skip_whitespace(end);
        }
        for _ in 0..argument_count {
            if self.chars.get(index) != Some(&'{') {
                break;
            }
            let Some(end) = self.find_balanced(index, '{', '}') else {
                break;
            };
            index = self.skip_whitespace(end);
            while self.chars.get(index) == Some(&'[')
                && let Some(end) = self.find_balanced(index, '[', ']')
            {
                index = self.skip_whitespace(end);
            }
        }
        index
    }

    fn read_braced_group(&self, index: usize) -> Option<(String, usize)> {
        let mut index = self.skip_whitespace(index);
        if self.chars.get(index) != Some(&'{') {
            return None;
        }
        let end = self.find_balanced(index, '{', '}')?;
        index += 1;
        let contents: String = self.chars[index..end - 1].iter().collect();
        Some((contents.trim().to_string(), end))
    }

    fn find_balanced(&self, start: usize, open: char, close: char) -> Option<usize> {
        let mut depth = 0usize;
        let mut index = start;
        while index < self.chars.len() {
            if self.chars[index] == '\\' {
                index = (index + 2).min(self.chars.len());
                continue;
            }
            match self.chars[index] {
                ch if ch == open => depth += 1,
                ch if ch == close => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(index + 1);
                    }
                }
                _ => {}
            }
            index += 1;
        }
        None
    }

    fn find_environment_end(&self, start: usize, environment: &str) -> Option<usize> {
        let target: Vec<char> = format!("\\end{{{environment}}}").chars().collect();
        (start..self.chars.len()).find_map(|index| {
            self.chars[index..]
                .starts_with(&target)
                .then_some(index + target.len())
        })
    }

    fn math_end(&self, index: usize, delimiter: &MathDelimiter) -> Option<usize> {
        let (first, second) = match delimiter {
            MathDelimiter::Dollar => ('$', '\0'),
            MathDelimiter::DisplayDollar => ('$', '$'),
            MathDelimiter::Parenthesis => ('\\', ')'),
            MathDelimiter::Bracket => ('\\', ']'),
            MathDelimiter::Environment(_) => return None,
        };
        if second == '\0' {
            (self.chars[index] == first && !self.is_escaped(index)).then_some(index + 1)
        } else {
            (self.chars[index] == first
                && !self.is_escaped(index)
                && self.chars.get(index + 1) == Some(&second))
            .then_some(index + 2)
        }
    }

    fn skip_whitespace(&self, mut index: usize) -> usize {
        while self.chars.get(index).is_some_and(|ch| ch.is_whitespace()) {
            index += 1;
        }
        index
    }

    fn skip_to_line_end(&self, index: usize) -> usize {
        self.chars[index..]
            .iter()
            .position(|ch| *ch == '\n')
            .map_or(self.chars.len(), |offset| index + offset + 1)
    }

    fn is_escaped(&self, index: usize) -> bool {
        let mut slashes = 0;
        let mut cursor = index;
        while cursor > 0 && self.chars[cursor - 1] == '\\' {
            slashes += 1;
            cursor -= 1;
        }
        slashes % 2 == 1
    }
}

fn is_word_start(ch: char) -> bool {
    ch.is_alphabetic()
}

fn is_word_continue(ch: char) -> bool {
    ch.is_alphabetic() || ch.is_numeric()
}

fn is_apostrophe(ch: char) -> bool {
    matches!(ch, '\'' | '’')
}

fn is_math_environment(environment: &str) -> bool {
    matches!(
        environment,
        "math"
            | "displaymath"
            | "equation"
            | "equation*"
            | "align"
            | "align*"
            | "aligned"
            | "gather"
            | "gather*"
            | "multline"
            | "multline*"
            | "flalign"
            | "flalign*"
            | "eqnarray"
            | "eqnarray*"
    )
}

fn is_verbatim_environment(environment: &str) -> bool {
    matches!(
        environment,
        "verbatim" | "verbatim*" | "lstlisting" | "minted" | "alltt"
    )
}

fn opaque_argument_count(command: &str) -> Option<usize> {
    match command {
        "cite" | "citep" | "citet" | "citeauthor" | "citeyear" | "parencite" | "textcite"
        | "autocite" | "nocite" | "ref" | "eqref" | "pageref" | "autoref" | "cref" | "Cref"
        | "label" | "includegraphics" | "input" | "include" | "subfile" | "usepackage"
        | "RequirePackage" | "documentclass" | "bibliography" | "addbibresource"
        | "graphicspath" | "url" | "path" => Some(1),
        "newcommand" | "renewcommand" | "providecommand" | "DeclareMathOperator" => Some(2),
        "newenvironment" | "renewenvironment" => Some(3),
        _ => None,
    }
}

pub(crate) fn latex_words(source: &str) -> Vec<WordSpan> {
    LatexScanner::new(source).scan()
}

fn latex_words_in_range(source: &str, range: Range<usize>) -> Vec<WordSpan> {
    LatexScanner::new(source).scan_range(range)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PersonalDictionary {
    entries: BTreeMap<String, String>,
    path: Option<PathBuf>,
}

impl PersonalDictionary {
    pub(crate) fn load() -> Self {
        let path = settings::config_dir().map(|directory| directory.join(PERSONAL_DICTIONARY_FILE));
        Self::load_from(path)
    }

    fn load_from(path: Option<PathBuf>) -> Self {
        let entries = path
            .as_ref()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|contents| {
                let mut entries = BTreeMap::new();
                for (key, value) in contents.lines().filter_map(normalize_dictionary_word) {
                    entries.entry(key).or_insert(value);
                }
                entries
            })
            .unwrap_or_default();
        Self { entries, path }
    }

    pub(crate) fn words(&self) -> Vec<String> {
        self.entries.values().cloned().collect()
    }

    pub(crate) fn contains(&self, word: &str) -> bool {
        self.entries.contains_key(&word.to_lowercase())
    }

    pub(crate) fn add(&mut self, word: &str) -> io::Result<bool> {
        let Some((key, value)) = normalize_dictionary_word(word) else {
            return Ok(false);
        };
        if self.entries.contains_key(&key) {
            return Ok(false);
        }
        let mut updated = self.entries.clone();
        updated.insert(key, value);
        self.save_entries(&updated)?;
        self.entries = updated;
        Ok(true)
    }

    pub(crate) fn remove(&mut self, word: &str) -> io::Result<bool> {
        let key = word.to_lowercase();
        if !self.entries.contains_key(&key) {
            return Ok(false);
        }
        let mut updated = self.entries.clone();
        updated.remove(&key);
        self.save_entries(&updated)?;
        self.entries = updated;
        Ok(true)
    }

    fn save_entries(&self, entries: &BTreeMap<String, String>) -> io::Result<()> {
        let Some(path) = self.path.as_ref() else {
            return Err(io::Error::other("configuration directory is unavailable"));
        };
        let mut contents = String::new();
        for word in entries.values() {
            contents.push_str(word);
            contents.push('\n');
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        persist::write_text_atomic(path, &contents, Some(0o600))
    }
}

fn normalize_dictionary_word(word: &str) -> Option<(String, String)> {
    let word = word.trim();
    if word.is_empty()
        || !word.chars().all(|ch| {
            ch.is_alphabetic() || ch.is_numeric() || matches!(ch, '\'' | '’' | '-' | '‐' | '‑')
        })
    {
        return None;
    }
    Some((word.to_lowercase(), word.to_string()))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WordContext {
    pub(crate) range: Option<Range<usize>>,
    pub(crate) word: Option<String>,
}

#[derive(Clone)]
pub(crate) struct ContextMenu {
    _menu: gio::Menu,
    _actions: gio::SimpleActionGroup,
    _context: std::rc::Rc<std::cell::RefCell<WordContext>>,
    _popover: gtk::PopoverMenu,
}

impl ContextMenu {
    pub(crate) fn install(
        view: &sourceview5::View,
        buffer: &sourceview5::Buffer,
        dictionary: std::rc::Rc<std::cell::RefCell<PersonalDictionary>>,
        checkers: std::rc::Rc<std::cell::RefCell<Vec<libspelling::Checker>>>,
        on_added: impl Fn(String) + 'static,
        on_error: impl Fn(String) + 'static,
    ) -> Self {
        let menu = gio::Menu::new();
        let actions = gio::SimpleActionGroup::new();
        let context = std::rc::Rc::new(std::cell::RefCell::new(WordContext::default()));

        let cut = gio::SimpleAction::new("cut", None);
        let cut_buffer = buffer.clone();
        let cut_view = view.clone();
        cut.connect_activate(move |_, _| {
            cut_buffer.cut_clipboard(&cut_view.display().clipboard(), true);
        });
        actions.add_action(&cut);

        let copy = gio::SimpleAction::new("copy", None);
        let copy_buffer = buffer.clone();
        let copy_view = view.clone();
        copy.connect_activate(move |_, _| {
            copy_buffer.copy_clipboard(&copy_view.display().clipboard());
        });
        actions.add_action(&copy);

        let paste = gio::SimpleAction::new("paste", None);
        let paste_buffer = buffer.clone();
        let paste_view = view.clone();
        paste.connect_activate(move |_, _| {
            paste_buffer.paste_clipboard(&paste_view.display().clipboard(), None, true);
        });
        actions.add_action(&paste);

        let undo = gio::SimpleAction::new("undo", None);
        let undo_buffer = buffer.clone();
        undo.connect_activate(move |_, _| undo_buffer.undo());
        actions.add_action(&undo);

        let redo = gio::SimpleAction::new("redo", None);
        let redo_buffer = buffer.clone();
        redo.connect_activate(move |_, _| redo_buffer.redo());
        actions.add_action(&redo);

        let select_all = gio::SimpleAction::new("select-all", None);
        let select_all_buffer = buffer.clone();
        select_all.connect_activate(move |_, _| {
            let start = select_all_buffer.start_iter();
            let end = select_all_buffer.end_iter();
            select_all_buffer.select_range(&start, &end);
        });
        actions.add_action(&select_all);

        let replace = gio::SimpleAction::new("replace", Some(glib::VariantTy::STRING));
        let replace_context = std::rc::Rc::clone(&context);
        let replace_buffer = buffer.clone();
        replace.connect_activate(move |_, parameter| {
            let Some(replacement) = parameter.and_then(|value| value.str()) else {
                return;
            };
            let Some(range) = replace_context.borrow().range.clone() else {
                return;
            };
            let mut start = replace_buffer.iter_at_offset(range.start as i32);
            let mut end = replace_buffer.iter_at_offset(range.end as i32);
            replace_buffer.begin_user_action();
            replace_buffer.delete(&mut start, &mut end);
            let mut insert_at = replace_buffer.iter_at_offset(range.start as i32);
            replace_buffer.insert(&mut insert_at, replacement);
            replace_buffer.end_user_action();
        });
        actions.add_action(&replace);

        let add_word = gio::SimpleAction::new("add-word", None);
        let add_context = std::rc::Rc::clone(&context);
        let add_dictionary = std::rc::Rc::clone(&dictionary);
        let add_buffer = buffer.clone();
        let notify_added = std::rc::Rc::new(on_added);
        let report_error = std::rc::Rc::new(on_error);
        add_word.connect_activate(move |_, _| {
            let selected = add_context.borrow().clone();
            let Some(word) = selected.word else {
                return;
            };
            match add_dictionary.borrow_mut().add(&word) {
                Ok(true) => {
                    if let Some(range) = selected.range {
                        let start = add_buffer.iter_at_offset(range.start as i32);
                        let end = add_buffer.iter_at_offset(range.end as i32);
                        if let Some(tag) = add_buffer.tag_table().lookup("spell-error") {
                            add_buffer.remove_tag(&tag, &start, &end);
                        }
                    }
                    notify_added(word);
                }
                Ok(false) => {}
                Err(error) => report_error(error.to_string()),
            }
        });
        actions.add_action(&add_word);

        view.insert_action_group("editor-context", Some(&actions));

        let popup_menu = menu.clone();
        let popup_context = std::rc::Rc::clone(&context);
        let popup_checkers = checkers;
        let popup_buffer = buffer.clone();
        let popup_view = view.clone();
        let popup_cut = cut.clone();
        let popup_copy = copy.clone();
        let popup_undo = undo.clone();
        let popup_redo = redo.clone();
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(true);
        popover.set_parent(view);
        let popup_popover = popover.clone();
        let gesture = gtk::GestureClick::new();
        gesture.set_button(3);
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        gesture.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            popup_menu.remove_all();
            let (buffer_x, buffer_y) =
                popup_view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
            let clicked_iter = popup_view.iter_at_location(buffer_x, buffer_y);
            if let Some(iter) = clicked_iter.as_ref()
                && !popup_buffer.selection_bounds().is_some_and(|(start, end)| {
                    iter.offset() >= start.offset() && iter.offset() < end.offset()
                })
            {
                popup_buffer.place_cursor(iter);
            }
            let has_selection = popup_buffer.selection_bounds().is_some();
            popup_cut.set_enabled(has_selection);
            popup_copy.set_enabled(has_selection);
            popup_undo.set_enabled(popup_buffer.can_undo());
            popup_redo.set_enabled(popup_buffer.can_redo());
            let edit_history = gio::Menu::new();
            edit_history.append(Some(&crate::i18n::tr("Undo")), Some("editor-context.undo"));
            edit_history.append(Some(&crate::i18n::tr("Redo")), Some("editor-context.redo"));
            popup_menu.append_section(None, &edit_history);

            let edit_selection = gio::Menu::new();
            edit_selection.append(Some(&crate::i18n::tr("Cut")), Some("editor-context.cut"));
            edit_selection.append(Some(&crate::i18n::tr("Copy")), Some("editor-context.copy"));
            edit_selection.append(
                Some(&crate::i18n::tr("Paste")),
                Some("editor-context.paste"),
            );
            edit_selection.append(
                Some(&crate::i18n::tr("Select All")),
                Some("editor-context.select-all"),
            );
            popup_menu.append_section(None, &edit_selection);

            let Some(iter) = clicked_iter else {
                *popup_context.borrow_mut() = WordContext::default();
                popup_popover
                    .set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                popup_popover.popup();
                return;
            };
            let Some(span) = word_at_iter(&popup_buffer, &iter) else {
                *popup_context.borrow_mut() = WordContext::default();
                popup_popover
                    .set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                popup_popover.popup();
                return;
            };
            let is_error = popup_buffer
                .tag_table()
                .lookup("spell-error")
                .is_some_and(|tag| {
                    popup_buffer
                        .iter_at_offset(span.range.start as i32)
                        .has_tag(&tag)
                });
            if !is_error {
                *popup_context.borrow_mut() = WordContext::default();
                popup_popover
                    .set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                popup_popover.popup();
                return;
            }
            *popup_context.borrow_mut() = WordContext {
                range: Some(span.range.clone()),
                word: Some(span.word.clone()),
            };
            let mut suggestions = std::collections::BTreeSet::new();
            for checker in popup_checkers.borrow().iter() {
                suggestions.extend(
                    checker
                        .list_corrections(&span.word)
                        .into_iter()
                        .map(|suggestion| suggestion.to_string()),
                );
            }
            if !suggestions.is_empty() {
                let suggestions_menu = gio::Menu::new();
                for suggestion in suggestions.into_iter().take(6) {
                    let item =
                        gio::MenuItem::new(Some(&suggestion), Some("editor-context.replace"));
                    item.set_attribute_value("target", Some(&suggestion.to_variant()));
                    suggestions_menu.append_item(&item);
                }
                popup_menu.append_section(None, &suggestions_menu);
            }
            let dictionary_section = gio::Menu::new();
            dictionary_section.append(
                Some(&crate::i18n::tr("Add to Personal Dictionary")),
                Some("editor-context.add-word"),
            );
            popup_menu.append_section(None, &dictionary_section);
            let location = popup_view.iter_location(&iter);
            let (widget_x, widget_y) = popup_view.buffer_to_window_coords(
                gtk::TextWindowType::Widget,
                location.x(),
                location.y(),
            );
            popup_popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                widget_x,
                widget_y,
                location.width().max(1),
                location.height().max(1),
            )));
            popup_popover.popup();
        });
        view.add_controller(gesture);

        Self {
            _menu: menu,
            _actions: actions,
            _context: context,
            _popover: popover,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SpellOptions {
    pub(crate) enabled: bool,
    pub(crate) italian: bool,
    pub(crate) english: bool,
}

struct SpellState {
    options: SpellOptions,
    checkers: std::rc::Rc<std::cell::RefCell<Vec<libspelling::Checker>>>,
    dictionary: std::rc::Rc<std::cell::RefCell<PersonalDictionary>>,
    line_cache: Vec<CachedLine>,
    generation: u64,
    schedule_generation: u64,
}

pub(crate) struct SpellcheckController {
    state: std::rc::Rc<std::cell::RefCell<SpellState>>,
    buffer: sourceview5::Buffer,
    _context_menu: ContextMenu,
}

impl SpellcheckController {
    pub(crate) fn install(
        view: &sourceview5::View,
        buffer: &sourceview5::Buffer,
        options: SpellOptions,
        dictionary: std::rc::Rc<std::cell::RefCell<PersonalDictionary>>,
        on_added: impl Fn(String) + 'static,
        on_error: impl Fn(String) + 'static,
    ) -> Self {
        let error_tag = gtk::TextTag::new(Some("spell-error"));
        error_tag.set_underline(gtk::pango::Underline::Error);
        buffer.tag_table().add(&error_tag);

        let checkers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        configure_checkers(&checkers, options);
        let state = std::rc::Rc::new(std::cell::RefCell::new(SpellState {
            options,
            checkers: std::rc::Rc::clone(&checkers),
            dictionary: std::rc::Rc::clone(&dictionary),
            line_cache: Vec::new(),
            generation: 0,
            schedule_generation: 0,
        }));
        let context_menu =
            ContextMenu::install(view, buffer, dictionary, checkers, on_added, on_error);

        let changed_state = std::rc::Rc::clone(&state);
        let changed_buffer = buffer.clone();
        buffer.connect_changed(move |_| {
            schedule_check(
                std::rc::Rc::clone(&changed_state),
                changed_buffer.clone(),
                false,
            );
        });

        let controller = Self {
            state,
            buffer: buffer.clone(),
            _context_menu: context_menu,
        };
        controller.recheck_all();
        controller
    }

    pub(crate) fn set_options(&self, options: SpellOptions) {
        {
            let mut state = self.state.borrow_mut();
            if state.options == options {
                return;
            }
            state.options = options;
            configure_checkers(&state.checkers, options);
        }
        self.recheck_all();
    }

    pub(crate) fn recheck_all(&self) {
        schedule_check(std::rc::Rc::clone(&self.state), self.buffer.clone(), true);
    }
}

fn configure_checkers(
    checkers: &std::rc::Rc<std::cell::RefCell<Vec<libspelling::Checker>>>,
    options: SpellOptions,
) {
    let mut active = Vec::new();
    if options.enabled && options.italian {
        active.push(libspelling::Checker::new(None, Some("it_IT")));
    }
    if options.enabled && options.english {
        active.push(libspelling::Checker::new(None, Some("en_US")));
    }
    *checkers.borrow_mut() = active;
}

fn schedule_check(
    state: std::rc::Rc<std::cell::RefCell<SpellState>>,
    buffer: sourceview5::Buffer,
    force_full: bool,
) {
    let schedule_generation = {
        let mut state = state.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        state.schedule_generation = state.schedule_generation.wrapping_add(1);
        state.schedule_generation
    };
    let callback_state = std::rc::Rc::clone(&state);
    glib::timeout_add_local_once(std::time::Duration::from_millis(220), move || {
        if callback_state.borrow().schedule_generation != schedule_generation {
            return;
        }
        run_check(callback_state, buffer, force_full);
    });
}

fn run_check(
    state: std::rc::Rc<std::cell::RefCell<SpellState>>,
    buffer: sourceview5::Buffer,
    force_full: bool,
) {
    if buffer.char_count() > MAX_LIVE_SPELLCHECK_CHARS {
        {
            let mut state_ref = state.borrow_mut();
            state_ref.generation = state_ref.generation.wrapping_add(1);
            state_ref.line_cache.clear();
        }
        if let Some(tag) = buffer.tag_table().lookup("spell-error") {
            let start = buffer.start_iter();
            let end = buffer.end_iter();
            buffer.remove_tag(&tag, &start, &end);
        }
        return;
    }
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    let source = buffer.text(&start, &end, true).to_string();
    let current_lines: Vec<CachedLine> = source
        .split('\n')
        .map(|line| {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            line.hash(&mut hasher);
            CachedLine {
                hash: hasher.finish(),
                has_syntax_markers: has_syntax_state_markers(line),
            }
        })
        .collect();
    let (full, target_ranges, generation) = {
        let mut state = state.borrow_mut();
        let changed_lines: Vec<usize> = current_lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                (state.line_cache.get(index).map(|cached| cached.hash) != Some(line.hash))
                    .then_some(index)
            })
            .collect();
        let line_count_changed = current_lines.len() != state.line_cache.len();
        let syntax_changed = changed_lines.iter().any(|line_index| {
            current_lines
                .get(*line_index)
                .is_some_and(|line| line.has_syntax_markers)
                || state
                    .line_cache
                    .get(*line_index)
                    .is_some_and(|line| line.has_syntax_markers)
        });
        let full = force_full
            || state.line_cache.is_empty()
            || line_count_changed
            || changed_lines.len() > 3
            || syntax_changed;
        if !force_full && changed_lines.is_empty() {
            return;
        }
        state.line_cache = current_lines;

        let source_chars = source.chars().count();
        let target_ranges = if full {
            std::iter::once(0..source_chars).collect()
        } else {
            let mut starts = Vec::with_capacity(changed_lines.len());
            let mut offset = 0usize;
            for (index, line) in source.split('\n').enumerate() {
                let end = offset + line.chars().count();
                if changed_lines.contains(&index) {
                    starts.push(offset..end);
                }
                offset = end + 1;
            }
            starts
        };
        state.generation = state.generation.wrapping_add(1);
        (full, target_ranges, state.generation)
    };

    let Some(tag) = buffer.tag_table().lookup("spell-error") else {
        return;
    };
    if full {
        buffer.remove_tag(&tag, &buffer.start_iter(), &buffer.end_iter());
    } else {
        for range in &target_ranges {
            let tag_start = buffer.iter_at_offset(range.start as i32);
            let tag_end = buffer.iter_at_offset(range.end as i32);
            buffer.remove_tag(&tag, &tag_start, &tag_end);
        }
    }
    {
        let state = state.borrow();
        if !state.options.enabled || (!state.options.italian && !state.options.english) {
            return;
        }
    }
    let candidates = if full {
        latex_words(&source)
    } else {
        let local_range = target_ranges
            .first()
            .zip(target_ranges.last())
            .map(|(first, last)| first.start..last.end)
            .unwrap_or_default();
        latex_words_in_range(&source, local_range)
    };
    check_batch(state, buffer, candidates, 0, generation);
}

fn check_batch(
    state: std::rc::Rc<std::cell::RefCell<SpellState>>,
    buffer: sourceview5::Buffer,
    candidates: Vec<WordSpan>,
    mut index: usize,
    generation: u64,
) {
    glib::idle_add_local(move || {
        let mut processed = 0usize;
        while index < candidates.len() && processed < 80 {
            let span = &candidates[index];
            index += 1;
            processed += 1;
            let state_ref = state.borrow();
            if state_ref.generation != generation {
                return glib::ControlFlow::Break;
            }
            if state_ref.dictionary.borrow().contains(&span.word) {
                continue;
            }
            let recognized = state_ref
                .checkers
                .borrow()
                .iter()
                .any(|checker| checker.check_word(&span.word));
            if !recognized {
                let start = buffer.iter_at_offset(span.range.start as i32);
                let end = buffer.iter_at_offset(span.range.end as i32);
                if let Some(tag) = buffer.tag_table().lookup("spell-error") {
                    buffer.apply_tag(&tag, &start, &end);
                }
            }
        }
        if index < candidates.len() {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

fn has_syntax_state_markers(line: &str) -> bool {
    line.contains('$')
        || line.contains('%')
        || line.contains("\\begin")
        || line.contains("\\end")
        || line.contains("\\verb")
        || line.contains("\\[")
        || line.contains("\\]")
        || line.contains("\\(")
        || line.contains("\\)")
}

fn word_at_iter(buffer: &sourceview5::Buffer, iter: &gtk::TextIter) -> Option<WordSpan> {
    let mut start = *iter;
    let mut end = *iter;
    if !start.starts_word()
        && !start.inside_word()
        && (!start.backward_char() || !start.inside_word())
    {
        return None;
    }
    start.backward_word_start();
    end.forward_word_end();
    let start_offset = start.offset().max(0) as usize;
    let end_offset = end.offset().max(0) as usize;
    (end_offset > start_offset).then(|| WordSpan {
        range: start_offset..end_offset,
        word: buffer.text(&start, &end, true).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(source: &str) -> Vec<String> {
        latex_words(source)
            .into_iter()
            .map(|span| span.word)
            .collect()
    }

    #[test]
    fn checks_text_and_transparent_formatting_arguments() {
        assert_eq!(
            words(
                r"Testo \textbf{parolla sbagliata} \textit{another eror} \section{Titolo sbagliato}"
            ),
            [
                "Testo",
                "parolla",
                "sbagliata",
                "another",
                "eror",
                "Titolo",
                "sbagliato"
            ]
        );
    }

    #[test]
    fn ignores_commands_technical_arguments_and_comments() {
        assert_eq!(
            words(
                "\\usepackage{pacchetto}\n\\cite{riferimento}\n\\label{etichetta}\n\\includegraphics{figura}\n\\input{file}\n\\begin{document}\nfrase corretta % errore\n\\end{document}"
            ),
            ["frase", "corretta"]
        );
    }

    #[test]
    fn ignores_inline_display_math_and_math_environments() {
        assert_eq!(
            words(
                "prima $formula sbagliata$ dopo $$altra formula$$ e \\[xerrata\\]\n\\begin{equation}xerrata\\end{equation}\n\\begin{align}yerrata\\end{align}"
            ),
            ["prima", "dopo", "e"]
        );
    }

    #[test]
    fn ignores_verbatim_and_escaped_percent_is_text() {
        assert_eq!(
            words("\\verb|xerrata| \\begin{verbatim}\nxerrata parola\n\\end{verbatim}\n\\% parole"),
            ["parole"]
        );
    }

    #[test]
    fn checks_text_after_technical_macro_arguments() {
        assert_eq!(
            words(
                r"\href{https://example.invalid}{parolla sbagliata} \foreignlanguage{english}{correct text} \textcolor{red}{another eror}"
            ),
            ["parolla", "sbagliata", "correct", "text", "another", "eror"]
        );
    }

    #[test]
    fn skips_optional_definition_arguments_and_macro_bodies() {
        assert_eq!(
            words(
                r"\newcommand{\example}[2]{technicalword #1} prose \newenvironment{sample}[1]{beginword}{endword} more prose"
            ),
            ["prose", "more", "prose"]
        );
    }

    #[test]
    fn keeps_unicode_word_offsets_in_character_indices() {
        let spans = latex_words("àé sbagliata");
        assert_eq!(spans[0].range, 0..2);
        assert_eq!(spans[1].range, 3..12);
    }

    #[test]
    fn personal_dictionary_sorts_deduplicates_and_persists() {
        let dir =
            std::env::temp_dir().join(format!("rutex-dictionary-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(PERSONAL_DICTIONARY_FILE);
        fs::write(&path, "zeta\nAlpha\nalpha\n").unwrap();

        let mut dictionary = PersonalDictionary::load_from(Some(path.clone()));
        assert_eq!(dictionary.words(), ["Alpha", "zeta"]);
        assert!(!dictionary.add("ALPHA").unwrap());
        assert!(dictionary.add("parola").unwrap());
        assert!(dictionary.remove("zeta").unwrap());

        let reloaded = PersonalDictionary::load_from(Some(path.clone()));
        assert_eq!(reloaded.words(), ["Alpha", "parola"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
