use std::cell::{Cell, RefCell};
use std::rc::Rc;

use relm4::ComponentSender;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

use crate::app::{App, AppMsg};
use crate::i18n::tr;
use crate::safe_send::SafeSender;
use crate::spellcheck::SpellOptions;

struct SettingsControls {
    dark_editor: gtk::Switch,
    word_wrap: gtk::Switch,
    match_theme: gtk::Switch,
    compile_on_save: gtk::Switch,
    spell_enabled: gtk::Switch,
    italian: gtk::Switch,
    english: gtk::Switch,
}

pub struct ModalHost {
    dialog: adw::PreferencesDialog,
    dialog_state: Rc<Cell<DialogState>>,
    settings_page: adw::PreferencesPage,
    dictionary_page: adw::NavigationPage,
    controls: SettingsControls,
    dictionary_group: adw::PreferencesGroup,
    dictionary_rows: RefCell<Vec<adw::ActionRow>>,
    updating_switches: Rc<Cell<bool>>,
    sender: ComponentSender<App>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogState {
    NotPresented,
    Presented,
    Closing,
}

impl ModalHost {
    pub fn new(sender: ComponentSender<App>) -> Self {
        let dialog = adw::PreferencesDialog::new();
        dialog.set_search_enabled(false);
        dialog.set_content_width(560);
        dialog.set_content_height(620);
        dialog.set_can_close(true);

        let dialog_state = Rc::new(Cell::new(DialogState::NotPresented));
        let closed_state = Rc::clone(&dialog_state);
        dialog.connect_closed(move |_| {
            closed_state.set(DialogState::NotPresented);
        });
        let close_attempt_state = Rc::clone(&dialog_state);
        dialog.connect_close_attempt(move |_| {
            if close_attempt_state.get() == DialogState::Presented {
                close_attempt_state.set(DialogState::Closing);
            }
        });

        let updating_switches = Rc::new(Cell::new(false));
        let (settings_page, controls) = build_settings_page(&sender, &updating_switches);
        let (dictionary_page, dictionary_group) = build_dictionary_page();
        dialog.add(&settings_page);

        Self {
            dialog,
            dialog_state,
            settings_page,
            dictionary_page,
            controls,
            dictionary_group,
            dictionary_rows: RefCell::new(Vec::new()),
            updating_switches,
            sender,
        }
    }

    pub fn show_settings(
        &self,
        parent: &adw::ApplicationWindow,
        dark_editor: bool,
        word_wrap: bool,
        match_theme: bool,
        compile_on_save: bool,
        spell_options: SpellOptions,
    ) {
        self.updating_switches.set(true);
        self.controls.dark_editor.set_active(dark_editor);
        self.controls.word_wrap.set_active(word_wrap);
        self.controls.match_theme.set_active(match_theme);
        self.controls.compile_on_save.set_active(compile_on_save);
        self.controls
            .spell_enabled
            .set_active(spell_options.enabled);
        self.controls.italian.set_active(spell_options.italian);
        self.controls.english.set_active(spell_options.english);
        self.updating_switches.set(false);
        while self.dialog.pop_subpage() {}
        self.dialog.set_visible_page(&self.settings_page);
        if self.dialog_state.get() != DialogState::Presented {
            self.dialog_state.set(DialogState::Presented);
            self.dialog.present(Some(parent));
        }
    }

    pub fn show_dictionary(&self, parent: &adw::ApplicationWindow, words: Vec<String>) {
        self.update_dictionary(words);
        if self.dialog_state.get() != DialogState::Presented {
            self.dialog_state.set(DialogState::Presented);
            self.dialog.present(Some(parent));
        }
        self.dialog.push_subpage(&self.dictionary_page);
    }

