use std::cell::{Cell, RefCell};
use std::rc::Rc;

use relm4::ComponentSender;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, glib, graphene};

use crate::app::helpers::animations_enabled;
use crate::app::{APP_VERSION, App, AppMsg};
use crate::i18n::tr;

const MODAL_WIDTH: i32 = 460;
const SETTINGS_HEIGHT: i32 = 520;
const ABOUT_HEIGHT: i32 = 560;
const MODAL_SHOW_MS: u32 = 170;
const MODAL_HIDE_MS: u32 = 130;
const MODAL_SLIDE: f64 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalKind {
    Settings,
    About,
}

#[derive(Default)]
struct ModalState {
    animation: Option<adw::TimedAnimation>,
    generation: u64,
    visible: bool,
    hiding: bool,
}

struct SettingsCard {
    focus: gtk::Button,
    dark_switch: gtk::Switch,
    word_wrap_switch: gtk::Switch,
    match_theme_switch: gtk::Switch,
}

struct AboutCard {
    focus: gtk::Button,
    website: gtk::LinkButton,
    issues: gtk::LinkButton,
}

pub struct ModalHost {
    root: gtk::Overlay,
    scrim: gtk::Box,
    fixed: gtk::Fixed,
    stack: gtk::Stack,
    sender: ComponentSender<App>,
    state: Rc<RefCell<ModalState>>,
    current_kind: Cell<ModalKind>,
    updating_switches: Rc<Cell<bool>>,
    focus_order: Rc<RefCell<Vec<gtk::Widget>>>,
    previous_focus: Rc<RefCell<Option<gtk::Widget>>>,
    settings_card: RefCell<Option<SettingsCard>>,
    about_card: RefCell<Option<AboutCard>>,
}

impl ModalHost {
    pub fn new(sender: ComponentSender<App>) -> Self {
        let root = gtk::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_halign(gtk::Align::Fill);
        root.set_valign(gtk::Align::Fill);
        root.set_visible(false);

        let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scrim.add_css_class("rutex-modal-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);
        scrim.set_halign(gtk::Align::Fill);
        scrim.set_valign(gtk::Align::Fill);
        let scrim_click = gtk::GestureClick::new();
        let close_sender = sender.clone();
        scrim_click.connect_pressed(move |_, _, _, _| {
            close_sender.input(AppMsg::DismissModals);
        });
        scrim.add_controller(scrim_click);
        root.set_child(Some(&scrim));

        let fixed = gtk::Fixed::new();
        fixed.set_halign(gtk::Align::Center);
        fixed.set_valign(gtk::Align::Center);
        fixed.set_size_request(MODAL_WIDTH, SETTINGS_HEIGHT);

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::None);
        stack.set_size_request(MODAL_WIDTH, SETTINGS_HEIGHT);
        stack.set_opacity(0.0);

        let updating_switches = Rc::new(Cell::new(false));
        let focus_order: Rc<RefCell<Vec<gtk::Widget>>> = Rc::new(RefCell::new(Vec::new()));
        let previous_focus = Rc::new(RefCell::new(None));

        fixed.put(&stack, 0.0, 0.0);
        root.add_overlay(&fixed);

        let trap_root = root.clone();
        let trap_order = Rc::clone(&focus_order);
        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        key_controller.connect_key_pressed(move |_, key, _, modifiers| {
            if key != gdk::Key::Tab {
                return glib::Propagation::Proceed;
            }
            let order = trap_order.borrow();
            if order.is_empty() {
                return glib::Propagation::Stop;
            }
            let current = trap_root
                .root()
                .and_then(|root| root.downcast::<gtk::Window>().ok())
                .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                .and_then(|focus| order.iter().position(|widget| widget == &focus));
            let backward = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            let next = focus_cycle_index(current, order.len(), backward);
            order[next].grab_focus();
            glib::Propagation::Stop
        });
        root.add_controller(key_controller);

        Self {
            root,
            scrim,
            fixed,
            stack,
            sender,
            state: Rc::new(RefCell::new(ModalState::default())),
            current_kind: Cell::new(ModalKind::Settings),
            updating_switches,
            focus_order,
            previous_focus,
            settings_card: RefCell::new(None),
            about_card: RefCell::new(None),
        }
    }

    pub fn root(&self) -> &gtk::Overlay {
        &self.root
    }

    pub fn show_settings(&self, dark_editor: bool, word_wrap: bool, match_theme: bool) {
        self.ensure_settings_card();
        if let Some(card) = self.settings_card.borrow().as_ref() {
            self.updating_switches.set(true);
            card.dark_switch.set_active(dark_editor);
            card.word_wrap_switch.set_active(word_wrap);
            card.match_theme_switch.set_active(match_theme);
            self.updating_switches.set(false);
        }
        self.show_page(ModalKind::Settings);
    }

    pub fn show_about(&self) {
        self.ensure_about_card();
        self.show_page(ModalKind::About);
    }

    fn ensure_settings_card(&self) {
        if self.settings_card.borrow().is_some() {
            return;
        }
        let (card, controls) = build_settings_card(&self.sender, &self.updating_switches);
        self.stack.add_named(&card, Some("settings"));
        *self.settings_card.borrow_mut() = Some(controls);
    }

    fn ensure_about_card(&self) {
        if self.about_card.borrow().is_some() {
            return;
        }
        let (card, controls) = build_about_card(&self.sender);
        self.stack.add_named(&card, Some("about"));
        *self.about_card.borrow_mut() = Some(controls);
    }

    fn show_page(&self, kind: ModalKind) {
        let mut state = self.state.borrow_mut();
        if state.visible && !state.hiding && self.current_kind.get() == kind {
            return;
        }
        if !state.visible
            && let Some(focus) = current_window_focus(&self.root)
        {
            *self.previous_focus.borrow_mut() = Some(focus);
        }

        self.current_kind.set(kind);
        self.apply_page(kind);
        self.set_focus_order(kind);
        let title = match kind {
            ModalKind::Settings => tr("Settings"),
            ModalKind::About => tr("About RuTex"),
        };
        let role = tr("Dialog");
        self.root.update_property(&[
            gtk::accessible::Property::Label(&title),
            gtk::accessible::Property::Description(&role),
            gtk::accessible::Property::RoleDescription(&role),
            gtk::accessible::Property::Modal(true),
        ]);
        self.set_background_sensitive(false);
        self.root.set_visible(true);

        state.visible = true;
        state.hiding = false;
        state.generation = state.generation.wrapping_add(1);
        if let Some(previous) = state.animation.take() {
            previous.pause();
        }

        if !animations_enabled() {
            drop(state);
            self.set_progress(1.0);
            self.focus_current();
            return;
        }

        self.set_progress(0.0);
        let target = animation_target(&self.scrim, &self.fixed, &self.stack);
        let animation = adw::TimedAnimation::new(&self.fixed, 0.0, 1.0, MODAL_SHOW_MS, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        animation.play();
        state.animation = Some(animation);
        drop(state);
        self.focus_current();
    }

    pub fn hide(&self) -> bool {
        let mut state = self.state.borrow_mut();
        if !state.visible {
            return false;
        }
        if state.hiding {
            return true;
        }
        self.set_background_sensitive(true);
        let previous_focus = self.previous_focus.borrow_mut().take();
        if let Some(previous) = previous_focus {
            glib::idle_add_local_once(move || {
                if previous.is_mapped() && previous.is_sensitive() {
                    previous.grab_focus();
                }
            });
        }
        if let Some(previous) = state.animation.take() {
            previous.pause();
        }

        if !animations_enabled() {
            state.visible = false;
            state.hiding = false;
            state.generation = state.generation.wrapping_add(1);
            drop(state);
            self.set_progress(0.0);
            self.root.set_visible(false);
            return true;
        }

        state.hiding = true;
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;

        let target = animation_target(&self.scrim, &self.fixed, &self.stack);
        let animation = adw::TimedAnimation::new(&self.fixed, 1.0, 0.0, MODAL_HIDE_MS, target);
        animation.set_easing(adw::Easing::EaseInCubic);

        let done_state = Rc::downgrade(&self.state);
        let done_root = self.root.clone();
        let done_scrim = self.scrim.clone();
        let done_fixed = self.fixed.clone();
        let done_stack = self.stack.clone();
        animation.connect_done(move |_| {
            let Some(state) = done_state.upgrade() else {
                return;
            };
            let should_hide = {
                let mut state = state.borrow_mut();
                if state.generation == generation && state.hiding {
                    state.visible = false;
                    state.hiding = false;
                    true
                } else {
                    false
                }
            };
            if should_hide {
                done_root.set_visible(false);
                done_scrim.set_opacity(0.0);
                done_stack.set_opacity(0.0);
                let transform = gtk::gsk::Transform::new()
                    .translate(&graphene::Point::new(0.0, MODAL_SLIDE as f32));
                done_fixed.set_child_transform(&done_stack, Some(&transform));
            }
        });

        animation.play();
        state.animation = Some(animation);
        true
    }

    fn apply_page(&self, kind: ModalKind) {
        let (page, height) = match kind {
            ModalKind::Settings => ("settings", SETTINGS_HEIGHT),
            ModalKind::About => ("about", ABOUT_HEIGHT),
        };
        self.stack.set_visible_child_name(page);
        self.stack.set_size_request(MODAL_WIDTH, height);
        self.fixed.set_size_request(MODAL_WIDTH, height);
    }

    fn set_focus_order(&self, kind: ModalKind) {
        let order = match kind {
            ModalKind::Settings => self
                .settings_card
                .borrow()
                .as_ref()
                .map(|card| {
                    vec![
                        card.focus.clone().upcast::<gtk::Widget>(),
                        card.dark_switch.clone().upcast::<gtk::Widget>(),
                        card.word_wrap_switch.clone().upcast::<gtk::Widget>(),
                        card.match_theme_switch.clone().upcast::<gtk::Widget>(),
                    ]
                })
                .unwrap_or_default(),
            ModalKind::About => self
                .about_card
                .borrow()
                .as_ref()
                .map(|card| {
                    vec![
                        card.focus.clone().upcast::<gtk::Widget>(),
                        card.website.clone().upcast::<gtk::Widget>(),
                        card.issues.clone().upcast::<gtk::Widget>(),
                    ]
                })
                .unwrap_or_default(),
        };
        *self.focus_order.borrow_mut() = order;
    }

    fn set_background_sensitive(&self, sensitive: bool) {
        let Some(content) = self
            .root
            .parent()
            .and_then(|parent| parent.downcast::<gtk::Overlay>().ok())
            .and_then(|overlay| overlay.child())
        else {
            return;
        };
        content.set_sensitive(sensitive);
    }

    fn focus_current(&self) {
        let focus = match self.current_kind.get() {
            ModalKind::Settings => self
                .settings_card
                .borrow()
                .as_ref()
                .map(|card| card.focus.clone()),
            ModalKind::About => self
                .about_card
                .borrow()
                .as_ref()
                .map(|card| card.focus.clone()),
        };
        if let Some(focus) = focus {
            glib::idle_add_local_once(move || {
                if focus.is_mapped() {
                    focus.grab_focus();
                }
            });
        }
    }

    fn set_progress(&self, progress: f64) {
        let progress = progress.clamp(0.0, 1.0);
        self.scrim.set_opacity(progress);
        self.stack.set_opacity(progress);
        let slide = (1.0 - progress) * MODAL_SLIDE;
        let transform =
            gtk::gsk::Transform::new().translate(&graphene::Point::new(0.0, slide as f32));
        self.fixed
            .set_child_transform(&self.stack, Some(&transform));
    }
}

fn focus_cycle_index(current: Option<usize>, len: usize, backward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    match current {
        None if backward => len - 1,
        None => 0,
        Some(index) if backward => {
            if index == 0 {
                len - 1
            } else {
                index - 1
            }
        }
        Some(index) => (index + 1) % len,
    }
}

fn current_window_focus(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Widget> {
    let root = widget.as_ref().root()?;
    let window = root.downcast::<gtk::Window>().ok()?;
    gtk::prelude::GtkWindowExt::focus(&window)
}

fn animation_target(
    scrim: &gtk::Box,
    fixed: &gtk::Fixed,
    stack: &gtk::Stack,
) -> adw::CallbackAnimationTarget {
    let scrim = scrim.clone();
    let fixed = fixed.clone();
    let stack = stack.clone();
    adw::CallbackAnimationTarget::new(move |value| {
        let progress = value.clamp(0.0, 1.0);
        scrim.set_opacity(progress);
        stack.set_opacity(progress);
        let slide = (1.0 - progress) * MODAL_SLIDE;
        let transform =
            gtk::gsk::Transform::new().translate(&graphene::Point::new(0.0, slide as f32));
        fixed.set_child_transform(&stack, Some(&transform));
    })
}

fn modal_header(
    sender: ComponentSender<App>,
    icon_name: &str,
    title: &str,
) -> (gtk::Box, gtk::Button) {
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.add_css_class("rutex-modal-header");

    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class("dim-label");
    icon.set_pixel_size(16);

    let label = gtk::Label::new(Some(title));
    label.add_css_class("rutex-modal-title");
    label.set_hexpand(true);
    label.set_halign(gtk::Align::Start);
    label.set_xalign(0.0);

    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.add_css_class("rutex-modal-close");
    let close_label = tr("Close");
    close.set_tooltip_text(Some(&close_label));
    close.update_property(&[gtk::accessible::Property::Label(&close_label)]);
    close.connect_clicked(move |_| {
        sender.input(AppMsg::DismissModals);
    });

    header.append(&icon);
    header.append(&label);
    header.append(&close);
    (header, close)
}

fn build_settings_card(
    sender: &ComponentSender<App>,
    updating_switches: &Rc<Cell<bool>>,
) -> (gtk::Box, SettingsCard) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("rutex-modal-card");
    card.set_size_request(MODAL_WIDTH, SETTINGS_HEIGHT);
    card.set_overflow(gtk::Overflow::Hidden);

    let (header, close) = modal_header(
        sender.clone(),
        "preferences-system-symbolic",
        &tr("Settings"),
    );
    card.append(&header);

    let page = adw::PreferencesPage::new();
    page.set_vexpand(true);

    let editor_group = adw::PreferencesGroup::builder()
        .title(tr("Editor"))
        .description(tr("Configure how LaTeX text is displayed in the editor."))
        .build();
    let dark_sender = sender.clone();
    let dark_switch = add_settings_switch(
        &editor_group,
        &tr("Enable dark editor"),
        &tr("Use the dark editor color scheme."),
        false,
        updating_switches,
        move |active| dark_sender.input(AppMsg::SetDarkEditor(active)),
    );
    let wrap_sender = sender.clone();
    let word_wrap_switch = add_settings_switch(
        &editor_group,
        &tr("Word wrap"),
        &tr("Wrap long lines to fit the editor pane."),
        false,
        updating_switches,
        move |active| wrap_sender.input(AppMsg::SetWordWrap(active)),
    );

    let appearance_group = adw::PreferencesGroup::builder()
        .title(tr("Appearance"))
        .description(tr("Match the PDF preview to the system theme."))
        .build();
    let theme_sender = sender.clone();
    let match_theme_switch = add_settings_switch(
        &appearance_group,
        &tr("Match GTK colors"),
        &tr("Tint the PDF preview using the current GTK theme colors."),
        false,
        updating_switches,
        move |active| theme_sender.input(AppMsg::SetThemeMatch(active)),
    );

    page.add(&editor_group);
    page.add(&appearance_group);
    card.append(&page);

    (
        card,
        SettingsCard {
            focus: close,
            dark_switch,
            word_wrap_switch,
            match_theme_switch,
        },
    )
}

fn add_settings_switch(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    active: bool,
    updating: &Rc<Cell<bool>>,
    on_change: impl Fn(bool) + 'static,
) -> gtk::Switch {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let toggle = gtk::Switch::builder()
        .active(active)
        .valign(gtk::Align::Center)
        .build();
    let updating = Rc::clone(updating);
    toggle.connect_active_notify(move |toggle| {
        if !updating.get() {
            on_change(toggle.is_active());
        }
    });
    row.add_suffix(&toggle);
    row.set_activatable_widget(Some(&toggle));
    group.add(&row);
    toggle
}

fn build_about_card(sender: &ComponentSender<App>) -> (gtk::Box, AboutCard) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("rutex-modal-card");
    card.set_size_request(MODAL_WIDTH, ABOUT_HEIGHT);
    card.set_overflow(gtk::Overflow::Hidden);