    pub fn update_dictionary(&self, words: Vec<String>) {
        for row in self.dictionary_rows.borrow_mut().drain(..) {
            self.dictionary_group.remove(&row);
        }
        for word in words {
            let row = adw::ActionRow::builder().title(&word).build();
            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.add_css_class("flat");
            remove.set_valign(gtk::Align::Center);
            let label = tr("Remove word");
            remove.set_tooltip_text(Some(&label));
            remove.update_property(&[gtk::accessible::Property::Label(&label)]);
            let sender = self.sender.clone();
            remove.connect_clicked(move |_| {
                sender.send_or_ignore(AppMsg::RemovePersonalWord(word.clone()));
            });
            row.add_suffix(&remove);
            self.dictionary_group.add(&row);
            self.dictionary_rows.borrow_mut().push(row);
        }
        if self.dictionary_rows.borrow().is_empty() {
            let row = adw::ActionRow::builder()
                .title(tr("Your personal dictionary is empty."))
                .build();
            self.dictionary_group.add(&row);
            self.dictionary_rows.borrow_mut().push(row);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.dialog_state.get() == DialogState::Presented
    }

    pub fn hide(&self) -> bool {
        if self.dialog_state.get() != DialogState::Presented {
            return false;
        }
        self.dialog_state.set(DialogState::Closing);
        let closed = self.dialog.close();
        if !closed {
            self.dialog_state.set(DialogState::NotPresented);
        }
        closed
    }
}

fn build_settings_page(
    sender: &ComponentSender<App>,
    updating: &Rc<Cell<bool>>,
) -> (adw::PreferencesPage, SettingsControls) {
    let page = adw::PreferencesPage::builder()
        .title(tr("Settings"))
        .icon_name("preferences-system-symbolic")
        .build();

    let editor = adw::PreferencesGroup::builder()
        .title(tr("Editor"))
        .description(tr("Configure how LaTeX text is displayed in the editor."))
        .build();
    let dark_sender = sender.clone();
    let dark_editor = add_switch(
        &editor,
        &tr("Enable dark editor"),
        &tr("Use the dark editor color scheme."),
        updating,
        move |active| dark_sender.send_or_ignore(AppMsg::SetDarkEditor(active)),
    );
    let wrap_sender = sender.clone();
    let word_wrap = add_switch(
        &editor,
        &tr("Word wrap"),
        &tr("Wrap long lines to fit the editor pane."),
        updating,
        move |active| wrap_sender.send_or_ignore(AppMsg::SetWordWrap(active)),
    );

    let appearance = adw::PreferencesGroup::builder()
        .title(tr("Appearance"))
        .description(tr("Match the PDF preview to the system theme."))
        .build();
    let theme_sender = sender.clone();
    let match_theme = add_switch(
        &appearance,
        &tr("Match GTK colors"),
        &tr("Tint the PDF preview using the current GTK theme colors."),
        updating,
        move |active| theme_sender.send_or_ignore(AppMsg::SetThemeMatch(active)),
    );

    let compilation = adw::PreferencesGroup::builder()
        .title(tr("Compilation"))
        .description(tr("Control when documents are compiled."))
        .build();
    let compile_save_sender = sender.clone();
    let compile_on_save = add_switch(
        &compilation,
        &tr("Compile on save"),
        &tr("Run latexmk after saving the document explicitly."),
        updating,
        move |active| compile_save_sender.send_or_ignore(AppMsg::SetCompileOnSave(active)),
    );

    let spell = adw::PreferencesGroup::builder()
        .title(tr("Spell Checking"))
        .description(tr(
            "Check Italian and English prose while ignoring LaTeX syntax.",
        ))
        .build();
    let spell_sender = sender.clone();
    let spell_enabled = add_switch(
        &spell,
        &tr("Enable spell checking"),
        &tr("Underline words not found in the selected dictionaries."),
        updating,
        move |active| spell_sender.send_or_ignore(AppMsg::SetSpellCheck(active)),
    );
    let italian_sender = sender.clone();
    let italian = add_switch(
        &spell,
        &tr("Italiano"),
        &tr("Use the Italian (it_IT) dictionary."),
        updating,
        move |active| italian_sender.send_or_ignore(AppMsg::SetSpellItalian(active)),
    );
    let english_sender = sender.clone();
    let english = add_switch(
        &spell,
        &tr("English"),
        &tr("Use the English (en_US) dictionary."),
        updating,
        move |active| english_sender.send_or_ignore(AppMsg::SetSpellEnglish(active)),
    );
    let dictionary = adw::ActionRow::builder()
        .title(tr("Manage…"))
        .subtitle(tr("View or remove words you added."))
        .build();
    let next = gtk::Image::from_icon_name("go-next-symbolic");
    next.add_css_class("dim-label");
    dictionary.add_suffix(&next);
    dictionary.set_activatable(true);
    let dictionary_sender = sender.clone();
    dictionary.connect_activated(move |_| {
        dictionary_sender.send_or_ignore(AppMsg::ShowPersonalDictionary);
    });
    spell.add(&dictionary);

    page.add(&editor);
    page.add(&appearance);
    page.add(&compilation);
    page.add(&spell);
    (
        page,
        SettingsControls {
            dark_editor,
            word_wrap,
            match_theme,
            compile_on_save,
            spell_enabled,
            italian,
            english,
        },
    )
}

fn build_dictionary_page() -> (adw::NavigationPage, adw::PreferencesGroup) {
    let content = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::builder()
        .title(tr("Personal Dictionary"))
        .description(tr("Words in this list are not marked as misspelled."))
        .build();
    content.add(&group);
    let page = adw::NavigationPage::new(&content, &tr("Personal Dictionary"));
    (page, group)
}

fn add_switch(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    updating: &Rc<Cell<bool>>,
    on_change: impl Fn(bool) + 'static,
) -> gtk::Switch {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
    let updating = Rc::clone(updating);
    switch.connect_active_notify(move |switch| {
        if !updating.get() {
            on_change(switch.is_active());
        }
    });
    row.add_suffix(&switch);
    row.set_activatable_widget(Some(&switch));
    group.add(&row);
    switch
}