    let (header, close) = modal_header(sender.clone(), "help-about-symbolic", &tr("About RuTex"));
    card.append(&header);

    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_vexpand(true);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.add_css_class("rutex-about-body");

    let icon = gtk::Image::from_icon_name("org.rutex.RuTex");
    icon.set_pixel_size(72);
    icon.set_halign(gtk::Align::Center);

    let title = gtk::Label::new(Some("RuTex"));
    title.add_css_class("title-1");
    title.set_halign(gtk::Align::Center);

    let version = gtk::Label::new(Some(&format!("{} {}", tr("Version"), APP_VERSION)));
    version.add_css_class("rutex-about-caption");
    version.set_halign(gtk::Align::Center);

    let developer = gtk::Label::new(Some(&tr("RuTex Contributors")));
    developer.add_css_class("rutex-about-caption");
    developer.set_halign(gtk::Align::Center);

    let comments = gtk::Label::new(Some(&tr("A GNOME-native LaTeX editor written in Rust.")));
    comments.set_wrap(true);
    comments.set_justify(gtk::Justification::Center);
    comments.set_halign(gtk::Align::Center);
    comments.set_max_width_chars(42);

    let links = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    links.set_halign(gtk::Align::Center);
    links.set_margin_top(4);
    let website =
        gtk::LinkButton::with_label(&tr("Website"), "https://github.com/dontlookherepls/RuTex");
    let issues = gtk::LinkButton::with_label(
        &tr("Issue Tracker"),
        "https://github.com/dontlookherepls/RuTex/issues",
    );
    links.append(&website);
    links.append(&issues);

    let separate = gtk::Separator::new(gtk::Orientation::Horizontal);
    separate.add_css_class("rutex-about-separator");

    let copyright = gtk::Label::new(Some(&tr("© 2026 RuTex Contributors")));
    copyright.add_css_class("rutex-about-caption");
    copyright.set_halign(gtk::Align::Center);

    let license = gtk::Label::new(Some(&tr(
        "Licensed under the GNU General Public License v3.0 or later.",
    )));
    license.add_css_class("rutex-about-caption");
    license.set_wrap(true);
    license.set_justify(gtk::Justification::Center);
    license.set_halign(gtk::Align::Center);
    license.set_max_width_chars(42);

    let release_title = gtk::Label::new(Some(&tr("Release Notes")));
    release_title.add_css_class("rutex-about-section");
    release_title.set_halign(gtk::Align::Center);
    release_title.set_margin_top(6);

    let release_notes = gtk::Label::new(Some(&tr(
        "Added desktop and command-line file opening, durable atomic saves and per-document recovery, cancellable Git operations with safer credentials and selective commit/push, SyncTeX search, responsive PDF fit-width, clickable diagnostics, Italian translations, and automated tests.",
    )));
    release_notes.add_css_class("rutex-about-notes");
    release_notes.set_wrap(true);
    release_notes.set_justify(gtk::Justification::Center);
    release_notes.set_halign(gtk::Align::Center);
    release_notes.set_max_width_chars(46);

    body.append(&icon);
    body.append(&title);
    body.append(&version);
    body.append(&developer);
    body.append(&comments);
    body.append(&links);
    body.append(&separate);
    body.append(&copyright);
    body.append(&license);
    body.append(&release_title);
    body.append(&release_notes);

    scrolled.set_child(Some(&body));
    card.append(&scrolled);
    (
        card,
        AboutCard {
            focus: close,
            website,
            issues,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_cycle_wraps_in_both_directions() {
        assert_eq!(focus_cycle_index(None, 3, false), 0);
        assert_eq!(focus_cycle_index(None, 3, true), 2);
        assert_eq!(focus_cycle_index(Some(0), 3, false), 1);
        assert_eq!(focus_cycle_index(Some(2), 3, false), 0);
        assert_eq!(focus_cycle_index(Some(0), 3, true), 2);
        assert_eq!(focus_cycle_index(Some(1), 3, true), 0);
        assert_eq!(focus_cycle_index(None, 0, false), 0);
    }
}
